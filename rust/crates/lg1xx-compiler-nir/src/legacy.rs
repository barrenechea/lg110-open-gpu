//! The B2 stub and the B3 legacy walker, the two non-ACO compiler backends.
//!
//! These are the ports of the C `lg1xx_compile` (the B2 stub,
//! `lg1xx_compiler.c:139`) and the B3 legacy walker (the NIR fallback inside
//! `lg1xx_compile_nir`, `lg1xx_compiler.c:196` to the end). Both are reachable
//! through `LG1XX_NO_ACO` and the ACO failure fallback (`RUST_PORT.md` 6.2).
//! They emit `LG1xx` machine dwords directly through the `lg1xx-isa` encoder
//! with a deterministic linear register scheme, not through the
//! `lg1xx-compiler-core` semantic IR the ACO path uses, so this crate takes a
//! direct `lg1xx-isa` dependency here, the one place the semantic-IR layering
//! yields to the C reference's direct emission.
//!
//! The B2 stub emits the two canonical minimal shaders, `vs_passthrough` and
//! `fs_constcolor`, byte for byte. The B3 walker is a genuine NIR traversal
//! (shader to entrypoint impl to the single start block to its instructions)
//! with a per-component operand resolver and a linear register allocator that
//! is hand-matched to the closed-source oracle for the three minimal shaders.
//! It has no scheduling, no SSA reconstruction and no control flow beyond one
//! block.
//!
//! The constant-operand primitives (the inline-integer range, the eight inline
//! float bit patterns, the bit cast and the `load_const`/vecN constant fold)
//! have one owner each in [`crate::isel`], the ACO port, because the C reference
//! carries identical copies in `lg1xx_compiler.c` and `lg1xx_aco_isel.cpp`
//! and the two Rust ports share them rather than drift.
//!
//! Deferred, recorded here and in `RUST_PORT.md`: the C `lg1xx_compile_nir`
//! wrapper also fills `tex_units_mask`, `ps_input_ena`, `ps_input_vgprs` and
//! `fs_inputs` from NIR surveys (`lg1xx_compiler.c:1078` to `:1274`) ahead of
//! the backend dispatch, and runs `lg1xx_finish_shader_info` (`:1314`) after it.
//! Those output fields do not affect the dwords, so this port lands the code and
//! the config and leaves the survey and shader-info fields to the driver-side
//! glue.

use lg1xx_isa::encoder::{
    EncError, Inst, Operand, Reg, Sop1Op, SoppOp, SpecialReg, Vop1Op, Vop3Op, enc_exp,
    enc_interp_mov, enc_sop1, enc_sopp, enc_vop1, enc_vop3,
};
use lg1xx_nir_bindings::generated::{
    mesa_shader_stage_MESA_SHADER_FRAGMENT, nir_alu_instr, nir_block, nir_def, nir_function_impl,
    nir_instr, nir_instr_type_nir_instr_type_alu, nir_instr_type_nir_instr_type_intrinsic,
    nir_instr_type_nir_instr_type_load_const, nir_instr_type_nir_instr_type_undef,
    nir_intrinsic_instr, nir_intrinsic_op_nir_intrinsic_load_input,
    nir_intrinsic_op_nir_intrinsic_load_interpolated_input,
    nir_intrinsic_op_nir_intrinsic_store_output, nir_op_nir_op_fadd, nir_op_nir_op_fmul,
    nir_op_nir_op_mov, nir_op_nir_op_vec2, nir_op_nir_op_vec4, nir_shader,
};

use crate::config;
use crate::isel::{
    FRAG_RESULT_DATA0, INLINE_FLOAT_BITS, const_bits_to_i32, def_const_bits, inline_int_value,
    is_inline_const,
};
use crate::{divergence, nir};

/// The export target numbers and the enable mask, the C `lg1xx_compiler.h`
/// defines (`LG1XX_EXP_TGT_MRT0` 0, `LG1XX_EXP_TGT_POS0` 12, `LG1XX_EXP_EN_ALL`
/// 15). The `enc_exp` entry takes `tgt` and `en` raw, so these only name them.
const EXP_TGT_MRT0: u8 = 0;
const EXP_TGT_POS0: u8 = 12;
const EXP_EN_ALL: u8 = 15;

/// The shader stage the B2 stub switches on, the C `lg1xx_shader_stage`
/// (`lg1xx_compiler.h:40`). The stub drives off the stage alone. The compile
/// input's other fields are reserved for the ACO path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// The vertex stage, `LG1XX_STAGE_VS`.
    Vs,
    /// The fragment stage, `LG1XX_STAGE_FS`.
    Fs,
}

/// The B2 stub output, mirroring the C `lg1xx_program` fields the stub fills.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StubOutput {
    /// The `.text` machine code, dwords.
    pub code: Vec<u32>,
    /// The `.LoongGPU.config` state words.
    pub config: [u32; 10],
    /// The general-SGPR count, always 0 for the minimal shaders.
    pub num_sgprs: u32,
    /// The VGPR count, always 0 for the minimal shaders.
    pub num_vgprs: u32,
    /// The scratch size, always 0, spill unsupported.
    pub scratch_size: u32,
}

/// Why the B2 stub failed. The C `lg1xx_compile` returns -1 only when an
/// encoder call fails (a malloc failure is the allocator's, not modelled).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StubError {
    /// A family encoder rejected an operand.
    Encode(EncError),
}

/// Compile the B2 stub for `stage`, the C `lg1xx_compile`
/// (`lg1xx_compiler.c:139`). It emits the two canonical minimal shaders through
/// the encoder and fills the placeholder config, the C `lg1xx_default_config`,
/// which for zero register peaks is what [`config::config_fill`] produces.
///
/// # Errors
///
/// [`StubError::Encode`] when a family encoder rejects an operand. The stub's
/// operands are fixed and in range, so this does not fire today.
pub fn compile_stub(stage: Stage) -> Result<StubOutput, StubError> {
    let mut buf: Vec<u32> = Vec::new();
    match stage {
        Stage::Vs => {
            // vs_passthrough (lg1xx_compiler.c:152):
            //   v_mov_b32 v0, 1.0 ; v_mov_b32 v1, 0 ; exp pos0 v1,v1,v1,v0 ;
            //   s_endpgm
            push_stub(
                &mut buf,
                enc_vop1(Vop1Op::MovB32, Operand::FImm(1.0), Reg::Vgpr(0)),
            )?;
            push_stub(
                &mut buf,
                enc_vop1(Vop1Op::MovB32, Operand::Imm(0), Reg::Vgpr(1)),
            )?;
            push_stub(
                &mut buf,
                enc_exp(
                    EXP_TGT_POS0,
                    EXP_EN_ALL,
                    1,
                    0,
                    Reg::Vgpr(1),
                    Reg::Vgpr(1),
                    Reg::Vgpr(1),
                    Reg::Vgpr(0),
                ),
            )?;
            push_stub(&mut buf, enc_sopp(SoppOp::Endpgm, 0))?;
        }
        Stage::Fs => {
            // fs_constcolor (lg1xx_compiler.c:166):
            //   v_mov_b32 v0, 0 ; v_mov_b32 v1, 1.0 ; exp mrt0 v1,v0,v0,v1 ;
            //   s_endpgm
            push_stub(
                &mut buf,
                enc_vop1(Vop1Op::MovB32, Operand::Imm(0), Reg::Vgpr(0)),
            )?;
            push_stub(
                &mut buf,
                enc_vop1(Vop1Op::MovB32, Operand::FImm(1.0), Reg::Vgpr(1)),
            )?;
            push_stub(
                &mut buf,
                enc_exp(
                    EXP_TGT_MRT0,
                    EXP_EN_ALL,
                    1,
                    1,
                    Reg::Vgpr(1),
                    Reg::Vgpr(0),
                    Reg::Vgpr(0),
                    Reg::Vgpr(1),
                ),
            )?;
            push_stub(&mut buf, enc_sopp(SoppOp::Endpgm, 0))?;
        }
    }
    Ok(StubOutput {
        code: buf,
        // The C stub copies the fixed lg1xx_default_config (lg1xx_compiler.c:61).
        // For the zero register peaks the minimal shaders report, that array is
        // byte-identical to config_fill(0, 0, 0), the ported encoder, so this
        // derives the same words from one owner instead of duplicating the array.
        config: config::config_fill(0, 0, 0),
        num_sgprs: 0,
        num_vgprs: 0,
        scratch_size: 0,
    })
}

/// Append one encoded instruction's words to the stub buffer, mapping an encoder
/// error. The stub has no register allocator, so there is no emission ceiling.
fn push_stub(buf: &mut Vec<u32>, inst: Result<Inst, EncError>) -> Result<(), StubError> {
    let inst = inst.map_err(StubError::Encode)?;
    buf.extend_from_slice(inst.words());
    Ok(())
}

// ==========================================================================
// B3: the minimal NIR -> LG1xx walker (the non-ACO fallback)
// ==========================================================================

/// The register-file bounds, the C `LG1XX_MAX_VGPRS` and `LG1XX_MAX_SGPRS`
/// (`lg1xx_compiler.c:225`). Pinned to the encoder's operand-field model, not a
/// full GCN file: the encoder rejects register numbers at or above 0x67, so a
/// class exhausting at 103 means the shader needs a spill this conservative RA
/// does not support.
const MAX_VGPRS: u32 = 103;
const MAX_SGPRS: u32 = 103;
/// The emission buffer ceiling, the C `LG1XX_MAX_EMIT` (`lg1xx_compiler.c:229`).
const MAX_EMIT: usize = 4096;

/// The register ceiling as a `usize` for the `len()` bound checks, the C
/// compares the count against `LG1XX_MAX_VGPRS` and `LG1XX_MAX_SGPRS`.
fn ceiling_usize(max: u32) -> usize {
    // INFALLIBLE: usize is at least 32 bits on every target this crate builds
    // for (the x86_64 host and loongarch64), so the try_from always succeeds
    // and the unwrap_or arm is dead.
    usize::try_from(max).unwrap_or(usize::MAX)
}

/// Why the B3 walker failed. Each variant is one of the C `lg1xx_compile_nir`
/// -1 returns, named so a caller can tell the failure apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LegacyError {
    /// No entrypoint, or a body that is not a single start block, the C
    /// `!impl`, `!block || !exec_list_is_singular` returns.
    NotSingleBlock,
    /// An intrinsic the walker does not handle, the C intrinsic `default` arm.
    UnsupportedIntrinsic,
    /// An ALU op the walker does not handle, the C `emit_alu` `default` arm.
    UnsupportedAluOp,
    /// An instruction type the walker does not handle, the C walk `default` arm.
    UnsupportedInstruction,
    /// A register class exhausted or the emission buffer ceiling reached, the C
    /// `alloc_vgpr` / `alloc_sgpr` and `ctx_append` -1 returns. The C returns
    /// -1 for both cases, so this port maps both to one variant.
    RegisterExhausted,
    /// A family encoder rejected an operand.
    Encode(EncError),
}

/// The B3 walker output, the C `lg1xx_program` fields the walker fills.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyOutput {
    /// The `.text` machine code, dwords.
    pub code: Vec<u32>,
    /// The `.LoongGPU.config` state words, from [`config::config_fill`].
    pub config: [u32; 10],
    /// The real general-SGPR count, the linear allocator's peak.
    pub num_sgprs: u32,
    /// The real VGPR count, the linear allocator's peak.
    pub num_vgprs: u32,
    /// The scratch size, always 0, spill unsupported.
    pub scratch_size: u32,
}

/// A distinct constant and the VGPR it materializes into, the C
/// `lg1xx_const_entry` (`lg1xx_compiler.c:231`).
#[derive(Debug, Clone, Copy)]
struct ConstEntry {
    bits: u32,
    /// The materialized VGPR, -1 before pass 1 materializes it.
    vgpr: i32,
    uses: u32,
}

/// A non-constant value (an interp or ALU result) and its VGPR, the C `vals`
/// entry (`lg1xx_compiler.c:249`). The def is identified by address, the C
/// pointer compare.
#[derive(Debug, Clone, Copy)]
struct ValEntry {
    def: *const nir_def,
    vgpr: u32,
}

/// A non-inline constant materialized into an SGPR, the C `sgpr_consts` entry
/// (`lg1xx_compiler.c:256`).
#[derive(Debug, Clone, Copy)]
struct SgprConstEntry {
    bits: u32,
    sgpr: u32,
}

/// The emission context, the C `lg1xx_emit_ctx` (`lg1xx_compiler.c:237`). Two
/// register classes allocated linearly with no liveness reuse: every SSA value
/// and materialized constant keeps its register for the whole shader.
struct EmitCtx {
    /// The emitted dwords, the C `buf`.
    buf: Vec<u32>,
    /// The next free VGPR, the peak VGPR count on success, the C `next_vgpr`.
    next_vgpr: u32,
    /// The next free general SGPR, the C `next_sgpr`. The minimal shaders
    /// allocate none, m0 is a special register and is not counted.
    next_sgpr: u32,
    /// Whether `s_mov_b32 m0, 0` is already emitted, the C `m0_ready`.
    m0_ready: bool,
    /// The distinct constants, materialized in pass 1, the C `consts`.
    consts: Vec<ConstEntry>,
    /// The non-constant value -> VGPR map, the C `vals`.
    vals: Vec<ValEntry>,
    /// The non-inline constant -> SGPR materialization cache, the C
    /// `sgpr_consts`.
    sgpr_consts: Vec<SgprConstEntry>,
    /// Whether the shader is a fragment shader, the C `is_fs`.
    is_fs: bool,
    /// The highest enabled FS color-output ordinal under
    /// `LG1XX_EXP_DONE_LAST_MRT`, -1 when the knob is off or not a fragment
    /// shader, the C `fs_last_mrt`.
    fs_last_mrt: i32,
}

impl EmitCtx {
    fn new(is_fs: bool) -> Self {
        Self {
            buf: Vec::new(),
            next_vgpr: 0,
            next_sgpr: 0,
            m0_ready: false,
            consts: Vec::new(),
            vals: Vec::new(),
            sgpr_consts: Vec::new(),
            is_fs,
            fs_last_mrt: -1,
        }
    }

    /// Allocate the next free VGPR, the C `lg1xx_alloc_vgpr`
    /// (`lg1xx_compiler.c:292`). Fails when the class is exhausted.
    fn alloc_vgpr(&mut self) -> Result<u32, LegacyError> {
        if self.next_vgpr >= MAX_VGPRS {
            return Err(LegacyError::RegisterExhausted);
        }
        let idx = self.next_vgpr;
        self.next_vgpr += 1;
        Ok(idx)
    }

    /// Allocate the next free general SGPR, the C `lg1xx_alloc_sgpr`
    /// (`lg1xx_compiler.c:306`). The minimal shaders allocate none.
    fn alloc_sgpr(&mut self) -> Result<u32, LegacyError> {
        if self.next_sgpr >= MAX_SGPRS {
            return Err(LegacyError::RegisterExhausted);
        }
        let idx = self.next_sgpr;
        self.next_sgpr += 1;
        Ok(idx)
    }

    /// Look up a materialized constant's VGPR by its raw bits, the C
    /// `ctx_const_vgpr` (`lg1xx_compiler.c:437`). `None` on a miss, which the C
    /// returns as -1.
    fn const_vgpr(&self, bits: u32) -> Option<u32> {
        self.consts
            .iter()
            .find(|e| e.bits == bits)
            .and_then(|e| u32::try_from(e.vgpr).ok())
    }

    /// Look up a non-constant value's VGPR by its def address, the C
    /// `ctx_val_vgpr` (`lg1xx_compiler.c:446`). `None` on a miss.
    fn val_vgpr(&self, def: *const nir_def) -> Option<u32> {
        self.vals
            .iter()
            .find(|e| std::ptr::eq(e.def, def))
            .map(|e| e.vgpr)
    }

    /// Record a non-constant value's def -> VGPR mapping, the C `vals` insert
    /// (`lg1xx_compiler.c:494`, `:688`). Fails when the table is full.
    fn record_val(&mut self, def: *const nir_def, vgpr: u32) -> Result<(), LegacyError> {
        if self.vals.len() >= ceiling_usize(MAX_VGPRS) {
            return Err(LegacyError::RegisterExhausted);
        }
        self.vals.push(ValEntry { def, vgpr });
        Ok(())
    }
}

/// Append one encoded instruction's words to the buffer, the C `ctx_append`
/// (`lg1xx_compiler.c:263`) folded into the emit step. Rejects a non-positive
/// count and one that would push the buffer past [`MAX_EMIT`], before growing.
fn push_inst(ctx: &mut EmitCtx, inst: Result<Inst, EncError>) -> Result<(), LegacyError> {
    let inst = inst.map_err(LegacyError::Encode)?;
    let nwords = inst.len();
    if nwords == 0 || ctx.buf.len() + nwords > MAX_EMIT {
        return Err(LegacyError::RegisterExhausted);
    }
    ctx.buf.extend_from_slice(inst.words());
    Ok(())
}

/// Materialize a raw 32-bit constant as a VOP source operand, the C
/// `lg1xx_const_operand` (`lg1xx_compiler.c:325`): an inline integer, an inline
/// float, or a 32-bit literal for a non-inline value. The C reference carries
/// this separately from the ACO isel copy (`lg1xx_aco_isel.cpp:380`). The two
/// are logically equivalent, not byte identical, since they return different
/// operand types. This shares the ACO port's primitives and maps the result to
/// the encoder operand type the legacy walker emits through.
fn const_operand(bits: u32) -> Operand {
    if let Some(s) = inline_int_value(bits) {
        return Operand::Imm(s);
    }
    if INLINE_FLOAT_BITS.contains(&bits) {
        return Operand::FImm(f32::from_bits(bits));
    }
    Operand::Imm(const_bits_to_i32(bits))
}

/// Materialize a non-inline constant into an SGPR with `s_mov_b32`, the C
/// `lg1xx_materialize_const_sgpr` (`lg1xx_compiler.c:362`). Deduplicates on the
/// raw bits and returns the SGPR number. VOP1/VOP2/VOP3/VOPC have no 32-bit
/// literal slot, so a non-inline constant must land in an SGPR first. The source
/// is [`const_operand`], the C passes `lg1xx_const_operand(bits)`, which for a
/// non-inline value is the 32-bit-literal host SOP1 accepts.
fn materialize_const_sgpr(ctx: &mut EmitCtx, bits: u32) -> Result<u32, LegacyError> {
    if let Some(entry) = ctx.sgpr_consts.iter().find(|e| e.bits == bits) {
        return Ok(entry.sgpr);
    }
    if ctx.sgpr_consts.len() >= ceiling_usize(MAX_SGPRS) {
        return Err(LegacyError::RegisterExhausted);
    }
    let sidx = ctx.alloc_sgpr()?;
    push_inst(
        ctx,
        enc_sop1(Sop1Op::MovB32, const_operand(bits), sgpr(sidx)?),
    )?;
    ctx.sgpr_consts.push(SgprConstEntry { bits, sgpr: sidx });
    Ok(sidx)
}

/// Resolve a constant into a source operand usable by a VOP family, the C
/// `lg1xx_resolve_const_operand` (`lg1xx_compiler.c:396`). An inline constant
/// inlines, except an inline 0 at src0, which routes through an SGPR because
/// 0x80 at a VOP3 src0 is skipped by the hardware (phaseR). A non-inline
/// constant materializes into an SGPR first.
fn resolve_const_operand(
    ctx: &mut EmitCtx,
    bits: u32,
    is_src0: bool,
) -> Result<Operand, LegacyError> {
    if is_inline_const(bits) && !(is_src0 && bits == 0) {
        return Ok(const_operand(bits));
    }
    let sidx = materialize_const_sgpr(ctx, bits)?;
    Ok(Operand::Reg(sgpr(sidx)?))
}

/// Emit `s_mov_b32 m0, 0` once, the C `emit_m0_setup` (`lg1xx_compiler.c:456`).
/// m0 is the interpolation parameter register, a special register the linear
/// allocator does not count.
fn emit_m0_setup(ctx: &mut EmitCtx) -> Result<(), LegacyError> {
    if ctx.m0_ready {
        return Ok(());
    }
    push_inst(
        ctx,
        enc_sop1(
            Sop1Op::MovB32,
            Operand::Imm(0),
            Reg::Special(SpecialReg::M0),
        ),
    )?;
    ctx.m0_ready = true;
    Ok(())
}

/// Emit `v_interp_mov_f32 vD, p10, attrN.chan` for a `load_interpolated_input`
/// or `load_input`, the C `emit_interp` (`lg1xx_compiler.c:471`). Allocates the
/// next free VGPR and records the def -> VGPR mapping.
fn emit_interp(ctx: &mut EmitCtx, intr: &nir_intrinsic_instr) -> Result<(), LegacyError> {
    // The C casts base and component to uint8_t before the bound check, a
    // wrapping byte cast, so mask the low byte then convert.
    // INFALLIBLE: the & 0xff mask keeps each value below 256, so both u8
    // conversions hold and the unwrap_or arms are dead.
    let attr = u8::try_from(nir::intrinsic_base(intr).unwrap_or(0) & 0xff).unwrap_or(0);
    let chan = u8::try_from(nir::intrinsic_component(intr).unwrap_or(0) & 0xff).unwrap_or(0);
    emit_m0_setup(ctx)?;
    // Keep attr and chan within the 8-bit (attr<<2|chan) field, the C bound.
    if attr > 63 || chan > 3 {
        return Err(LegacyError::UnsupportedIntrinsic);
    }
    let vidx = ctx.alloc_vgpr()?;
    push_inst(ctx, enc_interp_mov(attr, chan, vgpr(vidx)?, 0))?;
    // SAFETY: intr.def is the nir_def embedded in the intrinsic instruction the
    // caller owns for the shader's lifetime, so its address is a valid def key.
    ctx.record_val(std::ptr::from_ref(&intr.def), vidx)?;
    Ok(())
}

/// Resolve component `c` of `def` to a VGPR index, materializing as needed, the
/// C `resolve_vgpr` (`lg1xx_compiler.c:504`). A constant must already be
/// materialized by pass 1, so this is a lookup. An interp or input intrinsic
/// emits on a miss. A vecN ALU def recurses into its source. `None` is the C -1.
fn resolve_vgpr(ctx: &mut EmitCtx, def: &nir_def, comp: u32) -> Option<u32> {
    if let Some(bits) = def_const_bits(def, comp) {
        return ctx.const_vgpr(bits);
    }
    let instr = nir::def_instr(def);
    if instr.type_ == nir_instr_type_nir_instr_type_intrinsic {
        let lintr = nir::as_intrinsic(instr)?;
        if lintr.intrinsic == nir_intrinsic_op_nir_intrinsic_load_interpolated_input
            || lintr.intrinsic == nir_intrinsic_op_nir_intrinsic_load_input
        {
            // SAFETY: the def belongs to this intrinsic, so its address is the key.
            let key = std::ptr::from_ref(def);
            if let Some(v) = ctx.val_vgpr(key) {
                return Some(v);
            }
            emit_interp(ctx, lintr).ok()?;
            return ctx.val_vgpr(key);
        }
        return None;
    }
    if instr.type_ == nir_instr_type_nir_instr_type_alu {
        let alu = nir::as_alu(instr)?;
        if alu.op >= nir_op_nir_op_vec2 && alu.op <= nir_op_nir_op_vec4 {
            // SAFETY: alu.src is the flexible array, and comp bounds into it for a
            // vecN op whose def has at least comp + 1 components.
            let srcs = unsafe { alu.src.as_slice(usize::from(def.num_components)) };
            let src = srcs.get(usize::try_from(comp).ok()?)?;
            // SAFETY: src.src.ssa is NULL (None) or the vecN source def.
            let src_def = unsafe { src.src.ssa.as_ref() }?;
            return resolve_vgpr(ctx, src_def, u32::from(src.swizzle[0]));
        }
        // SAFETY: the def belongs to this alu instruction.
        return ctx.val_vgpr(std::ptr::from_ref(def));
    }
    None
}

/// Emit the EXP for a `store_output` intrinsic, the C `emit_store_output`
/// (`lg1xx_compiler.c:587`). The B3 walker reads the target from
/// `nir_intrinsic_base`, not the `io_semantics` location the ACO isel reads, and
/// maps an FS `DATAi` to `MRTi` and a VS `POS` to 12. The done/vm rule follows
/// `LG1XX_EXP_DONE_LAST_MRT` when on.
fn emit_store_output(ctx: &mut EmitCtx, intr: &nir_intrinsic_instr) -> Result<(), LegacyError> {
    let wrmask = nir::intrinsic_write_mask(intr).unwrap_or(0);
    let comp = nir::intrinsic_component(intr).unwrap_or(0);
    let loc = nir::intrinsic_base(intr).unwrap_or(0);

    let tgt: u8 = if ctx.is_fs {
        // The C casts (uint8_t)(loc - FRAG_RESULT_DATA0), a wrapping byte cast.
        // Masking the low byte then converting yields the same byte for any loc.
        // INFALLIBLE: the & 0xff mask keeps the value below 256, so the u8
        // conversion holds and the unwrap_or arm is dead.
        u8::try_from(loc.wrapping_sub(FRAG_RESULT_DATA0) & 0xff).unwrap_or(0)
    } else {
        EXP_TGT_POS0
    };

    // Resolve each written channel into its VGPR index slot, the C loop. A
    // masked channel keeps v0, the C writes "v0" into the unused slot.
    let mut s: [u32; 4] = [0; 4];
    for ch in 0..4_u32 {
        if wrmask & (1_u32 << ch) == 0 {
            continue;
        }
        // The C trusts src[0].ssa non-null. A null value source is a reject.
        let value_def = nir::intrinsic_src0_def(intr).ok_or(LegacyError::UnsupportedIntrinsic)?;
        let v = resolve_vgpr(ctx, value_def, ch.wrapping_sub(comp))
            .ok_or(LegacyError::UnsupportedIntrinsic)?;
        // INFALLIBLE: ch < 4, so the conversion never fails. The fallible form
        // is required because `as` is denied and `usize::from(u32)` is not implemented.
        s[usize::try_from(ch).map_err(|_| LegacyError::UnsupportedIntrinsic)?] = v;
    }

    // EXP EOP done/vm by target, the C rule and the last-MRT knob.
    let (done, vm) = if ctx.is_fs && ctx.fs_last_mrt >= 0 {
        let is_last = i64::from(tgt) == i64::from(ctx.fs_last_mrt);
        (u8::from(is_last), u8::from(is_last))
    } else {
        (
            u8::from(tgt == EXP_TGT_MRT0 || tgt == EXP_TGT_POS0),
            u8::from(tgt == EXP_TGT_MRT0),
        )
    };

    push_inst(
        ctx,
        enc_exp(
            tgt,
            // INFALLIBLE: wrmask & 0xf is below 16, so the u8 conversion holds.
            u8::try_from(wrmask & 0xf).unwrap_or(0),
            done,
            vm,
            vgpr(s[0])?,
            vgpr(s[1])?,
            vgpr(s[2])?,
            vgpr(s[3])?,
        ),
    )
}

/// Emit a non-vec ALU (mov, fadd, fmul) and cache its def -> VGPR, the C
/// `emit_alu` (`lg1xx_compiler.c:633`). Sources resolve through the constant and
/// VGPR resolvers. A non-inline constant materializes into an SGPR first.
fn emit_alu(ctx: &mut EmitCtx, alu: &nir_alu_instr) -> Result<(), LegacyError> {
    let mut s: [Operand; 3] = [Operand::None, Operand::None, Operand::None];
    // The C sizes the source walk from nir_op_infos[alu->op].num_inputs, which
    // the cargo path cannot link, so this reads the divergence analysis's
    // ALU_NUM_INPUTS stand-in. mov carries one, fadd and fmul two.
    let num_inputs = divergence::alu_num_inputs(alu.op).ok_or(LegacyError::UnsupportedAluOp)?;
    for i in 0..num_inputs {
        // SAFETY: alu.src is the flexible array at the end of the alu
        // instruction, and as_slice(num_inputs) reads num_inputs nir_alu_src
        // elements, the count the binding documents the array holds.
        let asrc = unsafe { alu.src.as_slice(num_inputs) }.get(i);
        let Some(asrc) = asrc else {
            return Err(LegacyError::UnsupportedAluOp);
        };
        // SAFETY: asrc.src.ssa is NULL (None) or the source def the shader owns.
        let src_def = unsafe { asrc.src.ssa.as_ref() };
        let Some(src_def) = src_def else {
            return Err(LegacyError::UnsupportedAluOp);
        };
        let swizzle = u32::from(asrc.swizzle[0]);
        let op = if let Some(bits) = def_const_bits(src_def, swizzle) {
            resolve_const_operand(ctx, bits, i == 0)?
        } else {
            let v = resolve_vgpr(ctx, src_def, swizzle).ok_or(LegacyError::UnsupportedAluOp)?;
            Operand::Reg(vgpr(v)?)
        };
        match i {
            0 => s[0] = op,
            1 => s[1] = op,
            _ => s[2] = op,
        }
    }

    let vidx = ctx.alloc_vgpr()?;
    let vdst = vgpr(vidx)?;
    let inst = match alu.op {
        o if o == nir_op_nir_op_mov => enc_vop1(Vop1Op::MovB32, s[0], vdst),
        o if o == nir_op_nir_op_fadd => enc_vop3(Vop3Op::AddF32, s[0], s[1], s[2], vdst),
        o if o == nir_op_nir_op_fmul => enc_vop3(Vop3Op::MulF32, s[0], s[1], s[2], vdst),
        // The C default arm rejects an unsupported ALU op after resolving the
        // sources, which may already have materialized an SGPR into the buffer.
        // The compile fails either way, so the buffer contents do not differ.
        _ => return Err(LegacyError::UnsupportedAluOp),
    };
    push_inst(ctx, inst)?;
    // SAFETY: alu.def is the nir_def embedded in the alu instruction.
    ctx.record_val(std::ptr::from_ref(&alu.def), vidx)?;
    Ok(())
}

/// Pass 1: count distinct-constant usage across the `store_output` channels, the
/// C `count_constants` (`lg1xx_compiler.c:697`). Each distinct constant raw
/// bits gets one entry with its use count.
fn count_constants(ctx: &mut EmitCtx, block: &nir_block) {
    for instr in nir::iter_instrs(block) {
        let Some(intr) = nir::as_intrinsic(instr) else {
            continue;
        };
        if intr.intrinsic != nir_intrinsic_op_nir_intrinsic_store_output {
            continue;
        }
        let wrmask = nir::intrinsic_write_mask(intr).unwrap_or(0);
        let comp = nir::intrinsic_component(intr).unwrap_or(0);
        // SAFETY: the C trusts src[0].ssa. A null value source contributes no
        // constant, so this skips it.
        let Some(def) = nir::intrinsic_src0_def(intr) else {
            continue;
        };
        for ch in 0..4_u32 {
            if wrmask & (1_u32 << ch) == 0 {
                continue;
            }
            let Some(bits) = def_const_bits(def, ch.wrapping_sub(comp)) else {
                continue;
            };
            match ctx.consts.iter_mut().position(|e| e.bits == bits) {
                Some(i) => ctx.consts[i].uses += 1,
                None if ctx.consts.len() < ceiling_usize(MAX_VGPRS) => {
                    ctx.consts.push(ConstEntry {
                        bits,
                        vgpr: -1,
                        uses: 1,
                    });
                }
                None => {}
            }
        }
    }
}

/// Sort the distinct constants by (uses asc, bits asc) and materialize the
/// `v_mov`s, the C `materialize_constants` (`lg1xx_compiler.c:736`). An inline
/// constant inlines into the `v_mov`. A non-inline one materializes into an SGPR
/// first, the VOP1 no-32-bit-literal-slot rule. The keys are distinct because the
/// bits deduplicate, so the stable sort matches the C insertion sort.
fn materialize_constants(ctx: &mut EmitCtx) -> Result<(), LegacyError> {
    ctx.consts.sort_by_key(|e| (e.uses, e.bits));

    for i in 0..ctx.consts.len() {
        let bits = ctx.consts[i].bits;
        let op = if is_inline_const(bits) {
            const_operand(bits)
        } else {
            let sidx = materialize_const_sgpr(ctx, bits)?;
            Operand::Reg(sgpr(sidx)?)
        };
        let vidx = ctx.alloc_vgpr()?;
        ctx.consts[i].vgpr = i32::try_from(vidx).map_err(|_| LegacyError::RegisterExhausted)?;
        push_inst(ctx, enc_vop1(Vop1Op::MovB32, op, vgpr(vidx)?))?;
    }
    Ok(())
}

/// A `Reg::Vgpr` from a register number. The encoder's `reg_field` rejects a
/// number at or above 103 with `BadRegister`, and the walker stays below that
/// bound, so the `u8` conversion never fails here.
fn vgpr(n: u32) -> Result<Reg, LegacyError> {
    Ok(Reg::Vgpr(
        u8::try_from(n).map_err(|_| LegacyError::RegisterExhausted)?,
    ))
}

/// A `Reg::Sgpr` from a register number, the same encoder bound as `vgpr`.
fn sgpr(n: u32) -> Result<Reg, LegacyError> {
    Ok(Reg::Sgpr(
        u8::try_from(n).map_err(|_| LegacyError::RegisterExhausted)?,
    ))
}

/// Whether the `LG1XX_EXP_DONE_LAST_MRT` knob is on, the C
/// `lg1xx_exp_done_last_mrt_on` (`lg1xx_compiler.c:553`): set and not "0". The
/// ACO isel carries its own copy of this read (`lg1xx_aco_isel.cpp:2213`), the C
/// reference keeps the two separately, so this stays a separate read. The env
/// name and the value parse are the one owners
/// `crate::isel::EXP_DONE_LAST_MRT_ENV` and
/// `crate::isel::exp_done_last_mrt_from_value`.
fn exp_done_last_mrt_on() -> bool {
    let raw = std::env::var_os(crate::isel::EXP_DONE_LAST_MRT_ENV);
    crate::isel::exp_done_last_mrt_from_value(raw.as_deref().map(std::ffi::OsStr::as_encoded_bytes))
}

/// The highest enabled FS color-output ordinal, the C `lg1xx_fs_last_color_output`
/// (`lg1xx_compiler.c:560`). Walks every block, skips a `store_output` with a
/// zero write mask, and takes the largest `base - FRAG_RESULT_DATA0` in 0..=7.
/// -1 when there is none.
fn fs_last_color_output(func_impl: &nir_function_impl) -> i32 {
    let mut last: i64 = -1;
    for block in nir::iter_blocks(func_impl) {
        for instr in nir::iter_instrs(block) {
            let Some(intr) = nir::as_intrinsic(instr) else {
                continue;
            };
            if intr.intrinsic != nir_intrinsic_op_nir_intrinsic_store_output {
                continue;
            }
            if nir::intrinsic_write_mask(intr).unwrap_or(0) == 0 {
                continue;
            }
            let tgt =
                i64::from(nir::intrinsic_base(intr).unwrap_or(0)) - i64::from(FRAG_RESULT_DATA0);
            if !(0..=7).contains(&tgt) {
                continue;
            }
            if tgt > last {
                last = tgt;
            }
        }
    }
    // INFALLIBLE: last is -1 or 0..=7, so the i32 conversion always succeeds.
    i32::try_from(last).unwrap_or(-1)
}

/// Walk one instruction, the C pass-2 switch (`lg1xx_compiler.c:1438`).
#[expect(
    non_upper_case_globals,
    reason = "the NIR enum constants come from bindgen and keep the C lowercase names, and the match arms mirror the C pass-2 switch cases (lg1xx_compiler.c:1438 to :1469), so the pattern names stay lowercase to match both"
)]
fn walk_instr(ctx: &mut EmitCtx, instr: &nir_instr) -> Result<(), LegacyError> {
    match instr.type_ {
        nir_instr_type_nir_instr_type_load_const | nir_instr_type_nir_instr_type_undef => Ok(()),
        nir_instr_type_nir_instr_type_intrinsic => {
            let lintr = nir::as_intrinsic(instr).ok_or(LegacyError::UnsupportedInstruction)?;
            match lintr.intrinsic {
                nir_intrinsic_op_nir_intrinsic_store_output => emit_store_output(ctx, lintr),
                nir_intrinsic_op_nir_intrinsic_load_interpolated_input
                | nir_intrinsic_op_nir_intrinsic_load_input => emit_interp(ctx, lintr),
                _ => Err(LegacyError::UnsupportedIntrinsic),
            }
        }
        nir_instr_type_nir_instr_type_alu => {
            let alu = nir::as_alu(instr).ok_or(LegacyError::UnsupportedInstruction)?;
            if alu.op >= nir_op_nir_op_vec2 && alu.op <= nir_op_nir_op_vec4 {
                // vecN: resolved per-component by the operand resolver.
                return Ok(());
            }
            emit_alu(ctx, alu)
        }
        _ => Err(LegacyError::UnsupportedInstruction),
    }
}

/// Compile a NIR shader with the B3 legacy walker, the C `lg1xx_compile_nir`
/// non-ACO path (`lg1xx_compiler.c:1416` to the end). It walks the single start
/// block, materializes the constants, emits the interp, ALU and export
/// instructions and the `s_endpgm`, and fills the config from the linear
/// register peaks.
///
/// The shader is mutable because `entrypoint_mut` hands back the impl by mutable
/// reference, the C `lg1xx_compile_nir` takes a `struct nir_shader *` for the
/// same reason.
///
/// # Errors
///
/// A [`LegacyError`] naming the failure: no or multi-block entrypoint, an
/// unsupported intrinsic, ALU op or instruction type, an exhausted register
/// class, or an encoder rejection.
pub fn compile_nir(nir: &mut nir_shader) -> Result<LegacyOutput, LegacyError> {
    let is_fs = nir.info.stage() == mesa_shader_stage_MESA_SHADER_FRAGMENT;
    let func_impl: &nir_function_impl =
        nir::entrypoint_mut(nir).ok_or(LegacyError::NotSingleBlock)?;
    if !nir::body_is_singular(func_impl) {
        return Err(LegacyError::NotSingleBlock);
    }
    // INFALLIBLE: a singular body has exactly one block, so iter_blocks yields
    // one. The C nir_start_block reads the head sentinel's next the same way.
    let Some(block) = nir::iter_blocks(func_impl).next() else {
        return Err(LegacyError::NotSingleBlock);
    };

    let mut ctx = EmitCtx::new(is_fs);
    if is_fs && exp_done_last_mrt_on() {
        ctx.fs_last_mrt = fs_last_color_output(func_impl);
    }

    // Pass 1: assign and materialize constants.
    count_constants(&mut ctx, block);
    materialize_constants(&mut ctx)?;

    // Pass 2: walk the instructions.
    for instr in nir::iter_instrs(block) {
        walk_instr(&mut ctx, instr)?;
    }

    // endpgm.
    push_inst(&mut ctx, enc_sopp(SoppOp::Endpgm, 0))?;

    Ok(LegacyOutput {
        code: ctx.buf,
        config: config::config_fill(ctx.next_sgpr, ctx.next_vgpr, 0),
        num_sgprs: ctx.next_sgpr,
        num_vgprs: ctx.next_vgpr,
        scratch_size: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{
        block, entrypoint_shader, entrypoint_shader_fs, load_const_fixture, load_input_fixture,
        load_uniform_fixture, store_output_fixture, wire_forward,
    };

    /// The C `lg1xx_default_config` literal (`lg1xx_compiler.c:61`), the B2 stub's
    /// placeholder config, pinned so a `config_fill` drift fails here.
    fn c_default_config() -> [u32; 10] {
        [
            0x0000_b848,
            0x00ac_0000,
            0x0000_b84c,
            0x0000_0080,
            0x0000_b860,
            0x0000_0000,
            0x0000_0004,
            0x0000_0000,
            0x0000_0008,
            0x0000_0000,
        ]
    }

    /// Pin the register and emit bounds to the C values and to the crate's one
    /// owner of the per-class register bound, `isel::MAX_REGS` (`isel.rs:81`,
    /// pinned to 103 there), so a drifted copy fails here.
    #[test]
    fn register_and_emit_bounds_pin_the_c_values() {
        // lg1xx_compiler.c:225-226 LG1XX_MAX_VGPRS / LG1XX_MAX_SGPRS, :229
        // LG1XX_MAX_EMIT.
        assert_eq!(MAX_VGPRS, 103);
        assert_eq!(MAX_SGPRS, 103);
        assert_eq!(MAX_EMIT, 4096);
        // The per-class register bound is one value across the crate, the
        // encoder rejects a register number at or above it for either backend.
        assert_eq!(MAX_VGPRS, crate::isel::MAX_REGS);
        assert_eq!(MAX_SGPRS, crate::isel::MAX_REGS);
    }

    #[test]
    fn vs_passthrough_matches_the_c_golden_dwords() {
        let out = compile_stub(Stage::Vs).expect("the VS stub encodes");
        // lg1xx_compiler.c:158-162 emits v_mov_b32 v0,1.0 ; v_mov_b32 v1,0 ;
        // exp pos0 en=0xf done=1 vm=0 v1,v1,v1,v0 ; s_endpgm. The C comment's
        // golden (lg1xx_compiler.c:157) lists f00000cf, which omits the done bit
        // the stub code sets. The encoder (lg1xx_encoder.c done<<11) gives
        // f00008cf, the value this port reproduces.
        assert_eq!(
            out.code,
            vec![
                0xd801_f200,
                0xd801_8001,
                0xf000_08cf,
                0x0001_0101,
                0xe000_0001,
            ]
        );
        assert_eq!(out.num_sgprs, 0);
        assert_eq!(out.num_vgprs, 0);
        assert_eq!(out.scratch_size, 0);
        assert_eq!(out.config, c_default_config());
    }

    #[test]
    fn fs_constcolor_matches_the_c_golden_dwords() {
        let out = compile_stub(Stage::Fs).expect("the FS stub encodes");
        // lg1xx_compiler.c:172-176 emits v_mov_b32 v0,0 ; v_mov_b32 v1,1.0 ;
        // exp mrt0 en=0xf done=1 vm=1 v1,v0,v0,v1 ; s_endpgm. The C comment's
        // golden (lg1xx_compiler.c:171) lists f000000f, which omits the done and
        // vm bits the stub code sets. The encoder gives f000180f.
        assert_eq!(
            out.code,
            vec![
                0xd801_8000,
                0xd801_f201,
                0xf000_180f,
                0x0100_0001,
                0xe000_0001,
            ]
        );
        assert_eq!(out.num_sgprs, 0);
        assert_eq!(out.num_vgprs, 0);
        assert_eq!(out.scratch_size, 0);
        assert_eq!(out.config, c_default_config());
    }

    #[test]
    fn vs_store_const_materializes_and_exports() {
        let (shader, impl_) = entrypoint_shader();
        let cur = block();
        // A 1.0f constant (an inline float), four components so every channel of
        // a full write mask resolves to it.
        let lc = load_const_fixture(&[0x3F80_0000; 4]);
        let store = store_output_fixture(0xF, 0, std::ptr::from_mut(&mut lc.def));
        store.instr.block = std::ptr::from_mut(cur);
        wire_forward(
            &mut cur.instr_list,
            &mut [&mut lc.instr.node, &mut store.instr.node],
        );
        wire_forward(&mut impl_.body, &mut [&mut cur.cf_node.node]);
        let out = compile_nir(shader).expect("a VS const store walks");
        assert_eq!(out.num_sgprs, 0);
        assert_eq!(out.num_vgprs, 1);
        // v_mov_b32 v0,1.0 ; exp pos0 en=0xf done=1 vm=0 v0,v0,v0,v0 ; s_endpgm
        assert_eq!(
            out.code,
            vec![0xd801_f200, 0xf000_08cf, 0x0000_0000, 0xe000_0001]
        );
        assert_eq!(out.config, config::config_fill(0, 1, 0));
    }

    #[test]
    fn fs_store_const_maps_data0_to_mrt0() {
        let (shader, impl_) = entrypoint_shader_fs();
        let cur = block();
        let lc = load_const_fixture(&[0x3F80_0000; 4]);
        let store = store_output_fixture(0xF, 0, std::ptr::from_mut(&mut lc.def));
        // store_output BASE reads const_index[0]. Set it to FRAG_RESULT_DATA0 so
        // the FS target maps to MRT0.
        store.const_index[0] = i32::try_from(FRAG_RESULT_DATA0).expect("4 fits an i32");
        store.instr.block = std::ptr::from_mut(cur);
        wire_forward(
            &mut cur.instr_list,
            &mut [&mut lc.instr.node, &mut store.instr.node],
        );
        wire_forward(&mut impl_.body, &mut [&mut cur.cf_node.node]);
        let out = compile_nir(shader).expect("an FS const store walks");
        assert_eq!(out.num_sgprs, 0);
        assert_eq!(out.num_vgprs, 1);
        // v_mov_b32 v0,1.0 ; exp mrt0 en=0xf done=1 vm=1 v0,v0,v0,v0 ; s_endpgm
        assert_eq!(
            out.code,
            vec![0xd801_f200, 0xf000_180f, 0x0000_0000, 0xe000_0001]
        );
    }

    #[test]
    fn multi_block_body_rejects() {
        let (shader, impl_) = entrypoint_shader();
        let b0 = block();
        let b1 = block();
        wire_forward(
            &mut impl_.body,
            &mut [&mut b0.cf_node.node, &mut b1.cf_node.node],
        );
        assert!(matches!(
            compile_nir(shader),
            Err(LegacyError::NotSingleBlock)
        ));
    }

    #[test]
    fn unsupported_intrinsic_rejects() {
        let (shader, impl_) = entrypoint_shader();
        let cur = block();
        // A load_uniform, which the B3 walk does not handle.
        let uni = load_uniform_fixture(0, std::ptr::null_mut());
        uni.instr.block = std::ptr::from_mut(cur);
        wire_forward(&mut cur.instr_list, &mut [&mut uni.instr.node]);
        wire_forward(&mut impl_.body, &mut [&mut cur.cf_node.node]);
        assert!(matches!(
            compile_nir(shader),
            Err(LegacyError::UnsupportedIntrinsic)
        ));
    }

    #[test]
    fn negative_load_input_base_rejects_like_the_c() {
        let (shader, impl_) = entrypoint_shader();
        let cur = block();
        let load = load_input_fixture(0, 0);
        // A negative base. The C byte-casts the signed nir_intrinsic_base result,
        // (uint8_t)(-1) = 255 (lg1xx_compiler.c:474), which is above 63, so
        // emit_interp rejects. The accessor carries the u32 bit pattern, so the
        // port reproduces the byte cast. Dropping the sign to 0 would accept.
        load.const_index[0] = -1;
        load.instr.block = std::ptr::from_mut(cur);
        wire_forward(&mut cur.instr_list, &mut [&mut load.instr.node]);
        wire_forward(&mut impl_.body, &mut [&mut cur.cf_node.node]);
        assert!(matches!(
            compile_nir(shader),
            Err(LegacyError::UnsupportedIntrinsic)
        ));
    }
}
