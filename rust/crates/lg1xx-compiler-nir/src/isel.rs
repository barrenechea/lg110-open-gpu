//! NIR to semantic IR instruction selection.
//!
//! This module ports the C++ `lg1xx_aco_isel.cpp` `select_nir` walk, the NIR to
//! semantic IR lowering for the VS and FS stages (`RUST_PORT.md` 6.2). The walk
//! is large and lands incrementally from unit 13d. The slices so far lay the
//! walk skeleton: the [`Isel`] compilation context with its virtual temp
//! allocation, the reason-carrying [`Select`] error, the `select_nir` entry
//! and terminator, the control-flow walk and the per-instruction dispatch.
//! This slice lands the constant collection that fills the pool. The
//! materialization machinery landed in an earlier slice. The allocation hands
//! out consecutive virtual temp ids, the invariant the register allocator's
//! wide-def aliasing assumes.
//!
//! The instruction bodies, the wiring of the collection into the walk, the VS
//! vertex fetch, the FS interpolation, the textures, the exports, the ALU ops
//! and the control flow are later slices. Until they land, every instruction
//! the dispatch does not skip is rejected with a [`Select`] reason, so a
//! single-block shader whose instructions are all skips still selects into a
//! program ending in `s_endpgm`, and the pipeline and the C bridge remain
//! provable end to end.
//! The NIR traversal and cast helpers live in the crate-private `nir` module.

use lg1xx_compiler_core::ir::{Instruction, Opcode, Operand, Program, RegClass, Term};
use lg1xx_nir_bindings::generated::{
    mesa_shader_stage_MESA_SHADER_FRAGMENT, nir_alu_instr, nir_block, nir_cf_node, nir_def,
    nir_function_impl, nir_instr_type, nir_instr_type_nir_instr_type_alu,
    nir_instr_type_nir_instr_type_deref, nir_instr_type_nir_instr_type_intrinsic,
    nir_instr_type_nir_instr_type_jump, nir_instr_type_nir_instr_type_load_const,
    nir_instr_type_nir_instr_type_phi, nir_instr_type_nir_instr_type_tex,
    nir_instr_type_nir_instr_type_undef, nir_intrinsic_instr, nir_intrinsic_op,
    nir_intrinsic_op_nir_intrinsic_barrier,
    nir_intrinsic_op_nir_intrinsic_load_barycentric_centroid,
    nir_intrinsic_op_nir_intrinsic_load_barycentric_coord_centroid,
    nir_intrinsic_op_nir_intrinsic_load_barycentric_coord_pixel,
    nir_intrinsic_op_nir_intrinsic_load_barycentric_coord_sample,
    nir_intrinsic_op_nir_intrinsic_load_barycentric_model,
    nir_intrinsic_op_nir_intrinsic_load_barycentric_pixel,
    nir_intrinsic_op_nir_intrinsic_load_barycentric_sample,
    nir_intrinsic_op_nir_intrinsic_load_vertex_id, nir_intrinsic_op_nir_intrinsic_store_output,
    nir_op, nir_op_nir_op_vec2, nir_op_nir_op_vec4, nir_shader, nir_texop,
};

use crate::nir;

/// The physical register bound. The encoder rejects register numbers of 103 or
/// more, so the 103 registers 0 through 102 are encodable per class. This
/// bounds the fixed hardware-ABI landing spots and the register allocator's
/// simultaneous-live-set gate, not the SSA virtual temp ids. Ported from
/// `lg1xx_aco_isel.cpp` `kMaxRegs` (`:68`).
pub const MAX_REGS: u32 = 103;

/// The virtual temp id cap for the isel's own allocator. The liveness register
/// allocator maps each virtual id to a physical register, so only the
/// simultaneous live set has to fit in [`MAX_REGS`]. Capping the virtual ids at
/// [`MAX_REGS`] rejected shaders whose live set fits easily with a bogus "spill
/// unsupported". Ported from `lg1xx_aco_isel.cpp` `kMaxVirtualRegs` (`:79`).
pub const MAX_VIRTUAL_REGS: u32 = 4096;

/// The base of the even-aligned mask-pair pool. A `v_cmp` result or a
/// `v_cndmask` mask is a 64-bit SGPR pair, so its base must be even, and the
/// linear-scan allocator searches only for the first free run and does not
/// align pair bases. The isel materializes every mask pair from this pool at a
/// fixed even base. The hardware-ABI fixed registers are the sampler and image
/// SRDs `s0` through `s15`, the exec save `s4:5` and `s16`, the descriptor
/// pointer `s6:7`, the interp param `s9`, the VS uniform `s8:9` and the vertex
/// offset `s10`. The mask-pair registers begin at `s18`, an even base, so that
/// is the pool base. Ported from `lg1xx_aco_isel.cpp` `kMaskPairPoolBase`
/// (`:92`).
pub const MASK_PAIR_POOL_BASE: u32 = 18;

/// Why instruction selection rejected a shader. The C++ `select_nir` returns a
/// bare false. The reasons are a Rust addition so a failure names the
/// unsupported NIR feature (`RUST_PORT.md` 6.2 isel watch item). Each variant
/// cites the C++ rejection point it stands in for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Select {
    /// The shader has no entrypoint function, the C++
    /// `nir_shader_get_entrypoint` null return (`lg1xx_aco_isel.cpp:3726`).
    NoEntrypoint,
    /// The entrypoint body is empty, so there is no first block. The C++
    /// `nir_start_block` null check (`:3730`) fires only on a zeroed body,
    /// because `nir_start_block` returns the head sentinel's `next`, and a
    /// well-formed empty body points it at the tail sentinel. The C++ then
    /// walks the empty body and emits a bare `s_endpgm` (`:4078`, `:4083`).
    /// This port rejects both empty shapes explicitly instead.
    EmptyBody,
    /// The entrypoint body has more than one node. The C++ runs
    /// `nir_divergence_analysis` (`:3738`) and a control-flow walk (`:4078`).
    /// This skeleton rejects a multi-block body until the divergence-analysis
    /// extern, which needs the linked NIR library the cargo tests lack, and the
    /// if/loop walk land.
    MultiBlock,
    /// The control-flow walk met an `if` or `loop` node. The C++ `select_if`
    /// (`:3532`) and `select_loop` (`:3364`) land with the control-flow slice.
    ControlFlow,
    /// An instruction type the walk does not handle, a call for example. The
    /// C++ `select_block` default case (`:3355`).
    UnsupportedInstrType(nir_instr_type),
    /// An intrinsic the walk does not handle. The C++ `select_block` intrinsic
    /// switch default (`:3332`).
    UnsupportedIntrinsic(nir_intrinsic_op),
    /// An ALU op the walk does not handle. The C++ `emit_alu` (`:2356`) lands
    /// with the ALU slice.
    UnsupportedAluOp(nir_op),
    /// A texture instruction. The C++ `emit_tex` (`:1748`) lands with the
    /// texture slice.
    UnsupportedTexOp(nir_texop),
}

/// One entry of the constant pool: a raw constant bit pattern the walk has to
/// materialize into a register, the virtual VGPR it lands in once materialized,
/// and how many times the walk needs it. Ported from `lg1xx_aco_isel.cpp`
/// `ConstEntry` (`:186`). `bits` is the raw 32-bit pattern, read back as an
/// integer or a float by [`is_inline_const`] and [`const_operand`]. `vgpr` is
/// the virtual VGPR temp id, `0` before materialization. `uses` is the use
/// count `count_constants` accumulates, the sort key of
/// `materialize_constants`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConstEntry {
    /// The raw 32-bit constant pattern.
    pub bits: u32,
    /// The virtual VGPR temp id the constant is materialized into.
    pub vgpr: u32,
    /// How many times the walk needs this constant.
    pub uses: u32,
}

/// The isel compilation context: the virtual temp allocation state and the
/// per-shader state the walk carries. The instruction bodies that consume the
/// texture and interpolation state land with their slices. The field names
/// mirror the C++ `Isel` members (`lg1xx_aco_isel.cpp:216`, `:217`, `:222` for
/// the next_ counters, `:241` and `:244` for the vs_ flags), so the shared
/// next_ prefix marks each counter as the next id or base to hand out in its
/// register file, and the shared vs_ prefix marks each flag as vertex-shader
/// texture-fetch state.
#[derive(Debug)]
pub struct Isel {
    /// The next virtual VGPR temp id to hand out.
    next_vgpr: u32,
    /// The next virtual SGPR temp id to hand out.
    next_sgpr: u32,
    /// The next even SGPR pair base in the mask-pair pool.
    next_mask_pair: u32,
    /// The program being built. The C++ `Isel` holds a `Program *` and hands
    /// blocks out by reference. This port owns the program and mutates the
    /// current block by index, the pattern `Program::add_block` documents.
    prog: Program,
    /// The index of the block instructions are appended to.
    cur_block: usize,
    /// The shader is a fragment shader, the C++ `c.is_fs` (`:3744`).
    is_fs: bool,
    /// The vertex shader has a texture instruction, the C++ `c.vs_has_tex`
    /// (`:241`), set by the VTF pre-scan.
    vs_has_tex: bool,
    /// The VS-VTF closed loop is on for this compile, the C++ `c.vs_vtf_on`
    /// (`:244`). It raises the mask-pair pool base so the pool cannot clobber
    /// the VTF sampler and image SRDs.
    vs_vtf_on: bool,
    /// The constant pool, the C++ `c.consts` (`:272`). `count_constants` fills
    /// it from the `store_output` channels and `materialize_constants` turns it
    /// into `v_mov`/`v_mul` moves. The collection is implemented, but nothing
    /// wires it into the walk yet. That wiring lands with the export slice.
    consts: Vec<ConstEntry>,
    /// The non-inline constant SGPR materializations, the C++ `c.sgpr_consts`
    /// (`:273`), each a `(bits, sgpr temp)` pair. `materialize_const_sgpr`
    /// dedups against it so a non-inline constant is materialized to an SGPR
    /// once and reused.
    sgpr_consts: Vec<(u32, u32)>,
}

impl Default for Isel {
    fn default() -> Self {
        Self {
            next_vgpr: 0,
            next_sgpr: 0,
            next_mask_pair: MASK_PAIR_POOL_BASE,
            prog: Program::default(),
            cur_block: 0,
            is_fs: false,
            vs_has_tex: false,
            vs_vtf_on: false,
            consts: Vec::new(),
            sgpr_consts: Vec::new(),
        }
    }
}

/// The bit patterns of the eight inline floats `is_inline_const` accepts,
/// `±0.5`, `±1.0`, `±2.0`, `±4.0`. The C++ reinterprets the bits as a float and
/// compares against these values, but the workspace lints deny strict float
/// comparison, and each value has a unique bit pattern, so comparing the
/// patterns directly is equivalent.
const INLINE_FLOAT_BITS: [u32; 8] = [
    0x3F00_0000, // 0.5
    0xBF00_0000, // -0.5
    0x3F80_0000, // 1.0
    0xBF80_0000, // -1.0
    0x4000_0000, // 2.0
    0xC000_0000, // -2.0
    0x4080_0000, // 4.0
    0xC080_0000, // -4.0
];

/// Reinterpret raw constant bits as a signed 32-bit integer, the C++
/// `static_cast<int32_t>(bits)`. The workspace lints deny `as` conversions, so
/// this routes through the native-endian byte representation, the same
/// bit-preserving two's-complement reinterpretation.
#[must_use]
fn const_bits_to_i32(bits: u32) -> i32 {
    i32::from_ne_bytes(bits.to_ne_bytes())
}

/// The signed value of `bits` when it lies in the inline integer immediate
/// range `[-16, 64]`, else `None`. `lg1xx_aco_isel.cpp` writes the range
/// `s >= -16 && s <= 64` in both `is_inline_const` (`:370`) and
/// `const_operand` (`:384`), so this port gives the range one owner.
#[must_use]
fn inline_int_value(bits: u32) -> Option<i32> {
    let signed = const_bits_to_i32(bits);
    (-16..=64).contains(&signed).then_some(signed)
}

/// Whether a raw constant bit pattern encodes inline as an operand immediate
/// instead of needing a materialized register. Integers in `[-16, 64]` and the
/// eight inline floats (`±0.5`, `±1.0`, `±2.0`, `±4.0`) encode inline. Every
/// other pattern is materialized into an SGPR with `s_mov_b32`, the SOP1 family
/// that carries a 32-bit literal, so no VOP instruction ever carries a raw
/// `0xFF` field. The encoder forbids that literal on VOP3 and VOPC
/// (`EncError::LiteralNotAllowed`) but allows it on VOP1 and VOP2, and the
/// closed compiler emits at most one trailing literal word per instruction
/// (GOV-0053 (6), `lg1xx_encoder.c:127-163`), and materializing keeps that
/// invariant safe. Ported from `lg1xx_aco_isel.cpp` `is_inline_const` (`:367`).
#[must_use]
pub fn is_inline_const(bits: u32) -> bool {
    inline_int_value(bits).is_some() || INLINE_FLOAT_BITS.contains(&bits)
}

/// Turn a raw constant bit pattern into the semantic operand the encoder
/// consumes. An inline constant becomes an integer immediate when the signed
/// value of its bits lies in the `[-16, 64]` range and a float immediate
/// otherwise. A non-inline pattern still becomes an integer immediate here.
/// The only caller that passes one is `materialize_const_sgpr`, reached from
/// the non-inline branch of `emit_const_body`, which both
/// `materialize_const_vgpr` and `materialize_constants` call, and its
/// `s_mov_b32` is the SOP1 family that carries a 32-bit literal. The VOP
/// paths materialize first. Ported from `lg1xx_aco_isel.cpp` `const_operand`
/// (`:380`).
#[must_use]
pub fn const_operand(bits: u32) -> Operand {
    if let Some(signed) = inline_int_value(bits) {
        return Operand::ImmI32(signed);
    }
    if INLINE_FLOAT_BITS.contains(&bits) {
        return Operand::ImmF32(f32::from_bits(bits));
    }
    Operand::ImmI32(const_bits_to_i32(bits))
}

/// Fold a def to the raw 32-bit constant bits of component `c`, the recursive
/// `load_const` / vecN constant fold (`lg1xx_aco_isel.cpp:343`). A `load_const`
/// def reads `value[c].u32_`. A `vec2`..`vec4` ALU def recurses into its source
/// `src[c].src.ssa` with the component `src[c].swizzle[0]`. Any other def is
/// `None`. The flexible `value` and `src` arrays bound themselves by the def's
/// `num_components`, so a component outside that count is `None`, where the C
/// reads garbage out of bounds. The recursion follows the SSA def chain, which
/// is acyclic, so it terminates.
fn def_const_bits(def: &nir_def, c: u32) -> Option<u32> {
    let instr = nir::def_instr(def);
    if instr.type_ == nir_instr_type_nir_instr_type_load_const {
        let lc = nir::as_load_const(instr)?;
        // SAFETY: lc.value is the flexible array at the end of the load_const,
        // and as_slice(len) reads len nir_const_value elements from it. len is
        // the def's num_components, the count the load_const value array holds,
        // so the slice stays within the load_const allocation.
        let values = unsafe { lc.value.as_slice(usize::from(def.num_components)) };
        let value = values.get(usize::try_from(c).ok()?)?;
        // SAFETY: value points at a nir_const_value the load_const wrote, and
        // u32_ is the member the C reads back as value[c].u32.
        Some(unsafe { value.u32_ })
    } else if instr.type_ == nir_instr_type_nir_instr_type_alu {
        let alu = nir::as_alu(instr)?;
        if alu.op < nir_op_nir_op_vec2 || alu.op > nir_op_nir_op_vec4 {
            return None;
        }
        // SAFETY: alu.src is the flexible array at the end of the alu
        // instruction, and as_slice(len) reads len nir_alu_src elements from it.
        // len is the def's num_components, which for a vecN op equals the source
        // count, so the slice stays within the alu instruction allocation.
        let srcs = unsafe { alu.src.as_slice(usize::from(def.num_components)) };
        let src = srcs.get(usize::try_from(c).ok()?)?;
        // SAFETY: src.src.ssa is either NULL, which as_ref yields None for, or a
        // pointer to the vecN source def the shader owns.
        let src_def = unsafe { src.src.ssa.as_ref() }?;
        def_const_bits(src_def, u32::from(src.swizzle[0]))
    } else {
        None
    }
}

impl Isel {
    /// Hand out the next virtual VGPR temp id, or `None` when the virtual id
    /// space is exhausted, a case where the C++ prints "spill unsupported" to
    /// stderr and returns false. Ported from `lg1xx_aco_isel.cpp` `alloc_vgpr`
    /// (`:305`).
    #[must_use]
    pub fn alloc_vgpr(&mut self) -> Option<u32> {
        if self.next_vgpr >= MAX_VIRTUAL_REGS {
            return None;
        }
        let id = self.next_vgpr;
        self.next_vgpr += 1;
        Some(id)
    }

    /// Hand out the next virtual SGPR temp id, or `None` when the virtual id
    /// space is exhausted, a case where the C++ prints "spill unsupported" to
    /// stderr and returns false. Ported from `lg1xx_aco_isel.cpp` `alloc_sgpr`
    /// (`:315`).
    #[must_use]
    pub fn alloc_sgpr(&mut self) -> Option<u32> {
        if self.next_sgpr >= MAX_VIRTUAL_REGS {
            return None;
        }
        let id = self.next_sgpr;
        self.next_sgpr += 1;
        Some(id)
    }

    /// Hand out the next fixed even SGPR pair for a lane mask, or `None` when
    /// the pool would exceed the encodable register bound. The register
    /// allocator pre-colours both lanes of a `v_cmp` result, so no SSA temp can
    /// alias them and the pair base stays even by construction, independent of
    /// the allocator's unaligned free-run search. Ported from
    /// `lg1xx_aco_isel.cpp` `alloc_mask_pair` (`:330`).
    #[must_use]
    pub fn alloc_mask_pair(&mut self) -> Option<Operand> {
        if self.next_mask_pair + 1 >= MAX_REGS {
            return None;
        }
        let pair = Operand::Fixed {
            phys: self.next_mask_pair,
            class: RegClass::Sgpr,
        };
        self.next_mask_pair += 2;
        Some(pair)
    }

    /// Append an instruction with default operands to the current block and
    /// return a reference to it so the caller sets `dst`, `src` and `aux`, the
    /// C++ `Isel::append` (`:339`) returning `Instruction &`.
    fn append(&mut self, opcode: Opcode) -> &mut Instruction {
        // INFALLIBLE: callers set cur_block from Program::add_block before
        // appending, and add_block keeps blocks non-empty, so the index is in
        // range. A Default Isel has an empty program and must run add_block
        // before its first append.
        let instructions = &mut self.prog.blocks[self.cur_block].instructions;
        instructions.push(Instruction {
            opcode,
            ..Instruction::new()
        });
        // INFALLIBLE: the push above grew the vector by one, so the last index
        // is always in range.
        let last = instructions.len() - 1;
        &mut instructions[last]
    }

    /// Look up the VGPR a constant bit pattern is materialized into, or `None`
    /// when the pool does not hold it. Consult an entry only after
    /// `materialize_constants` has assigned every `vgpr`, because an
    /// unmaterialized entry carries the `0` sentinel and would read as a hit on
    /// v0. Ported from `lg1xx_aco_isel.cpp` `ctx_const_vgpr` (`:396`), which
    /// returns `-1` for a miss.
    #[must_use]
    pub fn ctx_const_vgpr(&self, bits: u32) -> Option<u32> {
        self.consts
            .iter()
            .find(|entry| entry.bits == bits)
            .map(|entry| entry.vgpr)
    }

    /// Materialize a constant into an SGPR with `s_mov_b32`, the SOP1 family
    /// that carries a 32-bit literal, and cache the `(bits, sgpr temp)` pair so
    /// the same pattern materializes once. Returns the SGPR temp id, or `None`
    /// when the virtual SGPR space is exhausted. Ported from
    /// `lg1xx_aco_isel.cpp` `materialize_const_sgpr` (`:407`).
    #[must_use]
    pub fn materialize_const_sgpr(&mut self, bits: u32) -> Option<u32> {
        let cached = self
            .sgpr_consts
            .iter()
            .find(|&&(cached_bits, _)| cached_bits == bits)
            .map(|&(_, sgpr)| sgpr);
        if let Some(sgpr) = cached {
            return Some(sgpr);
        }
        let sgpr = self.alloc_sgpr()?;
        let ins = self.append(Opcode::SMovB32);
        ins.dst = Operand::Temp {
            id: sgpr,
            class: RegClass::Sgpr,
        };
        // The SOP1 literal path: const_operand's non-inline ImmI32 is the
        // 32-bit literal s_mov_b32 encodes.
        ins.src[0] = const_operand(bits);
        self.sgpr_consts.push((bits, sgpr));
        Some(sgpr)
    }

    /// Emit the instruction, or the `s_mov_b32` plus `v_mov_b32` pair, that
    /// materializes `bits` into the already-allocated VGPR `vgpr`. This owns
    /// the emission for `materialize_const_vgpr` and `materialize_constants`,
    /// so the phaseR zero workaround has one owner. A zero constant becomes
    /// `v_mul_f32 v, v0, 0`, because an inline 0 in `v_mov_b32`'s src0 is
    /// skipped by the hardware (phaseR) while src1 is legal. An inline constant
    /// becomes `v_mov_b32 v, imm`. A non-inline constant first materializes to
    /// an SGPR with `s_mov_b32` and then moves it with `v_mov_b32 v, s`.
    /// Returns `None` when the SGPR space runs out.
    fn emit_const_body(&mut self, vgpr: u32, bits: u32) -> Option<()> {
        if bits == 0 {
            // v0 is a finite VGPR (the vertex id in a VS, barycentric I in an
            // FS), so multiplying it by 0 yields the zero constant.
            let mul = self.append(Opcode::VMulF32);
            mul.dst = Operand::Temp {
                id: vgpr,
                class: RegClass::Vgpr,
            };
            mul.src[0] = Operand::Fixed {
                phys: 0,
                class: RegClass::Vgpr,
            };
            mul.src[1] = Operand::ImmI32(0);
            return Some(());
        }
        let src = if is_inline_const(bits) {
            const_operand(bits)
        } else {
            let sgpr = self.materialize_const_sgpr(bits)?;
            Operand::Temp {
                id: sgpr,
                class: RegClass::Sgpr,
            }
        };
        let mov = self.append(Opcode::VMovB32);
        mov.dst = Operand::Temp {
            id: vgpr,
            class: RegClass::Vgpr,
        };
        mov.src[0] = src;
        Some(())
    }

    /// Materialize a constant into a VGPR on demand, appending to the pool
    /// without reordering existing entries, so a shader whose constants are all
    /// already materialized is byte-identical. The emission lives in
    /// `emit_const_body`. Returns the VGPR temp id, or `None` when a virtual
    /// register runs out. Ported from `lg1xx_aco_isel.cpp`
    /// `materialize_const_vgpr` (`:432`).
    #[must_use]
    pub fn materialize_const_vgpr(&mut self, bits: u32) -> Option<u32> {
        if let Some(vgpr) = self.ctx_const_vgpr(bits) {
            return Some(vgpr);
        }
        let vgpr = self.alloc_vgpr()?;
        self.emit_const_body(vgpr, bits)?;
        self.consts.push(ConstEntry {
            bits,
            vgpr,
            uses: 1,
        });
        Some(vgpr)
    }

    /// Pass 1b: sort the constant pool by `(uses ascending, bits ascending)` so
    /// the emission order is deterministic, then materialize each entry with
    /// `emit_const_body`. Returns false when a virtual register runs out.
    /// Ported from `lg1xx_aco_isel.cpp` `materialize_constants` (`:2924`). The
    /// producer that fills the pool, [`Isel::count_constants`], is implemented
    /// and its wiring into the walk lands with the export slice.
    #[must_use]
    pub fn materialize_constants(&mut self) -> bool {
        self.consts
            .sort_by(|a, b| a.uses.cmp(&b.uses).then(a.bits.cmp(&b.bits)));
        let count = self.consts.len();
        for index in 0..count {
            let Some(vgpr) = self.alloc_vgpr() else {
                return false;
            };
            let bits = self.consts[index].bits;
            self.consts[index].vgpr = vgpr;
            if self.emit_const_body(vgpr, bits).is_none() {
                return false;
            }
        }
        true
    }

    /// Add one use of a constant bit pattern to the pool, the dedup loop the
    /// C++ `count_constants` runs inline (`lg1xx_aco_isel.cpp:2911`): find the
    /// entry whose `bits` match, or push a fresh entry with a zero `vgpr`, then
    /// bump its `uses`. The `vgpr` stays `0` until `materialize_constants`
    /// assigns it.
    fn add_const_use(&mut self, bits: u32) {
        if let Some(entry) = self.consts.iter_mut().find(|entry| entry.bits == bits) {
            entry.uses += 1;
        } else {
            self.consts.push(ConstEntry {
                bits,
                vgpr: 0,
                uses: 1,
            });
        }
    }

    /// Pass 1a: count distinct-constant usage across the `store_output`
    /// channels, the C++ `count_constants` (`lg1xx_aco_isel.cpp:2889`). For each
    /// `store_output` intrinsic it reads the `write_mask`, the `component` and
    /// the value source `src[0].ssa`, then for every channel the write mask sets
    /// it folds the source with `def_const_bits` at `channel - component` and
    /// accumulates a [`ConstEntry`] keyed on the bit pattern through
    /// `Isel::add_const_use`. A channel the write mask does not set, a source
    /// that does not fold, or a null `src[0].ssa` contributes nothing. The C
    /// trusts the source non-null here and this rejects. The C++ walks every
    /// block of the CF tree with `nir_foreach_block` (`nir.h:5205`). This
    /// top-level walk over the impl body matches it only while [`select_nir`]
    /// rejects non-block bodies, and the control-flow slice extends it to a full
    /// CF-tree walk, the same deferral `Isel::prescan_vtf` carries.
    pub fn count_constants(&mut self, func_impl: &nir_function_impl) {
        for node in nir::iter_cf_nodes(func_impl) {
            let Some(block) = nir::as_block(node) else {
                continue;
            };
            for instr in nir::iter_instrs(block) {
                if instr.type_ != nir_instr_type_nir_instr_type_intrinsic {
                    continue;
                }
                let Some(intr) = nir::as_intrinsic(instr) else {
                    // INFALLIBLE: the type check above admits only intrinsic
                    // instructions, so as_intrinsic returns Some. Reject
                    // defensively, no panic.
                    continue;
                };
                if intr.intrinsic != nir_intrinsic_op_nir_intrinsic_store_output {
                    continue;
                }
                let Some(write_mask) = nir::intrinsic_write_mask(intr) else {
                    // The store_output row maps WRITE_MASK to a nonzero slot and
                    // a valid NIR write_mask is non-negative, so this reads Some.
                    // The continue rejects a negative const_index value defensively.
                    continue;
                };
                let Some(component) = nir::intrinsic_component(intr) else {
                    // The store_output row maps COMPONENT to a nonzero slot and
                    // a valid NIR component is non-negative, so this reads Some.
                    // The continue rejects a negative const_index value defensively.
                    continue;
                };
                let Some(value_def) = nir::intrinsic_src0_def(intr) else {
                    // The C++ trusts src[0].ssa non-null here and would crash on
                    // a null, this rejects it.
                    continue;
                };
                for ch in 0..4_u32 {
                    if write_mask & (1_u32 << ch) == 0 {
                        continue;
                    }
                    let Some(bits) = def_const_bits(value_def, ch.wrapping_sub(component)) else {
                        continue;
                    };
                    self.add_const_use(bits);
                }
            }
        }
    }

    /// Pre-scan the vertex shader for texture instructions and raise the
    /// mask-pair pool base when the VS-VTF closed loop is on, the C++ VTF
    /// pre-scan (`:3922`). The C++ walks every block of the CF tree
    /// (`nir_foreach_block`, `nir.h:5205`), and this top-level walk matches it
    /// only while the skeleton rejects non-block bodies. The control-flow
    /// slice must extend it to a full CF-tree walk. The VTF sampler SRD lands
    /// at s[16:19] and the image SRD at s[24:31], so a mask-pair pool starting
    /// at s18 overlaps both. The base rises to s32, above both (`:3942`). The
    /// default path with VTF off keeps the base at [`MASK_PAIR_POOL_BASE`]. The
    /// C++ also emits the FS SRD load here (`:3943`). That emission lands with
    /// the VS-VTF slice, and this skeleton only raises the base.
    fn prescan_vtf(&mut self, func_impl: &nir_function_impl) {
        for node in nir::iter_cf_nodes(func_impl) {
            if let Some(block) = nir::as_block(node) {
                for instr in nir::iter_instrs(block) {
                    if instr.type_ == nir_instr_type_nir_instr_type_tex {
                        self.vs_has_tex = true;
                    }
                }
            }
        }
        self.vs_vtf_on = self.vs_has_tex;
        if self.vs_vtf_on {
            self.next_mask_pair = 32;
        }
    }
}

/// Select a NIR shader into the semantic IR, ported from the C++ `select_nir`
/// (`lg1xx_aco_isel.cpp:3716`). This is the walk skeleton: the entry checks,
/// the single-block requirement, the VTF pre-scan, the control-flow walk, the
/// per-instruction dispatch and the `s_endpgm` terminator. The instruction
/// bodies, the constant collection and its wiring into the walk, the VS vertex
/// fetch, the FS interpolation, the textures, the exports, the ALU ops and the
/// control flow land in later slices. Until they do, every instruction the
/// dispatch does not skip is rejected with a [`Select`] reason, so a
/// single-block shader whose instructions are all skips still selects into a
/// program ending in `s_endpgm`.
///
/// The `attr_src_formats` argument is the VS vertex-fetch format array the real
/// isel reads. This skeleton does not use it yet.
///
/// # Errors
///
/// A [`Select`] naming the unsupported NIR feature, or the empty-body and
/// multi-block rejections the skeleton makes before the walk.
pub fn select_nir(nir: &nir_shader, _attr_src_formats: &[u32]) -> Result<Program, Select> {
    // The C++ `if (!nir) return false` at :3723 is dropped: a `&nir_shader` is
    // non-null by construction.
    let Some(func_impl) = nir::entrypoint(nir) else {
        return Err(Select::NoEntrypoint);
    };
    // The C++ at :3730 assigns `nir_start_block(impl)` to a block and returns
    // false on null. A well-formed empty body casts the tail sentinel to a
    // block rather than yielding null, so this rejects it explicitly.
    if nir::body_is_empty(func_impl) {
        return Err(Select::EmptyBody);
    }
    // C++ :3738 runs `nir_divergence_analysis` for a non-singular body. That
    // extern needs the linked NIR library the cargo tests lack, and the if/loop
    // walk it enables is a later slice, so the skeleton rejects a multi-block
    // body here.
    if !nir::body_is_singular(func_impl) {
        return Err(Select::MultiBlock);
    }

    let mut c = Isel {
        is_fs: nir.info.stage() == mesa_shader_stage_MESA_SHADER_FRAGMENT,
        ..Default::default()
    };
    c.cur_block = c.prog.add_block();

    // The C++ runs the FS multi-tex survey, the FS WQM and m0/SRD prologues,
    // the load_vertex_id / load_uniform / load_input pre-scans and the constant
    // pass between the entry checks and the walk (:3748 to :4077). They land
    // with the feature slices that consume them. The VTF pre-scan is the one
    // pre-scan that lands here, because the mask-pool-base raise it carries is
    // an invariant that must be live before any mask-pair allocation lands.
    if !c.is_fs && vs_tex_fetch_policy() {
        c.prescan_vtf(func_impl);
    }

    // C++ :4078 pass 2: walk the body's control-flow nodes.
    for node in nir::iter_cf_nodes(func_impl) {
        select_cf_node(&mut c, node)?;
    }

    // C++ :4083 checks the last block's terminator and :4084 appends the
    // s_endpgm. INFALLIBLE: select_nir ran add_block before the walk and
    // nothing removes a block, so the program has the last block the C++
    // `out.blocks.back()` indexes.
    let last_index = c.prog.blocks.len() - 1;
    if c.prog.blocks[last_index].term.kind == Term::Fallthrough {
        c.append(Opcode::SEndpgm);
    }
    Ok(c.prog)
}

/// Walk one control-flow node, the C++ `select_cf_node` (`:3638`). The skeleton
/// dispatches a block to [`select_block`] and rejects an `if` or `loop` node.
/// The structured-CF recursion (`select_if`, `select_loop`) lands with the
/// control-flow slice.
fn select_cf_node(c: &mut Isel, node: &nir_cf_node) -> Result<(), Select> {
    match nir::as_block(node) {
        Some(block) => select_block(c, block),
        None => Err(Select::ControlFlow),
    }
}

/// Walk one block's instructions, the C++ `select_block` (`:3257`). The C++
/// takes a `skip_instr` so `select_loop` can emit the loop exit condition
/// itself (`:3465`) and `select_cf_node` can skip the P4 if condition
/// (`:3653`). The skeleton has no loops or ifs, so it does not. Phi
/// instructions are skipped before the dispatch. The C++ handles them by edge
/// copies and val-table registration in the control-flow slice (`:3256`,
/// `:3458`, `:3423`), not the constant pass. The `load_const`, undef, deref
/// and jump types emit nothing, constants materializing in the constant pass
/// that the export slice wires into the walk.
#[expect(
    non_upper_case_globals,
    reason = "the NIR enum constants come from bindgen and keep the C lowercase names, and the match arms mirror the C++ select_block switch cases (lg1xx_aco_isel.cpp:3264 to :3356), so the pattern names stay lowercase to match both"
)]
fn select_block(c: &mut Isel, block: &nir_block) -> Result<(), Select> {
    for instr in nir::iter_instrs(block) {
        if instr.type_ == nir_instr_type_nir_instr_type_phi {
            continue;
        }
        match instr.type_ {
            nir_instr_type_nir_instr_type_load_const
            | nir_instr_type_nir_instr_type_undef
            | nir_instr_type_nir_instr_type_deref
            | nir_instr_type_nir_instr_type_jump => {}
            nir_instr_type_nir_instr_type_intrinsic => {
                let Some(intr) = nir::as_intrinsic(instr) else {
                    // INFALLIBLE: this arm runs only for an intrinsic type, so
                    // as_intrinsic returns Some. Reject defensively, no panic.
                    return Err(Select::UnsupportedInstrType(instr.type_));
                };
                select_intrinsic(c, intr)?;
            }
            nir_instr_type_nir_instr_type_alu => {
                let Some(alu) = nir::as_alu(instr) else {
                    // INFALLIBLE: this arm runs only for an ALU type, so as_alu
                    // returns Some. Reject defensively, no panic.
                    return Err(Select::UnsupportedInstrType(instr.type_));
                };
                select_alu(alu)?;
            }
            nir_instr_type_nir_instr_type_tex => {
                let Some(tex) = nir::as_tex(instr) else {
                    // INFALLIBLE: this arm runs only for a texture type, so
                    // as_tex returns Some. Reject defensively, no panic.
                    return Err(Select::UnsupportedInstrType(instr.type_));
                };
                // The C++ emit_tex (:1748) lands with the texture slice.
                return Err(Select::UnsupportedTexOp(tex.op));
            }
            other => return Err(Select::UnsupportedInstrType(other)),
        }
    }
    Ok(())
}

/// Dispatch one intrinsic instruction, the C++ `select_block` intrinsic switch
/// (`:3273`). The skeleton skips the instructions that emit nothing in the C++
/// (the barycentric coords in the hardware-ABI v0/v1 and the vertex id load)
/// and the default-off barrier, and rejects the rest until their emit functions
/// land.
#[expect(
    non_upper_case_globals,
    reason = "the NIR enum constants come from bindgen and keep the C lowercase names, and the match arms mirror the C++ select_block intrinsic switch cases (lg1xx_aco_isel.cpp:3273 to :3333), so the pattern names stay lowercase to match both"
)]
#[expect(
    clippy::match_same_arms,
    reason = "the C++ intrinsic switch keeps the load_vertex_id case (lg1xx_aco_isel.cpp:3287) separate from the barycentric loads with distinct comments, and the arms mirror that case layout"
)]
fn select_intrinsic(c: &mut Isel, intr: &nir_intrinsic_instr) -> Result<(), Select> {
    match intr.intrinsic {
        // The barycentric coords live in the hardware-ABI v0/v1, read
        // implicitly by v_interp_p1/p2, so these loads emit nothing (C++ :3293).
        nir_intrinsic_op_nir_intrinsic_load_barycentric_pixel
        | nir_intrinsic_op_nir_intrinsic_load_barycentric_coord_pixel
        | nir_intrinsic_op_nir_intrinsic_load_barycentric_centroid
        | nir_intrinsic_op_nir_intrinsic_load_barycentric_coord_centroid
        | nir_intrinsic_op_nir_intrinsic_load_barycentric_sample
        | nir_intrinsic_op_nir_intrinsic_load_barycentric_coord_sample
        | nir_intrinsic_op_nir_intrinsic_load_barycentric_model => Ok(()),
        // The vertex id load emits nothing, the C++ `load_vertex_id` case
        // (`:3287`) "reserved by the pre-scan".
        nir_intrinsic_op_nir_intrinsic_load_vertex_id => Ok(()),
        // The workgroup barrier, emitted only under LG1XX_ACO_BARRIER, default
        // off (C++ :3304). aux[0] is already 0 from Instruction::new.
        nir_intrinsic_op_nir_intrinsic_barrier => {
            if barrier_policy() {
                c.append(Opcode::SBarrier);
            }
            Ok(())
        }
        // store_output, load_interpolated_input, load_input, load_uniform and
        // terminate_if have emit functions that land with the export,
        // interpolation, vertex-fetch, uniform and compare slices.
        _ => Err(Select::UnsupportedIntrinsic(intr.intrinsic)),
    }
}

/// Dispatch one ALU instruction, the C++ `select_block` ALU case (`:3337`). The
/// vecN ops emit nothing, the operand resolver reads them per component. The
/// fetch-dest mov aliasing (`try_alias_fetch_mov`, C++ `:3202`) lands with the
/// vertex-fetch slice, and `emit_alu` (C++ `:2356`) lands with the ALU slice.
fn select_alu(alu: &nir_alu_instr) -> Result<(), Select> {
    if alu.op >= nir_op_nir_op_vec2 && alu.op <= nir_op_nir_op_vec4 {
        return Ok(());
    }
    Err(Select::UnsupportedAluOp(alu.op))
}

/// The pure parse of the `LG1XX_ACO_BARRIER` value, `None` when unset. The C++
/// `barrier_policy` (`:158`) tests `s && s[0] && strcmp(s, "0") != 0`, so unset,
/// empty and "0" are off and anything else is on. The value is bytes because
/// the C++ `getenv` read makes no UTF-8 assumption.
fn barrier_policy_from_value(raw: Option<&[u8]>) -> bool {
    raw.is_some_and(|v| !v.is_empty() && v != b"0")
}

/// The pure parse of the `LG1XX_VTF` value, `None` when unset. The C++
/// `vs_tex_fetch_policy` (`:180`) tests `s && s[0] != '0'`, reading only the
/// first byte, so unset, "0" and "01" are off, and an explicitly empty value
/// reads the null terminator as a first byte that is not '0', which turns the
/// policy on. Bytes again mirror the C++ `getenv` raw-byte read.
fn vs_tex_fetch_policy_from_value(raw: Option<&[u8]>) -> bool {
    raw.is_some_and(|v| v.first().copied().unwrap_or(0) != b'0')
}

/// The workgroup-barrier policy, the C++ `barrier_policy` (`:158`). Default off:
/// `LG1XX_ACO_BARRIER` unset, empty or "0" emits no `s_barrier`. The `var_os`
/// read hands the parse the raw bytes the C++ `getenv` sees, including for a
/// non-UTF-8 value.
fn barrier_policy() -> bool {
    let raw = std::env::var_os("LG1XX_ACO_BARRIER");
    barrier_policy_from_value(raw.as_deref().map(std::ffi::OsStr::as_encoded_bytes))
}

/// The VS texture-fetch (VTF) policy, the C++ `vs_tex_fetch_policy` (`:180`).
/// Default off: `LG1XX_VTF` unset disables it. The `var_os` read and the
/// empty-value behavior live in [`vs_tex_fetch_policy_from_value`].
fn vs_tex_fetch_policy() -> bool {
    let raw = std::env::var_os("LG1XX_VTF");
    vs_tex_fetch_policy_from_value(raw.as_deref().map(std::ffi::OsStr::as_encoded_bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{
        alu_fixture, alu_vec_fixture, block, entrypoint_shader, instr, intrinsic_fixture,
        leak_with, load_const_fixture, store_output_fixture, tex_fixture, wire_empty, wire_forward,
    };
    use lg1xx_nir_bindings::generated::{
        nir_cf_node_type_nir_cf_node_if, nir_if, nir_instr, nir_instr_type_nir_instr_type_call,
        nir_instr_type_nir_instr_type_deref, nir_instr_type_nir_instr_type_jump,
        nir_instr_type_nir_instr_type_load_const, nir_instr_type_nir_instr_type_phi,
        nir_instr_type_nir_instr_type_undef, nir_intrinsic_op_nir_intrinsic_barrier,
        nir_intrinsic_op_nir_intrinsic_load_barycentric_centroid,
        nir_intrinsic_op_nir_intrinsic_load_barycentric_coord_centroid,
        nir_intrinsic_op_nir_intrinsic_load_barycentric_coord_pixel,
        nir_intrinsic_op_nir_intrinsic_load_barycentric_coord_sample,
        nir_intrinsic_op_nir_intrinsic_load_barycentric_model,
        nir_intrinsic_op_nir_intrinsic_load_barycentric_pixel,
        nir_intrinsic_op_nir_intrinsic_load_barycentric_sample,
        nir_intrinsic_op_nir_intrinsic_load_uniform, nir_intrinsic_op_nir_intrinsic_load_vertex_id,
        nir_intrinsic_op_nir_intrinsic_store_pixel_local, nir_op_nir_op_fadd, nir_op_nir_op_vec2,
        nir_op_nir_op_vec3, nir_op_nir_op_vec4, nir_op_nir_op_vec5, nir_shader,
        nir_texop_nir_texop_txd,
    };

    /// An `Isel` with one empty block, the current block set to it, so dispatch
    /// functions that append have a valid target.
    fn ctx_with_block() -> Isel {
        let mut c = Isel::default();
        c.cur_block = c.prog.add_block();
        c
    }

    #[test]
    fn alloc_vgpr_hands_out_consecutive_ids() {
        let mut ctx = Isel::default();
        assert_eq!(ctx.alloc_vgpr(), Some(0));
        assert_eq!(ctx.alloc_vgpr(), Some(1));
        assert_eq!(ctx.alloc_vgpr(), Some(2));
        assert_eq!(ctx.next_vgpr, 3);
    }

    #[test]
    fn alloc_sgpr_hands_out_consecutive_ids() {
        let mut ctx = Isel::default();
        assert_eq!(ctx.alloc_sgpr(), Some(0));
        assert_eq!(ctx.alloc_sgpr(), Some(1));
        assert_eq!(ctx.next_sgpr, 2);
    }

    #[test]
    fn alloc_vgpr_and_sgpr_count_independently() {
        let mut ctx = Isel::default();
        assert_eq!(ctx.alloc_vgpr(), Some(0));
        assert_eq!(ctx.alloc_vgpr(), Some(1));
        assert_eq!(ctx.alloc_sgpr(), Some(0));
        assert_eq!(ctx.next_vgpr, 2);
        assert_eq!(ctx.next_sgpr, 1);
    }

    #[test]
    fn alloc_vgpr_stops_at_the_virtual_cap() {
        let mut ctx = Isel {
            next_vgpr: MAX_VIRTUAL_REGS - 1,
            ..Default::default()
        };
        assert_eq!(ctx.alloc_vgpr(), Some(MAX_VIRTUAL_REGS - 1));
        assert_eq!(ctx.alloc_vgpr(), None);
    }

    #[test]
    fn alloc_sgpr_stops_at_the_virtual_cap() {
        let mut ctx = Isel {
            next_sgpr: MAX_VIRTUAL_REGS - 1,
            ..Default::default()
        };
        assert_eq!(ctx.alloc_sgpr(), Some(MAX_VIRTUAL_REGS - 1));
        assert_eq!(ctx.alloc_sgpr(), None);
    }

    #[test]
    fn alloc_mask_pair_starts_at_the_pool_base_on_even_bases() {
        let mut ctx = Isel::default();
        assert_eq!(
            ctx.alloc_mask_pair(),
            Some(Operand::Fixed {
                phys: MASK_PAIR_POOL_BASE,
                class: RegClass::Sgpr
            })
        );
        assert_eq!(
            ctx.alloc_mask_pair(),
            Some(Operand::Fixed {
                phys: MASK_PAIR_POOL_BASE + 2,
                class: RegClass::Sgpr
            })
        );
    }

    #[test]
    fn alloc_mask_pair_hands_out_the_highest_encodable_base() {
        // A pair at 101 uses 101 and 102, both encodable, so it is handed out.
        let mut ctx = Isel {
            next_mask_pair: MAX_REGS - 2,
            ..Default::default()
        };
        assert_eq!(
            ctx.alloc_mask_pair(),
            Some(Operand::Fixed {
                phys: MAX_REGS - 2,
                class: RegClass::Sgpr
            })
        );
    }

    #[test]
    fn alloc_mask_pair_refuses_a_base_above_the_bound() {
        // A pair at 102 would use 102 and 103, and 103 is not encodable.
        let mut ctx = Isel {
            next_mask_pair: MAX_REGS - 1,
            ..Default::default()
        };
        assert_eq!(ctx.alloc_mask_pair(), None);
    }

    #[test]
    fn zeroed_shader_rejects_no_entrypoint() {
        // A zeroed shader has a NULL functions list, so entrypoint finds no
        // is_entrypoint function and select_nir rejects with NoEntrypoint.
        let shader = nir_shader::default();
        assert_eq!(select_nir(&shader, &[]), Err(Select::NoEntrypoint));
    }

    #[test]
    fn empty_body_rejects() {
        // The entrypoint impl body is zeroed, so body_is_empty holds and
        // select_nir rejects before the walk.
        let (shader, _impl) = entrypoint_shader();
        assert_eq!(select_nir(shader, &[]), Err(Select::EmptyBody));
    }

    #[test]
    fn well_formed_empty_body_rejects() {
        // A body built by the C++ list helpers is well-formed empty: the head
        // sentinel's next points at the tail sentinel, so body_is_empty takes
        // the equality branch, not the zeroed-list NULL branch the fixture
        // above hits.
        let (shader, impl_) = entrypoint_shader();
        wire_empty(&mut impl_.body);
        assert_eq!(select_nir(shader, &[]), Err(Select::EmptyBody));
    }

    #[test]
    fn two_block_body_rejects_multi_block() {
        // Two body nodes make body_is_singular false, so the skeleton rejects
        // the multi-block body until the divergence-analysis walk lands.
        let (shader, impl_) = entrypoint_shader();
        let b1 = block();
        let b2 = block();
        wire_forward(
            &mut impl_.body,
            &mut [&mut b1.cf_node.node, &mut b2.cf_node.node],
        );
        assert_eq!(select_nir(shader, &[]), Err(Select::MultiBlock));
    }

    #[test]
    fn if_node_rejects_control_flow() {
        // A non-block control-flow node (an if here) makes select_cf_node
        // reject with ControlFlow until select_if lands.
        let (shader, impl_) = entrypoint_shader();
        let if_node = leak_with(|n: &mut nir_if| {
            n.cf_node.type_ = nir_cf_node_type_nir_cf_node_if;
        });
        wire_forward(&mut impl_.body, &mut [&mut if_node.cf_node.node]);
        assert_eq!(select_nir(shader, &[]), Err(Select::ControlFlow));
    }

    #[test]
    fn single_empty_block_terminates_with_s_endpgm() {
        // One empty block walks without rejecting, and the walk appends the
        // s_endpgm terminator to the last fall-through block.
        let (shader, impl_) = entrypoint_shader();
        let block = block();
        wire_forward(&mut impl_.body, &mut [&mut block.cf_node.node]);
        let prog = select_nir(shader, &[]).expect("a single empty block selects");
        assert_eq!(prog.blocks.len(), 1);
        assert_eq!(prog.blocks[0].instructions.len(), 1);
        assert_eq!(prog.blocks[0].instructions[0].opcode, Opcode::SEndpgm);
    }

    #[test]
    fn select_block_skips_phi_before_the_switch() {
        // A phi is skipped before the type switch, so it selects without
        // rejection. Without the skip, phi (type 8) hits the default arm.
        let b = block();
        let phi = instr(nir_instr_type_nir_instr_type_phi);
        wire_forward(&mut b.instr_list, &mut [&mut phi.node]);
        let mut c = ctx_with_block();
        assert_eq!(select_block(&mut c, b), Ok(()));
    }

    #[test]
    fn select_block_skip_types_emit_nothing() {
        // load_const, undef, deref and jump emit nothing in the block walk,
        // the constant pass materializes them and the export slice wires it in.
        let b = block();
        let lc = instr(nir_instr_type_nir_instr_type_load_const);
        let un = instr(nir_instr_type_nir_instr_type_undef);
        let dr = instr(nir_instr_type_nir_instr_type_deref);
        let jp = instr(nir_instr_type_nir_instr_type_jump);
        wire_forward(
            &mut b.instr_list,
            &mut [&mut lc.node, &mut un.node, &mut dr.node, &mut jp.node],
        );
        let mut c = ctx_with_block();
        assert_eq!(select_block(&mut c, b), Ok(()));
        assert_eq!(c.prog.blocks[0].instructions.len(), 0);
    }

    #[test]
    fn select_block_rejects_an_unhandled_instr_type() {
        // A call is not in the skip or dispatch arms, so the default arm
        // rejects it with its instruction type.
        let b = block();
        let call = instr(nir_instr_type_nir_instr_type_call);
        wire_forward(&mut b.instr_list, &mut [&mut call.node]);
        let mut c = ctx_with_block();
        assert_eq!(
            select_block(&mut c, b),
            Err(Select::UnsupportedInstrType(
                nir_instr_type_nir_instr_type_call
            ))
        );
    }

    #[test]
    fn select_block_rejects_an_unsupported_intrinsic() {
        // load_uniform has an emit function that lands with the uniform slice,
        // so select_intrinsic rejects it through the block walk until then.
        let b = block();
        let intr = intrinsic_fixture(nir_intrinsic_op_nir_intrinsic_load_uniform);
        wire_forward(&mut b.instr_list, &mut [&mut intr.instr.node]);
        let mut c = ctx_with_block();
        assert_eq!(
            select_block(&mut c, b),
            Err(Select::UnsupportedIntrinsic(
                nir_intrinsic_op_nir_intrinsic_load_uniform
            ))
        );
    }

    #[test]
    fn select_block_rejects_an_unsupported_alu_op() {
        // fadd has no emit function yet, so select_alu rejects it through the
        // block walk.
        let b = block();
        let alu = alu_fixture(nir_op_nir_op_fadd);
        wire_forward(&mut b.instr_list, &mut [&mut alu.instr.node]);
        let mut c = ctx_with_block();
        assert_eq!(
            select_block(&mut c, b),
            Err(Select::UnsupportedAluOp(nir_op_nir_op_fadd))
        );
    }

    #[test]
    fn select_block_rejects_a_tex_instr() {
        // The texture emit function lands with the texture slice, so the block
        // walk rejects a texture instruction with its tex op.
        let b = block();
        let tex = tex_fixture(nir_texop_nir_texop_txd);
        wire_forward(&mut b.instr_list, &mut [&mut tex.instr.node]);
        let mut c = ctx_with_block();
        assert_eq!(
            select_block(&mut c, b),
            Err(Select::UnsupportedTexOp(nir_texop_nir_texop_txd))
        );
    }

    #[test]
    fn select_intrinsic_skips_barycentric_loads() {
        // The barycentric coords live in the hardware-ABI v0/v1, read
        // implicitly by v_interp_p1/p2, so the loads emit nothing and select.
        // The loop pins all seven or-pattern constants of the skip arm.
        for op in [
            nir_intrinsic_op_nir_intrinsic_load_barycentric_pixel,
            nir_intrinsic_op_nir_intrinsic_load_barycentric_coord_pixel,
            nir_intrinsic_op_nir_intrinsic_load_barycentric_centroid,
            nir_intrinsic_op_nir_intrinsic_load_barycentric_coord_centroid,
            nir_intrinsic_op_nir_intrinsic_load_barycentric_sample,
            nir_intrinsic_op_nir_intrinsic_load_barycentric_coord_sample,
            nir_intrinsic_op_nir_intrinsic_load_barycentric_model,
        ] {
            let mut c = ctx_with_block();
            let intr = intrinsic_fixture(op);
            assert_eq!(select_intrinsic(&mut c, intr), Ok(()));
            assert_eq!(c.prog.blocks[0].instructions.len(), 0);
        }
    }

    #[test]
    fn select_intrinsic_skips_load_vertex_id() {
        // The vertex id load emits nothing, the C++ `load_vertex_id` case
        // (lg1xx_aco_isel.cpp:3287), so it selects without rejection.
        let mut c = ctx_with_block();
        let intr = intrinsic_fixture(nir_intrinsic_op_nir_intrinsic_load_vertex_id);
        assert_eq!(select_intrinsic(&mut c, intr), Ok(()));
        assert_eq!(c.prog.blocks[0].instructions.len(), 0);
    }

    #[test]
    fn select_intrinsic_accepts_barrier() {
        // The workgroup barrier is accepted, and with LG1XX_ACO_BARRIER unset
        // the default-off policy emits nothing, so the block stays empty. The
        // env-gated emission wiring is a recorded watch item in RUST_PORT.md.
        let mut c = ctx_with_block();
        let intr = intrinsic_fixture(nir_intrinsic_op_nir_intrinsic_barrier);
        assert_eq!(select_intrinsic(&mut c, intr), Ok(()));
        assert_eq!(c.prog.blocks[0].instructions.len(), 0);
    }

    #[test]
    fn select_intrinsic_rejects_an_unhandled_intrinsic() {
        let mut c = ctx_with_block();
        let intr = intrinsic_fixture(nir_intrinsic_op_nir_intrinsic_load_uniform);
        assert_eq!(
            select_intrinsic(&mut c, intr),
            Err(Select::UnsupportedIntrinsic(
                nir_intrinsic_op_nir_intrinsic_load_uniform
            ))
        );
    }

    #[test]
    fn select_alu_skips_vecn() {
        // vec2 through vec4 emit nothing, the operand resolver reads them per
        // component.
        let v2 = alu_fixture(nir_op_nir_op_vec2);
        let v3 = alu_fixture(nir_op_nir_op_vec3);
        let v4 = alu_fixture(nir_op_nir_op_vec4);
        assert_eq!(select_alu(v2), Ok(()));
        assert_eq!(select_alu(v3), Ok(()));
        assert_eq!(select_alu(v4), Ok(()));
    }

    #[test]
    fn select_alu_rejects_other_ops() {
        let fadd = alu_fixture(nir_op_nir_op_fadd);
        assert_eq!(
            select_alu(fadd),
            Err(Select::UnsupportedAluOp(nir_op_nir_op_fadd))
        );
    }

    #[test]
    fn barrier_policy_from_value_matches_the_cpp_parse() {
        // Unset, empty and "0" are off, anything else is on, mirroring the C++
        // `s && s[0] && strcmp(s, "0") != 0` (lg1xx_aco_isel.cpp:158).
        assert!(!barrier_policy_from_value(None));
        assert!(!barrier_policy_from_value(Some(b"")));
        assert!(!barrier_policy_from_value(Some(b"0")));
        assert!(barrier_policy_from_value(Some(b"1")));
        assert!(barrier_policy_from_value(Some(b"01")));
        assert!(barrier_policy_from_value(Some(b"x")));
    }

    #[test]
    fn vs_tex_fetch_policy_from_value_matches_the_cpp_parse() {
        // Unset and any value whose first byte is '0' are off, including "01",
        // the C++ checks only `s[0]`. An empty value reads the null terminator
        // as a first byte that is not '0', so it is on (lg1xx_aco_isel.cpp:180).
        assert!(!vs_tex_fetch_policy_from_value(None));
        assert!(!vs_tex_fetch_policy_from_value(Some(b"0")));
        assert!(!vs_tex_fetch_policy_from_value(Some(b"01")));
        assert!(vs_tex_fetch_policy_from_value(Some(b"")));
        assert!(vs_tex_fetch_policy_from_value(Some(b"1")));
        assert!(vs_tex_fetch_policy_from_value(Some(b"x")));
    }

    #[test]
    fn prescan_vtf_raises_the_mask_pool_base() {
        // A vertex shader with a texture instruction turns the VS-VTF loop on,
        // which raises the mask-pair pool base to s32 so the pool cannot
        // clobber the VTF sampler and image SRDs at s[16:19] and s[24:31].
        let (_shader, impl_) = entrypoint_shader();
        let b = block();
        let tex = tex_fixture(nir_texop_nir_texop_txd);
        wire_forward(&mut b.instr_list, &mut [&mut tex.instr.node]);
        wire_forward(&mut impl_.body, &mut [&mut b.cf_node.node]);
        let mut c = ctx_with_block();
        c.prescan_vtf(impl_);
        assert!(c.vs_has_tex);
        assert!(c.vs_vtf_on);
        assert_eq!(c.next_mask_pair, 32);
    }

    #[test]
    fn prescan_vtf_keeps_the_base_without_tex() {
        // A vertex shader with no texture instruction keeps the VS-VTF loop
        // off, so the mask-pair pool base stays at MASK_PAIR_POOL_BASE, the
        // default path the C++ keeps at kMaskPairPoolBase.
        let (_shader, impl_) = entrypoint_shader();
        let b = block();
        let lc = instr(nir_instr_type_nir_instr_type_load_const);
        wire_forward(&mut b.instr_list, &mut [&mut lc.node]);
        wire_forward(&mut impl_.body, &mut [&mut b.cf_node.node]);
        let mut c = ctx_with_block();
        c.prescan_vtf(impl_);
        assert!(!c.vs_has_tex);
        assert!(!c.vs_vtf_on);
        assert_eq!(c.next_mask_pair, MASK_PAIR_POOL_BASE);
    }

    #[test]
    fn the_isel_constants_match_the_cpp_values() {
        // Literal pins against the C++ constants (lg1xx_aco_isel.cpp:68, :79,
        // :92), like max_temp_id_matches_the_cpp_ceiling in ir.rs. They are
        // literal pins, so they do not catch a C++-side change. MAX_REGS uses
        // 0x67 to match the encoder bound and the ra.rs register pin.
        assert_eq!(MAX_REGS, 0x67);
        assert_eq!(MAX_VIRTUAL_REGS, 4096);
        assert_eq!(MASK_PAIR_POOL_BASE, 18);
        assert_eq!(MASK_PAIR_POOL_BASE % 2, 0);
    }

    #[test]
    fn is_inline_const_accepts_the_integer_range() {
        // The inline integer immediate range [-16, 64], the C++
        // `s >= -16 && s <= 64`, checked at both bounds and just outside them
        // by bit pattern.
        assert!(is_inline_const(0x0000_0005)); // 5
        assert!(is_inline_const(0xFFFF_FFF0)); // -16, the lower bound
        assert!(!is_inline_const(0xFFFF_FFEF)); // -17, just below
        assert!(is_inline_const(0x0000_0000)); // 0
        assert!(is_inline_const(0x0000_0040)); // 64, the upper bound
        assert!(!is_inline_const(0x0000_0041)); // 65, just above
    }

    #[test]
    fn is_inline_const_accepts_the_eight_floats() {
        // The eight inline floats ±0.5, ±1.0, ±2.0, ±4.0 by bit pattern, pinned
        // independently of the INLINE_FLOAT_BITS table they mirror. Patterns
        // outside the eight, and one bit off 0.5, are not inline.
        assert!(is_inline_const(0x3F00_0000)); // 0.5
        assert!(is_inline_const(0xBF00_0000)); // -0.5
        assert!(is_inline_const(0x3F80_0000)); // 1.0
        assert!(is_inline_const(0xBF80_0000)); // -1.0
        assert!(is_inline_const(0x4000_0000)); // 2.0
        assert!(is_inline_const(0xC000_0000)); // -2.0
        assert!(is_inline_const(0x4080_0000)); // 4.0
        assert!(is_inline_const(0xC080_0000)); // -4.0
        assert!(!is_inline_const(0x4040_0000)); // 3.0
        assert!(!is_inline_const(0x4100_0000)); // 8.0
        assert!(!is_inline_const(0x3F00_0001));
    }

    #[test]
    fn const_operand_maps_inline_ints_and_floats() {
        // An inline integer becomes ImmI32, an inline float becomes ImmF32.
        assert_eq!(const_operand(0x0000_0005), Operand::ImmI32(5));
        assert_eq!(const_operand(0xFFFF_FFF0), Operand::ImmI32(-16));
        assert_eq!(const_operand(0x3F80_0000), Operand::ImmF32(1.0));
        assert_eq!(const_operand(0xBF00_0000), Operand::ImmF32(-0.5));
    }

    #[test]
    fn const_operand_maps_non_inline_to_imm_i32() {
        // A non-inline pattern still becomes an ImmI32 of its raw bits, the
        // SOP1 literal path. 1000 is outside [-16, 64] and is not one of
        // the floats.
        assert_eq!(const_operand(1000), Operand::ImmI32(1000));
    }

    #[test]
    fn ctx_const_vgpr_finds_a_pooled_constant() {
        let mut c = ctx_with_block();
        c.consts.push(ConstEntry {
            bits: 42,
            vgpr: 7,
            uses: 1,
        });
        assert_eq!(c.ctx_const_vgpr(42), Some(7));
        assert_eq!(c.ctx_const_vgpr(43), None);
    }

    #[test]
    fn materialize_const_sgpr_emits_and_dedups() {
        // A non-inline pattern materializes to an SGPR with s_mov_b32, and
        // a second request for the same pattern reuses the temp, no new
        // instruction.
        let mut c = ctx_with_block();
        let bits = 0x4040_0000u32; // 3.0, non-inline
        assert_eq!(c.materialize_const_sgpr(bits), Some(0));
        assert_eq!(c.prog.blocks[0].instructions.len(), 1);
        let ins = &c.prog.blocks[0].instructions[0];
        assert_eq!(ins.opcode, Opcode::SMovB32);
        assert_eq!(
            ins.dst,
            Operand::Temp {
                id: 0,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(ins.src[0], const_operand(bits));
        assert_eq!(c.materialize_const_sgpr(bits), Some(0));
        assert_eq!(c.prog.blocks[0].instructions.len(), 1);
        assert_eq!(c.sgpr_consts, vec![(bits, 0)]);
    }

    #[test]
    fn materialize_const_vgpr_zero_uses_v_mul() {
        // A zero constant becomes v_mul_f32 v, v0, 0, not a v_mov, because an
        // inline 0 in src0 is skipped by the hardware (phaseR).
        let mut c = ctx_with_block();
        assert_eq!(c.materialize_const_vgpr(0), Some(0));
        assert_eq!(c.prog.blocks[0].instructions.len(), 1);
        let ins = &c.prog.blocks[0].instructions[0];
        assert_eq!(ins.opcode, Opcode::VMulF32);
        assert_eq!(
            ins.dst,
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins.src[0],
            Operand::Fixed {
                phys: 0,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(ins.src[1], Operand::ImmI32(0));
        assert_eq!(
            c.consts,
            vec![ConstEntry {
                bits: 0,
                vgpr: 0,
                uses: 1
            }]
        );
    }

    #[test]
    fn materialize_const_vgpr_inline_uses_v_mov() {
        // An inline constant becomes v_mov_b32 v, imm.
        let mut c = ctx_with_block();
        assert_eq!(c.materialize_const_vgpr(5), Some(0));
        assert_eq!(c.prog.blocks[0].instructions.len(), 1);
        let ins = &c.prog.blocks[0].instructions[0];
        assert_eq!(ins.opcode, Opcode::VMovB32);
        assert_eq!(
            ins.dst,
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(ins.src[0], Operand::ImmI32(5));
    }

    #[test]
    fn materialize_const_vgpr_non_inline_uses_sgpr_then_v_mov() {
        // A non-inline constant first materializes to an SGPR (s_mov_b32), then
        // moves it into the VGPR (v_mov_b32 v, s).
        let mut c = ctx_with_block();
        let bits = 0x4040_0000u32; // 3.0, non-inline
        assert_eq!(c.materialize_const_vgpr(bits), Some(0));
        assert_eq!(c.prog.blocks[0].instructions.len(), 2);
        let s_mov = &c.prog.blocks[0].instructions[0];
        assert_eq!(s_mov.opcode, Opcode::SMovB32);
        assert_eq!(
            s_mov.dst,
            Operand::Temp {
                id: 0,
                class: RegClass::Sgpr
            }
        );
        let v_mov = &c.prog.blocks[0].instructions[1];
        assert_eq!(v_mov.opcode, Opcode::VMovB32);
        assert_eq!(
            v_mov.dst,
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            v_mov.src[0],
            Operand::Temp {
                id: 0,
                class: RegClass::Sgpr
            }
        );
    }

    #[test]
    fn materialize_const_vgpr_dedups_against_the_pool() {
        // A second request for a pooled constant returns its VGPR without
        // emitting another instruction.
        let mut c = ctx_with_block();
        assert_eq!(c.materialize_const_vgpr(5), Some(0));
        assert_eq!(c.materialize_const_vgpr(5), Some(0));
        assert_eq!(c.prog.blocks[0].instructions.len(), 1);
        assert_eq!(c.consts.len(), 1);
    }

    #[test]
    fn materialize_const_vgpr_appends_without_reordering() {
        // Two different constants keep call order in the pool, 5 then 3, so
        // a shader whose constants are all already materialized stays
        // byte-identical.
        let mut c = ctx_with_block();
        assert_eq!(c.materialize_const_vgpr(5), Some(0));
        assert_eq!(c.materialize_const_vgpr(3), Some(1));
        assert_eq!(c.consts.len(), 2);
        assert_eq!(c.consts[0].bits, 5);
        assert_eq!(c.consts[1].bits, 3);
    }

    #[test]
    fn materialize_constants_sorts_and_materializes() {
        // The pool sorts by (uses asc, bits asc), then each entry gets a
        // fresh VGPR and its v_mov. bits 3 with uses 1 comes before bits 5
        // with uses 2.
        let mut c = ctx_with_block();
        c.consts.push(ConstEntry {
            bits: 5,
            vgpr: 0,
            uses: 2,
        });
        c.consts.push(ConstEntry {
            bits: 3,
            vgpr: 0,
            uses: 1,
        });
        assert!(c.materialize_constants());
        assert_eq!(
            c.consts[0],
            ConstEntry {
                bits: 3,
                vgpr: 0,
                uses: 1
            }
        );
        assert_eq!(
            c.consts[1],
            ConstEntry {
                bits: 5,
                vgpr: 1,
                uses: 2
            }
        );
        let instrs = &c.prog.blocks[0].instructions;
        assert_eq!(instrs.len(), 2);
        assert_eq!(instrs[0].opcode, Opcode::VMovB32);
        assert_eq!(
            instrs[0].dst,
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(instrs[0].src[0], Operand::ImmI32(3));
        assert_eq!(instrs[1].opcode, Opcode::VMovB32);
        assert_eq!(
            instrs[1].dst,
            Operand::Temp {
                id: 1,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(instrs[1].src[0], Operand::ImmI32(5));
    }

    #[test]
    fn materialize_constants_zero_uses_v_mul() {
        // A zero entry in the pool takes the v_mul_f32 path.
        let mut c = ctx_with_block();
        c.consts.push(ConstEntry {
            bits: 0,
            vgpr: 0,
            uses: 1,
        });
        assert!(c.materialize_constants());
        let ins = &c.prog.blocks[0].instructions[0];
        assert_eq!(ins.opcode, Opcode::VMulF32);
        assert_eq!(
            ins.dst,
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins.src[0],
            Operand::Fixed {
                phys: 0,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(ins.src[1], Operand::ImmI32(0));
    }

    #[test]
    fn materialize_constants_sorts_ties_by_bits() {
        // Equal use counts sort by bits ascending.
        let mut c = ctx_with_block();
        c.consts.push(ConstEntry {
            bits: 9,
            vgpr: 0,
            uses: 1,
        });
        c.consts.push(ConstEntry {
            bits: 2,
            vgpr: 0,
            uses: 1,
        });
        assert!(c.materialize_constants());
        assert_eq!(c.consts[0].bits, 2);
        assert_eq!(c.consts[1].bits, 9);
    }

    #[test]
    fn materialize_constants_sorts_uses_before_bits() {
        // The primary sort key is uses, not bits. bits 5 with uses 1 must come
        // before bits 3 with uses 2, the opposite of a bits-first order, so a
        // comparator that dropped the uses key fails this test.
        let mut c = ctx_with_block();
        c.consts.push(ConstEntry {
            bits: 3,
            vgpr: 0,
            uses: 2,
        });
        c.consts.push(ConstEntry {
            bits: 5,
            vgpr: 0,
            uses: 1,
        });
        assert!(c.materialize_constants());
        assert_eq!(c.consts[0].bits, 5);
        assert_eq!(c.consts[0].uses, 1);
        assert_eq!(c.consts[1].bits, 3);
        assert_eq!(c.consts[1].uses, 2);
        // bits 5 (uses 1) materializes first into vgpr 0, bits 3 into vgpr 1.
        let instrs = &c.prog.blocks[0].instructions;
        assert_eq!(instrs[0].src[0], Operand::ImmI32(5));
        assert_eq!(instrs[1].src[0], Operand::ImmI32(3));
    }

    #[test]
    fn materialize_constants_non_inline_uses_sgpr_then_v_mov() {
        // A non-inline pool entry takes the s_mov_b32 then v_mov_b32 path, the
        // s_mov_b32 first so the SGPR is defined before the v_mov_b32 reads it,
        // the reorder the C++ :2954 comment warns about.
        let mut c = ctx_with_block();
        let bits = 0x4040_0000u32; // 3.0, non-inline
        c.consts.push(ConstEntry {
            bits,
            vgpr: 0,
            uses: 1,
        });
        assert!(c.materialize_constants());
        let instrs = &c.prog.blocks[0].instructions;
        assert_eq!(instrs.len(), 2);
        assert_eq!(instrs[0].opcode, Opcode::SMovB32);
        assert_eq!(
            instrs[0].dst,
            Operand::Temp {
                id: 0,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(instrs[1].opcode, Opcode::VMovB32);
        assert_eq!(
            instrs[1].dst,
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            instrs[1].src[0],
            Operand::Temp {
                id: 0,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(c.sgpr_consts, vec![(bits, 0)]);
    }

    #[test]
    fn materialize_const_vgpr_dedups_non_inline() {
        // A second request for a non-inline pooled constant returns the pooled
        // VGPR and emits neither a second s_mov_b32 nor a second v_mov_b32, so
        // the pool lookup holds. The sgpr_consts cache dedup is pinned by
        // materialize_const_sgpr_emits_and_dedups.
        let mut c = ctx_with_block();
        let bits = 0x4040_0000u32; // 3.0, non-inline
        assert_eq!(c.materialize_const_vgpr(bits), Some(0));
        assert_eq!(c.prog.blocks[0].instructions.len(), 2);
        assert_eq!(c.materialize_const_vgpr(bits), Some(0));
        assert_eq!(c.prog.blocks[0].instructions.len(), 2);
        assert_eq!(c.sgpr_consts.len(), 1);
        assert_eq!(c.consts.len(), 1);
    }

    #[test]
    fn is_inline_const_rejects_nan_and_minus_zero() {
        // NaN and -0.0 are the only values where a float comparison and bit
        // equality could part ways, so they pin the bits-vs-float equivalence.
        // C++ returns false for both (NaN == x is false, -0.0 is not one of the
        // eight targets), so the pattern is not inline and const_operand falls
        // to the ImmI32 literal arm.
        assert!(!is_inline_const(0x7FC0_0000)); // a quiet NaN
        assert!(!is_inline_const(0x8000_0000)); // -0.0
        assert_eq!(const_operand(0x8000_0000), Operand::ImmI32(i32::MIN));
    }

    #[test]
    fn materialize_const_sgpr_returns_none_when_sgpr_exhausted() {
        // The SGPR exhaustion return, the C++ `return -1` at :415, is pinned so
        // a future edit that softens the failure cannot pass unnoticed.
        let mut c = ctx_with_block();
        c.next_sgpr = MAX_VIRTUAL_REGS;
        assert_eq!(c.materialize_const_sgpr(0x4040_0000), None);
    }

    #[test]
    fn materialize_const_vgpr_returns_none_when_vgpr_exhausted() {
        let mut c = ctx_with_block();
        c.next_vgpr = MAX_VIRTUAL_REGS;
        assert_eq!(c.materialize_const_vgpr(5), None);
    }

    #[test]
    fn materialize_const_vgpr_returns_none_when_sgpr_exhausted() {
        let mut c = ctx_with_block();
        c.next_sgpr = MAX_VIRTUAL_REGS;
        // 3.0 is non-inline, so emit_const_body reaches
        // materialize_const_sgpr after the VGPR allocation succeeds, and the
        // SGPR exhaustion propagates.
        assert_eq!(c.materialize_const_vgpr(0x4040_0000), None);
        // The emit runs before the pool push, so a failure leaves no phantom
        // entry whose vgpr has no defining instruction.
        assert_eq!(c.consts.len(), 0);
        assert_eq!(c.prog.blocks[0].instructions.len(), 0);
    }

    #[test]
    fn materialize_constants_returns_false_when_vgpr_exhausted() {
        let mut c = ctx_with_block();
        c.next_vgpr = MAX_VIRTUAL_REGS;
        c.consts.push(ConstEntry {
            bits: 5,
            vgpr: 0,
            uses: 1,
        });
        assert!(!c.materialize_constants());
    }

    #[test]
    fn materialize_constants_returns_false_when_sgpr_exhausted() {
        let mut c = ctx_with_block();
        c.next_sgpr = MAX_VIRTUAL_REGS;
        // 3.0 is non-inline, so the VGPR allocation succeeds and
        // emit_const_body reaches materialize_const_sgpr, whose exhaustion
        // propagates through the .is_none() guard as the C++ return at :2958.
        c.consts.push(ConstEntry {
            bits: 0x4040_0000, // 3.0, non-inline
            vgpr: 0,
            uses: 1,
        });
        assert!(!c.materialize_constants());
    }

    #[test]
    fn def_const_bits_folds_a_load_const_component() {
        let lc = load_const_fixture(&[0x1111_1111, 0x2222_2222, 0x3333_3333]);
        assert_eq!(def_const_bits(&lc.def, 0), Some(0x1111_1111));
        assert_eq!(def_const_bits(&lc.def, 1), Some(0x2222_2222));
        assert_eq!(def_const_bits(&lc.def, 2), Some(0x3333_3333));
    }

    #[test]
    fn def_const_bits_rejects_an_out_of_range_component() {
        // num_components is 1, so component 1 is outside the value array and the
        // bounds-checked read yields None where the C reads garbage.
        let lc = load_const_fixture(&[0x1111_1111]);
        assert_eq!(def_const_bits(&lc.def, 1), None);
    }

    #[test]
    fn def_const_bits_chains_a_vec4_to_the_source_component() {
        let a = load_const_fixture(&[0xaaaa_0000, 0xaaaa_0001]);
        let b = load_const_fixture(&[0xbbbb_0000, 0xbbbb_0001]);
        let a_def = std::ptr::from_mut(&mut a.def);
        let b_def = std::ptr::from_mut(&mut b.def);
        // A vec4 whose four sources alternate a and b, every swizzle 1, so the
        // fold at channel c reads source c's component 1.
        let alu = alu_vec_fixture(nir_op_nir_op_vec4, &[a_def, b_def, a_def, b_def], 1);
        assert_eq!(def_const_bits(&alu.def, 0), Some(0xaaaa_0001));
        assert_eq!(def_const_bits(&alu.def, 1), Some(0xbbbb_0001));
        assert_eq!(def_const_bits(&alu.def, 2), Some(0xaaaa_0001));
        assert_eq!(def_const_bits(&alu.def, 3), Some(0xbbbb_0001));
    }

    #[test]
    fn def_const_bits_rejects_a_non_vec_alu() {
        // fadd is an ALU op outside the vec2..vec4 range, so it does not fold.
        let alu = alu_fixture(nir_op_nir_op_fadd);
        assert_eq!(def_const_bits(&alu.def, 0), None);
    }

    #[test]
    fn def_const_bits_rejects_vec5() {
        // vec5 sits just above the vec4 upper bound the fold handles.
        let a = load_const_fixture(&[0x1111_1111]);
        let a_def = std::ptr::from_mut(&mut a.def);
        let alu = alu_vec_fixture(nir_op_nir_op_vec5, &[a_def], 0);
        assert_eq!(def_const_bits(&alu.def, 0), None);
    }

    #[test]
    fn def_const_bits_rejects_a_non_const_instr_type() {
        // An intrinsic def is neither load_const nor alu, so the fold's default
        // arm rejects it.
        let intr = intrinsic_fixture(nir_intrinsic_op_nir_intrinsic_load_vertex_id);
        assert_eq!(def_const_bits(&intr.def, 0), None);
    }

    /// Wire one block holding `instr` into a fresh impl body and return the impl,
    /// for the `count_constants` tests that walk a single-block shader.
    fn impl_with_instr(instr: &mut nir_instr) -> &'static nir_function_impl {
        let (_shader, impl_) = entrypoint_shader();
        let block = block();
        wire_forward(&mut block.instr_list, &mut [&mut instr.node]);
        wire_forward(&mut impl_.body, &mut [&mut block.cf_node.node]);
        impl_
    }

    #[test]
    fn count_constants_counts_distinct_patterns_with_uses() {
        let lc = load_const_fixture(&[0x1111_1111, 0x2222_2222]);
        let value_def = std::ptr::from_mut(&mut lc.def);
        // write_mask 0b0011 sets channels 0 and 1, component 0, so channel 0
        // folds lc.value[0] and channel 1 folds lc.value[1].
        let so = store_output_fixture(0b0011, 0, value_def);
        let impl_ = impl_with_instr(&mut so.instr);
        let mut c = Isel::default();
        c.count_constants(impl_);
        assert_eq!(c.consts.len(), 2);
        assert_eq!(c.consts[0].bits, 0x1111_1111);
        assert_eq!(c.consts[0].uses, 1);
        assert_eq!(c.consts[1].bits, 0x2222_2222);
        assert_eq!(c.consts[1].uses, 1);
    }

    #[test]
    fn count_constants_folds_a_repeated_pattern_once() {
        // Both channels fold the same pattern, so the pool holds one entry whose
        // uses count is 2.
        let lc = load_const_fixture(&[0x7777_7777, 0x7777_7777]);
        let value_def = std::ptr::from_mut(&mut lc.def);
        let so = store_output_fixture(0b0011, 0, value_def);
        let impl_ = impl_with_instr(&mut so.instr);
        let mut c = Isel::default();
        c.count_constants(impl_);
        assert_eq!(c.consts.len(), 1);
        assert_eq!(c.consts[0].bits, 0x7777_7777);
        assert_eq!(c.consts[0].uses, 2);
    }

    #[test]
    fn count_constants_ignores_channels_outside_the_write_mask() {
        // write_mask 0b0001 sets only channel 0, so channel 1's pattern is not
        // counted. Dropping the write-mask filter would surface 0x2222_2222.
        let lc = load_const_fixture(&[0x1111_1111, 0x2222_2222]);
        let value_def = std::ptr::from_mut(&mut lc.def);
        let so = store_output_fixture(0b0001, 0, value_def);
        let impl_ = impl_with_instr(&mut so.instr);
        let mut c = Isel::default();
        c.count_constants(impl_);
        assert_eq!(c.consts.len(), 1);
        assert_eq!(c.consts[0].bits, 0x1111_1111);
    }

    #[test]
    fn count_constants_offsets_each_channel_by_the_component() {
        // component 2 with every write_mask channel set pins both halves of the
        // channel-to-value shift. Channels 0 and 1 sit below the component base,
        // ch.wrapping_sub folds them out of range and def_const_bits rejects
        // them, so they contribute nothing. Channels 2 and 3 fold value[0] and
        // value[1]. Folding value[ch] instead of value[ch - component] would
        // surface 0x3333_3333 and 0x4444_4444 here.
        let lc = load_const_fixture(&[0x1111_1111, 0x2222_2222, 0x3333_3333, 0x4444_4444]);
        let value_def = std::ptr::from_mut(&mut lc.def);
        let so = store_output_fixture(0b1111, 2, value_def);
        let impl_ = impl_with_instr(&mut so.instr);
        let mut c = Isel::default();
        c.count_constants(impl_);
        assert_eq!(c.consts.len(), 2);
        assert_eq!(c.consts[0].bits, 0x1111_1111);
        assert_eq!(c.consts[1].bits, 0x2222_2222);
    }

    #[test]
    fn count_constants_skips_non_store_output_intrinsics() {
        // A store_pixel_local intrinsic carries the store_output layout (a
        // write_mask, a component and a src[0] that folds), but the pass only
        // counts store_output, so the pool stays empty. Removing the
        // store_output check would fold 0x1111_1111 here.
        let lc = load_const_fixture(&[0x1111_1111]);
        let value_def = std::ptr::from_mut(&mut lc.def);
        let so = store_output_fixture(0b1111, 0, value_def);
        so.intrinsic = nir_intrinsic_op_nir_intrinsic_store_pixel_local;
        let impl_ = impl_with_instr(&mut so.instr);
        let mut c = Isel::default();
        c.count_constants(impl_);
        assert_eq!(c.consts.len(), 0);
    }
}
