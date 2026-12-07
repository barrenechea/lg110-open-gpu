//! NIR to semantic IR instruction selection.
//!
//! This module ports the C++ `lg1xx_aco_isel.cpp` `select_nir` walk, the NIR to
//! semantic IR lowering for the VS and FS stages (`RUST_PORT.md` 6.2). The walk
//! is large and lands incrementally from unit 13d. This slice lays the walk
//! skeleton: the [`Isel`] compilation context with its virtual temp allocation,
//! the reason-carrying [`Select`] error, the `select_nir` entry and terminator,
//! the control-flow walk and the per-instruction dispatch. The allocation hands
//! out consecutive virtual temp ids, the invariant the register allocator's
//! wide-def aliasing assumes.
//!
//! The instruction bodies, the constant materialization, the VS vertex fetch,
//! the FS interpolation, the textures, the exports, the ALU ops and the control
//! flow are later slices. Until they land, every instruction the dispatch does
//! not skip is rejected with a [`Select`] reason, so a single-block shader whose
//! instructions are all skips still selects into a program ending in
//! `s_endpgm`, and the pipeline and the C bridge remain provable end to end.
//! The NIR traversal and cast helpers live in the crate-private `nir` module.

use lg1xx_compiler_core::ir::{Instruction, Opcode, Operand, Program, RegClass, Term};
use lg1xx_nir_bindings::generated::{
    mesa_shader_stage_MESA_SHADER_FRAGMENT, nir_alu_instr, nir_block, nir_cf_node,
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
    nir_intrinsic_op_nir_intrinsic_load_vertex_id, nir_op, nir_op_nir_op_vec2, nir_op_nir_op_vec4,
    nir_shader, nir_texop,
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
        }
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

    /// Append an instruction with default operands to the current block, the
    /// C++ `Isel::append` (`:339`). Later slices set `dst`, `src` and `aux` on
    /// the instruction they append. This skeleton only appends opcodes.
    fn append(&mut self, opcode: Opcode) {
        // INFALLIBLE: callers set cur_block from Program::add_block before
        // appending, and add_block keeps blocks non-empty, so the index is in
        // range. A Default Isel has an empty program and must run add_block
        // before its first append.
        self.prog.blocks[self.cur_block]
            .instructions
            .push(Instruction {
                opcode,
                ..Instruction::new()
            });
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
/// bodies, the constant materialization, the VS vertex fetch, the FS
/// interpolation, the textures, the exports, the ALU ops and the control flow
/// land in later slices. Until they do, every instruction the dispatch does not
/// skip is rejected with a [`Select`] reason, so a single-block shader whose
/// instructions are all skips still selects into a program ending in
/// `s_endpgm`.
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
/// that lands later.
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
        alu_fixture, block, entrypoint_shader, instr, intrinsic_fixture, leak_with, tex_fixture,
        wire_empty, wire_forward,
    };
    use lg1xx_nir_bindings::generated::{
        nir_cf_node_type_nir_cf_node_if, nir_if, nir_instr_type_nir_instr_type_call,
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
        nir_op_nir_op_fadd, nir_op_nir_op_vec2, nir_op_nir_op_vec3, nir_op_nir_op_vec4, nir_shader,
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
        // load_const, undef, deref and jump emit nothing in the block walk, the
        // constant materialization lands with the constant slice.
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
}
