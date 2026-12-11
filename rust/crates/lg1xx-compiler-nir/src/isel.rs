//! NIR to semantic IR instruction selection.
//!
//! This module ports the C++ `lg1xx_aco_isel.cpp` `select_nir` walk, the NIR to
//! semantic IR lowering for the VS and FS stages (`RUST_PORT.md` 6.2). The walk
//! is large and lands incrementally from unit 13d. The slices so far lay the
//! walk skeleton: the [`Isel`] compilation context with its virtual temp
//! allocation, the reason-carrying [`Select`] error, the `select_nir` entry
//! and terminator, the control-flow walk and the per-instruction dispatch.
//! The constant collection that fills the pool and the materialization
//! machinery, the VS vertex fetch with its `load_vertex_id` and attribute
//! pre-scans, the fetch emission and the scalar mov alias dispatch, landed in
//! earlier slices, along with the FS texture sampling, the exports with the
//! `store_output` EXP emission, its target mapping and the two export knobs,
//! and the constant collection wired into the walk as pass 1 ahead of the
//! control-flow walk. The allocation hands out consecutive virtual temp ids,
//! the invariant the register allocator's wide-def aliasing assumes.
//!
//! The if and loop control flow, the regular ALU single-op mappings and the
//! ALU lowering sequences have landed. Every instruction the dispatch does
//! not accept is rejected with a [`Select`] reason, so a single-block shader
//! whose instructions are all skips still selects into a program ending in
//! `s_endpgm`, and the pipeline and the C bridge remain provable end to end.
//! The NIR traversal and cast helpers live in the crate-private `nir` module.

use lg1xx_compiler_core::ir::{
    Instruction, Opcode, Operand, Program, RegClass, SpecialReg, Term, Terminator,
};
use lg1xx_nir_bindings::generated::{
    gl_varying_slot_VARYING_SLOT_POS, gl_varying_slot_VARYING_SLOT_PSIZ,
    gl_varying_slot_VARYING_SLOT_VAR0, mesa_shader_stage_MESA_SHADER_FRAGMENT, nir_alu_instr,
    nir_alu_src, nir_block, nir_cf_node, nir_cf_node_type_nir_cf_node_block,
    nir_cf_node_type_nir_cf_node_if, nir_cf_node_type_nir_cf_node_loop, nir_def, nir_function_impl,
    nir_if, nir_instr, nir_instr_type, nir_instr_type_nir_instr_type_alu,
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
    nir_intrinsic_op_nir_intrinsic_load_input,
    nir_intrinsic_op_nir_intrinsic_load_interpolated_input,
    nir_intrinsic_op_nir_intrinsic_load_uniform, nir_intrinsic_op_nir_intrinsic_load_vertex_id,
    nir_intrinsic_op_nir_intrinsic_store_output, nir_intrinsic_op_nir_intrinsic_terminate_if,
    nir_jump_type_nir_jump_break, nir_loop, nir_op, nir_op_nir_op_b2f32, nir_op_nir_op_bcsel,
    nir_op_nir_op_f2i32, nir_op_nir_op_f2u32, nir_op_nir_op_fabs, nir_op_nir_op_fadd,
    nir_op_nir_op_fceil, nir_op_nir_op_fcos, nir_op_nir_op_fdiv, nir_op_nir_op_fdot3,
    nir_op_nir_op_feq, nir_op_nir_op_feq32, nir_op_nir_op_fexp2, nir_op_nir_op_ffloor,
    nir_op_nir_op_ffma, nir_op_nir_op_ffract, nir_op_nir_op_fge, nir_op_nir_op_fge32,
    nir_op_nir_op_flog2, nir_op_nir_op_flrp, nir_op_nir_op_flt, nir_op_nir_op_flt32,
    nir_op_nir_op_fmax, nir_op_nir_op_fmin, nir_op_nir_op_fmod, nir_op_nir_op_fmul,
    nir_op_nir_op_fneg, nir_op_nir_op_fneu, nir_op_nir_op_fneu32, nir_op_nir_op_fpow,
    nir_op_nir_op_frcp, nir_op_nir_op_frem, nir_op_nir_op_frsq, nir_op_nir_op_fsat,
    nir_op_nir_op_fsign, nir_op_nir_op_fsin, nir_op_nir_op_fsqrt, nir_op_nir_op_fsub,
    nir_op_nir_op_ftrunc, nir_op_nir_op_i2f32, nir_op_nir_op_iadd, nir_op_nir_op_iand,
    nir_op_nir_op_ieq, nir_op_nir_op_ieq32, nir_op_nir_op_ige, nir_op_nir_op_ige32,
    nir_op_nir_op_ilt, nir_op_nir_op_ilt32, nir_op_nir_op_ine, nir_op_nir_op_ine32,
    nir_op_nir_op_ior, nir_op_nir_op_ishl, nir_op_nir_op_ishr, nir_op_nir_op_isign,
    nir_op_nir_op_ixor, nir_op_nir_op_mov, nir_op_nir_op_u2f32, nir_op_nir_op_uge,
    nir_op_nir_op_uge32, nir_op_nir_op_ult, nir_op_nir_op_ult32, nir_op_nir_op_ushr,
    nir_op_nir_op_vec2, nir_op_nir_op_vec4, nir_phi_instr, nir_shader, nir_tex_instr, nir_texop,
    nir_texop_nir_texop_tex, nir_texop_nir_texop_txb, nir_texop_nir_texop_txf,
    nir_texop_nir_texop_txl, pipe_format_PIPE_FORMAT_R32_FLOAT,
    pipe_format_PIPE_FORMAT_R32G32_FLOAT, pipe_format_PIPE_FORMAT_R32G32B32_FLOAT,
    pipe_format_PIPE_FORMAT_R32G32B32A32_FLOAT,
};

use crate::divergence;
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

/// The default register the VS vertex index materializes into for the
/// multi-attribute fetch path, the C++ `c.vs_attr_vaddr` initial value (`:270`).
/// The attribute pre-scan moves it past the dest ranges when a non-final fetch
/// would clobber it. The closed-source 3attr golden uses v7 and the 2attr-vec2
/// path reuses `vs_attr_vbase[1]`. Ported from `lg1xx_aco_isel.cpp:270`.
const VS_ATTR_VADDR_DEFAULT: u32 = 7;

/// The VS vertex id and the fetch-dest base VGPR, the hardware-ABI v0. The
/// closed-source VS vertex fetch reads the vertex id from v0 and adds the
/// vertex offset, and the phaseR zero-materialization workaround in
/// `emit_const_body` lands a zero constant in v0 as a raw fixed operand, the
/// `RUST_PORT.md` 6.2 phaseR v0 watch item this constant names. Ported from
/// `lg1xx_aco_isel.cpp:1098` and `:445`.
const VS_VERTEX_ID_VGPR: u32 = 0;

/// The VBO SRD descriptor pointer SGPR pair base, the hardware-ABI s[8:9], a
/// 64-bit live-in the SMEM base pair reads. The VS fetch loads the VBO SRD
/// through it. Ported from `lg1xx_aco_isel.cpp:1099` and `:1191`.
const VS_VBO_SRD_SGPR: u32 = 8;

/// The vertex offset SGPR, the hardware-ABI s10, added to the vertex id to form
/// the fetch index. Ported from `lg1xx_aco_isel.cpp:1197`.
const VS_VERTEX_OFFSET_SGPR: u32 = 10;

/// The attr0 SRD destination register, the hardware-ABI s[0:3], the first SRD
/// pair the fetch prologue loads. The single-attribute and multi-attribute
/// paths both land attr0's SRD here. Ported from `lg1xx_aco_isel.cpp:1190` and
/// `:1240`.
const VS_ATTR0_SRD_SGPR: u32 = 0;

/// The SRD pair base that overwrites the s[8:9] sbase live-in, the hardware-ABI
/// s[8:11]. The attribute pre-scan assigns it to attr2 and beyond on the layout
/// that reuses the sbase chain, and the multi-attribute fetch defers its
/// `s_load_dwordx4` until after the `v_add_u32` that reads the s10 vertex
/// offset, else the SRD write clobbers the offset and the vertex index goes
/// wrong. Ported from `lg1xx_aco_isel.cpp:1250` and `:1272`.
const VS_SRD_REUSE_SBASE_SGPR: u32 = 8;

/// The FS interpolation parameter SGPR, the hardware-ABI s9, the source of the
/// `s_mov_b32 m0, s9` that loads the interpolation parameter register `m0`. The
/// closed-source `fs_text.bin` reads s9 (slot 109, driver-set to 0) rather than
/// an immediate 0, the two semantically equivalent but the s9 form is the
/// byte-identical one, so `emit_m0_setup` uses s9. Ported from
/// `lg1xx_aco_isel.cpp:721`.
const FS_INTERP_PARAM_SGPR: u32 = 9;

/// The first FS barycentric interpolation result VGPR, the hardware-ABI v2. The
/// FS barycentric coords I and J are the fixed v0 and v1, read implicitly by
/// `v_interp_p1`/`v_interp_p2` through the p10/p20 slots, so `emit_interp`
/// raises `next_vgpr` to this base to keep the allocator off v0/v1 and land the
/// interpolation results at v2/v3, the closed-source `fs_text.bin` layout. The
/// v0/v1 barycentric constants themselves land with the export slice, which
/// reads them as fixed `src[0..1]` operands. Ported from
/// `lg1xx_aco_isel.cpp:994`.
const FS_INTERP_RESULT_VGPR: u32 = 2;

/// The FS texture descriptor table pointer, the hardware-ABI s[6:7] (driver slot
/// 106/107), the base the texture SRD content loads read from. Ported from
/// `lg1xx_aco_isel.cpp:796`.
const FS_DESC_TABLE_SGPR: u32 = 6;
/// The FS image SRD content base, the hardware-ABI s[8:15], where the unit-0
/// `s_load_dwordx8` lands the 8-dword image SRD the MIMG reads as srsrc=s8. The
/// closed-source `fs_text.bin` MIMG reads SRD content, not an SRD VA pointer.
/// Ported from `lg1xx_aco_isel.cpp:795`, `:1721`.
const FS_IMAGE_SRD_SGPR: u32 = 8;
/// The FS sampler SRD content base, the hardware-ABI s[0:3], where the
/// `s_load_dwordx4` lands the 4-dword sampler SRD the MIMG reads as ssamp=s0.
/// Ported from `lg1xx_aco_isel.cpp:800`, `:1722`.
const FS_SAMPLER_SRD_SGPR: u32 = 0;
/// The uniform virtual-address base, the hardware-ABI s[4:5], the descriptor
/// pair the uniform `s_load_dwordx4` reads its base from. The C++
/// `emit_uniform_load` uses it as the load sbase (`lg1xx_aco_isel.cpp:1398`).
/// The T-FS-UBO-FIX knob defaults on, so the FS exec save moves to
/// [`FS_EXEC_SAVE_HI_SGPR`] and leaves s[4:5] to this uniform base. Ported from
/// `lg1xx_aco_isel.cpp:1398`.
const UNIFORM_BASE_SGPR: u32 = 4;
/// The low FS exec save base, the hardware-ABI s[4:5], where the WQM prologue
/// saves exec and the MIMG epilogue restores it when the UBO fix and the MIMG
/// exec knob are both off. The T-FS-UBO-FIX knob defaults on, so a plain
/// compile uses [`FS_EXEC_SAVE_HI_SGPR`] instead. Ported from
/// `lg1xx_aco_isel.cpp:1699`, `:3811`.
const FS_EXEC_SAVE_SGPR: u32 = 4;
/// The T-FS-UBO-FIX and T-FS-MIMG-EXEC FS exec save base, the hardware-ABI
/// s[62:63]. s62/63 have no other FIXED use in the tree (s0-3 SRD scratch, s4:5
/// uniform, s6:7 descriptor table, s8:9 VBO SRD, s9 interp, s10 vertex offset,
/// s16 probe), so moving exec there leaves s[4:5] to the FS uniform base. Ported
/// from `lg1xx_aco_isel.cpp:1656`, `:1699`.
const FS_EXEC_SAVE_HI_SGPR: u32 = 62;
/// The MIMG group exec probe SGPR, the hardware-ABI s16, where the MIMG group
/// saves exec before the quad-mask unroll and restores it after. Ported from
/// `lg1xx_aco_isel.cpp:1705`, `:1736`.
const FS_MIMG_PROBE_SGPR: u32 = 16;
/// The FS texture unit stride in the descriptor table, 0x40 bytes, the distance
/// between unit k's image SRD and unit k+1's. Ported from
/// `lg1xx_aco_isel.cpp:789`.
const FS_TEX_UNIT_STRIDE: u32 = 0x40;
/// The sampler SRD offset within one FS texture unit, 0x30 bytes past the unit's
/// image SRD base. Ported from `lg1xx_aco_isel.cpp:790`.
const FS_TEX_SAMPLER_OFFSET: u32 = 0x30;

/// The four exec masks the MIMG group's quad unroll runs, one per 16-lane
/// half-wave quad group, their union covering the wave32. The MIMG group emits
/// four `s_mov_b32 exec, mask` plus `image_sample` pairs, one per mask. Ported
/// from `lg1xx_aco_isel.cpp:1712`.
const FS_MIMG_QUAD_MASKS: [u32; 4] = [0xf000_f000, 0x0f00_0f00, 0x00f0_00f0, 0x000f_000f];

/// The `gl_frag_result` semantic values the FS export target mapping reads, the C++
/// reads them from `compiler/shader_enums.h`, they are not `nir_*` symbols so the
/// bindgen allowlist does not carry them into the checked-in bindings. `COLOR` is
/// `gl_FragColor` and `DATA0` is `gl_FragData[0]`, both map to MRT0 (tgt 0), and a
/// `DATAi` (DATA0 + i) maps to `MRTi`. The FS branch of `emit_store_output` reads
/// them against the `io_semantics` location. Ported from `lg1xx_aco_isel.cpp:2266`
/// to `:2274`, the values at `shader_enums.h:1019` and `:1028`.
const FRAG_RESULT_COLOR: u32 = 2;
/// `pub(crate)` so the B3 legacy walker port in `legacy` shares this one owner
/// of the C `FRAG_RESULT_DATA0` value (`shader_enums.h:1028`) instead of
/// carrying a second copy.
pub(crate) const FRAG_RESULT_DATA0: u32 = 4;

/// Why instruction selection rejected a shader. The C++ `select_nir` returns a
/// bare false. The reasons are a Rust addition so a failure names the
/// unsupported NIR feature (`RUST_PORT.md` 6.2 isel watch item). Each variant
/// cites the C++ rejection point or the unlanded C++ branch it stands in for.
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
    /// The control-flow walk met a shape this slice does not lower, a loop the
    /// canonical shape rejects for example, or an `if` whose condition is not a
    /// uniform mappable compare or whose legs do not fit the MVP. The C++
    /// `select_loop` (`:3364`) and `select_if` (`:3532`) return false for the
    /// shapes they reject, and this variant carries that reject reason in the
    /// port.
    ControlFlow,
    /// An instruction type the walk does not handle, a call for example. The
    /// C++ `select_block` default case (`:3355`).
    UnsupportedInstrType(nir_instr_type),
    /// An intrinsic the walk does not handle. The C++ `select_block` intrinsic
    /// switch default (`:3332`).
    UnsupportedIntrinsic(nir_intrinsic_op),
    /// An ALU op the regular ALU path does not lower, an op the C++ `emit_alu`
    /// (`:2356`) default arm rejects, or a source or component the regular path
    /// or a lowering sequence cannot resolve to an operand.
    UnsupportedAluOp(nir_op),
    /// A texture op this slice does not emit, a bias/lod sample (`txb`, `txl`)
    /// for example. The C++ `emit_tex` (`:1748`) rejects them by default.
    UnsupportedTexOp(nir_texop),
    /// The VS-VTF closed loop is on (`vs_vtf_on`) but the VTF MIMG branch the
    /// C++ `emit_tex` takes under it (`lg1xx_aco_isel.cpp:1802`) has not
    /// landed, so a VS texture sample would otherwise fall through to the FS
    /// single-unit path, whose WQM epilogue, quad unroll and FS SRD offsets are
    /// wrong for a vertex stage. The reject names the gap instead of emitting
    /// them, the branch lands with the VS-VTF slice.
    VsVtfNotLanded,
    /// A register ran out, the C++ `materialize_constants` returns false and
    /// `select_nir` returns false for the "spill unsupported" case the C++ prints
    /// to stderr, this port has no spill so the reason rides the variant. Raised
    /// for example by `Isel::constants_pass` when [`Isel::materialize_constants`]
    /// returns false, which `alloc_vgpr` or its `emit_const_body` causes when the
    /// virtual space runs out, by `Isel::emit_alu` when the mask-pair pool for a
    /// compare that does not defer or the SGPR space for the loop-counter iadd
    /// runs out, by the `bcsel` and `b2f32` selects when `alloc_vgpr` runs out of
    /// virtual VGPR ids, and by the control-flow slice when a phi
    /// pre-registration runs out. The list is illustrative, not exhaustive.
    RegisterExhausted,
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

/// One entry of the value table: a NIR def mapped to the register it lives in,
/// the C++ `ValEntry` (`lg1xx_aco_isel.cpp:192`). `temp` is the temp id in the
/// def's register class, or the physical register number when `fixed` is set.
/// `reg_class` is which register file the temp lives in. `fixed` is true when
/// `temp` is a FIXED hardware-ABI register (the VS fetch dest, the FS interp
/// result) rather than an SSA temp the register allocator assigns. `def` is
/// the def pointer `ctx_val` compares, the C++ `v.def == def` pointer
/// compare.
#[derive(Debug, Clone, Copy)]
struct ValEntry {
    /// The def this entry maps, compared by address in [`Isel::ctx_val`].
    def: *const nir_def,
    /// The temp id in the def's register class, or the physical register
    /// number when `fixed`.
    temp: u32,
    /// Which register file the temp lives in.
    reg_class: RegClass,
    /// True when `temp` is a FIXED physical register, not an SSA temp.
    fixed: bool,
}

/// One FS barycentric interpolation waiting for its `v_interp_p2`, the C++
/// `PendingInterp` (`lg1xx_aco_isel.cpp:205`). `def` is the
/// `load_interpolated_input` def the pair fills, compared by address the way
/// `ctx_val` compares a `ValEntry`. `attr` and `chan` are the varying location
/// and component, the `v_interp_p1`/`p2` aux0/aux1. `phys` is the fixed
/// physical VGPR the result lands in. `p1_emitted` is true once the
/// `v_interp_p1` (the I barycentric, slot 0) is out, so [`Isel::flush_interp_p2`]
/// emits the `v_interp_p2` (the J barycentric, slot 1) that accumulates onto the
/// same dst. The non-textured eager path emits p1 during the walk and leaves
/// this true. The textured-FS diffuse path, a consumer-point deferral past the
/// WQM epilogue and the MIMG, leaves it false and [`Isel::resolve_vgpr_operand`]
/// emits the p1 at the consumer.
#[derive(Debug)]
struct PendingInterp {
    /// The def this interp fills, compared by address in the consumer flush.
    def: *const nir_def,
    /// The varying location, the `v_interp_p1`/`p2` aux0.
    attr: u32,
    /// The varying component, the `v_interp_p1`/`p2` aux1.
    chan: u32,
    /// The fixed physical VGPR the interpolation result lands in.
    phys: u32,
    /// True once the p1 (I barycentric) is emitted, the flush emits the p2.
    p1_emitted: bool,
}

/// The isel compilation context: the virtual temp allocation state and the
/// per-shader state the walk carries. The field names mirror the C++ `Isel`
/// members (`lg1xx_aco_isel.cpp:216`, `:217`, `:222` for the next_ counters,
/// `:241` and `:244` for the vs_ flags, `:230` to `:237` for the fs_ flags), so
/// the shared next_ prefix marks each counter as the next id or base to hand out
/// in its register file, the shared vs_ prefix marks each flag as vertex-shader
/// texture-fetch state, and the shared fs_ prefix marks each flag as
/// fragment-shader texture or interpolation state.
#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "these bools are the independent flags of the C++ Isel context (is_fs, vs_has_tex, vs_vtf_on, vs_fetch_ready, fs_srd_ready, fs_mimg_ready, fs_has_tex and m0_ready), not mutually exclusive states, so a state-machine enum does not fit"
)]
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
    /// The fragment shader's highest enabled color-output ordinal, the C++
    /// `c.fs_last_mrt` (`:229`), `-1` when the `LG1XX_EXP_DONE_LAST_MRT` knob is
    /// off or the FS has no color output. At or above 0, the export done and vm
    /// land only on the EXP whose target equals it, the closed-source
    /// `fls(color-output mask)`, [`fs_last_color_output`] fills it in the
    /// `select_nir` pre-scan.
    fs_last_mrt: i32,
    /// The vertex shader has a texture instruction, the C++ `c.vs_has_tex`
    /// (`:241`), set by the VTF pre-scan.
    vs_has_tex: bool,
    /// The VS-VTF closed loop is on for this compile, the C++ `c.vs_vtf_on`
    /// (`:244`). It raises the mask-pair pool base so the pool cannot clobber
    /// the VTF sampler and image SRDs.
    vs_vtf_on: bool,
    /// The VS vertex-fetch attribute pre-scan state, the C++ `c.vs_attr_*`
    /// (`:260` to `:270`). One entry per distinct `load_input` attribute
    /// location, ascending base order: `vs_attr_bases` the location, the
    /// gallium vertex-element slot, `vs_attr_vbase` the result VGPR base the
    /// fetch dest lands in, `vs_attr_comps` the logical component count,
    /// `vs_attr_conservative` whether the format came from an unknown
    /// `pipe_format` and takes the conservative mapping, and `vs_attr_srd` the
    /// SRD SGPR pair base. `vs_attr_vaddr` is the register the vertex index
    /// materializes into for the multi-attribute path. The pre-scan fills
    /// these, `emit_buffer_load` and `try_alias_fetch_mov` read them.
    vs_attr_bases: Vec<u32>,
    /// The result VGPR base per attribute, the C++ `c.vs_attr_vbase` (`:260`).
    vs_attr_vbase: Vec<u32>,
    /// The logical component count per attribute, the C++ `c.vs_attr_comps`.
    vs_attr_comps: Vec<u32>,
    /// The conservative-format flag per attribute, the C++
    /// `c.vs_attr_conservative`, true when the format is unknown.
    vs_attr_conservative: Vec<bool>,
    /// The SRD SGPR pair base per attribute, the C++ `c.vs_attr_srd`.
    vs_attr_srd: Vec<u32>,
    /// The register the vertex index materializes into, the C++
    /// `c.vs_attr_vaddr` (`:270`), default 7, moved past the dest ranges when
    /// it would be clobbered by a non-final fetch.
    vs_attr_vaddr: u32,
    /// The VS fetch prologue has been emitted once, the C++ `c.vs_fetch_ready`
    /// (`:232`). `emit_buffer_load` emits the SRD loads and buffer loads only
    /// on the first call, then registers each dest.
    vs_fetch_ready: bool,
    /// The constant pool, the C++ `c.consts` (`:272`). `count_constants` fills
    /// it from the `store_output` channels and `materialize_constants` turns it
    /// into `v_mov`/`v_mul` moves. The export slice wires both into the walk,
    /// `select_nir` runs them as pass 1 before the control-flow walk, so a
    /// `store_output` constant value is already materialized when the EXP reads
    /// it instead of materializing on demand after the EXP.
    consts: Vec<ConstEntry>,
    /// The non-inline constant SGPR materializations, the C++ `c.sgpr_consts`
    /// (`:273`), each a `(bits, sgpr temp)` pair. `materialize_const_sgpr`
    /// dedups against it so a non-inline constant is materialized to an SGPR
    /// once and reused.
    sgpr_consts: Vec<(u32, u32)>,
    /// The value table, the C++ `c.vals` (`:274`). Each entry maps a NIR def to
    /// the register it lives in, a `Fixed` hardware-ABI register for the VS
    /// fetch dest and the FS interp result, an SSA temp otherwise. `ctx_val`
    /// looks a def up by pointer and `val_entry_operand` turns an entry into
    /// an `Operand`. The VS vertex fetch and the FS barycentric interpolation
    /// register `Fixed` entries into it, and later consumer slices add more.
    vals: Vec<ValEntry>,
    /// The FS interpolations whose `v_interp_p2` is still pending, the C++
    /// `c.pending_interps` (`:275`). The eager path emits p1 during the walk and
    /// pushes here, [`Isel::flush_interp_p2`] emits the p2 at a consumer. The
    /// textured-FS diffuse deferral lands with the textures slice.
    pending_interps: Vec<PendingInterp>,
    /// The FS interpolation parameter register `m0` has been loaded once, the
    /// C++ `c.m0_ready` (`:223`). [`Isel::emit_m0_setup`] emits
    /// `s_mov_b32 m0, s9` only on the first call.
    m0_ready: bool,
    /// The FS image and sampler SRD content load prologue has been emitted once,
    /// the C++ `c.fs_srd_ready` (`:230`). [`Isel::emit_fs_srd`] emits the unit-0
    /// `s_load_dwordx8` and `s_load_dwordx4` only on the first call.
    fs_srd_ready: bool,
    /// The FS WQM epilogue and the 4x MIMG quad unroll have been emitted once,
    /// the C++ `c.fs_mimg_ready` (`:231`). [`Isel::emit_fs_mimg_group`] emits
    /// them only on the first call, the single-texture path emits one group.
    fs_mimg_ready: bool,
    /// The fragment shader has a texture instruction, the C++ `c.fs_has_tex`
    /// (`:236`), set by the textured-FS prologue. A non-texture-coordinate
    /// interpolation (a diffuse) is then fully deferred past the WQM epilogue
    /// and the MIMG, landing on v0.
    fs_has_tex: bool,
    /// The FS texture-coordinate interpolation defs, the C++ `c.tex_coord_defs`
    /// (`:237`). The textured-FS prologue registers the `load_interpolated_input`
    /// defs that feed the 2D coord through [`resolve_interp_def`], and
    /// [`Isel::is_tex_coord`] reads them so [`Isel::emit_interp`] tells a texture
    /// coord (eager p1) from a diffuse (deferred p1 and p2).
    tex_coord_defs: Vec<*const nir_def>,
    /// The compare defs deferred to their condition-slot consumer, the C++
    /// `c.deferred_cmp_defs` (`:285`). A compare whose sole consumer is a
    /// `bcsel`, `b2f32` or `terminate_if` condition slot is not emitted at its
    /// own position. [`Isel::emit_alu`] records its def here and
    /// [`Isel::emit_mask_to_vcc`] emits the `v_cmp` at the consumer, writing the
    /// mask adjacent to the consumer so a later instruction cannot clobber it.
    /// Compared by address, the way [`Isel::ctx_val`] compares a `ValEntry`.
    deferred_cmp_defs: Vec<*const nir_def>,
    /// The loop uniform chain def set, the C++ `c.loop_uniform_defs`
    /// (`lg1xx_aco_isel.cpp:280`): the header phis classified as SGPR and the
    /// `iadd` defs feeding their latch edges. [`Isel::emit_alu`] emits `s_add_i32`
    /// for an `iadd` whose def is in this set, while a plain single-block shader's
    /// `iadd` is unmarked and lowers as `v_add_u32` through the regular ALU path.
    /// Compared by address, the same way
    /// [`Isel::ctx_val`] compares a `ValEntry`.
    loop_uniform_defs: Vec<*const nir_def>,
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
            fs_last_mrt: -1,
            vs_has_tex: false,
            vs_vtf_on: false,
            vs_attr_bases: Vec::new(),
            vs_attr_vbase: Vec::new(),
            vs_attr_comps: Vec::new(),
            vs_attr_conservative: Vec::new(),
            vs_attr_srd: Vec::new(),
            vs_attr_vaddr: VS_ATTR_VADDR_DEFAULT,
            vs_fetch_ready: false,
            consts: Vec::new(),
            sgpr_consts: Vec::new(),
            vals: Vec::new(),
            pending_interps: Vec::new(),
            m0_ready: false,
            fs_srd_ready: false,
            fs_mimg_ready: false,
            fs_has_tex: false,
            tex_coord_defs: Vec::new(),
            deferred_cmp_defs: Vec::new(),
            loop_uniform_defs: Vec::new(),
        }
    }
}

/// The bit patterns of the eight inline floats `is_inline_const` accepts,
/// `±0.5`, `±1.0`, `±2.0`, `±4.0`. The C++ reinterprets the bits as a float and
/// compares against these values, but the workspace lints deny strict float
/// comparison, and each value has a unique bit pattern, so comparing the
/// patterns directly is equivalent. `pub(crate)` so the B3 legacy walker port in
/// `legacy` shares this one owner of the eight inline-float bit patterns.
pub(crate) const INLINE_FLOAT_BITS: [u32; 8] = [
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
/// bit-preserving two's-complement reinterpretation. `pub(crate)` so the B3
/// legacy walker port in `legacy` shares this one owner of the bit cast.
#[must_use]
pub(crate) fn const_bits_to_i32(bits: u32) -> i32 {
    i32::from_ne_bytes(bits.to_ne_bytes())
}

/// The signed value of `bits` when it lies in the inline integer immediate
/// range `[-16, 64]`, else `None`. `lg1xx_aco_isel.cpp` writes the range
/// `s >= -16 && s <= 64` in both `is_inline_const` (`:370`) and
/// `const_operand` (`:384`), so this port gives the range one owner. `pub(crate)`
/// so the B3 legacy walker port in `legacy` shares this one owner of the range.
#[must_use]
pub(crate) fn inline_int_value(bits: u32) -> Option<i32> {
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
/// the non-inline branch of `emit_const_body` (which both
/// `materialize_const_vgpr` and `materialize_constants` call) and from the
/// non-inline or zero branch of `materialize_tex_const_coord`, and its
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
/// is acyclic, so it terminates. `pub(crate)` so the B3 legacy walker port in
/// `legacy` shares this one owner of the constant fold (the C reference carries
/// the same fold twice, `lg1xx_compiler.c:415` and `lg1xx_aco_isel.cpp:343`,
/// byte-identical).
pub(crate) fn def_const_bits(def: &nir_def, c: u32) -> Option<u32> {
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

/// The logical component count of a vertex attribute `pipe_format`, the C++
/// `src_format_comps` (`lg1xx_aco_isel.cpp:3005`). The four float formats map
/// one to one, R32 to 1, R32G32 to 2, R32G32B32 to 3 and R32G32B32A32 to 4, and
/// an unknown format returns 0, which the attribute pre-scan falls back to
/// `max(component)+1` with the conservative fetch mapping. Ported from
/// `lg1xx_aco_isel.cpp:3005`.
#[expect(
    non_upper_case_globals,
    reason = "the pipe_format constants come from bindgen and keep the C lowercase names, and the match arms mirror the C++ src_format_comps mappings (lg1xx_aco_isel.cpp:3005), so the pattern names stay lowercase to match both"
)]
#[must_use]
fn src_format_comps(fmt: u32) -> u32 {
    match fmt {
        pipe_format_PIPE_FORMAT_R32_FLOAT => 1,
        pipe_format_PIPE_FORMAT_R32G32_FLOAT => 2,
        pipe_format_PIPE_FORMAT_R32G32B32_FLOAT => 3,
        pipe_format_PIPE_FORMAT_R32G32B32A32_FLOAT => 4,
        _ => 0,
    }
}

/// The MUBUF fetch format opcode for a logical component count, the C++
/// `buffer_load_format_for_comps` (`lg1xx_aco_isel.cpp:1039`). With a known
/// format, 1 maps to `buffer_load_format_x`, 2 to `xy`, 3 and 4 to `xyzw` (the
/// closed-source vec3 uses xyzw with w=1.0 padding), and an unknown count falls
/// back to `xy`. With the conservative flag set, the format was unknown, 1 maps
/// to x, 3 to xyzw, and everything else, including the ambiguous 4, to xy,
/// because st/mesa pads a vec2 or vec3 input to component 3, so a 4 cannot be
/// read as a vec4 without degenerating the geometry. Ported from
/// `lg1xx_aco_isel.cpp:1039`.
#[must_use]
fn buffer_load_format_for_comps(ncomp: u32, conservative: bool) -> Opcode {
    if conservative {
        match ncomp {
            1 => Opcode::BufferLoadFormatX,
            3 => Opcode::BufferLoadFormatXyzw,
            _ => Opcode::BufferLoadFormatXy,
        }
    } else {
        match ncomp {
            1 => Opcode::BufferLoadFormatX,
            3 | 4 => Opcode::BufferLoadFormatXyzw,
            _ => Opcode::BufferLoadFormatXy,
        }
    }
}

/// The number of consecutive VGPRs a fetch writes for a logical component count,
/// the C++ `buffer_load_format_width` (`lg1xx_aco_isel.cpp:1070`), paired with
/// the format opcode. A vec3 has a logical count of 3 but writes 4 registers,
/// which the VADDR overlap check and the multi-attribute serialization rule read.
/// Ported from `lg1xx_aco_isel.cpp:1070`.
#[must_use]
fn buffer_load_format_width(ncomp: u32, conservative: bool) -> u32 {
    if conservative {
        match ncomp {
            1 => 1,
            3 => 4,
            _ => 2,
        }
    } else {
        match ncomp {
            1 => 1,
            3 | 4 => 4,
            _ => 2,
        }
    }
}

/// Whether an opcode is a VOP3 float ALU op whose src0 slot does not accept
/// inline constants, so [`Isel::materialize_src0_inline`] moves an inline src0
/// out of the slot with a `v_mov_b32` into a fresh VGPR first. The closed-source
/// capture has no inline src0 on these float ALU ops, so the port materializes
/// them to match the C++. Integer, select and shift ops allow src0 inline and
/// stay out of this set. One owner for the float src0
/// list, read by the materialization and pinned against the C++ list by the
/// `op_src0_is_register_only_pins_the_cxx_float_src0_list` test. Ported from the
/// float case list of `lg1xx_aco_isel.cpp` `materialize_src0_inline` (`:636`).
#[must_use]
fn op_src0_is_register_only(op: Opcode) -> bool {
    matches!(
        op,
        Opcode::VAddF32
            | Opcode::VSubF32
            | Opcode::VMulF32
            | Opcode::VMinF32
            | Opcode::VMaxF32
            | Opcode::VMacF32
            | Opcode::VMadF32
            | Opcode::VFmaF32
            | Opcode::VSqrtF32
            | Opcode::VRcpF32
            | Opcode::VFractF32
            | Opcode::VTruncF32
            | Opcode::VCeilF32
            | Opcode::VFloorF32
            | Opcode::VExpF32
            | Opcode::VLogF32
            | Opcode::VRsqF32
            | Opcode::VSinF32
            | Opcode::VCosF32
    )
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

    /// Look up a def in the value table, the C++ `ctx_val` (`:692`), a linear
    /// pointer-compare scan over `vals`. Returns the entry whose stored def is
    /// the same address as `def`, or `None` on a miss. The C++ compares
    /// `v.def == def`, this compares the pointers with `std::ptr::eq`, the same
    /// address equality. `RUST_PORT.md` 6.2 names a dense `Vec` indexed by
    /// `nir_def.index` as the target, but the hand-built fixtures carry no def
    /// index, so this keeps the C++ linear scan and records the dense form as a
    /// deferred optimization.
    #[must_use]
    fn ctx_val(&self, def: &nir_def) -> Option<&ValEntry> {
        self.vals
            .iter()
            .find(|entry| std::ptr::eq(entry.def, std::ptr::from_ref(def)))
    }

    /// Whether a def is in the loop uniform chain, the C++
    /// `def_is_loop_uniform` (`lg1xx_aco_isel.cpp:287`), a linear pointer-compare
    /// scan over `loop_uniform_defs`.
    #[must_use]
    fn def_is_loop_uniform(&self, d: &nir_def) -> bool {
        self.loop_uniform_defs
            .iter()
            .any(|&x| std::ptr::eq(x, std::ptr::from_ref(d)))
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

    /// Materialize the zero constant into a fresh VGPR through an SGPR, the
    /// degenerate path taken when no finite register is available as the
    /// `v_mul_f32` src0, the fmin/fmax case where both operands are inline
    /// constants.
    /// `s_mov_b32` carries the 32-bit literal 0, then `v_mov_b32` moves it into a
    /// VGPR. Returns `None` when a virtual register runs out. Ported from
    /// `lg1xx_aco_isel.cpp` `materialize_zero_via_sgpr` (`:549`).
    fn materialize_zero_via_sgpr(&mut self) -> Option<Operand> {
        let sgpr = self.materialize_const_sgpr(0)?;
        let vgpr = self.alloc_vgpr()?;
        let mov = self.append(Opcode::VMovB32);
        mov.dst = Operand::Temp {
            id: vgpr,
            class: RegClass::Vgpr,
        };
        mov.src[0] = Operand::Temp {
            id: sgpr,
            class: RegClass::Sgpr,
        };
        Some(Operand::Temp {
            id: vgpr,
            class: RegClass::Vgpr,
        })
    }

    /// Materialize the zero constant `0.0f` into a VGPR as `v_mul_f32 v, finite,
    /// 0`, src1 the inline 0. Never `v_mov_b32 v, 0`, the inline 0 in src0 is
    /// skipped by the hardware (phaseR), leaving `v` unwritten. `finite` must be a
    /// known-finite register, else inf times 0 is NaN. When `finite` is not a
    /// register, the both-inline-constants case, this routes to
    /// [`Isel::materialize_zero_via_sgpr`]. Returns `None` when a virtual register
    /// runs out. Ported from `lg1xx_aco_isel.cpp` `materialize_zero_vgpr` (`:571`).
    fn materialize_zero_vgpr(&mut self, finite: Operand) -> Option<Operand> {
        if !matches!(finite, Operand::Temp { .. } | Operand::Fixed { .. }) {
            return self.materialize_zero_via_sgpr();
        }
        let vgpr = self.alloc_vgpr()?;
        let mul = self.append(Opcode::VMulF32);
        mul.dst = Operand::Temp {
            id: vgpr,
            class: RegClass::Vgpr,
        };
        mul.src[0] = finite;
        mul.src[1] = Operand::ImmI32(0);
        Some(Operand::Temp {
            id: vgpr,
            class: RegClass::Vgpr,
        })
    }

    /// Materialize an inline-constant src0 into a VGPR for the VOP3 float ALU
    /// ops, whose src0 slot does not accept inline constants (the closed-source
    /// capture has none, plus the phaseR finding that inline 0 in src0 skips the
    /// whole wave). Integer, select and shift ops allow src0 inline, so this
    /// returns unchanged for them. Inline 0 is left to
    /// [`Isel::materialize_zero_vgpr`], which the regular ALU path routes to it.
    /// Returns `None` when a virtual register runs out. Ported from
    /// `lg1xx_aco_isel.cpp` `materialize_src0_inline` (`:636`).
    fn materialize_src0_inline(&mut self, op: Opcode, src0: &mut Operand) -> Option<()> {
        if !matches!(*src0, Operand::ImmI32(_) | Operand::ImmF32(_)) {
            return Some(());
        }
        if matches!(*src0, Operand::ImmI32(0)) {
            return Some(());
        }
        if !op_src0_is_register_only(op) {
            return Some(());
        }
        let vgpr = self.alloc_vgpr()?;
        let mov = self.append(Opcode::VMovB32);
        mov.dst = Operand::Temp {
            id: vgpr,
            class: RegClass::Vgpr,
        };
        mov.src[0] = *src0;
        *src0 = Operand::Temp {
            id: vgpr,
            class: RegClass::Vgpr,
        };
        Some(())
    }

    /// Materialize -inf into a VGPR through the constant pool, the third source
    /// of the 0x10B0 max family (fmax, fabs, fsat), where -inf is max's identity
    /// element. The pool holds at most one -inf VGPR per shader, shared by every
    /// max-family emission point, so the cost does not grow with the number of
    /// uses. Returns `None` when a virtual register runs out. Ported from
    /// `lg1xx_aco_isel.cpp` `materialize_neg_inf_vgpr` (`:620`).
    fn materialize_neg_inf_vgpr(&mut self) -> Option<Operand> {
        let vgpr = self.materialize_const_vgpr(0xff80_0000)?;
        Some(Operand::Temp {
            id: vgpr,
            class: RegClass::Vgpr,
        })
    }

    /// Materialize +inf or -inf into a VGPR, the med3 third operand of fmin, as
    /// `s_mov_b32 s, <inf literal>` (SOP1 allows the literal) then
    /// `v_mov_b32 v, s`. The SGPR goes through
    /// [`Isel::materialize_const_sgpr`]'s per-shader cache, the VGPR is fresh
    /// each call. `positive` picks 0x7f800000, else 0xff800000. Returns `None`
    /// when a virtual register runs out. Ported from `lg1xx_aco_isel.cpp`
    /// `materialize_inf_vgpr` (`:590`).
    fn materialize_inf_vgpr(&mut self, positive: bool) -> Option<Operand> {
        let bits = if positive { 0x7f80_0000 } else { 0xff80_0000 };
        let sgpr = self.materialize_const_sgpr(bits)?;
        let vgpr = self.alloc_vgpr()?;
        let mov = self.append(Opcode::VMovB32);
        mov.dst = Operand::Temp {
            id: vgpr,
            class: RegClass::Vgpr,
        };
        mov.src[0] = Operand::Temp {
            id: sgpr,
            class: RegClass::Sgpr,
        };
        Some(Operand::Temp {
            id: vgpr,
            class: RegClass::Vgpr,
        })
    }

    /// Materialize a float ALU (VOP3) src0 the hardware does not accept as an
    /// inline constant, the multi-instruction-sequence twin of the regular
    /// path's src0 tail. Inline 0 becomes [`Isel::materialize_zero_vgpr`]'s
    /// `v_mul_f32` zero, any other inline becomes a `v_mov_b32` into a fresh
    /// VGPR, and a non-inline constant is already an SGPR from
    /// [`Isel::resolve_src`], which the VOP3 src0 slot allows. Returns `None`
    /// when a virtual register runs out. Ported from `lg1xx_aco_isel.cpp`
    /// `materialize_float_alu_src0` (`:684`).
    fn materialize_float_alu_src0(&mut self, src0: &mut Operand) -> Option<()> {
        if matches!(*src0, Operand::ImmI32(0)) {
            *src0 = self.materialize_zero_vgpr(Operand::Fixed {
                phys: 0,
                class: RegClass::Vgpr,
            })?;
            return Some(());
        }
        self.materialize_src0_inline(Opcode::VMulF32, src0)
    }

    /// Pass 1b: sort the constant pool by `(uses ascending, bits ascending)` so
    /// the emission order is deterministic, then materialize each entry with
    /// `emit_const_body`. Returns false when a virtual register runs out.
    /// Ported from `lg1xx_aco_isel.cpp` `materialize_constants` (`:2924`). The
    /// producer that fills the pool, [`Isel::count_constants`], and its wiring
    /// into the walk land with the export slice, [`select_nir`] runs both as
    /// pass 1 before the control-flow walk.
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

    /// Pass 1 of the constant collection, the C++ runs `count_constants` and
    /// `materialize_constants` inline in `select_nir`
    /// (`lg1xx_aco_isel.cpp:4068`). A `store_output` constant value must be
    /// materialized before `emit_store_output` resolves its sources, the
    /// on-demand materialization would append the move after the EXP and read a
    /// register the move has not written yet. The C++ false return, a virtual
    /// register ran out, becomes the [`Select::RegisterExhausted`] reject.
    /// [`materialize_phi_edge_constants`] runs after this pass in `select_nir`
    /// and reads the in-crate divergence analysis, not an extern. This extraction
    /// from `select_nir` exists so the exhaustion mapping is testable against a
    /// seeded [`Isel`], which `select_nir`'s own entry cannot seed.
    fn constants_pass(&mut self, func_impl: &nir_function_impl) -> Result<(), Select> {
        self.count_constants(func_impl);
        if !self.materialize_constants() {
            return Err(Select::RegisterExhausted);
        }
        Ok(())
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
    /// block of the CF tree with `nir_foreach_block` (`nir.h:5205`), and this
    /// walks the full CF tree with `nir::iter_blocks` to match its scope, so a
    /// `store_output` inside an if or loop body still contributes.
    pub fn count_constants(&mut self, func_impl: &nir_function_impl) {
        for block in nir::iter_blocks(func_impl) {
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
                    // The store_output row maps WRITE_MASK to a nonzero slot, so
                    // this reads Some. The accessor carries the u32 bit pattern,
                    // so a negative value reads as its pattern. The continue is
                    // defensive for an unmapped flag.
                    continue;
                };
                let Some(component) = nir::intrinsic_component(intr) else {
                    // The store_output row maps COMPONENT to a nonzero slot, so
                    // this reads Some. The accessor carries the u32 bit pattern,
                    // so a negative value reads as its pattern. The continue is
                    // defensive for an unmapped flag.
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
    /// (`nir_foreach_block`, `nir.h:5205`), and this walks the full CF tree with
    /// [`nir::iter_blocks`] to match its scope, so a `nir_tex` inside an if or
    /// loop body still raises the pool base. The VTF sampler SRD lands
    /// at s[16:19] and the image SRD at s[24:31], so a mask-pair pool starting
    /// at s18 overlaps both. The base rises to s32, above both (`:3942`). The
    /// default path with VTF off keeps the base at [`MASK_PAIR_POOL_BASE`]. The
    /// C++ also emits the FS SRD load here (`:3943`). That emission lands with
    /// the VS-VTF slice, and this skeleton only raises the base.
    fn prescan_vtf(&mut self, func_impl: &nir_function_impl) {
        for block in nir::iter_blocks(func_impl) {
            for instr in nir::iter_instrs(block) {
                if instr.type_ == nir_instr_type_nir_instr_type_tex {
                    self.vs_has_tex = true;
                }
            }
        }
        self.vs_vtf_on = self.vs_has_tex;
        if self.vs_vtf_on {
            self.next_mask_pair = 32;
        }
    }

    /// Pre-scan reserve v0 for the VS vertex id, the C++ `load_vertex_id`
    /// pre-scan (`lg1xx_aco_isel.cpp:3873`). For a non-fragment stage, each
    /// `load_vertex_id` registers its def in the value table at v0 and raises
    /// `next_vgpr` to 1, so the register allocator never hands v0 out as a temp.
    /// The stage guard keeps an FS `load_vertex_id`, illegal GLSL that
    /// `nir_lower_system_values` can produce, from colliding with the FS
    /// barycentric v0. The C++ registers the vertex id as a non-fixed VGPR
    /// entry, the `ValEntry` `fixed` default, and reserves v0 through the
    /// `next_vgpr` raise. The C++ walks every block of the CF tree with
    /// `nir_foreach_block`, and this walks the full CF tree with
    /// [`nir::iter_blocks`] to match its scope, so a `load_vertex_id` inside an
    /// if or loop body still reserves v0.
    fn prescan_load_vertex_id(&mut self, func_impl: &nir_function_impl) {
        for block in nir::iter_blocks(func_impl) {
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
                if self.is_fs || intr.intrinsic != nir_intrinsic_op_nir_intrinsic_load_vertex_id {
                    continue;
                }
                self.vals.push(ValEntry {
                    def: std::ptr::from_ref(&intr.def),
                    temp: VS_VERTEX_ID_VGPR,
                    reg_class: RegClass::Vgpr,
                    fixed: false,
                });
                self.next_vgpr = 1;
            }
        }
    }

    /// Pre-scan collect the distinct `load_input` attribute locations and lay
    /// out the VS vertex-fetch registers, the C++ attribute pre-scan
    /// (`lg1xx_aco_isel.cpp:3947`). It gathers each `load_input` base with its
    /// `max(component)+1`, sorts the bases ascending (base order is the element
    /// order), then per attribute picks the logical component count from
    /// `attr_src_formats` when a known `pipe_format` is present and falls back
    /// to `maxcomp` with the conservative mapping otherwise, steps the result
    /// VGPR base, and assigns the SRD SGPR pair. The VADDR landing defaults to
    /// v7, or `vs_attr_vbase[1]` for the two-attribute vec2 case, and moves past
    /// the dest ranges when a non-final fetch would clobber it. The C++ runs this
    /// for every stage, and the fetch that reads it is VS-only, so an FS run
    /// computes the table without consuming it. The C++ walks every block of the
    /// CF tree, and this walks the full CF tree with [`nir::iter_blocks`] to match
    /// its scope, so a `load_input` inside an if or loop body still lays out.
    #[expect(
        clippy::too_many_lines,
        reason = "a faithful port of the C++ attribute pre-scan (lg1xx_aco_isel.cpp:3947), one walk that collects the distinct load_input bases, the per-attribute component counts, the vbase steps, the SRD pairs and the VADDR landing, splitting the walk would diverge from the C++ control flow"
    )]
    fn prescan_vs_attributes(&mut self, func_impl: &nir_function_impl, attr_src_formats: &[u32]) {
        let mut bases: Vec<u32> = Vec::new();
        let mut maxcomp: Vec<u32> = Vec::new();
        for block in nir::iter_blocks(func_impl) {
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
                if intr.intrinsic != nir_intrinsic_op_nir_intrinsic_load_input {
                    continue;
                }
                // The C++ reads base and component unchecked and assigns them to
                // uint32_t, a wrapping conversion. The accessor carries the u32
                // bit pattern, so a negative const_index reads as its pattern.
                // The continue is defensive for an unmapped flag.
                let (Some(ibase), Some(icomp)) =
                    (nir::intrinsic_base(intr), nir::intrinsic_component(intr))
                else {
                    continue;
                };
                match bases.iter().position(|&b| b == ibase) {
                    None => {
                        bases.push(ibase);
                        maxcomp.push(icomp + 1);
                    }
                    Some(idx) => {
                        if icomp + 1 > maxcomp[idx] {
                            maxcomp[idx] = icomp + 1;
                        }
                    }
                }
            }
        }
        // Ascending base order is the element order, the C++ bubble sort. The
        // bases are distinct, so any sort by base gives the same order.
        let mut order: Vec<usize> = (0..bases.len()).collect();
        order.sort_by_key(|&i| bases[i]);
        let bases: Vec<u32> = order.iter().map(|&i| bases[i]).collect();
        let maxcomp: Vec<u32> = order.iter().map(|&i| maxcomp[i]).collect();

        let mut vbase = 0_u32;
        for k in 0..bases.len() {
            let mut ncomp = 0_u32;
            let mut conservative = true;
            if let Some(&fmt) = usize::try_from(bases[k])
                .ok()
                .and_then(|i| attr_src_formats.get(i))
            {
                ncomp = src_format_comps(fmt);
                if ncomp != 0 {
                    conservative = false;
                }
            }
            if ncomp == 0 {
                ncomp = maxcomp[k];
            }
            self.vs_attr_bases.push(bases[k]);
            self.vs_attr_vbase.push(vbase);
            self.vs_attr_comps.push(ncomp);
            self.vs_attr_conservative.push(conservative);
            // The SRD SGPR pair. Two attributes use s[12:15] for attr1 when
            // LG1XX_VS_SRD_SGPR is on (default) and s[4:7] otherwise. Four or
            // more use the {0,12,16,20,...} layout when the N4 or allattr knob
            // is on (allattr default on), else attr1 s[12:15] and attr2+ s[8:11].
            let n = bases.len();
            let pk = if n == 2 {
                if k == 0 {
                    0
                } else if vs_srd_sgpr() {
                    12
                } else {
                    4
                }
            } else if n >= 4 && (vs_srd_sgpr_n4() || vs_srd_allattr_sgpr()) {
                if k == 0 {
                    0
                } else if k == 1 {
                    12
                } else {
                    // INFALLIBLE: a shader has far fewer than 2^30 attributes,
                    // so 16 + 4 * (k - 2) stays within u32 and the conversion
                    // cannot fail.
                    u32::try_from(16 + 4 * (k - 2)).unwrap_or(u32::MAX)
                }
            } else if k == 0 {
                0
            } else if k == 1 {
                12
            } else {
                VS_SRD_REUSE_SBASE_SGPR
            };
            self.vs_attr_srd.push(pk);
            vbase += ncomp;
        }

        // The VADDR landing. Default v7, or vs_attr_vbase[1] for the
        // two-attribute vec2 case, moved to the end of the dest ranges when it
        // would fall inside a non-final fetch's dest.
        let mut dest_end = 0_u32;
        for k in 0..self.vs_attr_vbase.len() {
            let e = self.vs_attr_vbase[k]
                + buffer_load_format_width(self.vs_attr_comps[k], self.vs_attr_conservative[k]);
            if e > dest_end {
                dest_end = e;
            }
        }
        let mut vaddr = if self.vs_attr_bases.len() == 2 && self.vs_attr_comps[0] == 2 {
            self.vs_attr_vbase[1]
        } else {
            VS_ATTR_VADDR_DEFAULT
        };
        for k in 0..self.vs_attr_vbase.len().saturating_sub(1) {
            let w = buffer_load_format_width(self.vs_attr_comps[k], self.vs_attr_conservative[k]);
            if vaddr >= self.vs_attr_vbase[k] && vaddr < self.vs_attr_vbase[k] + w {
                vaddr = dest_end;
                break;
            }
        }
        self.vs_attr_vaddr = vaddr;
    }

    /// The result VGPR base for a `load_input` attribute location, the C++
    /// `vs_attr_vbase_of` (`lg1xx_aco_isel.cpp:297`), or `None` when the base is
    /// not in the pre-scan table. The C++ returns `-1` for a miss and
    /// `emit_buffer_load` falls back to `0`, which cannot happen for a valid
    /// shader because every `load_input` base is pre-scanned.
    #[must_use]
    pub fn vs_attr_vbase_of(&self, base: u32) -> Option<u32> {
        self.vs_attr_bases
            .iter()
            .position(|&b| b == base)
            .map(|i| self.vs_attr_vbase[i])
    }

    /// Load the FS interpolation parameter register `m0` from s9 once, the C++
    /// `emit_m0_setup` (`lg1xx_aco_isel.cpp:715`). The closed-source
    /// `fs_text.bin` reads s9 (slot 109, driver-set to 0) rather than an
    /// immediate 0, the two semantically equivalent but the s9 form is the
    /// byte-identical one. Idempotent behind `m0_ready`, and the C++ bool return
    /// is always true, so this is infallible.
    fn emit_m0_setup(&mut self) {
        if self.m0_ready {
            return;
        }
        let ins = self.append(Opcode::SMovB32);
        ins.dst = Operand::Special(SpecialReg::M0);
        ins.src[0] = Operand::Fixed {
            phys: FS_INTERP_PARAM_SGPR,
            class: RegClass::Sgpr,
        };
        self.m0_ready = true;
    }

    /// Emit the FS barycentric interpolation for a `load_interpolated_input`, the
    /// C++ `emit_interp` (`lg1xx_aco_isel.cpp:960`). `v_interp_p1` (the I
    /// barycentric, slot 0) and `v_interp_p2` (the J barycentric, slot 1) both
    /// write the same dst, p2 accumulating onto p1. There are two paths. The
    /// eager path, a non-textured FS or a texture coordinate, emits p1 now, the
    /// dest is a fixed VGPR from v2 (raise `next_vgpr` past the v0/v1 barycentric
    /// hardware inputs), and the dest is registered as a `Fixed` `ValEntry` and a
    /// `PendingInterp` whose `p1_emitted` is set, the `v_interp_p2` deferred to
    /// [`Isel::flush_interp_p2`]. The deferred path, a non-texture-coordinate
    /// interpolation (a diffuse) in a textured FS, emits neither p1 nor p2 now,
    /// the dest is v0 (free after the MIMG byte1=2, the closed-source dc020000),
    /// and the `PendingInterp` carries `p1_emitted` false, so the p1 lands at the
    /// consumer point after the WQM epilogue and the MIMG (3attr FS interpolation
    /// issue B). The texture-coord versus diffuse decision reads
    /// [`Isel::is_tex_coord`].
    ///
    /// # Errors
    ///
    /// [`Select::UnsupportedIntrinsic`] when the stage is not a fragment shader
    /// (the C++ `!is_fs` guard), when `attr` or `chan` overflows the 8-bit
    /// `attr<<2|chan` field, or when the eager result VGPR would reach
    /// [`MAX_REGS`], the three C++ false returns, reported through the one reason
    /// the walk carries for an intrinsic it cannot emit here.
    fn emit_interp(&mut self, intr: &nir_intrinsic_instr) -> Result<(), Select> {
        // The interp is FS-only, it reads the barycentric v0/v1 and m0. Valid
        // NIR never puts a load_interpolated_input in a VS, the C++ guards the
        // stage anyway so illegal NIR cannot silently emit wrong code.
        if !self.is_fs {
            return Err(Select::UnsupportedIntrinsic(intr.intrinsic));
        }
        // D1: an FS flat load_input, a convergent varying nir_opt_varyings
        // promoted to a flat slot, takes the eager p1/p2 and never the deferred
        // path, the deferred results share v0 and p1 is only emitted at the
        // load_interpolated_input consumer point, which does not hold for a flat
        // load. The closed-source same-FS attr4 interpolation also lands first
        // (p1 dw7-8 / p2 dw9-10, before the MIMG).
        let is_flat_load = intr.intrinsic == nir_intrinsic_op_nir_intrinsic_load_input;
        // A textured-FS interpolation that is not a texture coordinate is a
        // diffuse, fully deferred past the WQM epilogue and the MIMG.
        let deferred = self.fs_has_tex && !is_tex_coord(self, &intr.def) && !is_flat_load;
        // The C++ reads base and component unchecked and assigns them to
        // uint32_t, a wrapping conversion (lg1xx_aco_isel.cpp:968). The accessor
        // carries the u32 bit pattern, so a negative const_index reads as its
        // pattern and this wraps like the C++.
        let attr = nir::intrinsic_base(intr).unwrap_or(0);
        let chan = nir::intrinsic_component(intr).unwrap_or(0);
        self.emit_m0_setup();
        // Keep attr and chan within the 8-bit (attr<<2|chan) field.
        if attr > 63 || chan > 3 {
            return Err(Select::UnsupportedIntrinsic(intr.intrinsic));
        }
        let (phys, p1_emitted) = if deferred {
            // The deferred result lands on v0, free after the MIMG byte1=2.
            (0, false)
        } else {
            // v0 and v1 are the FS barycentric I/J hardware inputs, the interp
            // results start at v2, so raise next_vgpr past them and the eager
            // result is a fixed VGPR.
            if self.next_vgpr < FS_INTERP_RESULT_VGPR {
                self.next_vgpr = FS_INTERP_RESULT_VGPR;
            }
            let phys = self.next_vgpr;
            self.next_vgpr += 1;
            if phys >= MAX_REGS {
                return Err(Select::UnsupportedIntrinsic(intr.intrinsic));
            }
            (phys, true)
        };
        let def = std::ptr::from_ref(&intr.def);
        self.pending_interps.push(PendingInterp {
            def,
            attr,
            chan,
            phys,
            p1_emitted,
        });
        self.vals.push(ValEntry {
            def,
            temp: phys,
            reg_class: RegClass::Vgpr,
            fixed: true,
        });
        if p1_emitted {
            let p1 = self.append(Opcode::InterpP1);
            p1.dst = Operand::Fixed {
                phys,
                class: RegClass::Vgpr,
            };
            p1.aux[0] = attr;
            p1.aux[1] = chan;
            p1.aux[2] = 0; // slot 0 = p10 = the I barycentric
        }
        Ok(())
    }

    /// Emit the `v_interp_p2` for every pending interp whose `v_interp_p1` is
    /// already out, the C++ `flush_interp_p2` (`lg1xx_aco_isel.cpp:935`). All p1
    /// precede all p2, the closed-source `p1u,p1v,p2u,p2v` order, so by the time
    /// a consumer reads the accumulated value the J term is in. The C++ returns
    /// true unconditionally, so this is infallible. A fully-deferred interp (a
    /// diffuse, `p1_emitted` false) is left in place for its consumer to emit the
    /// p1 first. The consumers are [`Isel::resolve_vgpr_operand`], which flushes
    /// it for a non-textured FS, and [`Isel::emit_tex`], which flushes the coord
    /// interps' p2 before the MIMG group.
    fn flush_interp_p2(&mut self) {
        let mut i = 0;
        while i < self.pending_interps.len() {
            if self.pending_interps[i].p1_emitted {
                let entry = self.pending_interps.remove(i);
                let p2 = self.append(Opcode::InterpP2);
                p2.dst = Operand::Fixed {
                    phys: entry.phys,
                    class: RegClass::Vgpr,
                };
                p2.aux[0] = entry.attr;
                p2.aux[1] = entry.chan;
                p2.aux[2] = 1; // slot 1 = p20 = the J barycentric
            } else {
                i += 1;
            }
        }
    }

    /// Emit a `load_uniform` as an `s_load_dwordx4` from the s[4:5] uniform base
    /// plus an `s_waitcnt`, the C++ `emit_uniform_load` (`lg1xx_aco_isel.cpp:1370`).
    /// The byte offset is `base * 16`, and under the default-on `LG1XX_UNIFORM_OFF_FIX`
    /// it adds the src[0] column offset as `(base + col) * 16`, falling back to
    /// `base * 16` for a dynamic (non-const) offset, the T-UNIFORM-OFFSET-FIX fix.
    /// The C++ warns once to stderr on the dynamic path, this crate has no stderr
    /// sink so it just falls back. The dest is a fresh SGPR temp quad handed out by
    /// `next_sgpr`, the register allocator keeps it off the FIXED registers. The
    /// def registers as an SGPR `ValEntry`. Infallible, the C++ returns true
    /// unconditionally, so this returns `()` like the other infallible emit
    /// helpers.
    fn emit_uniform_load(&mut self, intr: &nir_intrinsic_instr) {
        // The C++ reads base unchecked and assigns it to uint32_t, a wrapping
        // conversion (lg1xx_aco_isel.cpp:1372). The accessor carries the u32 bit
        // pattern, so a negative const_index reads as its pattern and this wraps
        // like the C++.
        let base = nir::intrinsic_base(intr).unwrap_or(0);
        // The byte-offset math wraps like the C++ uint32_t multiply, so a huge
        // base from invalid NIR wraps instead of tripping the debug overflow check.
        let mut byte_off = base.wrapping_mul(16);
        if uniform_off_fix() {
            // SAFETY: as_slice(1) reads one nir_src from the flexible source array
            // at the struct's src offset. A load_uniform always carries its offset
            // source, so the element is within the allocation.
            let src0 = unsafe { intr.src.as_slice(1) }.first();
            if let Some(col) = src0.and_then(nir::src_const_u32) {
                byte_off = base.wrapping_add(col).wrapping_mul(16);
            }
            // else: a dynamic offset, the C++ falls back to base * 16 (and warns
            // once to stderr, this crate has no stderr sink).
        }
        let sidx = self.next_sgpr;
        self.next_sgpr += 4;
        let ld = self.append(Opcode::SLoadDwordx4);
        ld.dst = Operand::Temp {
            id: sidx,
            class: RegClass::Sgpr,
        };
        ld.src[0] = Operand::Fixed {
            phys: UNIFORM_BASE_SGPR,
            class: RegClass::Sgpr,
        };
        ld.aux[0] = byte_off;
        let wc = self.append(Opcode::SWaitcnt);
        wc.aux[0] = 0; // lgkmcnt 0, wait for the SMEM load to land
        self.vals.push(ValEntry {
            def: std::ptr::from_ref(&intr.def),
            temp: sidx,
            reg_class: RegClass::Sgpr,
            fixed: false,
        });
    }

    /// Resolve one ALU source into a semantic operand, the C++ `resolve_src`
    /// (`lg1xx_aco_isel.cpp:1892`). A constant folds to its bits then to an
    /// inline operand or a materialized SGPR, the non-inline-constant SGPR
    /// materialization VOP1/VOP2/VOP3/VOPC carry no 32-bit literal, and anything
    /// else resolves through [`Isel::resolve_vgpr_operand`]. The per-source
    /// swizzle lives in the `nir_alu_src`, read as `swizzle[0]`, the component
    /// the operand reads. Returns `None` for a null source or an unresolvable
    /// def, the caller maps it to its reject reason.
    fn resolve_src(&mut self, asrc: &nir_alu_src) -> Option<Operand> {
        // SAFETY: asrc.src.ssa is either NULL, which as_ref yields None for, or
        // a pointer to the source def the shader owns for as long as asrc.
        let def = unsafe { asrc.src.ssa.as_ref() }?;
        let comp = u32::from(asrc.swizzle[0]);
        if let Some(bits) = def_const_bits(def, comp) {
            if is_inline_const(bits) {
                return Some(const_operand(bits));
            }
            let sgpr = self.materialize_const_sgpr(bits)?;
            return Some(Operand::Temp {
                id: sgpr,
                class: RegClass::Sgpr,
            });
        }
        self.resolve_vgpr_operand(def, comp)
    }

    /// Emit a `v_cmp` writing the mask register `dst`, the C++ `emit_cmp_to`
    /// (`lg1xx_aco_isel.cpp:1978`). The caller chooses `dst`, VCC or a fixed even
    /// SGPR pair, and this function does not touch the register allocator.
    /// `aux[0]` is the VOPC condition code, `aux[1]` stays 0 (the unsigned bit is
    /// carried by the condition code plus 8), `aux[2]` is the domain, 0 f32,
    /// 1 i32, 2 u32.
    fn emit_cmp_to(&mut self, cond: u8, domain: u32, a: Operand, b: Operand, dst: Operand) {
        let ins = self.append(Opcode::VCmp);
        ins.dst = dst;
        ins.src[0] = a;
        ins.src[1] = b;
        ins.aux[0] = u32::from(cond);
        ins.aux[1] = 0;
        ins.aux[2] = domain;
    }

    /// Materialize a boolean lane mask into a mask register and return it, the
    /// C++ `emit_mask_to_vcc` (`lg1xx_aco_isel.cpp:2085`). A deferred compare, a
    /// def in `deferred_cmp_defs`, emits its `v_cmp` here, adjacent to this
    /// consumer, writing VCC. Any other condition must already be a cached SGPR
    /// value, copied to VCC with `s_mov_b64`. A non-scalar condition rejects, it
    /// never emits a wrong mask. The mask lands on VCC, the C++ `mask_operand`
    /// default. The `LG1XX_ACO_MASK=pair` form, a fixed even SGPR pair, is a
    /// deferred A/B knob that is byte-identical while off, so this port emits
    /// VCC only. Returns `None` when the condition cannot resolve to a scalar
    /// mask.
    fn emit_mask_to_vcc(&mut self, cond: &nir_def) -> Option<Operand> {
        let cond_ptr = std::ptr::from_ref(cond);
        let deferred = self
            .deferred_cmp_defs
            .iter()
            .any(|&d| std::ptr::eq(d, cond_ptr));
        if deferred {
            let cmp = nir::as_alu(nir::def_instr(cond))?;
            let (cond_code, is_unsigned, is_float) = cmp_cond_of(cmp.op)?;
            // SAFETY: a compare carries exactly two sources, so as_slice(2) reads
            // two nir_alu_src from the flexible array at the alu source offset,
            // within the alu allocation.
            let srcs = unsafe { cmp.src.as_slice(2) };
            let mut a = self.resolve_src(&srcs[0])?;
            let mut b = self.resolve_src(&srcs[1])?;
            // A register operand goes to src0 and an inline constant to src1, the
            // phaseR rule that an inline 0x80 in src0 is skipped by hardware.
            // Swapping the operands swaps the condition code (lt<->gt, le<->ge).
            let mut cond_code = cond_code;
            normalize_cmp_src0(&mut a, &mut b, &mut cond_code);
            let mask = Operand::Special(SpecialReg::Vcc);
            self.emit_cmp_to(cond_code, cmp_domain(is_float, is_unsigned), a, b, mask);
            return Some(mask);
        }
        let cv = *self.ctx_val(cond)?;
        if cv.reg_class != RegClass::Sgpr {
            // A non-scalar condition: reject, never emit a wrong mask.
            return None;
        }
        // A cached SGPR compare result copies to VCC with s_mov_b64, the SOP1
        // two-scalar move. The pair-form reuse and the move to a fresh even pair
        // are the LG1XX_ACO_MASK=pair branches, deferred with that knob.
        let mv = self.append(Opcode::SMovB64);
        mv.dst = Operand::Special(SpecialReg::Vcc);
        mv.src[0] = val_entry_operand(&cv, 0);
        Some(Operand::Special(SpecialReg::Vcc))
    }

    /// Whether `cond` can serve as a mask, a deferred compare or a condition
    /// already cached as an SGPR, the C++ `cond_is_mask`
    /// (`lg1xx_aco_isel.cpp:2142`). A deferred compare emits its `v_cmp` at the
    /// consumer through [`Isel::emit_mask_to_vcc`], and a cached SGPR condition
    /// copies to VCC there, so both are legal masks.
    #[must_use]
    fn cond_is_mask(&self, cond: &nir_def) -> bool {
        let cond_ptr = std::ptr::from_ref(cond);
        if self
            .deferred_cmp_defs
            .iter()
            .any(|&d| std::ptr::eq(d, cond_ptr))
        {
            return true;
        }
        self.ctx_val(cond)
            .is_some_and(|cv| cv.reg_class == RegClass::Sgpr)
    }

    /// The one `v_cndmask_b32` emission point of the select path, `dst = mask ?
    /// true_v : false_v`, the C++ `emit_cndmask` (`lg1xx_aco_isel.cpp:1994`). The
    /// C++ routes bcsel, b2f32, fsign and isign through it, so the opcode gate
    /// counts one source use point. The mask is VCC or a fixed even SGPR pair, both of which occupy
    /// the src2 byte in the encoding, and the `LG1xx` cndmask, GCN-reversed per
    /// the C++ header, selects `dst = src2 ? src1 : src0`, so the false value
    /// lands in src0 and the true value in src1.
    fn emit_cndmask(&mut self, mask: Operand, false_v: Operand, true_v: Operand, dst_temp: u32) {
        let ins = self.append(Opcode::VCndmaskB32);
        ins.dst = Operand::Temp {
            id: dst_temp,
            class: RegClass::Vgpr,
        };
        ins.src[0] = false_v;
        ins.src[1] = true_v;
        ins.src[2] = mask;
    }

    /// Mask select, `dst = cond ? true_v : false_v`, the C++ `emit_select_vcc`
    /// (`lg1xx_aco_isel.cpp:2152`). It materializes the condition into a mask
    /// register through [`Isel::emit_mask_to_vcc`] and emits the `v_cndmask_b32`
    /// through [`Isel::emit_cndmask`], returning false when the condition is not
    /// a mask.
    fn emit_select_vcc(
        &mut self,
        cond: &nir_def,
        false_v: Operand,
        true_v: Operand,
        dst_temp: u32,
    ) -> bool {
        let Some(mask) = self.emit_mask_to_vcc(cond) else {
            return false;
        };
        self.emit_cndmask(mask, false_v, true_v, dst_temp);
        true
    }

    /// Compare and select in one step, `dst_temp = (a cond b) ? true_v :
    /// false_v`, the C++ `emit_cmp_select` (`lg1xx_aco_isel.cpp:2164`), used by
    /// the fsign and isign lowering sequences. It emits the `v_cmp` into the
    /// mask and the `v_cndmask_b32` over it through [`Isel::emit_cmp_to`] and
    /// [`Isel::emit_cndmask`]. The C++ `mask_operand` picks VCC by default and a
    /// fixed even SGPR pair only under the deferred `LG1XX_ACO_MASK=pair` knob,
    /// which this port does not emit, so the mask is VCC and this cannot fail.
    #[expect(
        clippy::too_many_arguments,
        reason = "the C++ emit_cmp_select (lg1xx_aco_isel.cpp:2164) takes seven parameters, this mirrors them one to one plus the receiver"
    )]
    fn emit_cmp_select(
        &mut self,
        cond: u8,
        domain: u32,
        a: Operand,
        b: Operand,
        false_v: Operand,
        true_v: Operand,
        dst_temp: u32,
    ) {
        let mask = Operand::Special(SpecialReg::Vcc);
        self.emit_cmp_to(cond, domain, a, b, mask);
        self.emit_cndmask(mask, false_v, true_v, dst_temp);
    }

    /// Emit one ALU instruction, the C++ `emit_alu` (`lg1xx_aco_isel.cpp:2356`),
    /// the compare and select slice's body. A compare defers to its
    /// condition-slot consumer when [`sole_cond_consumer`] finds one, otherwise
    /// it emits a `v_cmp` into a fixed even SGPR pair from the mask pool and
    /// registers the result. A `bcsel` resolves its condition through
    /// [`resolve_bool_def`] and emits a `v_cndmask_b32` through
    /// [`Isel::emit_bcsel`], and a `b2f32` does the same through
    /// [`Isel::emit_b2f32`]. A loop-uniform `iadd`, the C++ `emit_alu` B2 P2 arm
    /// (`lg1xx_aco_isel.cpp:2364`), emits `s_add_i32` into an SGPR so the counter
    /// matches the SGPR phi of [`select_loop`]. A boolean `iand`, `ior` or `ixor`
    /// with `bit_size` 1 and two scalar operands takes the R3 SOP2 scalar path.
    /// Otherwise the regular ALU path emits the direct single-op mappings, one
    /// `v_*` instruction each, or dispatches the lowering sequences fmax, fmin,
    /// fsat, fabs, fdiv, flrp, fsign, isign, fdot3, fpow, fmod and frem to their
    /// `lower_*` methods, each a short multi-instruction sequence over the
    /// resolved source operands. Each sequence is its own method rather
    /// than an inline arm of this switch, the emitted instruction bytes match the
    /// C++ cases either way. Any op the C++ default arm rejects returns
    /// `UnsupportedAluOp`.
    ///
    /// # Errors
    ///
    /// [`Select::UnsupportedAluOp`] for an unhandled op, an unresolvable source,
    /// and a `bcsel` or `b2f32` whose condition is not a mask or whose select
    /// fails to materialize, mapped the way the export path maps a resolve
    /// failure, and [`Select::RegisterExhausted`] when the mask-pair pool, the
    /// VGPR space the regular ALU path, the select arms and the lowering
    /// sequences allocate from, or the SGPR space the loop-counter iadd and the
    /// R3 boolean arm allocate from runs out.
    #[expect(
        non_upper_case_globals,
        reason = "the NIR op constants come from bindgen and keep the C lowercase names, and the match arms mirror the C++ emit_alu op switch (lg1xx_aco_isel.cpp:2520 to :2865), so the pattern names stay lowercase to match both"
    )]
    #[expect(
        clippy::too_many_lines,
        reason = "a faithful port of the C++ emit_alu (lg1xx_aco_isel.cpp:2356), one function holding the loop-uniform iadd, compare deferral, bcsel, b2f32, R3 boolean SOP2 and regular ALU switch arms, so it stays one unit to match the C++"
    )]
    fn emit_alu(&mut self, alu: &nir_alu_instr) -> Result<(), Select> {
        // B2 P2 (C++ :2361): only the loop-counter iadd defs select_loop marks
        // emit s_add_i32 into an SGPR, matching the SGPR phi they feed. A plain
        // single-block shader's iadd is unmarked and takes the v_add_u32 arm of
        // the regular ALU path below.
        if alu.op == nir_op_nir_op_iadd && self.def_is_loop_uniform(&alu.def) {
            // SAFETY: an iadd carries exactly two sources, so as_slice(2) reads two
            // nir_alu_src from the flexible array at the alu source offset, within
            // the alu allocation.
            let srcs = unsafe { alu.src.as_slice(2) };
            let a = self
                .resolve_src(&srcs[0])
                .ok_or(Select::UnsupportedAluOp(alu.op))?;
            let b = self
                .resolve_src(&srcs[1])
                .ok_or(Select::UnsupportedAluOp(alu.op))?;
            let sidx = self.alloc_sgpr().ok_or(Select::RegisterExhausted)?;
            let ins = self.append(Opcode::SAddI32);
            ins.dst = Operand::Temp {
                id: sidx,
                class: RegClass::Sgpr,
            };
            ins.src[0] = a;
            ins.src[1] = b;
            self.vals.push(ValEntry {
                def: std::ptr::from_ref(&alu.def),
                temp: sidx,
                reg_class: RegClass::Sgpr,
                fixed: false,
            });
            return Ok(());
        }
        if let Some((cond, is_unsigned, is_float)) = cmp_cond_of(alu.op) {
            // A compare whose sole consumer is a condition slot defers to that
            // consumer, which emits the v_cmp adjacent to it through
            // emit_mask_to_vcc, so the mask cannot be clobbered in between.
            if sole_cond_consumer(&alu.def).is_some() {
                self.deferred_cmp_defs.push(std::ptr::from_ref(&alu.def));
                return Ok(());
            }
            // SAFETY: a compare carries exactly two sources, so as_slice(2) reads two
            // nir_alu_src from the flexible array at the alu source offset, within
            // the alu allocation.
            let srcs = unsafe { alu.src.as_slice(2) };
            let a = self
                .resolve_src(&srcs[0])
                .ok_or(Select::UnsupportedAluOp(alu.op))?;
            let b = self
                .resolve_src(&srcs[1])
                .ok_or(Select::UnsupportedAluOp(alu.op))?;
            // A compare that does not defer lands in a fixed even SGPR pair from the
            // mask pool, not an RA temp pair, because the linear-scan allocator does
            // not align width-2 runs, so a temp pair could land on an illegal odd base.
            let dst = self.alloc_mask_pair().ok_or(Select::RegisterExhausted)?;
            let Operand::Fixed { phys: dst_phys, .. } = dst else {
                // INFALLIBLE: alloc_mask_pair only hands out a Fixed SGPR pair, so
                // this arm is unreachable. It rejects defensively, no panic.
                return Err(Select::RegisterExhausted);
            };
            self.emit_cmp_to(cond, cmp_domain(is_float, is_unsigned), a, b, dst);
            self.vals.push(ValEntry {
                def: std::ptr::from_ref(&alu.def),
                temp: dst_phys,
                reg_class: RegClass::Sgpr,
                fixed: true,
            });
            return Ok(());
        }
        if alu.op == nir_op_nir_op_bcsel {
            return self.emit_bcsel(alu);
        }
        if alu.op == nir_op_nir_op_b2f32 {
            return self.emit_b2f32(alu);
        }
        // R3 (C++ :2470): a boolean iand/ior/ixor, bit_size 1, with two scalar
        // operands emits the SOP2 scalar form, keeping the condition in an SGPR
        // for the bcsel path. A 32-bit or non-scalar-operand boolean falls through
        // to the VOP3 regular path below.
        if matches!(
            alu.op,
            nir_op_nir_op_iand | nir_op_nir_op_ior | nir_op_nir_op_ixor
        ) && alu.def.bit_size == 1
        {
            // SAFETY: iand/ior/ixor carry exactly two sources, as_slice(2) reads two
            // nir_alu_src from the flexible array at the alu source offset, within
            // the alu allocation.
            let srcs = unsafe { alu.src.as_slice(2) };
            let a = self
                .resolve_src(&srcs[0])
                .ok_or(Select::UnsupportedAluOp(alu.op))?;
            let b = self
                .resolve_src(&srcs[1])
                .ok_or(Select::UnsupportedAluOp(alu.op))?;
            let scalar = |o: Operand| {
                matches!(
                    o,
                    Operand::Temp {
                        class: RegClass::Sgpr,
                        ..
                    } | Operand::Fixed {
                        class: RegClass::Sgpr,
                        ..
                    } | Operand::ImmI32(_)
                        | Operand::ImmF32(_)
                )
            };
            if scalar(a) && scalar(b) {
                let sidx = self.alloc_sgpr().ok_or(Select::RegisterExhausted)?;
                let sop = match alu.op {
                    nir_op_nir_op_iand => Opcode::SAndB32,
                    nir_op_nir_op_ior => Opcode::SOrB32,
                    _ => Opcode::SXorB32,
                };
                let ins = self.append(sop);
                ins.dst = Operand::Temp {
                    id: sidx,
                    class: RegClass::Sgpr,
                };
                ins.src[0] = a;
                ins.src[1] = b;
                self.vals.push(ValEntry {
                    def: std::ptr::from_ref(&alu.def),
                    temp: sidx,
                    reg_class: RegClass::Sgpr,
                    fixed: false,
                });
                return Ok(());
            }
        }
        // Regular ALU (C++ :2505). Resolve the op's sources, flush any pending
        // interp p2, and allocate the destination VGPR. The float lowering
        // sequences (fmax through frem) dispatch to their lower_* method and
        // return, the single-op mappings below set op and fall through to the
        // src0 materialization tail, and any other op rejects like the C++
        // default arm.
        let num = divergence::alu_num_inputs(alu.op).ok_or(Select::UnsupportedAluOp(alu.op))?;
        // SAFETY: as_slice(num) reads num nir_alu_src from the flexible array at
        // the alu source offset, within the alu allocation.
        let srcs = unsafe { alu.src.as_slice(num) };
        let mut src = [Operand::None; 3];
        for (i, asrc) in srcs.iter().enumerate().take(3) {
            src[i] = self
                .resolve_src(asrc)
                .ok_or(Select::UnsupportedAluOp(alu.op))?;
        }
        self.flush_interp_p2();
        let vidx = self.alloc_vgpr().ok_or(Select::RegisterExhausted)?;
        let dst = Operand::Temp {
            id: vidx,
            class: RegClass::Vgpr,
        };
        #[expect(
            clippy::match_same_arms,
            reason = "fmul and fneg both lower to v_mul_f32, the C++ fmul case and the fneg case (lg1xx_aco_isel.cpp:2761) share the opcode, and fneg carries the src1 = -1.0 override after this match, so the identical bodies are intentional"
        )]
        let op = match alu.op {
            nir_op_nir_op_fmax => return self.lower_fmax(alu, &mut src, vidx),
            nir_op_nir_op_fmin => return self.lower_fmin(alu, &mut src, vidx),
            nir_op_nir_op_fsat => return self.lower_fsat(alu, &mut src, vidx),
            nir_op_nir_op_fabs => return self.lower_fabs(alu, &mut src, vidx),
            nir_op_nir_op_fdiv => return self.lower_fdiv(alu, &mut src, vidx),
            nir_op_nir_op_flrp => return self.lower_flrp(alu, &mut src, vidx),
            nir_op_nir_op_fsign => return self.lower_fsign(alu, &mut src, vidx),
            nir_op_nir_op_isign => return self.lower_isign(alu, &mut src, vidx),
            nir_op_nir_op_fdot3 => return self.lower_fdot3(alu, vidx),
            nir_op_nir_op_fpow => return self.lower_fpow(alu, &mut src, vidx),
            nir_op_nir_op_fmod | nir_op_nir_op_frem => {
                return self.lower_fmod_rem(alu, &mut src, vidx);
            }
            nir_op_nir_op_mov => Opcode::VMovB32,
            nir_op_nir_op_fadd => Opcode::VAddF32,
            nir_op_nir_op_fsub => Opcode::VSubF32,
            nir_op_nir_op_fmul => Opcode::VMulF32,
            nir_op_nir_op_ffma => Opcode::VFmaF32,
            nir_op_nir_op_fsqrt => Opcode::VSqrtF32,
            nir_op_nir_op_frcp => Opcode::VRcpF32,
            nir_op_nir_op_ffract => Opcode::VFractF32,
            nir_op_nir_op_ftrunc => Opcode::VTruncF32,
            nir_op_nir_op_fceil => Opcode::VCeilF32,
            nir_op_nir_op_ffloor => Opcode::VFloorF32,
            nir_op_nir_op_fexp2 => Opcode::VExpF32,
            nir_op_nir_op_flog2 => Opcode::VLogF32,
            nir_op_nir_op_frsq => Opcode::VRsqF32,
            nir_op_nir_op_fsin => Opcode::VSinF32,
            nir_op_nir_op_fcos => Opcode::VCosF32,
            nir_op_nir_op_fneg => Opcode::VMulF32,
            nir_op_nir_op_iand => Opcode::VAndB32,
            nir_op_nir_op_ior => Opcode::VOrB32,
            nir_op_nir_op_ixor => Opcode::VXorB32,
            nir_op_nir_op_ishl => Opcode::VLshlrevB32,
            nir_op_nir_op_ushr => Opcode::VLshrrevB32,
            nir_op_nir_op_ishr => Opcode::VAshrrevI32,
            nir_op_nir_op_i2f32 => Opcode::VCvtF32I32,
            nir_op_nir_op_u2f32 => Opcode::VCvtF32U32,
            nir_op_nir_op_f2i32 => Opcode::VCvtI32F32,
            nir_op_nir_op_f2u32 => Opcode::VCvtU32F32,
            nir_op_nir_op_iadd => Opcode::VAddU32,
            _ => return Err(Select::UnsupportedAluOp(alu.op)),
        };
        // fneg lowers to v_mul_f32 with src1 = -1.0, the C++ fneg case
        // (lg1xx_aco_isel.cpp:2757). The override rides after the op match and
        // before the src0 materialization tail, the C++ order.
        if alu.op == nir_op_nir_op_fneg {
            src[1] = Operand::ImmF32(-1.0);
        }
        // VOP3 float ALU src0 does not take inline constants (C++ :2867). Inline 0
        // becomes v_mul_f32 against a finite VGPR, any other inline becomes a
        // v_mov_b32 into a fresh VGPR.
        if matches!(src[0], Operand::ImmI32(0)) {
            src[0] = self
                .materialize_zero_vgpr(Operand::Fixed {
                    phys: 0,
                    class: RegClass::Vgpr,
                })
                .ok_or(Select::RegisterExhausted)?;
        } else if self.materialize_src0_inline(op, &mut src[0]).is_none() {
            return Err(Select::RegisterExhausted);
        }
        let ins = self.append(op);
        ins.dst = dst;
        ins.src[0] = src[0];
        ins.src[1] = src[1];
        ins.src[2] = src[2];
        self.vals.push(ValEntry {
            def: std::ptr::from_ref(&alu.def),
            temp: vidx,
            reg_class: RegClass::Vgpr,
            fixed: false,
        });
        Ok(())
    }

    /// Emit a `bcsel`, `dst = cond ? true_v : false_v`, as a `v_cndmask_b32` over
    /// a mask condition, the C++ `emit_alu` bcsel branch
    /// (`lg1xx_aco_isel.cpp:2420`). Because the condition may be a vecN packed
    /// def, a `mix(vec, bvec)` product, [`resolve_bool_def`] drills to the scalar
    /// def that produces the channel. The condition must be a lane mask, a deferred
    /// compare or a cached SGPR, or this rejects. NIR `bcsel(cond, a, b)` is
    /// `cond ? a : b`, so the false value `b` (src[2]) lands in the cndmask src0
    /// and the true value `a` (src[1]) in src1, the `LG1xx` cndmask
    /// `dst = vcc ? src1 : src0`. The C++ prints a bcsel cond unsupported
    /// diagnostic to stderr and returns false for a non-mask condition, this
    /// crate has no stderr sink, so the reason rides the variant.
    fn emit_bcsel(&mut self, alu: &nir_alu_instr) -> Result<(), Select> {
        // SAFETY: a bcsel carries three sources, so as_slice(3) reads three
        // nir_alu_src from the flexible array at the alu source offset, within the
        // alu allocation.
        let srcs = unsafe { alu.src.as_slice(3) };
        // SAFETY: srcs[0].src.ssa is either NULL, which as_ref yields None for, or
        // a pointer to the source def the shader owns for as long as alu.
        let cond_def = unsafe { srcs[0].src.ssa.as_ref() }
            .and_then(|d| resolve_bool_def(d, u32::from(srcs[0].swizzle[0])));
        let Some(cond_def) = cond_def else {
            return Err(Select::UnsupportedAluOp(alu.op));
        };
        if !self.cond_is_mask(cond_def) {
            return Err(Select::UnsupportedAluOp(alu.op));
        }
        let a = self
            .resolve_src(&srcs[1])
            .ok_or(Select::UnsupportedAluOp(alu.op))?;
        let b = self
            .resolve_src(&srcs[2])
            .ok_or(Select::UnsupportedAluOp(alu.op))?;
        let vidx = self.alloc_vgpr().ok_or(Select::RegisterExhausted)?;
        if !self.emit_select_vcc(cond_def, b, a, vidx) {
            return Err(Select::UnsupportedAluOp(alu.op));
        }
        self.vals.push(ValEntry {
            def: std::ptr::from_ref(&alu.def),
            temp: vidx,
            reg_class: RegClass::Vgpr,
            fixed: false,
        });
        Ok(())
    }

    /// Emit a `b2f32`, `dst = cond ? 1.0 : 0.0`, as a `v_cndmask_b32` over a mask
    /// condition, the C++ `emit_alu` b2f32 branch (`lg1xx_aco_isel.cpp:2451`). The
    /// condition is a lane mask converted per lane, not the wave-uniform
    /// `s_and_b32 + s_cselect_b32` the spec R9 warns about, which a divergent
    /// condition would collapse to one wave value. The C++ passes `imm_i32(0)` as
    /// the false value and `imm_f32(1.0)` as the true value, ported byte-exactly.
    fn emit_b2f32(&mut self, alu: &nir_alu_instr) -> Result<(), Select> {
        // SAFETY: a b2f32 carries one source, so as_slice(1) reads the single
        // nir_alu_src at the head of the flexible array at the alu source offset,
        // within the alu allocation.
        let Some(src0) = unsafe { alu.src.as_slice(1) }.first() else {
            return Err(Select::UnsupportedAluOp(alu.op));
        };
        // SAFETY: src0.src.ssa is either NULL, which as_ref yields None for, or a
        // pointer to the source def the shader owns for as long as alu.
        let cond_def = unsafe { src0.src.ssa.as_ref() }
            .and_then(|d| resolve_bool_def(d, u32::from(src0.swizzle[0])));
        let Some(cond_def) = cond_def else {
            return Err(Select::UnsupportedAluOp(alu.op));
        };
        if !self.cond_is_mask(cond_def) {
            return Err(Select::UnsupportedAluOp(alu.op));
        }
        let vidx = self.alloc_vgpr().ok_or(Select::RegisterExhausted)?;
        if !self.emit_select_vcc(cond_def, Operand::ImmI32(0), Operand::ImmF32(1.0), vidx) {
            return Err(Select::UnsupportedAluOp(alu.op));
        }
        self.vals.push(ValEntry {
            def: std::ptr::from_ref(&alu.def),
            temp: vidx,
            reg_class: RegClass::Vgpr,
            fixed: false,
        });
        Ok(())
    }

    /// Lower `fmax(a, b)` as `v_max_f32(a, b, -inf)`, the C++ `emit_alu` fmax
    /// case (`lg1xx_aco_isel.cpp:2555`). The third source is a -inf VGPR, max's
    /// identity element, and the hardware requires a real operand there, a left
    /// src2 slot encodes as s0 and produces wrong frames. Both sources
    /// materialize inline constants first, an inline 0 through the SGPR
    /// fallback, so the 0x80 literal never lands in the VOP3 src0 slot.
    fn lower_fmax(
        &mut self,
        alu: &nir_alu_instr,
        src: &mut [Operand; 3],
        vidx: u32,
    ) -> Result<(), Select> {
        for i in 0..2 {
            let other = src[1 - i];
            if matches!(src[i], Operand::ImmI32(0)) {
                src[i] = self
                    .materialize_zero_vgpr(other)
                    .ok_or(Select::RegisterExhausted)?;
            } else if matches!(src[i], Operand::ImmI32(_) | Operand::ImmF32(_)) {
                self.materialize_src0_inline(Opcode::VMaxF32, &mut src[i])
                    .ok_or(Select::RegisterExhausted)?;
            }
        }
        // The -inf identity must be materialized before the append, the
        // constant-pool move is an in-place append and would otherwise land
        // after its use point.
        let neg_inf = self
            .materialize_neg_inf_vgpr()
            .ok_or(Select::RegisterExhausted)?;
        let dst = Operand::Temp {
            id: vidx,
            class: RegClass::Vgpr,
        };
        let ins = self.append(Opcode::VMaxF32);
        ins.dst = dst;
        ins.src[0] = src[0];
        ins.src[1] = src[1];
        ins.src[2] = neg_inf;
        self.vals.push(ValEntry {
            def: std::ptr::from_ref(&alu.def),
            temp: vidx,
            reg_class: RegClass::Vgpr,
            fixed: false,
        });
        Ok(())
    }

    /// Lower `fmin(a, b)` as `v_med3_f32(a, b, -inf)`, the C++ `emit_alu` fmin
    /// case (`lg1xx_aco_isel.cpp:2583`). The median of {a, b, -inf} is min(a, b)
    /// because -inf sorts below both, and the 0x10B0 max opcode cannot produce a
    /// minimum, `v_min_f32` was disproven on real hardware. The source
    /// materialization matches fmax, the inline constants move through the same
    /// `v_max_f32` register-only rule, only the third operand and the final
    /// opcode differ.
    fn lower_fmin(
        &mut self,
        alu: &nir_alu_instr,
        src: &mut [Operand; 3],
        vidx: u32,
    ) -> Result<(), Select> {
        for i in 0..2 {
            let other = src[1 - i];
            if matches!(src[i], Operand::ImmI32(0)) {
                src[i] = self
                    .materialize_zero_vgpr(other)
                    .ok_or(Select::RegisterExhausted)?;
            } else if matches!(src[i], Operand::ImmI32(_) | Operand::ImmF32(_)) {
                self.materialize_src0_inline(Opcode::VMaxF32, &mut src[i])
                    .ok_or(Select::RegisterExhausted)?;
            }
        }
        // The med3 third operand is -inf, materialized through the SGPR literal
        // path, the C++ `materialize_inf_vgpr(c, false, ...)` call.
        let inf = self
            .materialize_inf_vgpr(false)
            .ok_or(Select::RegisterExhausted)?;
        let dst = Operand::Temp {
            id: vidx,
            class: RegClass::Vgpr,
        };
        let ins = self.append(Opcode::VMed3F32);
        ins.dst = dst;
        ins.src[0] = src[0];
        ins.src[1] = src[1];
        ins.src[2] = inf;
        self.vals.push(ValEntry {
            def: std::ptr::from_ref(&alu.def),
            temp: vidx,
            reg_class: RegClass::Vgpr,
            fixed: false,
        });
        Ok(())
    }

    /// Lower `fsat(x)` as `v_max_f32_clamp(x, 0, -inf)`, the C++ `emit_alu` fsat
    /// case (`lg1xx_aco_isel.cpp:2607`). The clamp bit restricts the result to
    /// [0, 1] and max(x, 0, -inf) lifts x to 0 from below, so the sequence is
    /// clamp(x, 0, 1). The second source is a zero VGPR built from x itself with
    /// `v_mul_f32`, the third the -inf identity, both real operands because a
    /// left src2 slot encodes as s0 and the 2-source form was ruled bad on real
    /// hardware.
    fn lower_fsat(
        &mut self,
        alu: &nir_alu_instr,
        src: &mut [Operand; 3],
        vidx: u32,
    ) -> Result<(), Select> {
        self.materialize_float_alu_src0(&mut src[0])
            .ok_or(Select::RegisterExhausted)?;
        let zero = self
            .materialize_zero_vgpr(src[0])
            .ok_or(Select::RegisterExhausted)?;
        let neg_inf = self
            .materialize_neg_inf_vgpr()
            .ok_or(Select::RegisterExhausted)?;
        let dst = Operand::Temp {
            id: vidx,
            class: RegClass::Vgpr,
        };
        let sat = self.append(Opcode::VMaxF32Clamp);
        sat.dst = dst;
        sat.src[0] = src[0];
        sat.src[1] = zero;
        sat.src[2] = neg_inf;
        self.vals.push(ValEntry {
            def: std::ptr::from_ref(&alu.def),
            temp: vidx,
            reg_class: RegClass::Vgpr,
            fixed: false,
        });
        Ok(())
    }

    /// Lower `fabs(x)` as `v_mul_f32(x, -1.0)` then `v_max_f32(x, -x, -inf)`, the
    /// C++ `emit_alu` fabs case (`lg1xx_aco_isel.cpp:2736`). The first product
    /// is -x, and max(x, -x) is the magnitude with -inf as max's identity in the
    /// third slot the hardware requires. The C++ uses x directly in both src0
    /// slots without a separate materialization, ported as-is.
    fn lower_fabs(
        &mut self,
        alu: &nir_alu_instr,
        src: &mut [Operand; 3],
        vidx: u32,
    ) -> Result<(), Select> {
        let tvidx = self.alloc_vgpr().ok_or(Select::RegisterExhausted)?;
        let neg = self.append(Opcode::VMulF32);
        neg.dst = Operand::Temp {
            id: tvidx,
            class: RegClass::Vgpr,
        };
        neg.src[0] = src[0];
        neg.src[1] = Operand::ImmF32(-1.0);
        let neg_inf = self
            .materialize_neg_inf_vgpr()
            .ok_or(Select::RegisterExhausted)?;
        let dst = Operand::Temp {
            id: vidx,
            class: RegClass::Vgpr,
        };
        let ins = self.append(Opcode::VMaxF32);
        ins.dst = dst;
        ins.src[0] = src[0];
        ins.src[1] = Operand::Temp {
            id: tvidx,
            class: RegClass::Vgpr,
        };
        ins.src[2] = neg_inf;
        self.vals.push(ValEntry {
            def: std::ptr::from_ref(&alu.def),
            temp: vidx,
            reg_class: RegClass::Vgpr,
            fixed: false,
        });
        Ok(())
    }

    /// Lower `fdiv(x, y)` as `v_rcp_f32(1/y)` then `v_mul_f32(x, rcp)`, the C++
    /// `emit_alu` fdiv case (`lg1xx_aco_isel.cpp:2636`). The hardware has no
    /// divide instruction, so the quotient is x times the reciprocal of y. Both
    /// sources materialize their inline constants first, the reciprocal feeds
    /// the multiply through a temporary VGPR.
    fn lower_fdiv(
        &mut self,
        alu: &nir_alu_instr,
        src: &mut [Operand; 3],
        vidx: u32,
    ) -> Result<(), Select> {
        self.materialize_float_alu_src0(&mut src[0])
            .ok_or(Select::RegisterExhausted)?;
        self.materialize_float_alu_src0(&mut src[1])
            .ok_or(Select::RegisterExhausted)?;
        let ridx = self.alloc_vgpr().ok_or(Select::RegisterExhausted)?;
        let rcp = self.append(Opcode::VRcpF32);
        rcp.dst = Operand::Temp {
            id: ridx,
            class: RegClass::Vgpr,
        };
        rcp.src[0] = src[1];
        let dst = Operand::Temp {
            id: vidx,
            class: RegClass::Vgpr,
        };
        let mul = self.append(Opcode::VMulF32);
        mul.dst = dst;
        mul.src[0] = src[0];
        mul.src[1] = Operand::Temp {
            id: ridx,
            class: RegClass::Vgpr,
        };
        self.vals.push(ValEntry {
            def: std::ptr::from_ref(&alu.def),
            temp: vidx,
            reg_class: RegClass::Vgpr,
            fixed: false,
        });
        Ok(())
    }

    /// Lower `flrp(a, b, t)` as `v_sub_f32(b, a)` then `v_fma_f32(t, b-a, a)`,
    /// the C++ `emit_alu` flrp case (`lg1xx_aco_isel.cpp:2653`). The product
    /// t * (b - a) plus a is the lerp, and the difference rides a temporary VGPR
    /// between the subtract and the fused multiply-add. The C++ materializes a
    /// and b, a also being the fma addend, and uses t directly in the fma src0.
    fn lower_flrp(
        &mut self,
        alu: &nir_alu_instr,
        src: &mut [Operand; 3],
        vidx: u32,
    ) -> Result<(), Select> {
        self.materialize_float_alu_src0(&mut src[0])
            .ok_or(Select::RegisterExhausted)?;
        self.materialize_float_alu_src0(&mut src[1])
            .ok_or(Select::RegisterExhausted)?;
        let didx = self.alloc_vgpr().ok_or(Select::RegisterExhausted)?;
        let sub = self.append(Opcode::VSubF32);
        sub.dst = Operand::Temp {
            id: didx,
            class: RegClass::Vgpr,
        };
        sub.src[0] = src[1];
        sub.src[1] = src[0];
        let dst = Operand::Temp {
            id: vidx,
            class: RegClass::Vgpr,
        };
        let fma = self.append(Opcode::VFmaF32);
        fma.dst = dst;
        fma.src[0] = src[2];
        fma.src[1] = Operand::Temp {
            id: didx,
            class: RegClass::Vgpr,
        };
        fma.src[2] = src[0];
        self.vals.push(ValEntry {
            def: std::ptr::from_ref(&alu.def),
            temp: vidx,
            reg_class: RegClass::Vgpr,
            fixed: false,
        });
        Ok(())
    }

    /// Lower `fsign(x)` as two mask selects then `v_sub_f32(t1, t2)`, the C++
    /// `emit_alu` fsign case (`lg1xx_aco_isel.cpp:2769`). t1 is 1.0 where x >= 0
    /// and t2 is 1.0 where x <= 0, so the difference is 1 for x > 0, -1 for x < 0
    /// and 0 for x = 0. The >= and <= forms make x = plus or minus 0.0 satisfy
    /// both sides and cancel to 0, matching the GLSL sign convention a pure bit
    /// test would break on -0.0. The constant 0 stays in src1, the phaseR rule
    /// bars an inline 0 in src0.
    fn lower_fsign(
        &mut self,
        alu: &nir_alu_instr,
        src: &mut [Operand; 3],
        vidx: u32,
    ) -> Result<(), Select> {
        self.materialize_float_alu_src0(&mut src[0])
            .ok_or(Select::RegisterExhausted)?;
        let t1 = self.alloc_vgpr().ok_or(Select::RegisterExhausted)?;
        let t2 = self.alloc_vgpr().ok_or(Select::RegisterExhausted)?;
        // cond 6 is ge and cond 3 is le, domain 0 the float compare group.
        self.emit_cmp_select(
            6,
            0,
            src[0],
            Operand::ImmI32(0),
            Operand::ImmI32(0),
            Operand::ImmF32(1.0),
            t1,
        );
        self.emit_cmp_select(
            3,
            0,
            src[0],
            Operand::ImmI32(0),
            Operand::ImmI32(0),
            Operand::ImmF32(1.0),
            t2,
        );
        let dst = Operand::Temp {
            id: vidx,
            class: RegClass::Vgpr,
        };
        let sub = self.append(Opcode::VSubF32);
        sub.dst = dst;
        sub.src[0] = Operand::Temp {
            id: t1,
            class: RegClass::Vgpr,
        };
        sub.src[1] = Operand::Temp {
            id: t2,
            class: RegClass::Vgpr,
        };
        self.vals.push(ValEntry {
            def: std::ptr::from_ref(&alu.def),
            temp: vidx,
            reg_class: RegClass::Vgpr,
            fixed: false,
        });
        Ok(())
    }

    /// Lower `isign(x)` as two mask selects then `v_add_u32(t1, t2)`, the C++
    /// `emit_alu` isign case (`lg1xx_aco_isel.cpp:2792`). t1 is 1 where x >= 0
    /// and t2 is -1 where x <= 0, so the sum is 1 for x > 0, -1 for x < 0 and 0
    /// for x = 0. The add over a -1 cndmask replaces a subtraction, the C++
    /// avoids `v_sub_u32` on purpose. This is the signed integer domain, so no
    /// float src0 materialization runs and the constant 0 stays in src1.
    fn lower_isign(
        &mut self,
        alu: &nir_alu_instr,
        src: &mut [Operand; 3],
        vidx: u32,
    ) -> Result<(), Select> {
        let t1 = self.alloc_vgpr().ok_or(Select::RegisterExhausted)?;
        let t2 = self.alloc_vgpr().ok_or(Select::RegisterExhausted)?;
        // cond 6 is ge and cond 3 is le, domain 1 the signed integer group.
        self.emit_cmp_select(
            6,
            1,
            src[0],
            Operand::ImmI32(0),
            Operand::ImmI32(0),
            Operand::ImmI32(1),
            t1,
        );
        self.emit_cmp_select(
            3,
            1,
            src[0],
            Operand::ImmI32(0),
            Operand::ImmI32(0),
            Operand::ImmI32(-1),
            t2,
        );
        let dst = Operand::Temp {
            id: vidx,
            class: RegClass::Vgpr,
        };
        let add = self.append(Opcode::VAddU32);
        add.dst = dst;
        add.src[0] = Operand::Temp {
            id: t1,
            class: RegClass::Vgpr,
        };
        add.src[1] = Operand::Temp {
            id: t2,
            class: RegClass::Vgpr,
        };
        self.vals.push(ValEntry {
            def: std::ptr::from_ref(&alu.def),
            temp: vidx,
            reg_class: RegClass::Vgpr,
            fixed: false,
        });
        Ok(())
    }

    /// Lower `fdot3(a, b)`, the dot product of the first three components of two
    /// vectors, as `v_mul_f32(a[2], b[2])`, `v_fma_f32(a[1], b[1], t0)` and
    /// `v_fma_f32(a[0], b[0], t1)`, the C++ `emit_alu` fdot3 case
    /// (`lg1xx_aco_isel.cpp:2684`). Each component resolves through
    /// [`Isel::resolve_vgpr_operand`], which materializes to a VGPR, the C++ reads
    /// `alu->src[i].swizzle[k]` per component because `resolve_src` takes only
    /// `swizzle[0]`, so the resolved `src` array is unused here as it is in the
    /// C++ case.
    ///
    /// # Errors
    ///
    /// [`Select::UnsupportedAluOp`] for a null source def or an unresolvable
    /// component, [`Select::RegisterExhausted`] when the two temporary VGPRs run
    /// out.
    fn lower_fdot3(&mut self, alu: &nir_alu_instr, vidx: u32) -> Result<(), Select> {
        // SAFETY: fdot3 carries two sources, as_slice(2) reads two nir_alu_src
        // from the flexible array at the alu source offset, within the alu
        // allocation.
        let srcs = unsafe { alu.src.as_slice(2) };
        // SAFETY: srcs[0].src.ssa is either NULL, which as_ref yields None for,
        // or a pointer to the source def the shader owns for as long as alu.
        let def0 = unsafe { srcs[0].src.ssa.as_ref() }.ok_or(Select::UnsupportedAluOp(alu.op))?;
        // SAFETY: srcs[1].src.ssa is either NULL, which as_ref yields None for,
        // or a pointer to the source def the shader owns for as long as alu.
        let def1 = unsafe { srcs[1].src.ssa.as_ref() }.ok_or(Select::UnsupportedAluOp(alu.op))?;
        let mut a = [Operand::None; 3];
        let mut b = [Operand::None; 3];
        for k in 0..3usize {
            a[k] = self
                .resolve_vgpr_operand(def0, u32::from(srcs[0].swizzle[k]))
                .ok_or(Select::UnsupportedAluOp(alu.op))?;
            b[k] = self
                .resolve_vgpr_operand(def1, u32::from(srcs[1].swizzle[k]))
                .ok_or(Select::UnsupportedAluOp(alu.op))?;
        }
        let t0 = self.alloc_vgpr().ok_or(Select::RegisterExhausted)?;
        let t1 = self.alloc_vgpr().ok_or(Select::RegisterExhausted)?;
        let mul = self.append(Opcode::VMulF32);
        mul.dst = Operand::Temp {
            id: t0,
            class: RegClass::Vgpr,
        };
        mul.src[0] = a[2];
        mul.src[1] = b[2];
        let fma_y = self.append(Opcode::VFmaF32);
        fma_y.dst = Operand::Temp {
            id: t1,
            class: RegClass::Vgpr,
        };
        fma_y.src[0] = a[1];
        fma_y.src[1] = b[1];
        fma_y.src[2] = Operand::Temp {
            id: t0,
            class: RegClass::Vgpr,
        };
        let dst = Operand::Temp {
            id: vidx,
            class: RegClass::Vgpr,
        };
        let fma_x = self.append(Opcode::VFmaF32);
        fma_x.dst = dst;
        fma_x.src[0] = a[0];
        fma_x.src[1] = b[0];
        fma_x.src[2] = Operand::Temp {
            id: t1,
            class: RegClass::Vgpr,
        };
        self.vals.push(ValEntry {
            def: std::ptr::from_ref(&alu.def),
            temp: vidx,
            reg_class: RegClass::Vgpr,
            fixed: false,
        });
        Ok(())
    }

    /// Lower `fpow(x, y)` as `v_log_f32(x)`, `v_mul_f32(y, log2x)` and
    /// `v_exp_f32`, pow(x, y) = exp2(y * log2(x)), the C++ `emit_alu` fpow case
    /// (`lg1xx_aco_isel.cpp:2715`). Both sources materialize through
    /// [`Isel::materialize_float_alu_src0`], x being the log src0 and y the mul
    /// src0, the VOP3 float src0 slot bars an inline constant.
    ///
    /// # Errors
    ///
    /// [`Select::RegisterExhausted`] when either source materialization or the
    /// two temporary VGPRs run out.
    fn lower_fpow(
        &mut self,
        alu: &nir_alu_instr,
        src: &mut [Operand; 3],
        vidx: u32,
    ) -> Result<(), Select> {
        self.materialize_float_alu_src0(&mut src[0])
            .ok_or(Select::RegisterExhausted)?;
        self.materialize_float_alu_src0(&mut src[1])
            .ok_or(Select::RegisterExhausted)?;
        let lidx = self.alloc_vgpr().ok_or(Select::RegisterExhausted)?;
        let lg = self.append(Opcode::VLogF32);
        lg.dst = Operand::Temp {
            id: lidx,
            class: RegClass::Vgpr,
        };
        lg.src[0] = src[0];
        let midx = self.alloc_vgpr().ok_or(Select::RegisterExhausted)?;
        let mul = self.append(Opcode::VMulF32);
        mul.dst = Operand::Temp {
            id: midx,
            class: RegClass::Vgpr,
        };
        mul.src[0] = src[1];
        mul.src[1] = Operand::Temp {
            id: lidx,
            class: RegClass::Vgpr,
        };
        let dst = Operand::Temp {
            id: vidx,
            class: RegClass::Vgpr,
        };
        let ex = self.append(Opcode::VExpF32);
        ex.dst = dst;
        ex.src[0] = Operand::Temp {
            id: midx,
            class: RegClass::Vgpr,
        };
        self.vals.push(ValEntry {
            def: std::ptr::from_ref(&alu.def),
            temp: vidx,
            reg_class: RegClass::Vgpr,
            fixed: false,
        });
        Ok(())
    }

    /// Lower `fmod(a, b)` and `frem(a, b)` as `v_rcp_f32(1/b)`, `v_mul_f32(a,
    /// rcp)`, `v_floor_f32` or `v_trunc_f32`, `v_mul_f32(b, floor)` and
    /// `v_sub_f32(a, ...)`, the C++ `emit_alu` fmod/frem case
    /// (`lg1xx_aco_isel.cpp:2817`), following the Mesa lowering definitions
    /// `a - b*ffloor(a/b)` and `a - b*ftrunc(a/b)`. The a/b quotient rides this
    /// backend's fdiv form, `a * rcp(b)`. fmod picks `v_floor_f32` and frem picks
    /// `v_trunc_f32`, the C++ ternary on `alu->op`.
    ///
    /// # Errors
    ///
    /// [`Select::RegisterExhausted`] when either source materialization or the
    /// four temporary VGPRs run out.
    fn lower_fmod_rem(
        &mut self,
        alu: &nir_alu_instr,
        src: &mut [Operand; 3],
        vidx: u32,
    ) -> Result<(), Select> {
        self.materialize_float_alu_src0(&mut src[0])
            .ok_or(Select::RegisterExhausted)?;
        self.materialize_float_alu_src0(&mut src[1])
            .ok_or(Select::RegisterExhausted)?;
        let ridx = self.alloc_vgpr().ok_or(Select::RegisterExhausted)?;
        let qidx = self.alloc_vgpr().ok_or(Select::RegisterExhausted)?;
        let fidx = self.alloc_vgpr().ok_or(Select::RegisterExhausted)?;
        let midx = self.alloc_vgpr().ok_or(Select::RegisterExhausted)?;
        let rcp = self.append(Opcode::VRcpF32);
        rcp.dst = Operand::Temp {
            id: ridx,
            class: RegClass::Vgpr,
        };
        rcp.src[0] = src[1];
        let q = self.append(Opcode::VMulF32);
        q.dst = Operand::Temp {
            id: qidx,
            class: RegClass::Vgpr,
        };
        q.src[0] = src[0];
        q.src[1] = Operand::Temp {
            id: ridx,
            class: RegClass::Vgpr,
        };
        let fl = self.append(if alu.op == nir_op_nir_op_fmod {
            Opcode::VFloorF32
        } else {
            Opcode::VTruncF32
        });
        fl.dst = Operand::Temp {
            id: fidx,
            class: RegClass::Vgpr,
        };
        fl.src[0] = Operand::Temp {
            id: qidx,
            class: RegClass::Vgpr,
        };
        let m = self.append(Opcode::VMulF32);
        m.dst = Operand::Temp {
            id: midx,
            class: RegClass::Vgpr,
        };
        m.src[0] = src[1];
        m.src[1] = Operand::Temp {
            id: fidx,
            class: RegClass::Vgpr,
        };
        let dst = Operand::Temp {
            id: vidx,
            class: RegClass::Vgpr,
        };
        let sub = self.append(Opcode::VSubF32);
        sub.dst = dst;
        sub.src[0] = src[0];
        sub.src[1] = Operand::Temp {
            id: midx,
            class: RegClass::Vgpr,
        };
        self.vals.push(ValEntry {
            def: std::ptr::from_ref(&alu.def),
            temp: vidx,
            reg_class: RegClass::Vgpr,
            fixed: false,
        });
        Ok(())
    }

    /// Route a `load_input` to the vertex-fetch or the interpolation path, the
    /// C++ `emit_load_input` (`lg1xx_aco_isel.cpp:1415`). A non-fragment stage
    /// fetches through [`Isel::emit_buffer_load`]. An FS `load_input` is a flat
    /// varying (`nir_opt_varyings` promoted a convergent varying to a flat slot),
    /// and [`Isel::emit_interp`] handles it under the [`FsFlatMode`] knob.
    ///
    /// # Errors
    ///
    /// [`Select::UnsupportedIntrinsic`] for the `reject` flat mode, and whatever
    /// [`Isel::emit_interp`] or [`Isel::emit_buffer_load`] return.
    fn emit_load_input(&mut self, intr: &nir_intrinsic_instr) -> Result<(), Select> {
        if !self.is_fs {
            return self.emit_buffer_load(intr);
        }
        // The C++ REJECT diagnostic and the LEGACY one-shot trace label are
        // fprintf to stderr, and this crate has no stderr sink, so the reject
        // reason rides the Select variant and the legacy label is dropped. The
        // LEGACY fetch still runs, the pre-scan computes the attribute table for
        // every stage, so an FS LEGACY fetch has a populated table.
        match fs_flat_mode() {
            FsFlatMode::Reject => Err(Select::UnsupportedIntrinsic(
                nir_intrinsic_op_nir_intrinsic_load_input,
            )),
            FsFlatMode::Interp => self.emit_interp(intr),
            FsFlatMode::Legacy => self.emit_buffer_load(intr),
        }
    }

    /// Resolve component `comp` of `def` to a semantic VGPR operand, materializing
    /// the owning instruction (an interpolation or a `load_input`) when the value
    /// table does not hold it yet, the C++ `resolve_vgpr_operand`
    /// (`lg1xx_aco_isel.cpp:1450`). A constant folds to its bits then to a
    /// materialized VGPR, the R1 Form 2 on-demand materialization of a constant
    /// the pool misses. The intrinsic interp/fetch/vertex-id case registers the
    /// dest, runs the FS interpolation flush consumer, and reads the entry back.
    /// The vecN ALU recurses per component, a tex result reads its Fixed RGBA
    /// tuple base, and a phi reads its registered temp. A `load_uniform` def
    /// resolves to `None`, since turning a uniform def into an operand is
    /// `resolve_uniform_operand`'s job. A `None` is "cannot resolve". The caller
    /// maps it to its reject reason.
    ///
    /// The vecN component bound is [`vecn_num_inputs`], the enum-position
    /// count. The C++ `resolve_interp_def` and `resolve_fetch_scalar` read
    /// `nir_op_infos[alu->op].num_inputs` for it, but that extern needs the
    /// linked NIR library the cargo tests lack, a `RUST_PORT.md` 6.2 watch
    /// item. The C++ counterpart of this function indexes `alu->src[comp]`
    /// with no bound, so the bound here is a defensive addition.
    #[expect(
        non_upper_case_globals,
        reason = "the NIR enum constants come from bindgen and keep the C lowercase names, and the match arms mirror the C++ resolve_vgpr_operand switch cases (lg1xx_aco_isel.cpp:1471 to :1566), so the pattern names stay lowercase to match both"
    )]
    fn resolve_vgpr_operand(&mut self, def: &nir_def, comp: u32) -> Option<Operand> {
        if let Some(bits) = def_const_bits(def, comp) {
            // A pool miss materializes on demand (R1 Form 2), the constant pool
            // only covers the store_output channels plus the VGPR phi in-edges.
            let vgpr = self
                .ctx_const_vgpr(bits)
                .or_else(|| self.materialize_const_vgpr(bits))?;
            return Some(Operand::Temp {
                id: vgpr,
                class: RegClass::Vgpr,
            });
        }
        let instr = nir::def_instr(def);
        match instr.type_ {
            nir_instr_type_nir_instr_type_intrinsic => {
                let lintr = nir::as_intrinsic(instr)?;
                match lintr.intrinsic {
                    nir_intrinsic_op_nir_intrinsic_load_interpolated_input
                    | nir_intrinsic_op_nir_intrinsic_load_input
                    | nir_intrinsic_op_nir_intrinsic_load_vertex_id => {
                        if self.ctx_val(def).is_none() {
                            // A load_vertex_id must have been reserved by the
                            // pre-scan, a miss is unresolvable. A load_input
                            // routes through emit_load_input, the interp
                            // through emit_interp.
                            if lintr.intrinsic == nir_intrinsic_op_nir_intrinsic_load_vertex_id {
                                return None;
                            }
                            if lintr.intrinsic == nir_intrinsic_op_nir_intrinsic_load_input {
                                self.emit_load_input(lintr).ok()?;
                            } else {
                                self.emit_interp(lintr).ok()?;
                            }
                        }
                        // The FS interpolation flush consumer. A fully-deferred
                        // interp (a diffuse) emits its p1 now that it is being
                        // consumed, after the WQM epilogue and the MIMG for the
                        // textured path. A D1 FS flat load_input under the interp
                        // knob produces p1/p2 like an interp, so it flushes too.
                        let fs_flat_interp = lintr.intrinsic
                            == nir_intrinsic_op_nir_intrinsic_load_input
                            && self.is_fs
                            && fs_flat_mode() == FsFlatMode::Interp;
                        if lintr.intrinsic == nir_intrinsic_op_nir_intrinsic_load_interpolated_input
                            || fs_flat_interp
                        {
                            let def_ptr = std::ptr::from_ref(def);
                            // INFALLIBLE: collect the matching indices first so
                            // the p1 emission below does not borrow
                            // pending_interps while append mutates the program,
                            // the two fields the C++ loop touches without aliasing.
                            let matching: Vec<usize> = self
                                .pending_interps
                                .iter()
                                .enumerate()
                                .filter(|(_, pi)| std::ptr::eq(pi.def, def_ptr) && !pi.p1_emitted)
                                .map(|(index, _)| index)
                                .collect();
                            for index in matching {
                                let attr = self.pending_interps[index].attr;
                                let chan = self.pending_interps[index].chan;
                                let phys = self.pending_interps[index].phys;
                                let p1 = self.append(Opcode::InterpP1);
                                p1.dst = Operand::Fixed {
                                    phys,
                                    class: RegClass::Vgpr,
                                };
                                p1.aux[0] = attr;
                                p1.aux[1] = chan;
                                p1.aux[2] = 0; // slot 0 = p10 = the I barycentric
                                self.pending_interps[index].p1_emitted = true;
                            }
                            // A non-textured FS keeps the historical order, flush
                            // p2 here so the accumulated J term is live before
                            // the consumer. A textured FS leaves p2 pending, its
                            // MIMG group and the ALU flush it.
                            if !self.fs_has_tex {
                                self.flush_interp_p2();
                            }
                        }
                        let entry = *self.ctx_val(def)?;
                        Some(val_entry_operand(&entry, 0))
                    }
                    // A load_uniform resolves to None here. emit_uniform_load has
                    // landed in select_intrinsic, but turning a uniform def into an
                    // operand is resolve_uniform_operand's job. Every other intrinsic
                    // this resolver does not handle also resolves to None.
                    _ => None,
                }
            }
            nir_instr_type_nir_instr_type_alu => {
                let alu = nir::as_alu(instr)?;
                if alu.op >= nir_op_nir_op_vec2 && alu.op <= nir_op_nir_op_vec4 {
                    // A vecN resolves per component, the source component and
                    // its swizzle pick the operand.
                    let num_inputs = vecn_num_inputs(alu.op);
                    if comp >= num_inputs {
                        return None;
                    }
                    // SAFETY: alu.src is the flexible array at the end of the alu
                    // instr, and as_slice(num_inputs) reads num_inputs nir_alu_src
                    // elements from it. For a vecN op the array holds exactly
                    // num_inputs elements, so the slice stays within the alu
                    // allocation.
                    let src = unsafe { alu.src.as_slice(usize::try_from(num_inputs).ok()?) }
                        .get(usize::try_from(comp).ok()?)?;
                    // SAFETY: src.src.ssa is either NULL, which as_ref yields None
                    // for, or a pointer to the source def the shader owns for as
                    // long as alu.
                    let src_def = unsafe { src.src.ssa.as_ref() }?;
                    return self.resolve_vgpr_operand(src_def, u32::from(src.swizzle[0]));
                }
                // A non-vec ALU result should have been materialized in the
                // constant pass, so read the registered entry.
                let entry = *self.ctx_val(def)?;
                Some(val_entry_operand(&entry, 0))
            }
            // A loop-head phi (registered by select_loop, the control-flow slice
            // lands it) and a tex result (the MIMG width-4 RGBA tuple at a Fixed
            // base) both look the def up and read component comp past its base.
            nir_instr_type_nir_instr_type_phi | nir_instr_type_nir_instr_type_tex => {
                let entry = *self.ctx_val(def)?;
                Some(val_entry_operand(&entry, comp))
            }
            _ => None,
        }
    }

    /// Materialize a constant texture coordinate pair on demand, the R8 path,
    /// the C++ `materialize_tex_const_coord` (`lg1xx_aco_isel.cpp:1580`). Only
    /// constants reachable from the `store_output` channels are collected by
    /// `count_constants`, so a constant used only as a tex coord misses the pool
    /// and this lands it. MIMG reads the u,v pair from consecutive VGPRs starting
    /// at the coord base, so the pair lands on two FIXED physical registers, the
    /// shared `next_vgpr` counter keeps the numbers unique and at or above v2 so
    /// the barycentric inputs v0/v1 stay reserved. An inline constant moves
    /// directly (`v_mov_b32 v, imm`), an inline 0 (an inline 0x80 in src0 is
    /// illegal, phaseR) and a non-inline constant go through `s_mov_b32` (the SOP1
    /// literal) plus `v_mov_b32 v, s`. Returns `None` when the register bound is
    /// reached, the C++ "spill unsupported".
    fn materialize_tex_const_coord(&mut self, bu: u32, bv: u32) -> Option<(Operand, Operand)> {
        if self.next_vgpr < FS_INTERP_RESULT_VGPR {
            self.next_vgpr = FS_INTERP_RESULT_VGPR; // reserve v0/v1 (FS barycentric I/J)
        }
        let base = self.next_vgpr;
        self.next_vgpr += 2;
        if base + 1 >= MAX_REGS {
            return None;
        }
        let bits = [bu, bv];
        for index in 0..2u32 {
            // INFALLIBLE: index is 0 or 1, a valid index into the two-element
            // bits array.
            let bit = bits[usize::try_from(index).unwrap_or(0)];
            // A non-inline or zero source lands the s_mov_b32 (the SOP1 literal)
            // before the v_mov_b32 reads it, def-before-use, an inline constant
            // moves directly. The C++ materialize_tex_const_coord appends the
            // v_mov_b32 before that s_mov_b32, a temp read before its def that
            // the scheduler rejects (it keeps identity order and checks legality,
            // lg1xx_aco_scheduler.cpp:8), so this keeps the def-before-use order
            // the C++ materialize_const_vgpr documents (lg1xx_aco_isel.cpp:429).
            let src = if bit != 0 && is_inline_const(bit) {
                const_operand(bit)
            } else {
                // 0.0 (the inline 0x80 in src0 is illegal) or non-inline: the
                // SOP1 literal materializes to an SGPR.
                let sgpr = self.materialize_const_sgpr(bit)?;
                Operand::Temp {
                    id: sgpr,
                    class: RegClass::Sgpr,
                }
            };
            let mov = self.append(Opcode::VMovB32);
            mov.dst = Operand::Fixed {
                phys: base + index,
                class: RegClass::Vgpr,
            };
            mov.src[0] = src;
        }
        Some((
            Operand::Fixed {
                phys: base,
                class: RegClass::Vgpr,
            },
            Operand::Fixed {
                phys: base + 1,
                class: RegClass::Vgpr,
            },
        ))
    }

    /// Resolve a texture coord pair, the C++ `resolve_tex_coord`
    /// (`lg1xx_aco_isel.cpp:1614`). The historical path (an interpolated coord, or
    /// a constant already materialized for `store_output`) is byte-identical, a
    /// constant that was never materialized falls back to
    /// [`Isel::materialize_tex_const_coord`]. Returns `None` when neither path
    /// resolves the pair.
    fn resolve_tex_coord(&mut self, coord: &nir_def) -> Option<(Operand, Operand)> {
        // The C++ gates component 1 on component 0 with && (lg1xx_aco_isel.cpp:1617),
        // and resolve_vgpr_operand emits, so when component 0 fails, component 1 is
        // skipped to avoid emitting instructions the reference does not.
        if let Some(uop) = self.resolve_vgpr_operand(coord, 0) {
            if let Some(vop) = self.resolve_vgpr_operand(coord, 1) {
                return Some((uop, vop));
            }
        }
        let bu = def_const_bits(coord, 0)?;
        let bv = def_const_bits(coord, 1)?;
        self.materialize_tex_const_coord(bu, bv)
    }

    /// Emit the texture SRD content load for one unit, the C++ `emit_tex_srd`
    /// (`lg1xx_aco_isel.cpp:786`). The image SRD 8dw lands at s[8:15] and the
    /// sampler SRD 4dw at s[0:3], both read from the descriptor-table pointer
    /// s[6:7], unit-relative offsets image `0x40*unit` and sampler
    /// `0x40*unit+0x30`. The MIMG reads SRD content, not an SRD VA pointer. The
    /// VS-VTF offsets (image `0x200`, sampler `0x230`, bases s24/s16) and the
    /// multi-unit result pool land with their slices, this is the FS single-unit
    /// path. Infallible, the C++ returns true unconditionally.
    fn emit_tex_srd(&mut self, unit: u32) {
        let img_off = FS_TEX_UNIT_STRIDE * unit;
        let smp_off = FS_TEX_UNIT_STRIDE * unit + FS_TEX_SAMPLER_OFFSET;
        let ld8 = self.append(Opcode::SLoadDwordx8);
        ld8.dst = Operand::Fixed {
            phys: FS_IMAGE_SRD_SGPR,
            class: RegClass::Sgpr,
        };
        ld8.src[0] = Operand::Fixed {
            phys: FS_DESC_TABLE_SGPR,
            class: RegClass::Sgpr,
        };
        ld8.aux[0] = img_off;
        let ld4 = self.append(Opcode::SLoadDwordx4);
        ld4.dst = Operand::Fixed {
            phys: FS_SAMPLER_SRD_SGPR,
            class: RegClass::Sgpr,
        };
        ld4.src[0] = Operand::Fixed {
            phys: FS_DESC_TABLE_SGPR,
            class: RegClass::Sgpr,
        };
        ld4.aux[0] = smp_off;
    }

    /// Emit the unit-0 texture SRD content load once, the idempotent wrapper the
    /// FS texture prologue and `emit_tex` call, the C++ `emit_fs_srd`
    /// (`lg1xx_aco_isel.cpp:808`). The bytes are identical to the pre-knob form
    /// (FS immediates 0x00/0x30). Infallible.
    fn emit_fs_srd(&mut self) {
        if self.fs_srd_ready {
            return;
        }
        self.emit_tex_srd(0);
        self.fs_srd_ready = true;
    }

    /// Emit the WQM epilogue and the 4x MIMG quad unroll, the C++
    /// `emit_fs_mimg_group` (`lg1xx_aco_isel.cpp:1689`). The sequence exits
    /// whole-quad mode (`s_and_b64 exec, exec, s[4:5]` or s[62:63] under the
    /// exec-save knob), waits for the SRD content, saves exec to s16, runs four
    /// `s_mov_b32 exec, mask` plus `image_sample` pairs (each running one quad
    /// group), restores exec and waits for the MIMG result. The four image
    /// samples carry `srsrc`=s8, `ssamp`=s0, `dmask`=0xF and `vdata`=`result_base`,
    /// the only differences are the exec masks, whose union covers the wave32.
    /// `reserve=true` (the multi-tex path) declares the result lanes and v0/v1 as
    /// Fixed sources for RA precolouring, zero encoding impact, the assembler
    /// reads only dst and aux of an `image_sample`, `reserve=false` (the
    /// single-tex path) adds none and is byte-identical. Infallible.
    fn emit_fs_mimg_group(&mut self, vaddr: Operand, result_base: u32, reserve: bool) {
        let epi = self.append(Opcode::SAndB64);
        epi.dst = Operand::Special(SpecialReg::Exec);
        epi.src[0] = Operand::Special(SpecialReg::Exec);
        // T-FS-MIMG-EXEC: the exec save moves to s[62:63] under the knob so
        // s[4:5] stays the FS uniform base, the WQM prologue save and this
        // epilogue restore read the same base, fs_exec_save_sgpr owns the pick.
        epi.src[1] = Operand::Fixed {
            phys: fs_exec_save_sgpr(),
            class: RegClass::Sgpr,
        };

        let wc1 = self.append(Opcode::SWaitcnt);
        wc1.aux[0] = 0; // wait for the SRD content (lgkmcnt)

        // The closed-source compiler artifact, a redundant s16 zero before the
        // exec save, kept byte-identical.
        let zero = self.append(Opcode::SMovB32);
        zero.dst = Operand::Fixed {
            phys: FS_MIMG_PROBE_SGPR,
            class: RegClass::Sgpr,
        };
        zero.src[0] = Operand::ImmI32(0);

        let save = self.append(Opcode::SMovB32);
        save.dst = Operand::Fixed {
            phys: FS_MIMG_PROBE_SGPR,
            class: RegClass::Sgpr,
        };
        save.src[0] = Operand::Special(SpecialReg::Exec);

        // Each mask runs one 16-lane half-wave quad group, the four masks' union
        // covers the wave32. The mask is a 32-bit pattern, the s_mov_b32 carries
        // it as a signed immediate the way the C++ imm_i32 does.
        for index in 0..4u32 {
            let mask = self.append(Opcode::SMovB32);
            mask.dst = Operand::Special(SpecialReg::Exec);
            // INFALLIBLE: index is 0 to 3, a valid index into FS_MIMG_QUAD_MASKS.
            let mask_bits = FS_MIMG_QUAD_MASKS[usize::try_from(index).unwrap_or(0)];
            mask.src[0] = Operand::ImmI32(const_bits_to_i32(mask_bits));

            let img = self.append(Opcode::ImageSample);
            img.dst = vaddr; // vaddr = the coord base
            img.src[0] = vaddr;
            img.aux[0] = FS_IMAGE_SRD_SGPR; // srsrc = s8 (image SRD content)
            img.aux[1] = FS_SAMPLER_SRD_SGPR; // ssamp = s0 (sampler SRD content)
            img.aux[2] = 0xF; // dmask = RGBA
            img.aux[3] = result_base; // vdata, the result base
            if reserve {
                // RA precolour declaration, zero encoding impact: the four MIMG
                // each claim one result lane, the first two also pin v0/v1, the
                // deferred-interp fixed landing spots.
                img.src[1] = Operand::Fixed {
                    phys: result_base + index,
                    class: RegClass::Vgpr,
                };
                if index < 2 {
                    // INFALLIBLE: index is 0 or 1 here, so 2 + index is 2 or 3,
                    // within the four-element src array.
                    img.src[2 + usize::try_from(index).unwrap_or(0)] = Operand::Fixed {
                        phys: index,
                        class: RegClass::Vgpr,
                    };
                }
            }
        }

        let restore = self.append(Opcode::SMovB32);
        restore.dst = Operand::Special(SpecialReg::Exec);
        restore.src[0] = Operand::Fixed {
            phys: FS_MIMG_PROBE_SGPR,
            class: RegClass::Sgpr,
        };

        let wc2 = self.append(Opcode::SWaitcnt);
        wc2.aux[0] = 0; // wait for the MIMG result before the exp
    }

    /// Emit a texture sample (`nir_tex`) as MIMG `image_sample`, the C++
    /// `emit_tex` (`lg1xx_aco_isel.cpp:1748`). The coord is a vec2 (u,v) resolved
    /// from interpolated inputs. This is the FS single-unit path: the VS-VTF
    /// branch rejects under `vs_vtf_on` until the VS-VTF slice lands it, a VS
    /// texture sample would otherwise fall through to this FS path, wrong for a
    /// vertex stage. The G-MultiTex branch (`fs_multi_tex`) lands with its slice.
    /// The bias/lod texops (`txb`, `txl`) reject by default (R3-B), the
    /// `LG1XX_ACO_TEXBIAS=degrade` opt-in lands later. Any other texop
    /// (`txs`, `txf_lz`, `txg`, `lod`, ...) rejects too.
    ///
    /// # Errors
    ///
    /// [`Select::VsVtfNotLanded`] under `vs_vtf_on`, the VTF branch not landed.
    /// [`Select::UnsupportedTexOp`] for a bias/lod or other unsupported texop, and
    /// for a coord neither [`Isel::resolve_tex_coord`] nor the constant fallback
    /// resolves, the C++ false returns, the stderr trace tags dropped because this
    /// crate has no stderr sink.
    fn emit_tex(&mut self, tex: &nir_tex_instr) -> Result<(), Select> {
        // R3-B: txb (bias) and txl (explicit lod) have no isel path, the default
        // rejects them. The degrade policy (sample at the implicit lod, dropping
        // the bias/lod operand) waits, no closed-source MIMG bias sample exists
        // yet. Other texops also reject. The bias_like split mirrors the C++
        // if/else-if (lg1xx_aco_isel.cpp:1761) and is the scaffold the degrade
        // policy lands in, both branches reject until then.
        let bias_like = tex.op == nir_texop_nir_texop_txb || tex.op == nir_texop_nir_texop_txl;
        if !bias_like && tex.op != nir_texop_nir_texop_tex && tex.op != nir_texop_nir_texop_txf {
            return Err(Select::UnsupportedTexOp(tex.op));
        }
        if bias_like {
            return Err(Select::UnsupportedTexOp(tex.op));
        }
        // VS-VTF: the C++ takes the VTF MIMG path under vs_vtf_on
        // (lg1xx_aco_isel.cpp:1802), a branch this port has not landed. Letting
        // a VS texture sample fall through to the FS path below would emit the
        // WQM epilogue, quad unroll and FS SRD offsets, wrong for a vertex
        // stage, so reject instead. With vs_vtf_on off the FS path below is the
        // faithful behavior, the C++ default routes a VS tex through it too.
        if self.vs_vtf_on {
            return Err(Select::VsVtfNotLanded);
        }

        // The coord is src[0], a vec2 (u,v). Resolving the interp coords flushes
        // the deferred p2 (all p1 before all p2) through
        // resolve_vgpr_operand's consumer, so by the time MIMG reads v2/v3 the J
        // term is accumulated.
        // SAFETY: tex.src points at num_srcs nir_tex_src elements, and a tex or
        // txf carries the coord at src[0], so the first element is in range. The
        // C++ reads tex->src[0].src.ssa without a num_srcs check.
        let tex_src = unsafe { &*tex.src };
        // SAFETY: tex_src.src.ssa is either NULL, which as_ref yields None for,
        // or a pointer to the coord def the shader owns for as long as tex.
        let coord = unsafe { tex_src.src.ssa.as_ref() };
        let Some(coord) = coord else {
            return Err(Select::UnsupportedTexOp(tex.op));
        };
        let (uop, _vop) = self
            .resolve_tex_coord(coord)
            .ok_or(Select::UnsupportedTexOp(tex.op))?;
        // Flush the coord interps' p2 now, before the MIMG group reads them.
        self.flush_interp_p2();

        // MIMG result base: a fully-deferred interp (a diffuse) still waiting for
        // its post-MIMG consumption sends the result to the coord base and keeps
        // v0/v1 for the diffuse, otherwise the result lands on v0 (the m3q
        // single-texture uv green path, 3attr FS interpolation issue A).
        let has_deferred = self.pending_interps.iter().any(|pi| !pi.p1_emitted);
        // The coord base must be a physical register, the MIMG vaddr and the
        // result base read it as a number. A None or an immediate coord
        // rejects, the C++ false return.
        let (Operand::Fixed { phys: uop_base, .. } | Operand::Temp { id: uop_base, .. }) = uop
        else {
            return Err(Select::UnsupportedTexOp(tex.op));
        };
        let result_base = if has_deferred { uop_base } else { 0 };

        // The SRD content load (idempotent, normally already emitted in the
        // prologue so the SRD lands before the interp, matching the closed-source
        // fs_text.bin dw[3..6] before dw[7..10]).
        self.emit_fs_srd();

        // WQM epilogue + 4x MIMG quad unroll, once per FS (the closed-source
        // fs_text.bin dw[11..31]). The single-texture path emits one group.
        if !self.fs_mimg_ready {
            self.emit_fs_mimg_group(uop, result_base, false);
            self.fs_mimg_ready = true;
        }

        // Register the tex def to the result base as a Fixed ValEntry, 0 = v0..v3
        // (m3q), the coord base = v2..v5 (attr3 keeps v0/v1 I/J for the post-MIMG
        // diffuse interp, 3attr FS interpolation issues A/C).
        self.vals.push(ValEntry {
            def: std::ptr::from_ref(&tex.def),
            temp: result_base,
            reg_class: RegClass::Vgpr,
            fixed: true,
        });
        Ok(())
    }

    /// Emit the EXP for a `store_output` intrinsic, the C++ `emit_store_output`
    /// (`lg1xx_aco_isel.cpp:2254`). The target maps the `io_semantics` location:
    /// an FS `COLOR`/`DATA0` to MRT0 and a `DATAi` to `MRTi`, a VS `POS` to 12 and
    /// a `VARi` to `PARAMi` (target 32 + i), a VS `PSIZ` drops under
    /// `LG1XX_VS_PSIZ_DROP` and otherwise rejects. The value source `src[0]`
    /// resolves per channel into `src[ch + comp]`, the write mask picks the
    /// channels and the component offsets them.
    ///
    /// # Errors
    ///
    /// [`Select::UnsupportedIntrinsic`] for a null value source, an unsupported
    /// VS location, a channel the component offset overflows, or a value
    /// [`Isel::resolve_vgpr_operand`] does not resolve, the C++ false returns.
    fn emit_store_output(&mut self, intr: &nir_intrinsic_instr) -> Result<(), Select> {
        let Some(value_def) = nir::intrinsic_src0_def(intr) else {
            // The C++ trusts src[0].ssa non-null and would crash on a null, this
            // rejects it before appending the EXP.
            return Err(Select::UnsupportedIntrinsic(intr.intrinsic));
        };
        // The C++ reads these unchecked and assigns them to unsigned, a wrapping
        // conversion (lg1xx_aco_isel.cpp:2257). The accessor carries the u32 bit
        // pattern, so a negative const_index reads as its pattern and this wraps
        // like the C++.
        let wrmask = nir::intrinsic_write_mask(intr).unwrap_or(0);
        let comp = nir::intrinsic_component(intr).unwrap_or(0);
        // The target reads the io_semantics location, not nir_intrinsic_base:
        // nir_lower_io_passes compacts driver_locations to 0,1,2,... by semantic,
        // so base is not the VARYING_SLOT_POS/VAR0 the mapping needs
        // (lg1xx_aco_isel.cpp:2259).
        let loc = nir::intrinsic_io_semantics_location(intr).unwrap_or(0);
        let tgt = if self.is_fs {
            if loc == FRAG_RESULT_COLOR || loc == FRAG_RESULT_DATA0 {
                0
            } else {
                // DATAi (DATA0 + i) maps to MRTi. A location below DATA0 that is
                // not COLOR is malformed NIR, the C++ computes loc - DATA0 as int
                // and truncates to uint8_t, this wraps the subtraction the same
                // way and keeps the low 8 bits instead of panicking.
                loc.wrapping_sub(FRAG_RESULT_DATA0) & 0xff
            }
        } else if loc == gl_varying_slot_VARYING_SLOT_POS {
            12
        } else if loc >= gl_varying_slot_VARYING_SLOT_VAR0 {
            // VARi (VAR0 + i) maps to PARAMi, EXP target 32 + i.
            32 + (loc - gl_varying_slot_VARYING_SLOT_VAR0)
        } else if vs_psiz_drop() && loc == gl_varying_slot_VARYING_SLOT_PSIZ {
            // T-VS-PSIZ-DROP: drop the point-size export, no EXP and no silent
            // wrong mapping (lg1xx_aco_isel.cpp:2281).
            return Ok(());
        } else {
            return Err(Select::UnsupportedIntrinsic(intr.intrinsic));
        };

        // A VS varying (param) export always pads to 4 channels (en = 0xF),
        // reusing the last valid source for the padded slot. en is the write mask
        // shifted by the IO component offset (lg1xx_aco_isel.cpp:2294).
        let is_param = !self.is_fs && tgt >= 32;
        let en = if is_param {
            0xF
        } else {
            // checked_shl keeps a malformed component at or above the width from
            // shifting with overflow, the C++ leaves that shift undefined.
            wrmask.checked_shl(comp).map_or(0, |w| w & 0xF)
        };
        // EXP EOP done/vm by target. With the last-MRT knob on and an FS color
        // output, done and vm land only on the EXP whose target is the highest
        // enabled color output (lg1xx_aco_isel.cpp:2304).
        let (done, vm) = if self.is_fs && self.fs_last_mrt >= 0 {
            let is_last = i64::from(tgt) == i64::from(self.fs_last_mrt);
            (u32::from(is_last), u32::from(is_last))
        } else {
            (u32::from(tgt == 0 || tgt == 12), u32::from(tgt == 0))
        };

        // Append the EXP and set its aux fields, then record its index. The
        // channel loop below resolves the value sources, and a resolve can append
        // to this block, reallocating the instructions Vec, so the loop re-acquires
        // the EXP by index instead of holding a reference across a resolve.
        {
            let ins = self.append(Opcode::Exp);
            ins.aux[0] = tgt;
            ins.aux[1] = en;
            ins.aux[2] = done;
            ins.aux[3] = vm;
        }
        // INFALLIBLE: the append above grew the instructions Vec by one, so the
        // last index is the EXP just appended.
        let exp_index = self.prog.blocks[self.cur_block].instructions.len() - 1;

        for ch in 0..4_u32 {
            if wrmask & (1_u32 << ch) == 0 {
                // Value component ch is not written, its src slot stays None.
                continue;
            }
            if ch + comp >= 4 {
                // The component offset overflows the 4-slot EXP.
                return Err(Select::UnsupportedIntrinsic(intr.intrinsic));
            }
            let Some(op) = self.resolve_vgpr_operand(value_def, ch) else {
                return Err(Select::UnsupportedIntrinsic(intr.intrinsic));
            };
            // INFALLIBLE: ch + comp is below 4 here and usize is at least 32 bits
            // on every supported target, so try_from always yields Ok.
            let slot = usize::try_from(ch + comp)
                .map_err(|_| Select::UnsupportedIntrinsic(intr.intrinsic))?;
            self.prog.blocks[self.cur_block].instructions[exp_index].src[slot] = op;
        }

        // Pad a param export to 4 channels: reuse the last valid source for every
        // unwritten slot (lg1xx_aco_isel.cpp:2328). No resolve runs here, so the
        // EXP reference stays valid across the loop.
        if is_param {
            let ins = &mut self.prog.blocks[self.cur_block].instructions[exp_index];
            let mut last = Operand::None;
            for i in (0..4).rev() {
                if ins.src[i] != Operand::None {
                    last = ins.src[i];
                    break;
                }
            }
            if last != Operand::None {
                for slot in &mut ins.src {
                    if *slot == Operand::None {
                        *slot = last;
                    }
                }
            }
        }

        // Between two VS exports, wait for the EXP queue to drain before the next
        // one, only the VS POS0 export gets it (lg1xx_aco_isel.cpp:2348).
        if !self.is_fs && tgt == 12 {
            let wc = self.append(Opcode::SWaitcnt);
            wc.aux[0] = 0;
        }
        Ok(())
    }

    /// Emit the FS WQM prologue, the closed-source `fs_text.bin` dw[0..1], before
    /// the main walk. It enters whole-quad mode so the MIMG derivative and
    /// helper-lane semantics are correct: `s_mov_b64 s[4:5], exec` saves the
    /// original exec, `s_wqm_b64 exec, exec` makes exec the whole quad. s[4:5]
    /// and exec are fixed hardware registers, encoded directly, not through the
    /// RA. T-FS-WQM-SKIP and T-FS-UBO-FIX together emit the prologue only when the
    /// FS really contains a MIMG, matching the closed no-MIMG conditionals FS
    /// that has none, so a helper lane exp never writes an uncovered pixel. The
    /// C++ scan (`:3800`) walks every block, the port's body is singular, so the
    /// scan covers the one block.
    fn fs_wqm_prologue(&mut self, func_impl: &nir_function_impl) {
        // T-FS-UBO-FIX: the conditional form is on when LG1XX_FS_WQM_PROLOGUE
        // starts with '0' or the UBO fix is on (the default).
        let wqm_raw = std::env::var_os("LG1XX_FS_WQM_PROLOGUE");
        let wqm_cond = wqm_prologue_cond_from_value(
            wqm_raw.as_deref().map(std::ffi::OsStr::as_encoded_bytes),
            fs_ubo_fix(),
        );
        let mut fs_has_tex_pre = false;
        if wqm_cond {
            for block in nir::iter_blocks(func_impl) {
                for instr in nir::iter_instrs(block) {
                    if instr.type_ == nir_instr_type_nir_instr_type_tex {
                        fs_has_tex_pre = true;
                    }
                }
            }
        }
        if !wqm_cond || fs_has_tex_pre {
            // T-FS-MIMG-EXEC: the save base matches emit_fs_mimg_group's epilogue,
            // s[62:63] under the knob so s[4:5] stays the FS uniform base,
            // fs_exec_save_sgpr owns the pick for both sites.
            let sv = self.append(Opcode::SMovB64);
            sv.dst = Operand::Fixed {
                phys: fs_exec_save_sgpr(),
                class: RegClass::Sgpr,
            };
            sv.src[0] = Operand::Special(SpecialReg::Exec);

            let wqm = self.append(Opcode::SWqmB64);
            wqm.dst = Operand::Special(SpecialReg::Exec);
            wqm.src[0] = Operand::Special(SpecialReg::Exec);
        }
    }

    /// Emit the FS textured/interp prologue, the closed-source `fs_text.bin`
    /// dw[2..6], before the main walk. When the FS has an interpolation it emits
    /// `s_mov_b32 m0, s9`, when it has a `nir_tex` it emits the unit-0 SRD content
    /// load, so m0 and the SRD land before the interp (the closed order: m0 dw2,
    /// SRD dw3..6, interp dw7..10). It also sets `fs_has_tex` and registers the
    /// texture-coord interp defs into `tex_coord_defs` through
    /// [`resolve_interp_def`], which follows the vecN/mov pack chain so both the
    /// direct `vec2(load_interp.x, load_interp.y)` and the packed
    /// `vec2(vec3(uv.x, uv.y, diffuse).xy)` forms are recognised, the diffuse
    /// (`vec3.z`) not registered. The C++ scan (`:3830`) walks the start block,
    /// the port's body is singular, so the start block is the whole body.
    #[expect(
        non_upper_case_globals,
        reason = "the NIR enum constants come from bindgen and keep the C lowercase names, and the match arms mirror the C++ textured/interp prologue scan (lg1xx_aco_isel.cpp:3830), so the pattern names stay lowercase to match both"
    )]
    fn fs_textured_interp_prologue(&mut self, block: &nir_block) {
        let fs_flat_interp = fs_flat_mode() == FsFlatMode::Interp;
        let mut need_m0 = false;
        let mut need_srd = false;
        for instr in nir::iter_instrs(block) {
            match instr.type_ {
                nir_instr_type_nir_instr_type_intrinsic => {
                    if let Some(intr) = nir::as_intrinsic(instr) {
                        if intr.intrinsic == nir_intrinsic_op_nir_intrinsic_load_interpolated_input
                        {
                            need_m0 = true;
                        }
                        // D1: a flat load_input under the interp knob also goes
                        // through p1/p2, so it needs m0, and emit_interp fills m0
                        // lazily, this lands it in the prologue to match the
                        // closed m0-before-interp order.
                        if fs_flat_interp
                            && intr.intrinsic == nir_intrinsic_op_nir_intrinsic_load_input
                        {
                            need_m0 = true;
                        }
                    }
                }
                nir_instr_type_nir_instr_type_tex => {
                    need_srd = true;
                    self.fs_has_tex = true;
                    if let Some(tex) = nir::as_tex(instr) {
                        // SAFETY: tex.src points at num_srcs nir_tex_src elements
                        // and a tex carries the coord at src[0], so the first
                        // element is in range. The C++ reads tex->src[0].src.ssa
                        // without a num_srcs check.
                        let tex_src = unsafe { &*tex.src };
                        // SAFETY: tex_src.src.ssa is either NULL, which as_ref
                        // yields None for, or a pointer to the coord def the
                        // shader owns for as long as tex.
                        let coord = unsafe { tex_src.src.ssa.as_ref() };
                        if let Some(coord) = coord {
                            // Register the load_interpolated_input defs that feed
                            // the 2D coord (u, v), bounded by the coord's
                            // component count the way the C++ loop is.
                            let limit = u32::from(coord.num_components).min(2);
                            for ch in 0..limit {
                                if let Some(d) = resolve_interp_def(coord, ch) {
                                    self.tex_coord_defs.push(std::ptr::from_ref(d));
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        if need_m0 {
            self.emit_m0_setup();
        }
        // G-MultiTex: the multi-unit path emits the SRD load per nir_tex, so the
        // prologue skips it. That path is deferred, fs_multi_tex is always false
        // here, so the unit-0 load emits.
        if need_srd {
            self.emit_fs_srd();
        }
    }

    /// Emit the VS vertex fetch for a `load_input` and register its result, the
    /// C++ `emit_buffer_load` (`lg1xx_aco_isel.cpp:1134`). The fetch prologue
    /// (the SRD loads and the buffer loads) emits once behind `vs_fetch_ready`,
    /// then every call registers the dest as a `Fixed` VGPR `ValEntry` at
    /// `vs_attr_vbase(base) + component`. The single-attribute path (`:1180`)
    /// is the byte-critical closed-source `vs_text.bin` reference, and the
    /// multi-attribute path (`:1215`) is the desktop 2attr layout with the SRD
    /// chain, the VADDR materialization and the serialization rule. The
    /// `T-V0-PROBE` diagnostic block (`:1139` to `:1179`) is deferred, default
    /// off.
    ///
    /// # Errors
    ///
    /// Infallible for a valid shader, the C++ has no failure return on this path
    /// once the deferred probe block is excluded. The `Result` keeps the shape
    /// the caller propagates.
    #[expect(
        clippy::too_many_lines,
        reason = "a faithful port of the C++ emit_buffer_load (lg1xx_aco_isel.cpp:1134), the byte-critical N=1 single-attribute path and the N>=2 desktop multi-attribute path share the vs_fetch_ready guard and the dest registration, splitting the paths would diverge from the C++ control flow"
    )]
    #[expect(
        clippy::unnecessary_wraps,
        reason = "the C++ emit_buffer_load returns a bool success flag (lg1xx_aco_isel.cpp:1134) that emit_load_input forwards to the walk, and the deferred T-V0-PROBE block returns false at :1158, so the Result stays until that slice lands"
    )]
    fn emit_buffer_load(&mut self, intr: &nir_intrinsic_instr) -> Result<(), Select> {
        // The C++ reads base and component unchecked and assigns them to uint32_t,
        // a wrapping conversion (lg1xx_aco_isel.cpp:1136). The accessor carries
        // the u32 bit pattern, so a negative const_index reads as its pattern and
        // this wraps like the C++.
        let base = nir::intrinsic_base(intr).unwrap_or(0);
        let comp = nir::intrinsic_component(intr).unwrap_or(0);

        if !self.vs_fetch_ready {
            if self.vs_attr_bases.len() <= 1 {
                // N=1: the single-attribute fetch, byte-identical to the
                // closed-source vs_text.bin reference (Fixed physical registers,
                // precolored): s_load_dwordx4 s[0:3] from s[8:9], v_add_u32 v0
                // with the s10 vertex offset, waitcnt, the buffer_load at v0,
                // waitcnt. The format mirrors vs_attr_comps[0] so a vec3 attribute
                // fetches xyzw, not xy (the C++ comment at :1202).
                let comps0 = self.vs_attr_comps.first().copied().unwrap_or(0);
                let cons0 = self.vs_attr_conservative.first().copied().unwrap_or(false);

                let ld = self.append(Opcode::SLoadDwordx4);
                ld.dst = Operand::Fixed {
                    phys: VS_ATTR0_SRD_SGPR,
                    class: RegClass::Sgpr,
                };
                ld.src[0] = Operand::Fixed {
                    phys: VS_VBO_SRD_SGPR,
                    class: RegClass::Sgpr,
                };
                ld.aux[0] = 0;

                let add = self.append(Opcode::VAddU32);
                add.dst = Operand::Fixed {
                    phys: VS_VERTEX_ID_VGPR,
                    class: RegClass::Vgpr,
                };
                add.src[0] = Operand::Fixed {
                    phys: VS_VERTEX_ID_VGPR,
                    class: RegClass::Vgpr,
                };
                add.src[1] = Operand::Fixed {
                    phys: VS_VERTEX_OFFSET_SGPR,
                    class: RegClass::Sgpr,
                };

                let wc1 = self.append(Opcode::SWaitcnt);
                wc1.aux[0] = 0;

                let ins = self.append(buffer_load_format_for_comps(comps0, cons0));
                ins.dst = Operand::Fixed {
                    phys: VS_VERTEX_ID_VGPR,
                    class: RegClass::Vgpr,
                };
                ins.src[0] = Operand::Fixed {
                    phys: VS_VERTEX_ID_VGPR,
                    class: RegClass::Vgpr,
                };
                ins.src[1] = Operand::Fixed {
                    phys: VS_ATTR0_SRD_SGPR,
                    class: RegClass::Sgpr,
                };
                ins.src[2] = Operand::Fixed {
                    phys: VS_VERTEX_ID_VGPR,
                    class: RegClass::Vgpr,
                };
                ins.aux[0] = 0;

                let wc2 = self.append(Opcode::SWaitcnt);
                wc2.aux[0] = 0;
            } else {
                // N>=2: the per-attribute fetch prologue, the desktop 2attr
                // layout (the C++ comment at :1216). One buffer_load per
                // attribute through a single s[8:9] descriptor chain, the vertex
                // index materialized once into the VADDR register, and the SRD
                // loads split so the pair that overwrites the s10 vertex offset
                // (srd == 8) lands after the v_add that reads it.
                let d4_single = test_d4_single_fetch();

                // attr0 SRD -> s[0:3].
                let ld0 = self.append(Opcode::SLoadDwordx4);
                ld0.dst = Operand::Fixed {
                    phys: VS_ATTR0_SRD_SGPR,
                    class: RegClass::Sgpr,
                };
                ld0.src[0] = Operand::Fixed {
                    phys: VS_VBO_SRD_SGPR,
                    class: RegClass::Sgpr,
                };
                ld0.aux[0] = 0;

                // attr1..N-1 SRD pairs that do not overwrite s10 (srd != 8),
                // before the v_add so they run in parallel with attr0's load.
                if !d4_single {
                    for a in 1..self.vs_attr_bases.len() {
                        if self.vs_attr_srd[a] == VS_SRD_REUSE_SBASE_SGPR {
                            continue;
                        }
                        let srd = self.vs_attr_srd[a];
                        // INFALLIBLE: the attribute index a is far below 2^28,
                        // so 0x10 * a stays within u32 and the conversion cannot
                        // fail.
                        let off = u32::try_from(0x10 * a).unwrap_or(u32::MAX);
                        let ld = self.append(Opcode::SLoadDwordx4);
                        ld.dst = Operand::Fixed {
                            phys: srd,
                            class: RegClass::Sgpr,
                        };
                        ld.src[0] = Operand::Fixed {
                            phys: VS_VBO_SRD_SGPR,
                            class: RegClass::Sgpr,
                        };
                        ld.aux[0] = off;
                    }
                }

                // The vertex index materialized once into the VADDR register
                // (the C++ at :1259). It must run before any s_load that writes
                // s[8:11], which overwrites the s10 vertex offset.
                let vaddr = self.vs_attr_vaddr;
                let add = self.append(Opcode::VAddU32);
                add.dst = Operand::Fixed {
                    phys: vaddr,
                    class: RegClass::Vgpr,
                };
                add.src[0] = Operand::Fixed {
                    phys: VS_VERTEX_ID_VGPR,
                    class: RegClass::Vgpr,
                };
                add.src[1] = Operand::Fixed {
                    phys: VS_VERTEX_OFFSET_SGPR,
                    class: RegClass::Sgpr,
                };

                // The SRD pairs that overwrite s10 (srd == 8) land now, after
                // the sbase chain is consumed and s10 is read.
                if !d4_single {
                    for a in 1..self.vs_attr_bases.len() {
                        if self.vs_attr_srd[a] != VS_SRD_REUSE_SBASE_SGPR {
                            continue;
                        }
                        let srd = self.vs_attr_srd[a];
                        // INFALLIBLE: the attribute index a is far below 2^28,
                        // so 0x10 * a stays within u32 and the conversion cannot
                        // fail.
                        let off = u32::try_from(0x10 * a).unwrap_or(u32::MAX);
                        let ld = self.append(Opcode::SLoadDwordx4);
                        ld.dst = Operand::Fixed {
                            phys: srd,
                            class: RegClass::Sgpr,
                        };
                        ld.src[0] = Operand::Fixed {
                            phys: VS_VBO_SRD_SGPR,
                            class: RegClass::Sgpr,
                        };
                        ld.aux[0] = off;
                    }
                }

                let wc0 = self.append(Opcode::SWaitcnt);
                wc0.aux[0] = 0;

                // The fetch serialization rule (the C++ at :1284): when any
                // attribute's dest range, written at its format width, overlaps
                // the next attribute's vbase, serialize every load with a
                // waitcnt, else keep only the trailing one (the 2xvec2 green
                // path, zero regression).
                let mut serialize = false;
                for a in 0..self.vs_attr_comps.len().saturating_sub(1) {
                    let w = buffer_load_format_width(
                        self.vs_attr_comps[a],
                        self.vs_attr_conservative[a],
                    );
                    if self.vs_attr_vbase[a] + w > self.vs_attr_vbase[a + 1] {
                        serialize = true;
                    }
                }

                let bf0 = self.append(buffer_load_format_for_comps(
                    self.vs_attr_comps[0],
                    self.vs_attr_conservative[0],
                ));
                bf0.dst = Operand::Fixed {
                    phys: VS_VERTEX_ID_VGPR,
                    class: RegClass::Vgpr,
                };
                bf0.src[0] = Operand::Fixed {
                    phys: VS_VERTEX_ID_VGPR,
                    class: RegClass::Vgpr,
                };
                bf0.src[1] = Operand::Fixed {
                    phys: VS_ATTR0_SRD_SGPR,
                    class: RegClass::Sgpr,
                };
                bf0.src[2] = Operand::Fixed {
                    phys: vaddr,
                    class: RegClass::Vgpr,
                };
                bf0.aux[0] = 0;
                if serialize {
                    let wc = self.append(Opcode::SWaitcnt);
                    wc.aux[0] = 0;
                }

                // attr1..N-1 fetch into their own vbase, each reading its own SRD
                // pair and the shared VADDR index.
                if !d4_single {
                    for a in 1..self.vs_attr_bases.len() {
                        let vb = self.vs_attr_vbase[a];
                        let srd = self.vs_attr_srd[a];
                        let comps = self.vs_attr_comps[a];
                        let cons = self.vs_attr_conservative[a];
                        let bf = self.append(buffer_load_format_for_comps(comps, cons));
                        bf.dst = Operand::Fixed {
                            phys: vb,
                            class: RegClass::Vgpr,
                        };
                        bf.src[0] = Operand::Fixed {
                            phys: vb,
                            class: RegClass::Vgpr,
                        };
                        bf.src[1] = Operand::Fixed {
                            phys: srd,
                            class: RegClass::Sgpr,
                        };
                        bf.src[2] = Operand::Fixed {
                            phys: vaddr,
                            class: RegClass::Vgpr,
                        };
                        bf.aux[0] = 0;
                        if serialize {
                            let wc = self.append(Opcode::SWaitcnt);
                            wc.aux[0] = 0;
                        }
                    }
                }

                if !serialize {
                    let wc1 = self.append(Opcode::SWaitcnt);
                    wc1.aux[0] = 0;
                }
            }

            self.vs_fetch_ready = true;
        }

        // The fetch result lands in a Fixed contiguous VGPR range. Register the
        // dest as a Fixed ValEntry at vs_attr_vbase(base) + component, the C++
        // at :1341. The single-attribute case has vbase 0, so it degenerates to
        // v0 + component, the shape the C++ had before it introduced
        // `vs_attr_vbase_of` (`:1338`).
        let vb = self.vs_attr_vbase_of(base).unwrap_or(0);
        self.vals.push(ValEntry {
            def: std::ptr::from_ref(&intr.def),
            temp: vb + comp,
            reg_class: RegClass::Vgpr,
            fixed: true,
        });
        Ok(())
    }
}

/// The FS color-output ordinal of a `store_output` intrinsic, the C++
/// `lg1xx_fs_color_index` (`lg1xx_aco_isel.cpp:2221`). `FRAG_RESULT_COLOR` and
/// `FRAG_RESULT_DATA0` give 0, a `DATAi` (DATA0 + i) gives i, and any other
/// location gives -1. It returns the ordinal directly, no `& 0x3f`, and agrees
/// with the target mapping of [`Isel::emit_store_output`].
#[must_use]
fn fs_color_index(intr: &nir_intrinsic_instr) -> i32 {
    // The C++ reads the location unchecked, this falls back to 0 on the
    // (impossible for store_output) unmapped io_semantics slot, which then reads
    // as "not a color output" and gives -1.
    let loc = nir::intrinsic_io_semantics_location(intr).unwrap_or(0);
    if loc == FRAG_RESULT_COLOR || loc == FRAG_RESULT_DATA0 {
        0
    } else if loc > FRAG_RESULT_DATA0 && loc <= FRAG_RESULT_DATA0 + 7 {
        // INFALLIBLE: loc is above DATA0 and at most DATA0 + 7 here, so
        // loc - DATA0 is 1..=7 and fits an i32, the conversion cannot fail.
        // The unwrap_or is a lint-clean extraction, the -1 is unreachable.
        i32::try_from(loc - FRAG_RESULT_DATA0).unwrap_or(-1)
    } else {
        -1
    }
}

/// The highest enabled FS color-output ordinal, the C++ `lg1xx_fs_last_color_output`
/// (`lg1xx_aco_isel.cpp:2233`), the closed-source `fls(color-output mask)`. It
/// walks every block, skips a `store_output` with a zero write mask, and takes the
/// max of [`fs_color_index`] over the rest, or -1 when there is none. The caller
/// only calls it with the `LG1XX_EXP_DONE_LAST_MRT` knob on, so a knob-off
/// export stays byte-identical. The C++ walks every block with `nir_foreach_block`
/// (`nir.h:5205`), and this walks the full CF tree with [`nir::iter_blocks`] to
/// match its scope, so a `store_output` inside an if or loop body still counts.
#[must_use]
fn fs_last_color_output(func_impl: &nir_function_impl) -> i32 {
    let mut last = -1;
    for block in nir::iter_blocks(func_impl) {
        for instr in nir::iter_instrs(block) {
            if instr.type_ != nir_instr_type_nir_instr_type_intrinsic {
                continue;
            }
            let Some(intr) = nir::as_intrinsic(instr) else {
                // INFALLIBLE: the type check above admits only intrinsic
                // instructions, so as_intrinsic returns Some. Reject defensively.
                continue;
            };
            if intr.intrinsic != nir_intrinsic_op_nir_intrinsic_store_output {
                continue;
            }
            let Some(write_mask) = nir::intrinsic_write_mask(intr) else {
                // The store_output row maps WRITE_MASK to a nonzero slot, so
                // this reads Some. The accessor carries the u32 bit pattern, so
                // a negative value reads as its pattern. The continue is defensive
                // for an unmapped flag.
                continue;
            };
            if write_mask == 0 {
                continue;
            }
            let tgt = fs_color_index(intr);
            if tgt > last {
                last = tgt;
            }
        }
    }
    last
}

/// Select a NIR shader into the semantic IR, ported from the C++ `select_nir`
/// (`lg1xx_aco_isel.cpp:3716`). This is the walk skeleton: the entry checks,
/// the single-block requirement, the pre-scans, the control-flow walk, the
/// per-instruction dispatch and the `s_endpgm` terminator. The VS vertex fetch,
/// the FS barycentric interpolation, the FS texture sampling, the exports, the
/// if and loop control flow, the regular ALU single-op mappings and the ALU
/// lowering sequences have landed. Every instruction the dispatch does not
/// accept is rejected with a [`Select`] reason, so a single-block shader
/// whose instructions are all skips still selects into a program ending in
/// `s_endpgm`.
///
/// The `attr_src_formats` argument is the VS vertex-fetch format array the real
/// isel reads, one `pipe_format` per attribute location. The attribute pre-scan
/// consumes it, and an empty slice runs the conservative inference.
///
/// # Errors
///
/// A [`Select`] naming the unsupported NIR feature, or the empty-body reject
/// the walk makes before it starts.
pub fn select_nir(nir: &mut nir_shader, attr_src_formats: &[u32]) -> Result<Program, Select> {
    // Read the stage before `entrypoint_mut` hands the impl back mutably, the
    // mutable reference keeps the shader borrowed for its lifetime.
    let is_fs = nir.info.stage() == mesa_shader_stage_MESA_SHADER_FRAGMENT;
    // The C++ `if (!nir) return false` at :3723 is dropped: a `&mut nir_shader`
    // is non-null by construction.
    let Some(func_impl) = nir::entrypoint_mut(nir) else {
        return Err(Select::NoEntrypoint);
    };
    // The C++ at :3730 assigns `nir_start_block(impl)` to a block and returns
    // false on null. A well-formed empty body casts the tail sentinel to a
    // block rather than yielding null, so this rejects it explicitly.
    if nir::body_is_empty(func_impl) {
        return Err(Select::EmptyBody);
    }
    // C++ :3738 runs `nir_divergence_analysis` for a non-singular body. The
    // uniformity decision reads those flags, and `select_if` and
    // `phi_scalar_flags` reject a divergent condition, so the analysis must run
    // before the walk. A single-block shader has no branch decision, so this
    // skips it, keeping the existing behavior and avoiding the pass on
    // hand-built NIR that lacks full metadata.
    if !nir::body_is_singular(func_impl) {
        divergence::divergence_analysis(func_impl);
    }

    let mut c = Isel {
        is_fs,
        ..Default::default()
    };
    c.cur_block = c.prog.add_block();

    // T-EXP-DONE-LAST-MRT: pre-scan the highest enabled color output before any
    // emit, the C++ :3748, ahead of the FS prologue. The knob off keeps the -1
    // sentinel and the done/vm rules unchanged. The pre-scan walks the full CF
    // tree, so an export inside an if or loop body still sets the ordinal.
    if c.is_fs && exp_done_last_mrt() {
        c.fs_last_mrt = fs_last_color_output(func_impl);
    }

    // The FS prologues before the main walk, the C++ order: the WQM prologue
    // (:3791), the textured/interp prologue (:3826). They emit the whole-quad
    // exec save, m0 and the unit-0 SRD content load ahead of the interp, and set
    // fs_has_tex and the texture-coord defs the walk's emit_interp reads. The
    // load_uniform pre-scan (:3903) lands with the uniform slice.
    if c.is_fs {
        c.fs_wqm_prologue(func_impl);
        // The C++ textured/interp prologue scans the start block (:3830), the
        // first body node, so this takes the first block of the body the same
        // way and leaves an if or loop body to the main walk.
        if let Some(block) = nir::iter_cf_nodes(func_impl).find_map(nir::as_block) {
            c.fs_textured_interp_prologue(block);
        }
    }

    // The pre-scans between the entry checks and the walk, the C++ order: the
    // load_vertex_id reservation (:3884), the VTF survey (:3913), the VS
    // attribute layout (:3955). The VTF pre-scan runs only under LG1XX_VTF,
    // default off, and raises the mask-pool-base the allocator reads. The
    // attribute pre-scan runs for every stage and wires attr_src_formats into the
    // fetch the VS walk reads.
    c.prescan_load_vertex_id(func_impl);
    if !c.is_fs && vs_tex_fetch_policy() {
        c.prescan_vtf(func_impl);
    }
    c.prescan_vs_attributes(func_impl, attr_src_formats);

    // C++ :4068 pass 1: collect and materialize the constants before the walk.
    c.constants_pass(func_impl)?;
    // R1 Form 1 (C++ :4073): materialize the divergent-phi constant in-edges
    // into the VGPR pool after the existing pool numbering, so a phi edge copy
    // resolves its constant source instead of rejecting.
    materialize_phi_edge_constants(&mut c, func_impl)?;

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

/// Walk one control-flow node, the C++ `select_cf_node` (`:3638`). A block
/// dispatches to [`select_block`], computing the `skip_instr` for an `if` whose
/// condition is a single-use mappable compare in that block, an `if` node
/// recurses through [`select_if`], and a `loop` node recurses through
/// [`select_loop`].
#[expect(
    non_upper_case_globals,
    reason = "the NIR enum constants come from bindgen and keep the C lowercase names, and the match arms mirror the C++ select_cf_node switch cases (lg1xx_aco_isel.cpp:3638), so the pattern names stay lowercase to match both"
)]
fn select_cf_node(c: &mut Isel, node: &nir_cf_node) -> Result<(), Select> {
    match node.type_ {
        nir_cf_node_type_nir_cf_node_block => {
            // INFALLIBLE: this arm runs only for a block node, so as_block
            // returns Some. Reject defensively, no panic.
            let Some(block) = nir::as_block(node) else {
                return Err(Select::ControlFlow);
            };
            // P4 (C++ :3646): if the node right after this block is an `if`
            // whose condition is a single-use mappable compare in this block,
            // skip that compare so `select_if` emits the `s_cmp` instead of
            // leaving a dead `v_cmp` that also takes a VGPR/VCC pair.
            let mut skip_instr = None;
            if let Some(next) = nir::cf_node_next(node) {
                if let Some(iff) = nir::as_if(next) {
                    if if_cond_skippable(block, iff) {
                        // SAFETY: if_cond_skippable returned true only when the
                        // condition ssa is non-null, so as_ref yields Some and
                        // def_instr recovers the compare instruction.
                        let cond = unsafe { iff.condition.ssa.as_ref() };
                        if let Some(cond) = cond {
                            skip_instr = Some(nir::def_instr(cond));
                        }
                    }
                }
            }
            select_block(c, block, skip_instr)
        }
        nir_cf_node_type_nir_cf_node_if => {
            // INFALLIBLE: this arm runs only for an if node, so as_if returns
            // Some. Reject defensively, no panic.
            let Some(iff) = nir::as_if(node) else {
                return Err(Select::ControlFlow);
            };
            select_if(c, iff)
        }
        nir_cf_node_type_nir_cf_node_loop => {
            // INFALLIBLE: this arm runs only for a loop node, so as_loop returns
            // Some. Reject defensively, no panic.
            let Some(loop_) = nir::as_loop(node) else {
                return Err(Select::ControlFlow);
            };
            select_loop(c, loop_)
        }
        // Any other CF node type rejects, the C++ select_cf_node default.
        _ => Err(Select::ControlFlow),
    }
}

/// Walk one block's instructions, the C++ `select_block` (`:3257`). The `skip_instr`
/// is the one instruction the walk emits nothing for: `select_cf_node` passes the
/// P4 if condition that `select_if` re-emits as an `s_cmp` (`:3653`), and
/// `select_loop` will pass the loop exit condition it emits itself (`:3465`). Phi
/// instructions are skipped before the dispatch. The C++ handles them by edge
/// copies and val-table registration in the control-flow slice (`:3256`,
/// `:3458`, `:3423`), not the constant pass. The `load_const`, undef, deref
/// and jump types emit nothing, constants materializing in the constant pass
/// that the export slice wired into the walk.
#[expect(
    non_upper_case_globals,
    reason = "the NIR enum constants come from bindgen and keep the C lowercase names, and the match arms mirror the C++ select_block switch cases (lg1xx_aco_isel.cpp:3264 to :3356), so the pattern names stay lowercase to match both"
)]
fn select_block(
    c: &mut Isel,
    block: &nir_block,
    skip_instr: Option<&nir_instr>,
) -> Result<(), Select> {
    for instr in nir::iter_instrs(block) {
        if instr.type_ == nir_instr_type_nir_instr_type_phi {
            continue;
        }
        // The C++ `if (skip_instr && instr == skip_instr) continue` (:3262), a
        // pointer compare against the one instruction the caller re-emits.
        if skip_instr.is_some_and(|skip| std::ptr::eq(skip, instr)) {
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
                select_alu(c, alu)?;
            }
            nir_instr_type_nir_instr_type_tex => {
                let Some(tex) = nir::as_tex(instr) else {
                    // INFALLIBLE: this arm runs only for a texture type, so
                    // as_tex returns Some. Reject defensively, no panic.
                    return Err(Select::UnsupportedInstrType(instr.type_));
                };
                // The C++ emit_tex (:1748), the FS single-unit texture sample.
                c.emit_tex(tex)?;
            }
            other => return Err(Select::UnsupportedInstrType(other)),
        }
    }
    Ok(())
}

/// Map a NIR integer compare op to the SOPC base condition and the unsigned
/// bit, the C++ `sopc_cond_of_nir` (`lg1xx_aco_isel.cpp:3064`). The SOPC
/// condition codes differ from the VOPC ones (SOPC `ge` is 3, VOPC `ige` is 6),
/// and this maps only the six base integer compares the C++ switches on, the
/// 32-bit and float variants fall through to `None`. Returns
/// `(cond, is_unsigned)`.
#[must_use]
#[expect(
    non_upper_case_globals,
    reason = "the NIR op constants come from bindgen and keep the C lowercase names, and the match arms mirror the C++ sopc_cond_of_nir switch cases (lg1xx_aco_isel.cpp:3064), so the pattern names stay lowercase to match both"
)]
fn sopc_cond_of_nir(op: nir_op) -> Option<(u32, u32)> {
    match op {
        nir_op_nir_op_ieq => Some((0, 0)),
        nir_op_nir_op_ine => Some((1, 0)),
        nir_op_nir_op_ige => Some((3, 0)),
        nir_op_nir_op_ilt => Some((4, 0)),
        nir_op_nir_op_uge => Some((3, 1)),
        nir_op_nir_op_ult => Some((4, 1)),
        _ => None,
    }
}

/// Whether a def resolves to a scalar (SGPR or constant) operand, the C++
/// `def_scalar_resolvable` (`lg1xx_aco_isel.cpp:470`), R1 Form 3. A constant
/// folds, a `load_uniform` is scalar, a phi resolves to its recorded scalar
/// flag, and an `iadd` up to depth 4 resolves when both operands do. The float
/// ALU ops have no scalar path, so they resolve `false`. `phis` holds the phi
/// defs and `scalar` the parallel flags of the greatest-fixpoint iteration.
#[expect(
    non_upper_case_globals,
    reason = "the NIR instr type constants come from bindgen and keep the C lowercase names, and the match arms mirror the C++ def_scalar_resolvable switch cases (lg1xx_aco_isel.cpp:470), so the pattern names stay lowercase to match both"
)]
fn def_scalar_resolvable(d: &nir_def, phis: &[&nir_def], scalar: &[bool], depth: u32) -> bool {
    if def_const_bits(d, 0).is_some() {
        return true;
    }
    let instr = nir::def_instr(d);
    match instr.type_ {
        nir_instr_type_nir_instr_type_intrinsic => nir::as_intrinsic(instr)
            .is_some_and(|intr| intr.intrinsic == nir_intrinsic_op_nir_intrinsic_load_uniform),
        nir_instr_type_nir_instr_type_phi => {
            for (i, phi_def) in phis.iter().enumerate() {
                if std::ptr::eq(*phi_def, d) {
                    return scalar.get(i).copied().unwrap_or(false);
                }
            }
            false
        }
        nir_instr_type_nir_instr_type_alu => {
            // INFALLIBLE: this arm runs only for an ALU type, so as_alu returns
            // Some. Reject defensively, no panic.
            let Some(alu) = nir::as_alu(instr) else {
                return false;
            };
            if alu.op != nir_op_nir_op_iadd || depth >= 4 {
                return false;
            }
            // SAFETY: alu.src is the flexible array at the end of the alu
            // instr, and as_slice(2) reads the 2 nir_alu_src elements an iadd
            // carries, so the slice stays within the alu allocation.
            let srcs = unsafe { alu.src.as_slice(2) };
            // SAFETY: srcs[0].src.ssa and srcs[1].src.ssa are each either NULL,
            // which as_ref yields None for, or a pointer to the source def the
            // shader owns for as long as alu.
            let (Some(a), Some(b)) = (
                unsafe { srcs.first().and_then(|s| s.src.ssa.as_ref()) },
                unsafe { srcs.get(1).and_then(|s| s.src.ssa.as_ref()) },
            ) else {
                return false;
            };
            def_scalar_resolvable(a, phis, scalar, depth + 1)
                && def_scalar_resolvable(b, phis, scalar, depth + 1)
        }
        _ => false,
    }
}

/// Compute the SGPR scalar flag for each phi, the C++ `phi_scalar_flags`
/// (`lg1xx_aco_isel.cpp:508`). The flag starts as "not divergent at the use
/// block", then a greatest-fixpoint iteration clears it for any phi with an
/// in-edge source that does not resolve scalar, so a counter loop converges
/// from all-true. A phi that is uniform but whose edge is not scalarizable
/// becomes a VGPR, a performance loss the C++ accepts over a wrong SGPR.
#[must_use]
fn phi_scalar_flags(phis: &[&nir_phi_instr], use_block: &nir_block) -> Vec<bool> {
    let defs: Vec<&nir_def> = phis.iter().map(|phi| &phi.def).collect();
    let mut scalar: Vec<bool> = phis
        .iter()
        .map(|phi| !divergence::is_divergent_at_use_block(&phi.def, use_block))
        .collect();
    let mut changed = true;
    while changed {
        changed = false;
        for (i, phi) in phis.iter().enumerate() {
            if !scalar[i] {
                continue;
            }
            for ps in nir::iter_phi_srcs(phi) {
                // SAFETY: ps.src.ssa is either NULL, which as_ref yields None
                // for, or a pointer to the source def the shader owns for as
                // long as phi.
                let Some(src_def) = (unsafe { ps.src.ssa.as_ref() }) else {
                    continue;
                };
                if !def_scalar_resolvable(src_def, &defs, &scalar, 0) {
                    scalar[i] = false;
                    changed = true;
                    break;
                }
            }
        }
    }
    scalar
}

/// Resolve a def to a scalar (SGPR) operand, the C++ `resolve_uniform_operand`
/// (`lg1xx_aco_isel.cpp:3027`). A constant becomes an inline operand or a
/// materialized SGPR, a `load_uniform` lazily emits its load and reads back the
/// registered SGPR, and any other value must already live in an SGPR. A
/// divergent or VGPR value returns `None`, the caller rejects rather than emit
/// a whole-wave branch on it.
fn resolve_uniform_operand(c: &mut Isel, def: &nir_def) -> Option<Operand> {
    if let Some(bits) = def_const_bits(def, 0) {
        if is_inline_const(bits) {
            return Some(const_operand(bits));
        }
        let sgpr = c.materialize_const_sgpr(bits)?;
        return Some(Operand::Temp {
            id: sgpr,
            class: RegClass::Sgpr,
        });
    }
    let mut entry = c.ctx_val(def).copied();
    if entry.is_none() {
        // A load_uniform def is not in the value table yet, so emit its load
        // here and read the registered SGPR back. as_intrinsic yields None for
        // a non-intrinsic def, which skips the emit and lets the entry? below
        // reject, the defensive path for a def that is not a uniform load.
        if let Some(intr) = nir::as_intrinsic(nir::def_instr(def)) {
            if intr.intrinsic == nir_intrinsic_op_nir_intrinsic_load_uniform {
                c.emit_uniform_load(intr);
                entry = c.ctx_val(def).copied();
            }
        }
    }
    let entry = entry?;
    if entry.reg_class != RegClass::Sgpr {
        // A divergent or VGPR value, the MVP rejects it rather than emit a
        // wrong branch.
        return None;
    }
    Some(val_entry_operand(&entry, 0))
}

/// Emit the edge copy that feeds a phi's predecessor value into its temp, the
/// C++ `emit_phi_edge_copy` (`lg1xx_aco_isel.cpp:3079`). The phi must already
/// be registered in the value table, and the source must resolve: an SGPR phi
/// through [`resolve_uniform_operand`] into an `s_mov_b32`, a VGPR phi through
/// [`Isel::resolve_vgpr_operand`] into a `v_mov_b32`. Reusing the one temp for
/// every edge is the double-def the register allocator reads as one interval
/// covering the whole region, no parallel-copy semantics needed.
fn emit_phi_edge_copy(c: &mut Isel, phi: &nir_phi_instr, pred: &nir_block) -> Option<()> {
    let entry = *c.ctx_val(&phi.def)?;
    // SAFETY: nir::phi_src_from_block walks the phi's srcs list and compares
    // each source's pred block, all owned by the shader for as long as phi.
    let ps = nir::phi_src_from_block(phi, pred)?;
    // SAFETY: ps.src.ssa is either NULL, which as_ref yields None for, or a
    // pointer to the source def the shader owns for as long as phi.
    let src_def = unsafe { ps.src.ssa.as_ref() }?;
    if entry.reg_class == RegClass::Sgpr {
        let src = resolve_uniform_operand(c, src_def)?;
        let ins = c.append(Opcode::SMovB32);
        ins.dst = Operand::Temp {
            id: entry.temp,
            class: RegClass::Sgpr,
        };
        ins.src[0] = src;
    } else {
        let src = c.resolve_vgpr_operand(src_def, 0)?;
        let ins = c.append(Opcode::VMovB32);
        ins.dst = Operand::Temp {
            id: entry.temp,
            class: RegClass::Vgpr,
        };
        ins.src[0] = src;
    }
    Some(())
}

/// Materialize the constant in-edges of the divergent phis into the VGPR pool,
/// the C++ `materialize_phi_edge_constants` (`lg1xx_aco_isel.cpp:2978`). A
/// uniform phi's constant edge does not go through the pool, a divergent phi's
/// constant edge does, so the edge copy resolves it instead of rejecting. The
/// pool keeps its existing numbering, the new entries append after it.
fn materialize_phi_edge_constants(
    c: &mut Isel,
    func_impl: &nir_function_impl,
) -> Result<(), Select> {
    for block in nir::iter_blocks(func_impl) {
        for instr in nir::iter_instrs(block) {
            if instr.type_ != nir_instr_type_nir_instr_type_phi {
                continue;
            }
            // INFALLIBLE: this arm runs only for a phi type, so as_phi returns
            // Some. Skip defensively, no panic.
            let Some(phi) = nir::as_phi(instr) else {
                continue;
            };
            if !divergence::is_divergent_at_use_block(&phi.def, block) {
                continue;
            }
            for ps in nir::iter_phi_srcs(phi) {
                // SAFETY: ps.src.ssa is either NULL, which as_ref yields None
                // for, or a pointer to the source def the shader owns for as
                // long as phi.
                let Some(src_def) = (unsafe { ps.src.ssa.as_ref() }) else {
                    continue;
                };
                let Some(bits) = def_const_bits(src_def, 0) else {
                    continue;
                };
                if c.ctx_const_vgpr(bits).is_some() {
                    continue;
                }
                if c.materialize_const_vgpr(bits).is_none() {
                    return Err(Select::RegisterExhausted);
                }
            }
        }
    }
    Ok(())
}

/// Whether the if condition in the preceding block can be skipped, the C++
/// `if_cond_skippable` (`lg1xx_aco_isel.cpp:3623`). The condition must live in
/// `b`, be a single-use mappable compare, so `select_block` skips it and
/// `select_if` emits the `s_cmp` instead of leaving a dead `v_cmp` that also
/// takes a VGPR/VCC pair. `list_is_singular` counts every use of the condition
/// def, the `if`-tagged use included, the raw `list_head` check the C++ runs.
#[must_use]
fn if_cond_skippable(b: &nir_block, iff: &nir_if) -> bool {
    // SAFETY: iff.condition.ssa is either NULL, which as_ref yields None for,
    // or a pointer to the condition def the shader owns for as long as iff.
    let Some(cond) = (unsafe { iff.condition.ssa.as_ref() }) else {
        return false;
    };
    let ci = nir::def_instr(cond);
    // SAFETY: ci.block is either NULL, a def not in a block, which the eq check
    // rejects, or a valid nir_block the shader owns for as long as ci.
    let ci_block = unsafe { ci.block.as_ref() };
    if !ci_block.is_some_and(|blk| std::ptr::eq(blk, b)) {
        return false;
    }
    if ci.type_ != nir_instr_type_nir_instr_type_alu {
        return false;
    }
    if !nir::list_is_singular(&cond.uses) {
        return false;
    }
    // INFALLIBLE: the type check above admits only an ALU, so as_alu returns
    // Some. Reject defensively, no panic.
    let Some(alu) = nir::as_alu(ci) else {
        return false;
    };
    sopc_cond_of_nir(alu.op).is_some()
}

/// The canonical loop exit `if`, the C++ `canonical_exit_if`
/// (`lg1xx_aco_isel.cpp:3107`). It returns the single `if` in the loop body when
/// that `if` is the canonical exit shape: a non-null condition, a then leg of
/// exactly one block holding exactly one instruction, a `nir_jump_break`, and an
/// else leg the C++ accepts with at most one block node. The C++ comment says
/// the else is empty but the code never checks it, and [`select_loop`] never
/// emits the else leg, so a non-empty else block would silently drop its
/// instructions. The port keeps that C++ behavior, a known gap it does not
/// close. Any other shape, a second `if`, a nested loop, or a
/// non-block body node, returns `None` and [`select_loop`] rejects.
fn canonical_exit_if(loop_: &nir_loop) -> Option<&nir_if> {
    let mut exit_if: Option<&nir_if> = None;
    for node in nir::iter_cf_nodes_of(&loop_.body) {
        if node.type_ == nir_cf_node_type_nir_cf_node_if {
            // INFALLIBLE: this arm runs only for an if node, so as_if returns
            // Some. The ? rejects defensively, no panic.
            let iff = nir::as_if(node)?;
            if exit_if.is_some() {
                // A second if in the body, the MVP rejects.
                return None;
            }
            // SAFETY: iff.condition.ssa is either NULL, which as_ref yields None
            // for, or a pointer to the condition def the shader owns for as long
            // as iff. A null condition rejects, the C++ !iff->condition.ssa
            // check at :3115, and the ? performs that reject here.
            unsafe { iff.condition.ssa.as_ref() }?;
            // then: exactly one block, holding exactly one instruction, a break.
            let mut tb: Option<&nir_block> = None;
            for t in nir::iter_cf_nodes_of(&iff.then_list) {
                if t.type_ != nir_cf_node_type_nir_cf_node_block || tb.is_some() {
                    return None;
                }
                // INFALLIBLE: the type check admits only a block node and
                // as_block is the container_of cast nir_cf_node_as_block
                // performs, which cannot fail on one. The ? rejects defensively.
                let b = nir::as_block(t)?;
                tb = Some(b);
            }
            // An empty then leg, the break must live there, and the ? rejects it.
            let tb = tb?;
            if !nir::exec_list_is_singular(&tb.instr_list) {
                return None;
            }
            // The singular instr_list holds one instruction, first and last alike,
            // so the C++ nir_block_ends_in_jump and nir_block_last_instr reads
            // reduce to it. INFALLIBLE: exec_list_is_singular being true means the
            // list is non-empty, so next yields the one instruction, and the ?
            // rejects defensively if it ever did not.
            let instr = nir::iter_instrs(tb).next()?;
            if instr.type_ != nir_instr_type_nir_instr_type_jump {
                return None;
            }
            // INFALLIBLE: the type check above admits only a jump, and the ?
            // rejects defensively if it ever did not.
            let jump = nir::as_jump(instr)?;
            if jump.type_ != nir_jump_type_nir_jump_break {
                return None;
            }
            // else: the C++ check (:3134) only requires each else node to be a
            // block and at most one. The C++ comment (:3132) says the else is
            // empty, but the check never verifies it. Ported as is, so a
            // non-empty else block would drop its instructions.
            let mut ec = 0usize;
            for e in nir::iter_cf_nodes_of(&iff.else_list) {
                if e.type_ != nir_cf_node_type_nir_cf_node_block {
                    return None;
                }
                ec += 1;
                if ec > 1 {
                    return None;
                }
            }
            exit_if = Some(iff);
        } else if node.type_ != nir_cf_node_type_nir_cf_node_block {
            // A nested loop or another non-block body node, the MVP rejects.
            return None;
        }
    }
    exit_if
}

/// Lower a structured loop, the C++ `select_loop`
/// (`lg1xx_aco_isel.cpp:3364`). The MVP handles the canonical loop shape: a
/// header and a latch that differ, a header with exactly two predecessors, a
/// [`canonical_exit_if`] exit, and a body of exactly the three nodes header,
/// `exit_if` and latch. The exit condition must be a uniform mappable integer
/// compare. The header phis pre-register SGPR-or-VGPR by [`phi_scalar_flags`],
/// the SGPR phis' latch-edge `iadd` defs join the loop uniform set so
/// [`Isel::emit_alu`] emits their `s_add_i32`, and the preheader and latch feed
/// the phis through [`emit_phi_edge_copy`]. The block order is header (`s_cmp` plus
/// `s_cbranch_scc1` to exit), latch (back to header), exit (the outer walk
/// continues into it). Anything else rejects with [`Select::ControlFlow`].
#[expect(
    clippy::too_many_lines,
    reason = "a faithful port of the C++ select_loop (lg1xx_aco_isel.cpp:3364), one function that pre-registers the phis, marks the counter chain, emits the header, latch and exit blocks, and backfills the header branch target, so it stays one unit to match the C++"
)]
fn select_loop(c: &mut Isel, loop_: &nir_loop) -> Result<(), Select> {
    // The C++ select_loop rejects a missing or degenerate header or latch with
    // return false (lg1xx_aco_isel.cpp:3368). This port rejects the same shapes
    // through the None cases below and the header == latch and pred count checks.
    let Some(header) = nir::loop_first_block(loop_) else {
        return Err(Select::ControlFlow);
    };
    let Some(latch) = nir::loop_last_block(loop_) else {
        return Err(Select::ControlFlow);
    };
    if std::ptr::eq(header, latch) {
        return Err(Select::ControlFlow);
    }
    if nir::block_num_preds(header) != 2 {
        return Err(Select::ControlFlow);
    }

    let exit_if = canonical_exit_if(loop_).ok_or(Select::ControlFlow)?;

    // The body must be exactly the three nodes header, exit_if and latch.
    let mut nc = 0usize;
    let mut seen_header = false;
    let mut seen_if = false;
    let mut seen_latch = false;
    for node in nir::iter_cf_nodes_of(&loop_.body) {
        nc += 1;
        if std::ptr::eq(node, &raw const header.cf_node) {
            seen_header = true;
        } else if std::ptr::eq(node, &raw const exit_if.cf_node) {
            seen_if = true;
        } else if std::ptr::eq(node, &raw const latch.cf_node) {
            seen_latch = true;
        } else {
            return Err(Select::ControlFlow);
        }
    }
    if nc != 3 || !seen_header || !seen_if || !seen_latch {
        return Err(Select::ControlFlow);
    }

    // The exit condition, a uniform mappable integer compare.
    // SAFETY: exit_if.condition.ssa is either NULL, which as_ref yields None for,
    // or a pointer to the condition def the shader owns for as long as exit_if.
    let Some(cond) = (unsafe { exit_if.condition.ssa.as_ref() }) else {
        return Err(Select::ControlFlow);
    };
    let cond_instr = nir::def_instr(cond);
    if cond_instr.type_ != nir_instr_type_nir_instr_type_alu {
        return Err(Select::ControlFlow);
    }
    // INFALLIBLE: the type check above admits only an ALU, so as_alu returns Some.
    let Some(cond_alu) = nir::as_alu(cond_instr) else {
        return Err(Select::ControlFlow);
    };
    let Some((scond, is_unsigned)) = sopc_cond_of_nir(cond_alu.op) else {
        return Err(Select::ControlFlow);
    };
    if divergence::is_divergent_at_use_block(cond, header) {
        return Err(Select::ControlFlow);
    }

    // The header phis, at most four, pre-registered SGPR-or-VGPR (R1 Form 3).
    let header_phis: Vec<&nir_phi_instr> = nir::iter_instrs(header)
        .filter(|instr| instr.type_ == nir_instr_type_nir_instr_type_phi)
        .filter_map(nir::as_phi)
        .collect();
    if header_phis.len() > 4 {
        return Err(Select::ControlFlow);
    }
    let header_scalar = phi_scalar_flags(&header_phis, header);
    for (phi, &scalar) in header_phis.iter().zip(&header_scalar) {
        let temp = if scalar {
            c.alloc_sgpr()
        } else {
            c.alloc_vgpr()
        }
        .ok_or(Select::RegisterExhausted)?;
        let reg_class = if scalar {
            RegClass::Sgpr
        } else {
            RegClass::Vgpr
        };
        c.vals.push(ValEntry {
            def: std::ptr::from_ref(&phi.def),
            temp,
            reg_class,
            fixed: false,
        });
        if scalar {
            c.loop_uniform_defs.push(std::ptr::from_ref(&phi.def));
        }
    }

    // The latch-edge iadd defs of the SGPR phis join the loop uniform set, so
    // emit_alu emits their s_add_i32 and the counter matches the SGPR phi.
    for phi in &header_phis {
        let is_sgpr = c
            .ctx_val(&phi.def)
            .is_some_and(|pv| pv.reg_class == RegClass::Sgpr);
        if !is_sgpr {
            continue;
        }
        // SAFETY: phi_src_from_block walks the phi's srcs list and compares each
        // source's pred block, all owned by the shader for as long as phi.
        let Some(ps) = nir::phi_src_from_block(phi, latch) else {
            return Err(Select::ControlFlow);
        };
        // SAFETY: ps.src.ssa is either NULL, which as_ref yields None for, or a
        // pointer to the source def the shader owns for as long as phi.
        let Some(src_def) = (unsafe { ps.src.ssa.as_ref() }) else {
            return Err(Select::ControlFlow);
        };
        let si = nir::def_instr(src_def);
        if si.type_ == nir_instr_type_nir_instr_type_alu {
            // INFALLIBLE: the type check above admits only an ALU.
            if let Some(sa) = nir::as_alu(si) {
                if sa.op == nir_op_nir_op_iadd {
                    c.loop_uniform_defs.push(std::ptr::from_ref(&sa.def));
                }
            }
        }
    }

    // The preheader, the unique non-latch predecessor, feeds the phi edge copies.
    let preheader = nir::loop_preheader(header, latch).ok_or(Select::ControlFlow)?;
    for phi in &header_phis {
        emit_phi_edge_copy(c, phi, preheader).ok_or(Select::ControlFlow)?;
    }

    // The header block: the non-phi, non-condition instructions, then s_cmp and
    // s_cbranch_scc1 to exit. add_block may reallocate the blocks vector, so the
    // terminator is written by index and the branch target backfilled by index.
    let header_id = c.prog.blocks.len();
    c.cur_block = c.prog.add_block();
    select_block(c, header, Some(cond_instr))?;
    // SAFETY: cond_alu.src is the flexible array at the end of the alu instr, and
    // as_slice(2) reads the 2 nir_alu_src elements a compare carries.
    let cond_srcs = unsafe { cond_alu.src.as_slice(2) };
    // SAFETY: each compare source ssa is either NULL, which as_ref yields None
    // for, or a pointer to the source def the shader owns for as long as cond_alu.
    let (Some(src0_def), Some(src1_def)) = (
        unsafe { cond_srcs.first().and_then(|s| s.src.ssa.as_ref()) },
        unsafe { cond_srcs.get(1).and_then(|s| s.src.ssa.as_ref()) },
    ) else {
        return Err(Select::ControlFlow);
    };
    let cs0 = resolve_uniform_operand(c, src0_def).ok_or(Select::ControlFlow)?;
    let cs1 = resolve_uniform_operand(c, src1_def).ok_or(Select::ControlFlow)?;
    let sc = c.append(Opcode::SCmp);
    sc.src[0] = cs0;
    sc.src[1] = cs1;
    sc.aux[0] = scond;
    sc.aux[1] = is_unsigned;
    c.prog.blocks[header_id].term = Terminator {
        kind: Term::CBranch,
        opcode: Opcode::SCbranchScc1,
        target: u32::MAX,
    };

    // The latch block: the instructions, the latch edge copies, then the back
    // branch to the header.
    let latch_id = c.prog.blocks.len();
    c.cur_block = c.prog.add_block();
    select_block(c, latch, None)?;
    for phi in &header_phis {
        emit_phi_edge_copy(c, phi, latch).ok_or(Select::ControlFlow)?;
    }
    let header_target = u32::try_from(header_id).map_err(|_| Select::ControlFlow)?;
    c.prog.blocks[latch_id].term = Terminator {
        kind: Term::Branch,
        opcode: Opcode::SBranch,
        target: header_target,
    };

    // The exit block, which the outer walk continues emitting into. The header
    // branch target is backfilled to it.
    c.cur_block = c.prog.add_block();
    let exit_index = u32::try_from(c.prog.blocks.len() - 1).map_err(|_| Select::ControlFlow)?;
    c.prog.blocks[header_id].term.target = exit_index;

    Ok(())
}

/// Lower a structured `if`, the C++ `select_if` (`lg1xx_aco_isel.cpp:3532`).
/// The condition must be a uniform mappable integer compare whose predecessor
/// and successor are plain blocks, and both legs must be non-empty. An empty
/// leg rejects with [`Select::ControlFlow`]. The block order is always
/// `[cur][then][else][join]`, so there is no polarity special case: `cur`
/// carries the `s_cmp` and a `s_cbranch_scc0` to `else` (cond true falls
/// through to `then`, cond false branches to `else`), the `then` leg ends in an
/// `s_branch` to `join`, and `else` falls through to `join`. The join block's
/// phis are pre-registered SGPR-or-VGPR by [`phi_scalar_flags`], and each leg
/// ends with an edge copy feeding them. The condition compare itself lives in
/// the predecessor block and is skipped by [`select_block`] through
/// [`if_cond_skippable`], so this emits only the `s_cmp` and the terminator.
#[expect(
    clippy::too_many_lines,
    reason = "a faithful port of the C++ select_if (lg1xx_aco_isel.cpp:3532), one function that emits the s_cmp, recurses both legs, and backfills the two terminators, so it stays one unit to match the C++"
)]
fn select_if(c: &mut Isel, iff: &nir_if) -> Result<(), Select> {
    // SAFETY: iff.condition.ssa is either NULL, which as_ref yields None for,
    // or a pointer to the condition def the shader owns for as long as iff.
    let Some(cond) = (unsafe { iff.condition.ssa.as_ref() }) else {
        return Err(Select::ControlFlow);
    };
    let cond_instr = nir::def_instr(cond);
    // The condition must be an ALU compare this slice can map to an s_cmp.
    if cond_instr.type_ != nir_instr_type_nir_instr_type_alu {
        return Err(Select::ControlFlow);
    }
    // INFALLIBLE: the type check above admits only an ALU, so as_alu returns
    // Some. Reject defensively, no panic.
    let Some(cond_alu) = nir::as_alu(cond_instr) else {
        return Err(Select::ControlFlow);
    };
    let Some((scond, is_unsigned)) = sopc_cond_of_nir(cond_alu.op) else {
        return Err(Select::ControlFlow);
    };

    // The predecessor block, where the s_cmp lands and the condition was
    // computed. It must be a plain block, not a loop or if exit.
    let Some(prev) = nir::cf_node_prev(&iff.cf_node) else {
        return Err(Select::ControlFlow);
    };
    if prev.type_ != nir_cf_node_type_nir_cf_node_block {
        return Err(Select::ControlFlow);
    }
    // INFALLIBLE: the type check above admits only a block, so as_block returns
    // Some. Reject defensively, no panic.
    let Some(cur_nir) = nir::as_block(prev) else {
        return Err(Select::ControlFlow);
    };
    if divergence::is_divergent_at_use_block(cond, cur_nir) {
        // R1 hard constraint: a divergent condition must not take a whole-wave
        // s_cmp + s_cbranch, it would branch silently wrong.
        return Err(Select::ControlFlow);
    }

    // The successor block, the join. It must be a plain block.
    let Some(next) = nir::cf_node_next(&iff.cf_node) else {
        return Err(Select::ControlFlow);
    };
    if next.type_ != nir_cf_node_type_nir_cf_node_block {
        return Err(Select::ControlFlow);
    }
    // INFALLIBLE: the type check above admits only a block, so as_block returns
    // Some. Reject defensively, no panic.
    let Some(join_nir) = nir::as_block(next) else {
        return Err(Select::ControlFlow);
    };
    // The last block of each leg, the source of the join phi edge copies.
    let Some(then_last) = nir::if_last_then_block(iff) else {
        return Err(Select::ControlFlow);
    };
    let Some(else_last) = nir::if_last_else_block(iff) else {
        return Err(Select::ControlFlow);
    };

    // The join phis, pre-registered SGPR-or-VGPR by the scalar flags.
    let join_phis: Vec<&nir_phi_instr> = nir::iter_instrs(join_nir)
        .filter(|instr| instr.type_ == nir_instr_type_nir_instr_type_phi)
        .filter_map(nir::as_phi)
        .collect();
    let join_scalar = phi_scalar_flags(&join_phis, join_nir);
    for (phi, &scalar) in join_phis.iter().zip(&join_scalar) {
        let temp = if scalar {
            c.alloc_sgpr()
        } else {
            c.alloc_vgpr()
        }
        .ok_or(Select::RegisterExhausted)?;
        let reg_class = if scalar {
            RegClass::Sgpr
        } else {
            RegClass::Vgpr
        };
        c.vals.push(ValEntry {
            def: std::ptr::from_ref(&phi.def),
            temp,
            reg_class,
            fixed: false,
        });
    }

    // cur: the s_cmp and the s_cbranch_scc0 to else. The compare sources must
    // resolve to uniform scalars.
    // SAFETY: cond_alu.src is the flexible array at the end of the alu instr,
    // and as_slice(2) reads the 2 nir_alu_src elements a compare carries, so
    // the slice stays within the alu allocation.
    let cond_srcs = unsafe { cond_alu.src.as_slice(2) };
    // SAFETY: each compare source ssa is either NULL, which as_ref yields None
    // for, or a pointer to the source def the shader owns for as long as
    // cond_alu.
    let (Some(src0_def), Some(src1_def)) = (
        unsafe { cond_srcs.first().and_then(|s| s.src.ssa.as_ref()) },
        unsafe { cond_srcs.get(1).and_then(|s| s.src.ssa.as_ref()) },
    ) else {
        return Err(Select::ControlFlow);
    };
    let cs0 = resolve_uniform_operand(c, src0_def).ok_or(Select::ControlFlow)?;
    let cs1 = resolve_uniform_operand(c, src1_def).ok_or(Select::ControlFlow)?;
    let sc = c.append(Opcode::SCmp);
    sc.src[0] = cs0;
    sc.src[1] = cs1;
    sc.aux[0] = scond;
    sc.aux[1] = is_unsigned;
    let cur_id = c.cur_block;

    // then: a new block, the recursive CF of the then leg, the join phi edge
    // copies, then an s_branch to join.
    c.cur_block = c.prog.add_block();
    for node in nir::iter_cf_nodes_of(&iff.then_list) {
        select_cf_node(c, node)?;
    }
    for phi in &join_phis {
        emit_phi_edge_copy(c, phi, then_last).ok_or(Select::ControlFlow)?;
    }
    let then_last_id = c.prog.blocks.len() - 1;

    // else: a new block, the recursive CF of the else leg, the join phi edge
    // copies, and no terminator, so it falls through to join.
    let else_id = c.prog.add_block();
    c.cur_block = else_id;
    for node in nir::iter_cf_nodes_of(&iff.else_list) {
        select_cf_node(c, node)?;
    }
    for phi in &join_phis {
        emit_phi_edge_copy(c, phi, else_last).ok_or(Select::ControlFlow)?;
    }

    // join: a new block the outer walk continues emitting into.
    let join_id = c.prog.add_block();
    c.cur_block = join_id;

    // Backfill by index, add_block may have reallocated the blocks vector. A
    // block index fits a u32 for any program this walk builds, so the
    // conversions are infallible in practice and the map_err rejects defensively
    // rather than emit a branch to a block id that does not fit.
    let else_target = u32::try_from(else_id).map_err(|_| Select::ControlFlow)?;
    let join_target = u32::try_from(join_id).map_err(|_| Select::ControlFlow)?;
    c.prog.blocks[cur_id].term = Terminator {
        kind: Term::CBranch,
        opcode: Opcode::SCbranchScc0,
        target: else_target,
    };
    c.prog.blocks[then_last_id].term = Terminator {
        kind: Term::Branch,
        opcode: Opcode::SBranch,
        target: join_target,
    };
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
        // The load_input dispatch (C++ :3282). A non-fragment stage fetches
        // through emit_buffer_load, an FS flat varying routes through the
        // FsFlatMode knob to the interp or the legacy fetch.
        nir_intrinsic_op_nir_intrinsic_load_input => c.emit_load_input(intr),
        // The FS barycentric interpolation (C++ :3278), emit_interp at :3279.
        nir_intrinsic_op_nir_intrinsic_load_interpolated_input => c.emit_interp(intr),
        // The store_output export (C++ :3274), emit_store_output.
        nir_intrinsic_op_nir_intrinsic_store_output => c.emit_store_output(intr),
        // The uniform load (C++ :3289), emit_uniform_load, the s_load_dwordx4
        // from the s[4:5] uniform base. Infallible, so the arm wraps the Ok.
        nir_intrinsic_op_nir_intrinsic_load_uniform => {
            c.emit_uniform_load(intr);
            Ok(())
        }
        // The discard (C++ :3313), the NIR condition becomes a lane mask on
        // VCC, then exec &= ~vcc, s_andn2_b64 (SOP2 0x153). A killed lane goes
        // inactive in the remaining instructions. The condition is usually a
        // divergent compare whose sole consumer is this terminate_if, so it
        // defers and emit_mask_to_vcc emits the v_cmp to VCC here, adjacent to
        // the kill, and the WQM epilogue's s_and_b64 (not a mov) keeps a killed
        // lane from reviving.
        nir_intrinsic_op_nir_intrinsic_terminate_if => {
            let Some(cond) = nir::intrinsic_src0_def(intr) else {
                // The C++ reads src[0].ssa unchecked, and a null condition
                // rejects cleanly inside emit_mask_to_vcc through its ctx_val
                // null check, so both reject, this rejects it before emitting
                // the mask or the s_andn2.
                return Err(Select::UnsupportedIntrinsic(intr.intrinsic));
            };
            let Some(mask) = c.emit_mask_to_vcc(cond) else {
                // A condition that does not materialize to a scalar lane mask
                // rejects the terminate_if, the C++ emit_mask_to_vcc false.
                return Err(Select::UnsupportedIntrinsic(intr.intrinsic));
            };
            let an = c.append(Opcode::SAndn2B64);
            an.dst = Operand::Special(SpecialReg::Exec);
            an.src[0] = Operand::Special(SpecialReg::Exec);
            an.src[1] = mask;
            Ok(())
        }
        _ => Err(Select::UnsupportedIntrinsic(intr.intrinsic)),
    }
}

/// Dispatch one ALU instruction, the C++ `select_block` ALU case (`:3337`). The
/// vecN ops emit nothing, the operand resolver reads them per component. A
/// scalar mov whose source traces back to a `Fixed` fetch dest aliases the same
/// physical register instead of emitting a `v_mov_b32`, the C++
/// `try_alias_fetch_mov` call (`:3343`). Every other op goes to [`Isel::emit_alu`],
/// the C++ `emit_alu` (`:2356`), which lands the compare deferral, bcsel, b2f32,
/// the R3 boolean SOP2 path and the regular ALU single-op mappings.
fn select_alu(c: &mut Isel, alu: &nir_alu_instr) -> Result<(), Select> {
    if alu.op >= nir_op_nir_op_vec2 && alu.op <= nir_op_nir_op_vec4 {
        return Ok(());
    }
    if try_alias_fetch_mov(c, alu) {
        return Ok(());
    }
    c.emit_alu(alu)
}

/// The VOPC condition code and domain of a NIR compare op, the C++ `cmp_cond_of`
/// (`lg1xx_aco_isel.cpp:1920`). The condition code is the GCN verbatim value
/// (lt=1, eq=2, le=3, gt=4, ne=5, ge=6), the unsigned bit rides the domain and
/// the encoder's plus-8, and the flags name the domain: f32, i32 or u32. A
/// non-compare op returns `None`. Ported from the `lg1xx_aco_isel.cpp:1925`
/// switch.
#[expect(
    non_upper_case_globals,
    reason = "the NIR enum constants come from bindgen and keep the C lowercase names, and the match arms mirror the C++ cmp_cond_of switch cases (lg1xx_aco_isel.cpp:1925 to :1937), so the pattern names stay lowercase to match both"
)]
#[must_use]
fn cmp_cond_of(op: nir_op) -> Option<(u8, bool, bool)> {
    // (cond, is_unsigned, is_float)
    let mapped = match op {
        nir_op_nir_op_flt | nir_op_nir_op_flt32 => (1, false, true),
        nir_op_nir_op_feq | nir_op_nir_op_feq32 => (2, false, true),
        nir_op_nir_op_fneu | nir_op_nir_op_fneu32 => (5, false, true),
        nir_op_nir_op_fge | nir_op_nir_op_fge32 => (6, false, true),
        nir_op_nir_op_ilt | nir_op_nir_op_ilt32 => (1, false, false),
        nir_op_nir_op_ieq | nir_op_nir_op_ieq32 => (2, true, false),
        nir_op_nir_op_ine | nir_op_nir_op_ine32 => (5, true, false),
        nir_op_nir_op_ige | nir_op_nir_op_ige32 => (6, false, false),
        nir_op_nir_op_ult | nir_op_nir_op_ult32 => (1, true, false),
        nir_op_nir_op_uge | nir_op_nir_op_uge32 => (6, true, false),
        _ => return None,
    };
    Some(mapped)
}

/// The `v_cmp` domain byte `aux[2]` from the compare's domain flags, 0 f32,
/// 1 i32, 2 u32, the C++ `is_float ? 0u : (is_unsigned ? 2u : 1u)`
/// (`lg1xx_aco_isel.cpp:2108`, `:2407`). One owner for the two call sites that
/// derive it, the deferred `emit_mask_to_vcc` and the non-deferred `emit_alu`.
#[must_use]
fn cmp_domain(is_float: bool, is_unsigned: bool) -> u32 {
    if is_float {
        0
    } else if is_unsigned {
        2
    } else {
        1
    }
}

/// The condition code after swapping the compare operands, the C++ `swap_cond`
/// (`lg1xx_aco_isel.cpp:1942`). VOPC swaps lt<->gt and le<->ge, eq and ne are
/// symmetric. [`normalize_cmp_src0`] uses it to keep the comparison equivalent
/// when it moves a register operand back into src0.
#[must_use]
fn swap_cond(cond: u8) -> u8 {
    match cond {
        1 => 4,    // lt -> gt
        3 => 6,    // le -> ge
        4 => 1,    // gt -> lt
        6 => 3,    // ge -> le
        _ => cond, // eq / ne symmetric
    }
}

/// Normalize the VOPC sources so a register operand sits in src0 and an inline
/// constant in src1, swapping the operands and the condition code when needed,
/// the C++ `normalize_cmp_src0` (`lg1xx_aco_isel.cpp:1959`). The phaseR hardware
/// rule: an inline 0x80 in src0 is skipped. The swap is semantically equivalent
/// (lt<->gt, le<->ge, eq/ne unchanged, NaN behavior identical). The deferred
/// path calls this unconditionally. The non-deferred path only under
/// `LG1XX_ACO_CMP0=reg`, which this port does not carry, so the non-deferred
/// compare keeps its sources as resolved.
fn normalize_cmp_src0(a: &mut Operand, b: &mut Operand, cond: &mut u8) {
    let a_is_reg = matches!(a, Operand::Temp { .. } | Operand::Fixed { .. });
    let b_is_reg = matches!(b, Operand::Temp { .. } | Operand::Fixed { .. });
    if !a_is_reg && b_is_reg {
        std::mem::swap(a, b);
        *cond = swap_cond(*cond);
    }
}

/// Whether `def`'s sole consumer is a condition slot, a `bcsel` or `b2f32`
/// src[0] or a `terminate_if` src[0], returning that consumer instruction, the
/// C++ `sole_cond_consumer` (`lg1xx_aco_isel.cpp:2046`). Only such a compare may
/// defer its emission to the consumer, so the `v_cmp` stays adjacent to the
/// consumer and the mask cannot be clobbered. A def with no uses, multiple uses,
/// or a non-condition-slot consumer returns `None`. The `nir_foreach_use` walk
/// skips if-statement condition uses, which [`nir::iter_uses`] mirrors.
#[expect(
    non_upper_case_globals,
    reason = "the NIR enum constants come from bindgen and keep the C lowercase names, and this match mirrors the C++ sole_cond_consumer if/else type arms (lg1xx_aco_isel.cpp:2046 to :2071), so the pattern names stay lowercase to match both"
)]
#[must_use]
fn sole_cond_consumer(def: &nir_def) -> Option<&nir_instr> {
    let mut consumer: Option<&nir_instr> = None;
    for src in nir::iter_uses(def) {
        if consumer.is_some() {
            // A second consumer: the compare cannot defer.
            return None;
        }
        let instr = nir::src_use_instr(src)?;
        let is_cond_slot = match instr.type_ {
            nir_instr_type_nir_instr_type_alu => {
                let a = nir::as_alu(instr)?;
                if a.op != nir_op_nir_op_bcsel && a.op != nir_op_nir_op_b2f32 {
                    false
                } else {
                    // SAFETY: a bcsel/b2f32 carries its condition as src[0], so
                    // as_slice(1) reads the first nir_alu_src within the alu.
                    let src0 = unsafe { a.src.as_slice(1) }.first();
                    src0.is_some_and(|s| std::ptr::from_ref(&s.src) == std::ptr::from_ref(src))
                }
            }
            nir_instr_type_nir_instr_type_intrinsic => {
                let i = nir::as_intrinsic(instr)?;
                if i.intrinsic == nir_intrinsic_op_nir_intrinsic_terminate_if {
                    // SAFETY: terminate_if carries its condition as src[0], so
                    // as_slice(1) reads the first nir_src within the intrinsic.
                    let src0 = unsafe { i.src.as_slice(1) }.first();
                    src0.is_some_and(|s| std::ptr::from_ref(s) == std::ptr::from_ref(src))
                } else {
                    false
                }
            }
            _ => false,
        };
        if !is_cond_slot {
            return None;
        }
        consumer = Some(instr);
    }
    consumer
}

/// The vecN input count for a vec2..vec4 op, the enum position from vec2 plus
/// two, vec2 two inputs, vec3 three, vec4 four. The C++ reads
/// `nir_op_infos[alu->op].num_inputs`, but that extern static needs the linked
/// NIR library the cargo tests lack, a `RUST_PORT.md` 6.2 watch item, so this
/// derives the count from the enum position, the premise
/// `the_vecn_ops_are_consecutive_for_the_num_inputs_derivation` pins. Callers
/// gate the vec2..vec4 range, so the subtraction cannot underflow.
#[must_use]
fn vecn_num_inputs(op: nir_op) -> u32 {
    op - nir_op_nir_op_vec2 + 2
}

/// Resolve coordinate channel `comp` of `def` down to the
/// `load_interpolated_input` def that actually produces it, following the vecN
/// and mov pack ALUs, the C++ `resolve_interp_def`
/// (`lg1xx_aco_isel.cpp:879`). This is what the textured-FS prologue uses to
/// register the texture-coord interps: a real GLSL packed-varying FS feeds
/// `nir_tex` a coord that, after `nir_lower_io_to_scalar`, is
/// `vec2 (vec3(uv.x, uv.y, diffuse)).xy`, so the vec2's sources are the vec3
/// pack def, not the `load_interpolated_input` defs, and a single-level
/// `coord->src[i].ssa` walk stops one level short. It mirrors
/// `resolve_vgpr_operand`'s vecN lowering (comp to `src[comp].swizzle[0]`). A D1
/// FS flat `load_input` under the interp knob also resolves, it goes through
/// p1/p2 like an interp, so it can be recognised as a texture coord. Returns
/// `None` when the channel does not resolve to an interp, a constant, an ALU
/// result or the diffuse interp.
///
/// The C++ reads `nir_op_infos[alu->op].num_inputs` to bound the vecN component,
/// but that extern static needs the linked NIR library the cargo tests lack, a
/// `RUST_PORT.md` 6.2 watch item, so this derives the count from the enum
/// position, the same workaround [`resolve_fetch_scalar`] uses.
fn resolve_interp_def(def: &nir_def, comp: u32) -> Option<&nir_def> {
    let instr = nir::def_instr(def);
    if instr.type_ == nir_instr_type_nir_instr_type_intrinsic {
        let lintr = nir::as_intrinsic(instr)?;
        return (lintr.intrinsic == nir_intrinsic_op_nir_intrinsic_load_interpolated_input
            || (lintr.intrinsic == nir_intrinsic_op_nir_intrinsic_load_input
                && fs_flat_mode() == FsFlatMode::Interp))
            .then_some(def);
    }
    if instr.type_ != nir_instr_type_nir_instr_type_alu {
        return None;
    }
    let alu = nir::as_alu(instr)?;
    if alu.op >= nir_op_nir_op_vec2 && alu.op <= nir_op_nir_op_vec4 {
        let num_inputs = vecn_num_inputs(alu.op);
        if comp >= num_inputs {
            return None;
        }
        // SAFETY: alu.src is the flexible array at the end of the alu instr, and
        // as_slice(num_inputs) reads num_inputs nir_alu_src elements from it. For
        // a vecN op the array holds exactly num_inputs elements (the enum position
        // plus two), so the slice stays within the alu allocation.
        let src = unsafe { alu.src.as_slice(usize::try_from(num_inputs).ok()?) }
            .get(usize::try_from(comp).ok()?)?;
        // SAFETY: src.src.ssa is either NULL, which as_ref yields None for, or a
        // pointer to the source def the shader owns for as long as alu.
        let src_def = unsafe { src.src.ssa.as_ref() }?;
        return resolve_interp_def(src_def, u32::from(src.swizzle[0]));
    }
    if alu.op == nir_op_nir_op_mov {
        if comp >= 4 {
            return None;
        }
        // SAFETY: alu.src is the flexible array at the end of the alu instr, and
        // as_slice(1) reads the single nir_alu_src at its head. A mov carries one
        // source, so the element stays within the alu allocation.
        let src = unsafe { alu.src.as_slice(1) }.first()?;
        // SAFETY: src.src.ssa is either NULL, which as_ref yields None for, or a
        // pointer to the source def the shader owns for as long as alu.
        let src_def = unsafe { src.src.ssa.as_ref() }?;
        let swizzle = usize::try_from(comp).ok()?;
        return resolve_interp_def(src_def, u32::from(src.swizzle[swizzle]));
    }
    None
}

/// Resolve condition channel `comp` of `def` down to the scalar def that
/// actually produces it, following the vecN and mov pack ALUs, the C++
/// `resolve_bool_def` (`lg1xx_aco_isel.cpp:2021`). A real GLSL `mix(vec2, vec2,
/// bvec2)` makes `nir_lower_alu_to_scalar` produce a `%c = vec2(flt(...).x, ...)`
/// plus a scalar bcsel whose cond still points at the vec2 packed def, and a vecN
/// emits no instruction and has no `ValEntry`, so the walk must drill to the scalar
/// def before resolving the condition or the bcsel/b2f32 silently reject. A def
/// that is already scalar, a compare result, a constant or a non-ALU, resolves to
/// itself. Returns `None` when the channel does not resolve, an out-of-range
/// component for example.
///
/// The C++ reads `nir_op_infos[alu->op].num_inputs` to bound the vecN component,
/// but that extern static needs the linked NIR library the cargo tests lack, a
/// `RUST_PORT.md` 6.2 watch item, so this derives the count from the enum
/// position, the same workaround [`resolve_interp_def`] uses.
fn resolve_bool_def(def: &nir_def, comp: u32) -> Option<&nir_def> {
    let instr = nir::def_instr(def);
    if instr.type_ != nir_instr_type_nir_instr_type_alu {
        // Already a scalar def: a constant or a non-ALU. A compare result is an
        // ALU, it falls through to the final return below.
        return Some(def);
    }
    let alu = nir::as_alu(instr)?;
    if alu.op >= nir_op_nir_op_vec2 && alu.op <= nir_op_nir_op_vec4 {
        let num_inputs = vecn_num_inputs(alu.op);
        if comp >= num_inputs {
            return None;
        }
        // SAFETY: alu.src is the flexible array at the end of the alu instr, and
        // as_slice(num_inputs) reads num_inputs nir_alu_src elements from it. For
        // a vecN op the array holds exactly num_inputs elements, the enum position
        // plus two, so the slice stays within the alu allocation.
        let src = unsafe { alu.src.as_slice(usize::try_from(num_inputs).ok()?) }
            .get(usize::try_from(comp).ok()?)?;
        // SAFETY: src.src.ssa is either NULL, which as_ref yields None for, or a
        // pointer to the source def the shader owns for as long as alu.
        let src_def = unsafe { src.src.ssa.as_ref() }?;
        return resolve_bool_def(src_def, u32::from(src.swizzle[0]));
    }
    if alu.op == nir_op_nir_op_mov {
        if comp >= 4 {
            return None;
        }
        // SAFETY: alu.src is the flexible array at the end of the alu instr, and
        // as_slice(1) reads the single nir_alu_src at its head. A mov carries one
        // source, so the element stays within the alu allocation.
        let src = unsafe { alu.src.as_slice(1) }.first()?;
        // SAFETY: src.src.ssa is either NULL, which as_ref yields None for, or a
        // pointer to the source def the shader owns for as long as alu.
        let src_def = unsafe { src.src.ssa.as_ref() }?;
        let swizzle = usize::try_from(comp).ok()?;
        return resolve_bool_def(src_def, u32::from(src.swizzle[swizzle]));
    }
    Some(def)
}

/// True if `def` is one of the FS texture-coordinate interps, the defs registered
/// by the textured-FS prologue, consumed by `nir_tex`, the C++ `is_tex_coord`
/// (`lg1xx_aco_isel.cpp:924`). [`Isel::emit_interp`] reads it to tell a texture
/// coord (eager p1) from a diffuse (deferred p1 and p2).
#[must_use]
fn is_tex_coord(c: &Isel, def: &nir_def) -> bool {
    let target = std::ptr::from_ref(def);
    c.tex_coord_defs.iter().any(|&d| std::ptr::eq(d, target))
}

/// Turn a value-table entry into a semantic operand, component `comp` past the
/// entry's register, the C++ `val_entry_operand` (`lg1xx_aco_isel.cpp:704`). A
/// `Fixed` entry (a hardware-ABI register such as an FS interp result or a MIMG
/// result) becomes a [`Operand::Fixed`], an SSA temp entry becomes an
/// [`Operand::Temp`].
#[must_use]
fn val_entry_operand(v: &ValEntry, comp: u32) -> Operand {
    let reg = v.temp + comp;
    if v.fixed {
        Operand::Fixed {
            phys: reg,
            class: v.reg_class,
        }
    } else {
        Operand::Temp {
            id: reg,
            class: v.reg_class,
        }
    }
}

/// Walk the vecN pack and mov chain to resolve component `comp` of `def` to the
/// scalar `load_input` def that actually produces that channel, the C++
/// `resolve_fetch_scalar` (`lg1xx_aco_isel.cpp:3149`). `nir_lower_io_to_scalar`
/// splits a vec3 attribute into three scalar `load_input`s and repacks them
/// with vecN, so a mov source is the pack, not the `load_input` itself. Returns
/// `None` when the chain does not bottom out at a scalar `load_input`.
///
/// The C++ reads `nir_op_infos[alu->op].num_inputs` to bound the vecN
/// component, but that extern static needs the linked NIR library the cargo
/// tests lack, a `RUST_PORT.md` 6.2 watch item, so this derives the count from
/// the enum position: vec2 has two inputs, vec3 three, vec4 four, exactly the
/// `num_inputs` values the C++ reads for those ops.
fn resolve_fetch_scalar(def: &nir_def, comp: u32) -> Option<&nir_def> {
    let instr = nir::def_instr(def);
    if instr.type_ == nir_instr_type_nir_instr_type_intrinsic {
        let lintr = nir::as_intrinsic(instr)?;
        return (lintr.intrinsic == nir_intrinsic_op_nir_intrinsic_load_input).then_some(def);
    }
    if instr.type_ != nir_instr_type_nir_instr_type_alu {
        return None;
    }
    let alu = nir::as_alu(instr)?;
    if alu.op >= nir_op_nir_op_vec2 && alu.op <= nir_op_nir_op_vec4 {
        let num_inputs = vecn_num_inputs(alu.op);
        if comp >= num_inputs {
            return None;
        }
        // SAFETY: alu.src is the flexible array at the end of the alu instr, and
        // as_slice(num_inputs) reads num_inputs nir_alu_src elements from it. For
        // a vecN op the array holds exactly num_inputs elements (the enum position
        // plus two), so the slice stays within the alu allocation.
        let src = unsafe { alu.src.as_slice(usize::try_from(num_inputs).ok()?) }
            .get(usize::try_from(comp).ok()?)?;
        // SAFETY: src.src.ssa is either NULL, which as_ref yields None for, or a
        // pointer to the source def the shader owns for as long as alu.
        let src_def = unsafe { src.src.ssa.as_ref() }?;
        return resolve_fetch_scalar(src_def, u32::from(src.swizzle[0]));
    }
    if alu.op == nir_op_nir_op_mov {
        if comp >= 4 {
            return None;
        }
        // SAFETY: alu.src is the flexible array at the end of the alu instr, and
        // as_slice(1) reads the single nir_alu_src at its head. A mov carries one
        // source, so the element stays within the alu allocation.
        let src = unsafe { alu.src.as_slice(1) }.first()?;
        // SAFETY: src.src.ssa is either NULL, which as_ref yields None for, or a
        // pointer to the source def the shader owns for as long as alu.
        let src_def = unsafe { src.src.ssa.as_ref() }?;
        let swizzle = usize::try_from(comp).ok()?;
        return resolve_fetch_scalar(src_def, u32::from(src.swizzle[swizzle]));
    }
    None
}

/// Register a scalar mov whose source traces back to a `Fixed` fetch dest as an
/// alias of the same physical register, instead of emitting a `v_mov_b32`, the
/// C++ `try_alias_fetch_mov` (`lg1xx_aco_isel.cpp:3202`). `nir_lower_io_to_scalar`
/// leaves a per-component pack mov (`%4 = mov %3.x`) in the NIR, and a plain
/// `emit_alu` would allocate a new temp and move the fetch dest into it, so the
/// export source would sit behind a move instead of reading the fetch dest
/// directly. Aliasing registers the mov def as a `Fixed` VGPR `ValEntry` on the
/// same physical register, so a later operand resolve reads the fetch dest, the
/// closed-source form (the C++ finding-3 comment at `:3176`).
///
/// The overlap guard keeps it sound: the alias lets the consumer read the
/// physical register directly, so it is only allowed when the source register is
/// not overwritten by any later fetch dest. Otherwise it conservatively rejects
/// and keeps the original `v_mov_b32` snapshot, byte-identical to the
/// pre-change form. Only the VS path aliases, the FS fixed VGPR file is shared
/// with the interp and MIMG results this overlap model does not cover.
fn try_alias_fetch_mov(c: &mut Isel, alu: &nir_alu_instr) -> bool {
    if alu.op != nir_op_nir_op_mov {
        return false;
    }
    if c.is_fs {
        return false;
    }
    // Only a scalar mov aliases: a vector mov's channels can land in different
    // physical registers, which one alias ValEntry cannot express.
    if alu.def.bit_size != 32 || alu.def.num_components != 1 {
        return false;
    }
    // SAFETY: alu.src is the flexible array at the end of the alu instr, and
    // as_slice(1) reads the single nir_alu_src at its head. A mov carries one
    // source, so the element stays within the alu allocation.
    let Some(asrc) = unsafe { alu.src.as_slice(1) }.first() else {
        return false;
    };
    // SAFETY: asrc.src.ssa is either NULL, which as_ref yields None for, or a
    // pointer to the source def the shader owns for as long as alu.
    let Some(src_def) = (unsafe { asrc.src.ssa.as_ref() }) else {
        return false;
    };
    // The scalar load_input channel 0 of the mov source traces back to.
    let Some(ld) = resolve_fetch_scalar(src_def, u32::from(asrc.swizzle[0])) else {
        return false;
    };
    if ld.num_components != 1 {
        return false;
    }
    let Some(v) = c.ctx_val(ld) else {
        return false;
    };
    if !v.fixed || v.reg_class != RegClass::Vgpr {
        return false;
    }
    let reg = v.temp;
    // The attribute index of the source fetch, then the later-fetch overlap
    // check: reject when reg falls inside any later attribute's dest range, so a
    // consumer on an overlapped slot keeps the v_mov snapshot.
    let instr = nir::def_instr(ld);
    let Some(lintr) = nir::as_intrinsic(instr) else {
        // INFALLIBLE: resolve_fetch_scalar returns Some only for a load_input
        // def, so instr is always an intrinsic. Reject defensively, no panic.
        return false;
    };
    // The C++ reads base unchecked and assigns it to uint32_t, a wrapping
    // conversion. The accessor carries the u32 bit pattern, so a negative
    // const_index reads as its pattern. The else is defensive for an unmapped
    // flag, which cannot happen for load_input.
    let Some(ibase) = nir::intrinsic_base(lintr) else {
        return false;
    };
    let Some(a) = c.vs_attr_bases.iter().position(|&b| b == ibase) else {
        return false;
    };
    for k in a + 1..c.vs_attr_vbase.len() {
        let w = buffer_load_format_width(c.vs_attr_comps[k], c.vs_attr_conservative[k]);
        if reg >= c.vs_attr_vbase[k] && reg < c.vs_attr_vbase[k] + w {
            return false;
        }
    }
    c.vals.push(ValEntry {
        def: std::ptr::from_ref(&alu.def),
        temp: reg,
        reg_class: RegClass::Vgpr,
        fixed: true,
    });
    true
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

/// The pure parse of the `LG1XX_VS_SRD_SGPR` value, `None` when unset. The C++
/// `lg1xx_vs_srd_sgpr` (`:3673`) returns `!(v && v[0] && strcmp(v, "0") == 0)`,
/// the default-on shape, so unset and empty are on and only an explicit "0"
/// turns it off. Bytes mirror the C++ `getenv` raw-byte read.
fn vs_srd_sgpr_from_value(raw: Option<&[u8]>) -> bool {
    !raw.is_some_and(|v| !v.is_empty() && v == b"0")
}

/// The pure parse of the `LG1XX_VS_SRD_SGPR_N4` value, `None` when unset. The
/// C++ `lg1xx_vs_srd_sgpr_n4` (`:3685`) returns `v && v[0] && strcmp(v, "0") != 0`,
/// the default-off whole-value shape, so unset, empty and "0" are off and any
/// other value is on.
fn vs_srd_sgpr_n4_from_value(raw: Option<&[u8]>) -> bool {
    raw.is_some_and(|v| !v.is_empty() && v != b"0")
}

/// The pure parse of the `LG1XX_TEST_D4_SINGLE_FETCH` value, `None` when unset.
/// The C++ `lg1xx_test_d4_single_fetch` (`:1022`) returns `v && v[0] &&
/// v[0] != '0'`, the default-off first-byte shape, so unlike the whole-value
/// knobs an explicitly empty value is off and "01" reads the first byte '0' as
/// off.
fn test_d4_single_fetch_from_value(raw: Option<&[u8]>) -> bool {
    raw.is_some_and(|v| v.first().is_some_and(|&b| b != b'0'))
}

/// The pure parse of the three `LG1XX_VS_SRD_*ALLATTR*` values, each `None` when
/// unset. The C++ `lg1xx_vs_srd_allattr_sgpr` (`:3704`) computes
/// `on_a = !(a && a[0] && a[0] == '0')` (default on, only a leading '0' turns
/// off), `on_c = c && c[0] && c[0] != '0'` and `on_g = g && g[0] && g[0] != '0'`
/// (both default off), and returns `(on_a && !on_c) || on_g`, so all three unset
/// is on. Bytes mirror the C++ `getenv` raw-byte read.
fn vs_srd_allattr_sgpr_from_value(a: Option<&[u8]>, c: Option<&[u8]>, g: Option<&[u8]>) -> bool {
    let on_a = a.is_none_or(|v| v.first() != Some(&b'0'));
    let on_c = c.is_some_and(|v| v.first().is_some_and(|&b| b != b'0'));
    let on_g = g.is_some_and(|v| v.first().is_some_and(|&b| b != b'0'));
    (on_a && !on_c) || on_g
}

/// The VS SRD SGPR-pair policy for the two-attribute path, the C++
/// `lg1xx_vs_srd_sgpr` (`:3673`). Default on: attr1's SRD lands at s[12:15] and
/// only an explicit "0" moves it to s[4:7]. The `var_os` read hands the parse
/// the raw bytes the C++ `getenv` sees.
fn vs_srd_sgpr() -> bool {
    let raw = std::env::var_os("LG1XX_VS_SRD_SGPR");
    vs_srd_sgpr_from_value(raw.as_deref().map(std::ffi::OsStr::as_encoded_bytes))
}

/// The VS SRD SGPR-pair policy for the four-or-more-attribute path, the C++
/// `lg1xx_vs_srd_sgpr_n4` (`:3685`). Default off. The `var_os` read and the
/// value semantics live in [`vs_srd_sgpr_n4_from_value`].
fn vs_srd_sgpr_n4() -> bool {
    let raw = std::env::var_os("LG1XX_VS_SRD_SGPR_N4");
    vs_srd_sgpr_n4_from_value(raw.as_deref().map(std::ffi::OsStr::as_encoded_bytes))
}

/// The D4 single-fetch test knob, the C++ `lg1xx_test_d4_single_fetch` (`:1022`).
/// Default off: an N-or-more-attribute VS fetches every attribute. When on it
/// emits only the attr0 fetch. The `var_os` read and the first-byte semantics
/// live in [`test_d4_single_fetch_from_value`].
fn test_d4_single_fetch() -> bool {
    let raw = std::env::var_os("LG1XX_TEST_D4_SINGLE_FETCH");
    test_d4_single_fetch_from_value(raw.as_deref().map(std::ffi::OsStr::as_encoded_bytes))
}

/// The VS SRD SGPR-pair policy for the four-or-more-attribute path that does not
/// depend on the N4 gate, the C++ `lg1xx_vs_srd_allattr_sgpr` (`:3704`). Default
/// on with all three env vars unset. The `var_os` reads and the value semantics
/// live in [`vs_srd_allattr_sgpr_from_value`].
fn vs_srd_allattr_sgpr() -> bool {
    let a = std::env::var_os("LG1XX_VS_SRD_SGPR_ALLATTR");
    let c = std::env::var_os("LG1XX_VS_SRD_ALLATTR_CHAIN_ONLY");
    let g = std::env::var_os("LG1XX_VS_SRD_ALLATTR_SGPR_ONLY");
    vs_srd_allattr_sgpr_from_value(
        a.as_deref().map(std::ffi::OsStr::as_encoded_bytes),
        c.as_deref().map(std::ffi::OsStr::as_encoded_bytes),
        g.as_deref().map(std::ffi::OsStr::as_encoded_bytes),
    )
}

/// The FS flat-varying `load_input` dispatch mode, the C++ `lg1xx_fs_flat_mode`
/// enum (`lg1xx_aco_isel.cpp:850`). `Interp` routes the flat varying through
/// `v_interp_p1`/`p2`, `Legacy` routes it through the VS vertex fetch, the old
/// behavior, and `Reject` fails the compile. The C++ legacy one-shot trace label
/// and the reject stderr diagnostic are dropped because this crate has no stderr
/// sink, the legacy fetch still runs, and the reject reason rides the [`Select`]
/// variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FsFlatMode {
    /// The old vertex-fetch behavior, an explicit `LG1XX_FS_FLAT_INTERP=0`.
    Legacy,
    /// The `v_interp_p1`/`p2` interpolation, the default.
    Interp,
    /// An explicit reject, `LG1XX_FS_FLAT_INTERP=reject`.
    Reject,
}

/// The pure parse of the `LG1XX_FS_FLAT_INTERP` value, `None` when unset. The
/// C++ `lg1xx_fs_flat_mode` (`:856`) returns `INTERP` for unset or empty
/// (`T-FS-FLAT-INTERP-DEFAULT`), `LEGACY` for a leading '0' (the escape valve),
/// `REJECT` for the whole string "reject", and `INTERP` for any other value. The
/// two checks are mutually exclusive, a value cannot both start with '0' and
/// equal "reject", so their order changes no result and the port keeps the C++
/// order.
fn fs_flat_mode_from_value(raw: Option<&[u8]>) -> FsFlatMode {
    let Some(v) = raw.filter(|v| !v.is_empty()) else {
        return FsFlatMode::Interp;
    };
    if v.first() == Some(&b'0') {
        return FsFlatMode::Legacy;
    }
    if v == b"reject" {
        return FsFlatMode::Reject;
    }
    FsFlatMode::Interp
}

/// The FS flat-varying dispatch mode for this compile, the C++
/// `lg1xx_fs_flat_mode` (`:856`). The default is `Interp`. The `var_os` read
/// hands the parse the raw bytes the C++ `getenv` sees, and the value semantics
/// live in [`fs_flat_mode_from_value`].
fn fs_flat_mode() -> FsFlatMode {
    let raw = std::env::var_os("LG1XX_FS_FLAT_INTERP");
    fs_flat_mode_from_value(raw.as_deref().map(std::ffi::OsStr::as_encoded_bytes))
}

/// The pure parse of the `LG1XX_VS_PSIZ_DROP` value, `None` when unset. The C++
/// `lg1xx_vs_psiz_drop` (`:2181`) returns `v && v[0] && strcmp(v, "0") != 0`, the
/// default-off whole-value shape, so unset, empty and "0" are off and any other
/// value is on. When on, a VS point-size export (`VARYING_SLOT_PSIZ`) drops
/// instead of rejecting. Bytes mirror the C++ `getenv` raw-byte read.
#[must_use]
fn vs_psiz_drop_from_value(raw: Option<&[u8]>) -> bool {
    raw.is_some_and(|v| !v.is_empty() && v != b"0")
}

/// The VS point-size export drop policy, the C++ `lg1xx_vs_psiz_drop` (`:2181`).
/// Default off. The `var_os` read hands the parse the raw bytes the C++ `getenv`
/// sees, and the value semantics live in [`vs_psiz_drop_from_value`].
fn vs_psiz_drop() -> bool {
    let raw = std::env::var_os("LG1XX_VS_PSIZ_DROP");
    vs_psiz_drop_from_value(raw.as_deref().map(std::ffi::OsStr::as_encoded_bytes))
}

/// The pure parse of the `LG1XX_EXP_DONE_LAST_MRT` value, `None` when unset. The
/// C++ `lg1xx_exp_done_last_mrt_on` (`:2213`) returns `v && v[0] &&
/// strcmp(v, "0") != 0`, the default-off whole-value shape, so unset, empty and
/// "0" are off and any other value is on. When on, the FS export done and vm land
/// only on the highest enabled color output. Bytes mirror the C++ `getenv`
/// raw-byte read. `pub(crate)` so the legacy backend's read shares this one owner
/// of the value parse.
#[must_use]
pub(crate) fn exp_done_last_mrt_from_value(raw: Option<&[u8]>) -> bool {
    raw.is_some_and(|v| !v.is_empty() && v != b"0")
}

/// The `LG1XX_EXP_DONE_LAST_MRT` env var name. One owner shared with the legacy
/// backend's read (`crate::legacy::exp_done_last_mrt_on`) so the two Rust copies
/// cannot drift. The C reference keeps its own copies (`lg1xx_compiler.c:556`,
/// `lg1xx_aco_isel.cpp:2213`).
pub(crate) const EXP_DONE_LAST_MRT_ENV: &str = "LG1XX_EXP_DONE_LAST_MRT";

/// The FS export done/vm last-MRT policy, the C++
/// `lg1xx_exp_done_last_mrt_on` (`:2213`). Default off. The `var_os` read hands
/// the parse the raw bytes the C++ `getenv` sees, and the value semantics live in
/// [`exp_done_last_mrt_from_value`].
fn exp_done_last_mrt() -> bool {
    let raw = std::env::var_os(EXP_DONE_LAST_MRT_ENV);
    exp_done_last_mrt_from_value(raw.as_deref().map(std::ffi::OsStr::as_encoded_bytes))
}

/// The pure parse of the `LG1XX_UNIFORM_OFF_FIX` value, `None` when unset. The C++
/// `lg1xx_uniform_off_fix` (`:1363`) returns `!(v && v[0] && strcmp(v, "0") == 0)`,
/// the default-on shape, so unset and empty are on and only an explicit "0" turns
/// it off. When on, `emit_uniform_load` adds the `load_uniform` src[0] column
/// offset to the byte offset, the T-UNIFORM-OFFSET-FIX fix. Bytes mirror the C++
/// `getenv` raw-byte read.
#[must_use]
fn uniform_off_fix_from_value(raw: Option<&[u8]>) -> bool {
    !raw.is_some_and(|v| !v.is_empty() && v == b"0")
}

/// The uniform-offset-fix policy, the C++ `lg1xx_uniform_off_fix` (`:1363`).
/// Default on. The `var_os` read hands the parse the raw bytes the C++ `getenv`
/// sees, and the value semantics live in [`uniform_off_fix_from_value`].
fn uniform_off_fix() -> bool {
    let raw = std::env::var_os("LG1XX_UNIFORM_OFF_FIX");
    uniform_off_fix_from_value(raw.as_deref().map(std::ffi::OsStr::as_encoded_bytes))
}

/// Whether a raw environment value matches a lower-case target the way the C++
/// `|0x20` byte trick does, the value must be exactly `target` long and every
/// byte, OR'd with 0x20, must equal the target byte. The C++
/// `lg1xx_fs_ubo_env_off` (`:1664`) compares "off", "no" and "false" this way,
/// checking each character and then the terminating NUL, so the value is the
/// exact target and nothing longer.
#[must_use]
fn env_value_matches_ci(v: &[u8], target: &[u8]) -> bool {
    v.len() == target.len() && v.iter().zip(target).all(|(b, t)| (b | 0x20) == *t)
}

/// The pure parse of the `LG1XX_FS_UBO_FIX` value into the "turn off" predicate,
/// `None` when unset. The C++ `lg1xx_fs_ubo_env_off` (`:1664`) returns false for
/// an unset or empty value, so the UBO fix stays on, and true only for the exact
/// strings "0", "off", "no" and "false", each case-insensitive through the
/// `|0x20` byte trick. Bytes mirror the C++ `getenv` raw-byte read.
#[must_use]
fn fs_ubo_env_off_from_value(raw: Option<&[u8]>) -> bool {
    let Some(v) = raw.filter(|v| !v.is_empty()) else {
        return false;
    };
    v == b"0"
        || env_value_matches_ci(v, b"off")
        || env_value_matches_ci(v, b"no")
        || env_value_matches_ci(v, b"false")
}

/// The pure parse of the `LG1XX_FS_UBO_FIX` value, `None` when unset. The C++
/// `lg1xx_fs_ubo_fix` (`:1674`) returns `!lg1xx_fs_ubo_env_off(...)`, the
/// default-on shape, so only an explicit "0", "off", "no" or "false" turns the
/// FS uniform base fix off. The value semantics live in
/// [`fs_ubo_env_off_from_value`].
#[must_use]
fn fs_ubo_fix_from_value(raw: Option<&[u8]>) -> bool {
    !fs_ubo_env_off_from_value(raw)
}

/// The FS uniform base fix for this compile, the C++ `lg1xx_fs_ubo_fix`
/// (`:1674`). Default on: it moves the exec save to s[62:63] and gates the WQM
/// prologue on the FS really containing a MIMG. The `var_os` read hands the parse
/// the raw bytes the C++ `getenv` sees.
fn fs_ubo_fix() -> bool {
    let raw = std::env::var_os("LG1XX_FS_UBO_FIX");
    fs_ubo_fix_from_value(raw.as_deref().map(std::ffi::OsStr::as_encoded_bytes))
}

/// The pure parse of the `LG1XX_FS_MIMG_EXEC` value together with the UBO fix,
/// `None` when unset. The C++ `lg1xx_fs_mimg_exec_hi` (`:1682`) returns
/// `(mimg_ev && mimg_ev[0] && strcmp(mimg_ev, "0") != 0) || lg1xx_fs_ubo_fix()`,
/// so the exec save moves to s[62:63] when `LG1XX_FS_MIMG_EXEC` is set to a
/// non-empty value other than "0", or when the UBO fix is on. The two reads are
/// independent env vars, so the UBO fix arrives as the resolved bool.
#[must_use]
fn fs_mimg_exec_hi_from_value(mimg_raw: Option<&[u8]>, ubo_fix: bool) -> bool {
    let mimg_on = mimg_raw.is_some_and(|v| !v.is_empty() && v != b"0");
    mimg_on || ubo_fix
}

/// Whether the FS exec save lives at s[62:63] for this compile, the C++
/// `lg1xx_fs_mimg_exec_hi` (`:1682`). The WQM prologue save and the MIMG epilogue
/// restore read the same value, so they must agree. The `var_os` reads and the
/// value semantics live in [`fs_mimg_exec_hi_from_value`].
fn fs_mimg_exec_hi() -> bool {
    let mimg = std::env::var_os("LG1XX_FS_MIMG_EXEC");
    fs_mimg_exec_hi_from_value(
        mimg.as_deref().map(std::ffi::OsStr::as_encoded_bytes),
        fs_ubo_fix(),
    )
}

/// The FS exec save base for this compile. The T-FS-UBO-FIX knob defaults on,
/// so `fs_mimg_exec_hi` is true with no env set and the effective base is the
/// hardware-ABI s[62:63]. s[4:5] only when the UBO fix is explicitly off and
/// `LG1XX_FS_MIMG_EXEC` is unset or "0". The WQM prologue save and the MIMG
/// epilogue restore must read the same base, the C++ warns the two call sites
/// stay same-source (`lg1xx_aco_isel.cpp:1679`), so this is the one owner of
/// the selection.
fn fs_exec_save_sgpr() -> u32 {
    if fs_mimg_exec_hi() {
        FS_EXEC_SAVE_HI_SGPR
    } else {
        FS_EXEC_SAVE_SGPR
    }
}

/// The pure parse of the `LG1XX_FS_WQM_PROLOGUE` value together with the UBO fix,
/// `None` when unset. The C++ WQM prologue gate (`:3797`) computes
/// `wqm_cond = (wqm_ev && wqm_ev[0] == '0') || lg1xx_fs_ubo_fix()`, so the
/// conditional form (emit the prologue only when the FS has a MIMG) is on when
/// `LG1XX_FS_WQM_PROLOGUE` starts with '0' or the UBO fix is on. The prologue
/// then emits when `!wqm_cond || fs_has_tex`, which the caller combines with the
/// texture pre-scan.
#[must_use]
fn wqm_prologue_cond_from_value(wqm_raw: Option<&[u8]>, ubo_fix: bool) -> bool {
    let wqm_zero = wqm_raw.is_some_and(|v| v.first() == Some(&b'0'));
    wqm_zero || ubo_fix
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{
        alu_fixture, alu_src_ref, alu_vec_fixture, block, entrypoint_shader, entrypoint_shader_fs,
        instr, instr_parent, intrinsic_fixture, intrinsic_src_ref, leak_with, leak_with_tail,
        load_const_fixture, load_input_fixture, load_interpolated_input_fixture,
        load_uniform_fixture, set_alu_parents, store_output_fixture,
        store_output_fixture_with_location, terminate_if_fixture, tex_coord_fixture, tex_fixture,
        wire_doubly, wire_empty, wire_forward, wire_preds, wire_uses,
    };
    use lg1xx_nir_bindings::generated::{
        gl_varying_slot_VARYING_SLOT_POS, gl_varying_slot_VARYING_SLOT_PSIZ,
        gl_varying_slot_VARYING_SLOT_VAR0, nir_alu_instr, nir_alu_src,
        nir_cf_node_type_nir_cf_node_if, nir_cf_node_type_nir_cf_node_loop, nir_if, nir_instr,
        nir_instr_type_nir_instr_type_alu, nir_instr_type_nir_instr_type_call,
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
        nir_intrinsic_op_nir_intrinsic_load_vertex_id, nir_intrinsic_op_nir_intrinsic_store_output,
        nir_intrinsic_op_nir_intrinsic_store_pixel_local,
        nir_intrinsic_op_nir_intrinsic_store_shared, nir_jump_instr, nir_jump_type_nir_jump_break,
        nir_jump_type_nir_jump_continue, nir_loop, nir_op_nir_op_b2f32, nir_op_nir_op_bcsel,
        nir_op_nir_op_fadd, nir_op_nir_op_feq, nir_op_nir_op_feq32, nir_op_nir_op_fge,
        nir_op_nir_op_fge32, nir_op_nir_op_flt, nir_op_nir_op_flt32, nir_op_nir_op_fneu,
        nir_op_nir_op_fneu32, nir_op_nir_op_iadd, nir_op_nir_op_ieq, nir_op_nir_op_ieq32,
        nir_op_nir_op_ige, nir_op_nir_op_ige32, nir_op_nir_op_ilt, nir_op_nir_op_ilt32,
        nir_op_nir_op_ine, nir_op_nir_op_ine32, nir_op_nir_op_ineg, nir_op_nir_op_mov,
        nir_op_nir_op_uge, nir_op_nir_op_uge32, nir_op_nir_op_ult, nir_op_nir_op_ult32,
        nir_op_nir_op_vec2, nir_op_nir_op_vec3, nir_op_nir_op_vec4, nir_op_nir_op_vec5,
        nir_phi_instr, nir_phi_src, nir_shader, nir_texop_nir_texop_txd,
    };

    /// An `Isel` with one empty block, the current block set to it, so dispatch
    /// functions that append have a valid target.
    fn ctx_with_block() -> Isel {
        let mut c = Isel::default();
        c.cur_block = c.prog.add_block();
        c
    }

    /// The knob env vars are process-global and the cargo tests run in parallel
    /// threads, so a test that flips a knob and every test that reads that knob,
    /// in emit, prescan or select, take this lock, keeping one test's knob window
    /// from overlapping another test's knob read.
    static ENV_KNOB_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Lock [`ENV_KNOB_LOCK`], recovering a poisoned guard so one test's failed
    /// assert cannot cascade into the next test that takes the lock.
    fn lock_env_knobs() -> std::sync::MutexGuard<'static, ()> {
        ENV_KNOB_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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
        let mut shader = nir_shader::default();
        assert_eq!(select_nir(&mut shader, &[]), Err(Select::NoEntrypoint));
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
    fn if_lowers_to_an_s_cmp_and_a_branch_pair() {
        // A multi-block body [cur][if][join] with a uniform ieq condition on two
        // constants lowers. The condition compare lives in cur and is its sole
        // use, so if_cond_skippable skips it in select_block and select_if
        // re-emits it as an s_cmp. cur carries the s_cmp and an s_cbranch_scc0
        // to the else leg (cond true falls through to then), the then leg ends
        // in an s_branch to join, else falls through to join, and join takes the
        // trailing s_endpgm. Reverting select_if to the skeleton's if reject
        // returns ControlFlow, and reverting the skip leaves a dead v_cmp in
        // cur, so this test fails either way. The negative control.
        let (shader, impl_) = entrypoint_shader();
        let cur = block();
        let join = block();
        let then_blk = block();
        let else_blk = block();
        let iff = leak_with(|i: &mut nir_if| {
            i.cf_node.type_ = nir_cf_node_type_nir_cf_node_if;
        });
        // The condition is ieq(0, 1), two inline constants, so both compare
        // sources resolve to immediates and the divergence analysis leaves it
        // uniform.
        let lc0 = load_const_fixture(&[0]);
        let lc1 = load_const_fixture(&[1]);
        let cond = alu_vec_fixture(
            nir_op_nir_op_ieq,
            &[
                std::ptr::from_mut(&mut lc0.def),
                std::ptr::from_mut(&mut lc1.def),
            ],
            0,
        );
        cond.instr.block = std::ptr::from_mut(cur);
        iff.condition.ssa = std::ptr::from_mut(&mut cond.def);
        // The condition's single use is the if, so if_cond_skippable reads a
        // singular use list and select_block skips the compare.
        wire_uses(&mut cond.def, &mut [&mut iff.condition]);
        // The legs are non-empty so if_last_then_block and if_last_else_block
        // resolve, the body is wired doubly so nir_cf_node_prev and next find
        // cur and join, and cur's instruction list carries the compare.
        wire_forward(&mut cur.instr_list, &mut [&mut cond.instr.node]);
        wire_doubly(&mut iff.then_list, &mut [&mut then_blk.cf_node.node]);
        wire_doubly(&mut iff.else_list, &mut [&mut else_blk.cf_node.node]);
        wire_doubly(
            &mut impl_.body,
            &mut [
                &mut cur.cf_node.node,
                &mut iff.cf_node.node,
                &mut join.cf_node.node,
            ],
        );
        let prog = select_nir(shader, &[]).expect("a uniform if lowers");
        assert_eq!(
            prog.blocks.len(),
            4,
            "the blocks are [cur][then][else][join]"
        );
        // cur: the s_cmp over the two immediates, then a conditional branch to
        // the else leg (block 2). The skipped v_cmp never lands, so the s_cmp is
        // cur's only instruction.
        assert_eq!(prog.blocks[0].instructions.len(), 1);
        let scmp = &prog.blocks[0].instructions[0];
        assert_eq!(scmp.opcode, Opcode::SCmp);
        assert_eq!(scmp.src[0], Operand::ImmI32(0));
        assert_eq!(scmp.src[1], Operand::ImmI32(1));
        assert_eq!(scmp.aux[0], 0, "ieq maps to SOPC cond 0");
        assert_eq!(scmp.aux[1], 0, "ieq is signed");
        assert_eq!(prog.blocks[0].term.kind, Term::CBranch);
        assert_eq!(prog.blocks[0].term.opcode, Opcode::SCbranchScc0);
        assert_eq!(prog.blocks[0].term.target, 2);
        // then (block 1): no instructions, an unconditional branch to join.
        assert_eq!(prog.blocks[1].instructions.len(), 0);
        assert_eq!(prog.blocks[1].term.kind, Term::Branch);
        assert_eq!(prog.blocks[1].term.opcode, Opcode::SBranch);
        assert_eq!(prog.blocks[1].term.target, 3);
        // else (block 2): no instructions, falls through to join.
        assert_eq!(prog.blocks[2].instructions.len(), 0);
        assert_eq!(prog.blocks[2].term.kind, Term::Fallthrough);
        // join (block 3): the trailing s_endpgm.
        assert_eq!(prog.blocks[3].instructions.len(), 1);
        assert_eq!(prog.blocks[3].instructions[0].opcode, Opcode::SEndpgm);
    }

    #[test]
    fn if_with_an_empty_leg_rejects_control_flow() {
        // select_if requires a non-empty then and else leg, the C++ `!then_last
        // || !else_last` guard at :3556, because the join phi edge copies read
        // the last block of each leg. An if whose then leg is empty rejects with
        // ControlFlow before any block is emitted.
        let (shader, impl_) = entrypoint_shader();
        let cur = block();
        let join = block();
        let iff = leak_with(|i: &mut nir_if| {
            i.cf_node.type_ = nir_cf_node_type_nir_cf_node_if;
        });
        let lc0 = load_const_fixture(&[0]);
        let lc1 = load_const_fixture(&[1]);
        let cond = alu_vec_fixture(
            nir_op_nir_op_ieq,
            &[
                std::ptr::from_mut(&mut lc0.def),
                std::ptr::from_mut(&mut lc1.def),
            ],
            0,
        );
        iff.condition.ssa = std::ptr::from_mut(&mut cond.def);
        wire_empty(&mut iff.then_list);
        wire_empty(&mut iff.else_list);
        wire_doubly(
            &mut impl_.body,
            &mut [
                &mut cur.cf_node.node,
                &mut iff.cf_node.node,
                &mut join.cf_node.node,
            ],
        );
        assert_eq!(select_nir(shader, &[]), Err(Select::ControlFlow));
    }

    #[test]
    fn select_if_rejects_a_divergent_condition() {
        // A divergent condition must not take a whole-wave s_cmp + s_cbranch, it
        // would branch silently wrong (the C++ R1 hard constraint at :3548). The
        // condition ieq compares a divergent load_const, whose instruction is
        // wired into no block so the divergence analysis never visits or resets
        // it, with a constant. visit_alu propagates the divergence to the
        // compare, select_if reads it divergent at the cur block and rejects.
        // Reverting the is_divergent_at_use_block guard lets the compare resolve
        // to immediates and lowers, so this test fails on the revert.
        let (shader, impl_) = entrypoint_shader();
        let cur = block();
        let join = block();
        let then_blk = block();
        let else_blk = block();
        let iff = leak_with(|i: &mut nir_if| {
            i.cf_node.type_ = nir_cf_node_type_nir_cf_node_if;
        });
        let divergent_src = load_const_fixture(&[0]);
        divergent_src.def.divergent = true;
        let lc1 = load_const_fixture(&[1]);
        let cond = alu_vec_fixture(
            nir_op_nir_op_ieq,
            &[
                std::ptr::from_mut(&mut divergent_src.def),
                std::ptr::from_mut(&mut lc1.def),
            ],
            0,
        );
        cond.instr.block = std::ptr::from_mut(cur);
        iff.condition.ssa = std::ptr::from_mut(&mut cond.def);
        wire_uses(&mut cond.def, &mut [&mut iff.condition]);
        wire_forward(&mut cur.instr_list, &mut [&mut cond.instr.node]);
        wire_doubly(&mut iff.then_list, &mut [&mut then_blk.cf_node.node]);
        wire_doubly(&mut iff.else_list, &mut [&mut else_blk.cf_node.node]);
        wire_doubly(
            &mut impl_.body,
            &mut [
                &mut cur.cf_node.node,
                &mut iff.cf_node.node,
                &mut join.cf_node.node,
            ],
        );
        assert_eq!(select_nir(shader, &[]), Err(Select::ControlFlow));
    }

    #[test]
    fn select_if_lowers_a_uniform_join_phi_to_sgpr_edge_copies() {
        // A uniform join phi with constant in-edges lowers to s_mov_b32 edge
        // copies in the then and else blocks. The condition is uniform, no source
        // is divergent, so the analysis leaves the phi uniform, and its sources
        // are constants, which def_scalar_resolvable resolves, so
        // phi_scalar_flags classifies it SGPR. select_if registers the phi temp
        // and each leg's emit_phi_edge_copy resolves its constant source into an
        // s_mov_b32. Reverting the edge-copy emit leaves the legs empty and the
        // length assertions fail, reverting the registration makes the edge copy
        // find no temp and the walk reject.
        let (shader, impl_) = entrypoint_shader();
        let cur = block();
        let join = block();
        let then_blk = block();
        let else_blk = block();
        let iff = leak_with(|i: &mut nir_if| {
            i.cf_node.type_ = nir_cf_node_type_nir_cf_node_if;
        });
        let lc0 = load_const_fixture(&[0]);
        let lc1 = load_const_fixture(&[1]);
        let cond = alu_vec_fixture(
            nir_op_nir_op_ieq,
            &[
                std::ptr::from_mut(&mut lc0.def),
                std::ptr::from_mut(&mut lc1.def),
            ],
            0,
        );
        cond.instr.block = std::ptr::from_mut(cur);
        iff.condition.ssa = std::ptr::from_mut(&mut cond.def);
        wire_uses(&mut cond.def, &mut [&mut iff.condition]);
        wire_forward(&mut cur.instr_list, &mut [&mut cond.instr.node]);
        wire_doubly(&mut iff.then_list, &mut [&mut then_blk.cf_node.node]);
        wire_doubly(&mut iff.else_list, &mut [&mut else_blk.cf_node.node]);
        // The join phi, one constant in-edge per leg, each source's parent the
        // phi so src_get_block resolves the predecessor block.
        let phi = leak_with(|ph: &mut nir_phi_instr| {
            ph.instr.type_ = nir_instr_type_nir_instr_type_phi;
        });
        let phi_instr = std::ptr::from_mut(phi).cast::<nir_instr>();
        let const_then = load_const_fixture(&[2]);
        let const_else = load_const_fixture(&[3]);
        let src_then = leak_with(|_: &mut nir_phi_src| {});
        src_then.pred = std::ptr::from_mut(then_blk);
        src_then.src.ssa = std::ptr::from_mut(&mut const_then.def);
        src_then.src._parent = instr_parent(phi_instr);
        let src_else = leak_with(|_: &mut nir_phi_src| {});
        src_else.pred = std::ptr::from_mut(else_blk);
        src_else.src.ssa = std::ptr::from_mut(&mut const_else.def);
        src_else.src._parent = instr_parent(phi_instr);
        wire_doubly(&mut phi.srcs, &mut [&mut src_then.node, &mut src_else.node]);
        wire_doubly(&mut join.instr_list, &mut [&mut phi.instr.node]);
        wire_doubly(
            &mut impl_.body,
            &mut [
                &mut cur.cf_node.node,
                &mut iff.cf_node.node,
                &mut join.cf_node.node,
            ],
        );
        let prog = select_nir(shader, &[]).expect("a uniform join phi lowers");
        assert_eq!(
            prog.blocks.len(),
            4,
            "the blocks are [cur][then][else][join]"
        );
        // then (block 1): the phi's then-edge s_mov_b32 into an SGPR temp, then
        // s_branch to join.
        assert_eq!(prog.blocks[1].instructions.len(), 1);
        assert_eq!(prog.blocks[1].instructions[0].opcode, Opcode::SMovB32);
        assert!(matches!(
            prog.blocks[1].instructions[0].dst,
            Operand::Temp {
                class: RegClass::Sgpr,
                ..
            }
        ));
        // else (block 2): the phi's else-edge s_mov_b32 into an SGPR temp,
        // fallthrough to join.
        assert_eq!(prog.blocks[2].instructions.len(), 1);
        assert_eq!(prog.blocks[2].instructions[0].opcode, Opcode::SMovB32);
        assert!(matches!(
            prog.blocks[2].instructions[0].dst,
            Operand::Temp {
                class: RegClass::Sgpr,
                ..
            }
        ));
        // Both edge copies write the one phi temp, select_if pre-registers a
        // single ValEntry per phi and emit_phi_edge_copy reads it back, so a
        // fresh temp per edge would double-define the phi across two intervals
        // and this equality would fail.
        assert_eq!(
            prog.blocks[1].instructions[0].dst,
            prog.blocks[2].instructions[0].dst
        );
        // The then copy reads the then source (const 2) and the else copy the
        // else source (const 3), phi_src_from_block keys on the pred block, so
        // a swapped then_last/else_last would read the wrong constant here.
        assert_eq!(prog.blocks[1].instructions[0].src[0], Operand::ImmI32(2));
        assert_eq!(prog.blocks[2].instructions[0].src[0], Operand::ImmI32(3));
    }

    #[test]
    fn emit_phi_edge_copy_lowers_a_vgpr_phi_to_a_v_mov_b32() {
        // A VGPR phi's edge copy resolves the source through
        // resolve_vgpr_operand into a v_mov_b32, the other arm of
        // emit_phi_edge_copy. A constant source materializes into the VGPR pool
        // first, so the block carries the constant move then the phi edge move.
        // Reverting the VGPR arm leaves the phi edge unmoved and the last
        // instruction's opcode or destination fails.
        let mut c = Isel::default();
        let pred = block();
        let phi = leak_with(|ph: &mut nir_phi_instr| {
            ph.instr.type_ = nir_instr_type_nir_instr_type_phi;
        });
        let const_src = load_const_fixture(&[7]);
        let phi_src = leak_with(|_: &mut nir_phi_src| {});
        phi_src.pred = std::ptr::from_mut(pred);
        phi_src.src.ssa = std::ptr::from_mut(&mut const_src.def);
        wire_doubly(&mut phi.srcs, &mut [&mut phi_src.node]);
        // select_if pre-registers the phi from phi_scalar_flags, here a VGPR.
        let temp = c.alloc_vgpr().expect("a vgpr is free");
        c.vals.push(ValEntry {
            def: std::ptr::from_ref(&phi.def),
            temp,
            reg_class: RegClass::Vgpr,
            fixed: false,
        });
        c.cur_block = c.prog.add_block();
        emit_phi_edge_copy(&mut c, phi, pred).expect("a VGPR edge copy emits");
        let instrs = &c.prog.blocks[c.cur_block].instructions;
        // The constant materializes first, then the phi edge move.
        assert_eq!(instrs.len(), 2);
        let edge = instrs.last().expect("the phi edge move is last");
        assert_eq!(edge.opcode, Opcode::VMovB32);
        assert!(matches!(
            edge.dst,
            Operand::Temp {
                id: t,
                class: RegClass::Vgpr
            } if t == temp
        ));
    }

    #[test]
    fn materialize_phi_edge_constants_lands_a_divergent_phis_constant_in_the_pool() {
        // materialize_phi_edge_constants runs after constants_pass and, for each
        // divergent phi, materializes its constant in-edges into the VGPR pool so
        // emit_phi_edge_copy resolves them instead of rejecting. The phi's
        // divergent flag is set by hand, the analysis only propagates it from a
        // source and this test drives the consumer, not the propagation. Reverting
        // the function to a no-op leaves the pool empty and the lookup fails.
        let (_shader, impl_) = entrypoint_shader();
        let join = block();
        join.cf_node.parent = std::ptr::from_mut(&mut impl_.cf_node);
        let phi = leak_with(|ph: &mut nir_phi_instr| {
            ph.instr.type_ = nir_instr_type_nir_instr_type_phi;
            ph.def.divergent = true;
        });
        let const_src = load_const_fixture(&[7]);
        let phi_src = leak_with(|_: &mut nir_phi_src| {});
        phi_src.src.ssa = std::ptr::from_mut(&mut const_src.def);
        wire_doubly(&mut phi.srcs, &mut [&mut phi_src.node]);
        wire_doubly(&mut join.instr_list, &mut [&mut phi.instr.node]);
        wire_doubly(&mut impl_.body, &mut [&mut join.cf_node.node]);

        let mut c = Isel::default();
        // emit_const_body appends through cur_block, so the program needs a
        // block before the materialize pass, the shape select_nir sets up.
        c.cur_block = c.prog.add_block();
        materialize_phi_edge_constants(&mut c, impl_).expect("a divergent phi materializes");
        assert!(c.ctx_const_vgpr(7).is_some());
    }

    #[test]
    fn phi_scalar_flags_classifies_divergent_and_uniform_constant_phis() {
        // phi_scalar_flags starts each phi at not-divergent-at-the-use-block and
        // clears it for any in-edge that does not resolve scalar. A divergent phi
        // starts cleared, the VGPR direction, and a uniform phi whose only source
        // is a constant, which def_scalar_resolvable resolves, stays SGPR.
        let use_block = block();
        let div_phi = leak_with(|ph: &mut nir_phi_instr| {
            ph.instr.type_ = nir_instr_type_nir_instr_type_phi;
            ph.def.divergent = true;
        });
        assert_eq!(phi_scalar_flags(&[div_phi], use_block), vec![false]);
        let uni_phi = leak_with(|ph: &mut nir_phi_instr| {
            ph.instr.type_ = nir_instr_type_nir_instr_type_phi;
        });
        let const_src = load_const_fixture(&[5]);
        let phi_src = leak_with(|_: &mut nir_phi_src| {});
        phi_src.pred = std::ptr::from_mut(&mut *use_block);
        phi_src.src.ssa = std::ptr::from_mut(&mut const_src.def);
        wire_doubly(&mut uni_phi.srcs, &mut [&mut phi_src.node]);
        assert_eq!(phi_scalar_flags(&[uni_phi], use_block), vec![true]);
    }

    #[test]
    fn phi_scalar_flags_clears_a_phi_whose_only_edge_is_another_cleared_phi() {
        // The greatest-fixpoint loop clears a phi whose only in-edge is another
        // phi that itself does not resolve scalar. B is listed before A, so a
        // single pass leaves B true, A not yet cleared when B is checked, and
        // only the iteration loop reaches [false, false]. A float ALU edge,
        // which def_scalar_resolvable rejects, is the base case that clears A.
        let use_block = block();
        let alu = alu_fixture(nir_op_nir_op_fadd);
        let phi_a = leak_with(|ph: &mut nir_phi_instr| {
            ph.instr.type_ = nir_instr_type_nir_instr_type_phi;
        });
        let src_a = leak_with(|_: &mut nir_phi_src| {});
        src_a.src.ssa = std::ptr::from_mut(&mut alu.def);
        wire_doubly(&mut phi_a.srcs, &mut [&mut src_a.node]);
        let phi_b = leak_with(|ph: &mut nir_phi_instr| {
            ph.instr.type_ = nir_instr_type_nir_instr_type_phi;
        });
        let src_b = leak_with(|_: &mut nir_phi_src| {});
        src_b.src.ssa = std::ptr::from_mut(&mut phi_a.def);
        wire_doubly(&mut phi_b.srcs, &mut [&mut src_b.node]);
        assert_eq!(
            phi_scalar_flags(&[phi_b, phi_a], use_block),
            vec![false, false]
        );
    }

    #[test]
    fn loop_node_with_an_empty_body_rejects() {
        // A loop node now reaches select_loop, which requires a body holding at
        // least a header and a latch block. An empty body leaves the first and
        // last block reads None, so the walk rejects with ControlFlow. The
        // single-node body is singular, so the divergence analysis is skipped and
        // the walk reaches the loop node directly.
        let (shader, impl_) = entrypoint_shader();
        let loop_node = leak_with(|n: &mut nir_loop| {
            n.cf_node.type_ = nir_cf_node_type_nir_cf_node_loop;
        });
        wire_forward(&mut impl_.body, &mut [&mut loop_node.cf_node.node]);
        assert_eq!(select_nir(shader, &[]), Err(Select::ControlFlow));
    }

    /// Build the canonical exit `if`: a non-null constant condition, a then leg
    /// of exactly one block holding exactly one `nir_jump_break`, and an empty
    /// else leg, the shape the C++ `canonical_exit_if` (`:3107`) accepts. The
    /// condition, then block and break leak with the if, so the returned
    /// reference keeps the whole shape alive.
    fn canonical_if() -> &'static mut nir_if {
        let iff = leak_with(|i: &mut nir_if| {
            i.cf_node.type_ = nir_cf_node_type_nir_cf_node_if;
        });
        let cond = load_const_fixture(&[0]);
        iff.condition.ssa = std::ptr::from_mut(&mut cond.def);
        let then_blk = block();
        let brk = leak_with(|j: &mut nir_jump_instr| {
            j.instr.type_ = nir_instr_type_nir_instr_type_jump;
            j.type_ = nir_jump_type_nir_jump_break;
        });
        wire_forward(&mut then_blk.instr_list, &mut [&mut brk.instr.node]);
        wire_doubly(&mut iff.then_list, &mut [&mut then_blk.cf_node.node]);
        wire_empty(&mut iff.else_list);
        iff
    }

    /// Build the canonical loop: a body of `[pre, iff, latch]` where `iff` is a
    /// [`canonical_if`]. Returns the loop and the if, the two handles the
    /// `canonical_exit_if` tests mutate. `pre` and `latch` leak with the body
    /// wiring.
    fn canonical_loop() -> (&'static mut nir_loop, &'static mut nir_if) {
        let l = leak_with(|n: &mut nir_loop| {
            n.cf_node.type_ = nir_cf_node_type_nir_cf_node_loop;
        });
        let pre = block();
        let latch = block();
        let iff = canonical_if();
        wire_doubly(
            &mut l.body,
            &mut [
                &mut pre.cf_node.node,
                &mut iff.cf_node.node,
                &mut latch.cf_node.node,
            ],
        );
        (l, iff)
    }

    #[test]
    fn canonical_exit_if_accepts_the_canonical_shape() {
        // The canonical exit: one if in the body, a non-null condition, a then
        // leg of one block holding one nir_jump_break, and an empty else leg.
        // canonical_exit_if returns that if. Reverting an accept rule, the
        // single if, the singular then, or the break jump type, returns None and
        // fails this assertion.
        let (l, iff) = canonical_loop();
        assert!(canonical_exit_if(l).is_some_and(|got| std::ptr::eq(got, iff)));
    }

    #[test]
    fn canonical_exit_if_rejects_a_body_with_no_if() {
        // A body with no if at all, only blocks, finds no exit if. The C++
        // returns NULL by falling through its body loop (:3143), so this is a
        // boundary case, the walk never reaches a reject rule.
        let l = leak_with(|n: &mut nir_loop| {
            n.cf_node.type_ = nir_cf_node_type_nir_cf_node_loop;
        });
        let b1 = block();
        let b2 = block();
        wire_doubly(
            &mut l.body,
            &mut [&mut b1.cf_node.node, &mut b2.cf_node.node],
        );
        assert!(canonical_exit_if(l).is_none());
    }

    #[test]
    fn canonical_exit_if_rejects_a_second_if() {
        // A second if in the body, the C++ rejects multiple ifs (:3112).
        // Reverting the single-if rule returns the first if, Some, and fails
        // this assertion.
        let l = leak_with(|n: &mut nir_loop| {
            n.cf_node.type_ = nir_cf_node_type_nir_cf_node_loop;
        });
        let iff1 = canonical_if();
        let iff2 = canonical_if();
        wire_doubly(
            &mut l.body,
            &mut [&mut iff1.cf_node.node, &mut iff2.cf_node.node],
        );
        assert!(canonical_exit_if(l).is_none());
    }

    #[test]
    fn canonical_exit_if_rejects_a_null_condition() {
        // A null condition, the C++ rejects !iff->condition.ssa (:3115).
        // Reverting that check returns Some and fails this assertion.
        let (l, iff) = canonical_loop();
        iff.condition.ssa = std::ptr::null_mut();
        assert!(canonical_exit_if(l).is_none());
    }

    #[test]
    fn canonical_exit_if_rejects_a_two_instruction_then_leg() {
        // A then leg of two instructions, the C++ requires a singular then
        // (:3125), so two reject. Reverting the singular check returns Some
        // and fails this assertion.
        let l = leak_with(|n: &mut nir_loop| {
            n.cf_node.type_ = nir_cf_node_type_nir_cf_node_loop;
        });
        let pre = block();
        let latch = block();
        let iff = leak_with(|i: &mut nir_if| {
            i.cf_node.type_ = nir_cf_node_type_nir_cf_node_if;
        });
        let cond = load_const_fixture(&[0]);
        iff.condition.ssa = std::ptr::from_mut(&mut cond.def);
        let then_blk = block();
        let brk = leak_with(|j: &mut nir_jump_instr| {
            j.instr.type_ = nir_instr_type_nir_instr_type_jump;
            j.type_ = nir_jump_type_nir_jump_break;
        });
        let extra = alu_fixture(nir_op_nir_op_fadd);
        wire_forward(
            &mut then_blk.instr_list,
            &mut [&mut brk.instr.node, &mut extra.instr.node],
        );
        wire_doubly(&mut iff.then_list, &mut [&mut then_blk.cf_node.node]);
        wire_empty(&mut iff.else_list);
        wire_doubly(
            &mut l.body,
            &mut [
                &mut pre.cf_node.node,
                &mut iff.cf_node.node,
                &mut latch.cf_node.node,
            ],
        );
        assert!(canonical_exit_if(l).is_none());
    }

    #[test]
    fn canonical_exit_if_rejects_a_non_break_then_jump() {
        // A then leg whose one instruction is a jump but not nir_jump_break,
        // the C++ requires the break type (:3129). Reverting that check
        // returns Some and fails this assertion.
        let l = leak_with(|n: &mut nir_loop| {
            n.cf_node.type_ = nir_cf_node_type_nir_cf_node_loop;
        });
        let pre = block();
        let latch = block();
        let iff = leak_with(|i: &mut nir_if| {
            i.cf_node.type_ = nir_cf_node_type_nir_cf_node_if;
        });
        let cond = load_const_fixture(&[0]);
        iff.condition.ssa = std::ptr::from_mut(&mut cond.def);
        let then_blk = block();
        let cont_jump = leak_with(|j: &mut nir_jump_instr| {
            j.instr.type_ = nir_instr_type_nir_instr_type_jump;
            j.type_ = nir_jump_type_nir_jump_continue;
        });
        wire_forward(&mut then_blk.instr_list, &mut [&mut cont_jump.instr.node]);
        wire_doubly(&mut iff.then_list, &mut [&mut then_blk.cf_node.node]);
        wire_empty(&mut iff.else_list);
        wire_doubly(
            &mut l.body,
            &mut [
                &mut pre.cf_node.node,
                &mut iff.cf_node.node,
                &mut latch.cf_node.node,
            ],
        );
        assert!(canonical_exit_if(l).is_none());
    }

    #[test]
    fn canonical_exit_if_rejects_a_nested_loop() {
        // A nested loop beside a canonical if, the C++ rejects the loop
        // (:3139). The if is here so removing the reject returns Some and
        // fails this assertion, without it the walk returns None either way.
        let l = leak_with(|n: &mut nir_loop| {
            n.cf_node.type_ = nir_cf_node_type_nir_cf_node_loop;
        });
        let inner = leak_with(|n: &mut nir_loop| {
            n.cf_node.type_ = nir_cf_node_type_nir_cf_node_loop;
        });
        let b = block();
        let iff = canonical_if();
        wire_doubly(
            &mut l.body,
            &mut [
                &mut b.cf_node.node,
                &mut inner.cf_node.node,
                &mut iff.cf_node.node,
            ],
        );
        assert!(canonical_exit_if(l).is_none());
    }

    /// Build the canonical loop shape the [`select_loop`] lowering tests share:
    /// a single loop node in a singular body, so [`select_nir`] skips the
    /// divergence analysis and the fixture controls the divergent flags, a body
    /// of `[header, exit_if, latch]`, a uniform `ieq` exit condition over two
    /// constants, and a header whose predecessors are a preheader and the latch.
    /// Returns the shader, the impl, and the handles the tests mutate or assert
    /// on. The condition compare and the two constants leak with the if, and the
    /// header, latch and preheader leak with the body wiring.
    fn loop_fixture() -> (
        &'static mut nir_shader,
        &'static mut nir_function_impl,
        &'static mut nir_loop,
        &'static mut nir_if,
        &'static mut nir_block,
        &'static mut nir_block,
        &'static mut nir_block,
        &'static mut nir_alu_instr,
    ) {
        let (shader, impl_) = entrypoint_shader();
        let loop_node = leak_with(|n: &mut nir_loop| {
            n.cf_node.type_ = nir_cf_node_type_nir_cf_node_loop;
        });
        wire_forward(&mut impl_.body, &mut [&mut loop_node.cf_node.node]);
        let header = block();
        let latch = block();
        header.cf_node.parent = std::ptr::from_mut(&mut loop_node.cf_node);
        latch.cf_node.parent = std::ptr::from_mut(&mut loop_node.cf_node);
        let exit_if = leak_with(|i: &mut nir_if| {
            i.cf_node.type_ = nir_cf_node_type_nir_cf_node_if;
        });
        exit_if.cf_node.parent = std::ptr::from_mut(&mut loop_node.cf_node);
        let lc0 = load_const_fixture(&[0]);
        let lc1 = load_const_fixture(&[1]);
        let cond = alu_vec_fixture(
            nir_op_nir_op_ieq,
            &[
                std::ptr::from_mut(&mut lc0.def),
                std::ptr::from_mut(&mut lc1.def),
            ],
            0,
        );
        cond.instr.block = std::ptr::from_mut(header);
        exit_if.condition.ssa = std::ptr::from_mut(&mut cond.def);
        let then_blk = block();
        let brk = leak_with(|j: &mut nir_jump_instr| {
            j.instr.type_ = nir_instr_type_nir_instr_type_jump;
            j.type_ = nir_jump_type_nir_jump_break;
        });
        wire_forward(&mut then_blk.instr_list, &mut [&mut brk.instr.node]);
        wire_doubly(&mut exit_if.then_list, &mut [&mut then_blk.cf_node.node]);
        wire_empty(&mut exit_if.else_list);
        wire_doubly(
            &mut loop_node.body,
            &mut [
                &mut header.cf_node.node,
                &mut exit_if.cf_node.node,
                &mut latch.cf_node.node,
            ],
        );
        let preheader = block();
        wire_preds(
            header,
            &[std::ptr::from_mut(preheader), std::ptr::from_mut(latch)],
        );
        // The header holds the exit condition compare, which select_loop skips
        // and re-emits as the s_cmp.
        wire_forward(&mut header.instr_list, &mut [&mut cond.instr.node]);
        (
            shader, impl_, loop_node, exit_if, header, latch, preheader, cond,
        )
    }

    /// A header phi with a constant preheader edge (const 0) and a constant
    /// latch edge (const 1), for the shapes where the phi must classify,
    /// register and resolve but its value is not the point. Both edge copies
    /// resolve to immediates and `phi_scalar_flags` keeps it SGPR, so a loop of
    /// these lowers once the phi cap does not reject it. The constants and the
    /// two phi sources leak with the phi.
    fn phi_with_const_edges(
        preheader: &nir_block,
        latch: &nir_block,
    ) -> &'static mut nir_phi_instr {
        let phi = leak_with(|ph: &mut nir_phi_instr| {
            ph.instr.type_ = nir_instr_type_nir_instr_type_phi;
        });
        let phi_instr = std::ptr::from_mut(phi).cast::<nir_instr>();
        let pre_const = load_const_fixture(&[0]);
        let src_pre = leak_with(|_: &mut nir_phi_src| {});
        src_pre.pred = std::ptr::from_ref(preheader).cast_mut();
        src_pre.src.ssa = std::ptr::from_mut(&mut pre_const.def);
        src_pre.src._parent = instr_parent(phi_instr);
        let latch_const = load_const_fixture(&[1]);
        let src_latch = leak_with(|_: &mut nir_phi_src| {});
        src_latch.pred = std::ptr::from_ref(latch).cast_mut();
        src_latch.src.ssa = std::ptr::from_mut(&mut latch_const.def);
        src_latch.src._parent = instr_parent(phi_instr);
        wire_doubly(&mut phi.srcs, &mut [&mut src_pre.node, &mut src_latch.node]);
        phi
    }

    #[test]
    fn emit_alu_emits_a_marked_loop_counter_iadd_as_s_add_i32() {
        // B2 P2 (C++ :2361): an iadd def select_loop marked loop uniform, the
        // counter chain feeding an SGPR phi, emits s_add_i32 into an SGPR, not
        // the v_add_u32 fallback the regular ALU path takes. The two constant
        // sources resolve to immediates and the result registers in the value
        // table so a phi edge copy reads it back. The arm fires only for a def in
        // the loop uniform set, so removing the arm or inverting that guard lets
        // this iadd fall to the regular ALU path and lower as v_add_u32 into a
        // VGPR, where the SAddI32 opcode and the SGPR dst assertions fail.
        let mut c = ctx_with_block();
        let prev = load_const_fixture(&[7]);
        let one = load_const_fixture(&[1]);
        let add = alu_vec_fixture(
            nir_op_nir_op_iadd,
            &[
                std::ptr::from_mut(&mut prev.def),
                std::ptr::from_mut(&mut one.def),
            ],
            0,
        );
        c.loop_uniform_defs.push(std::ptr::from_ref(&add.def));
        assert_eq!(c.emit_alu(add), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 1);
        assert_eq!(ins[0].opcode, Opcode::SAddI32);
        assert_eq!(
            ins[0].dst,
            Operand::Temp {
                id: 0,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(ins[0].src[0], Operand::ImmI32(7));
        assert_eq!(ins[0].src[1], Operand::ImmI32(1));
        assert_eq!(c.vals.len(), 1);
        assert_eq!(c.vals[0].reg_class, RegClass::Sgpr);
    }

    #[test]
    fn emit_alu_lowers_an_unmarked_iadd_as_v_add_u32() {
        // The B2 P2 boundary in the other direction: a plain shader's iadd is
        // not in the loop uniform set, so it takes the regular ALU path and
        // lowers as v_add_u32 into a VGPR. Only the marked counter chain takes
        // the s_add_i32 SGPR arm above. The two constant sources resolve to
        // immediates and iadd is an integer op, so src0 stays inline. Removing
        // the iadd arm from the regular switch makes this reject with
        // UnsupportedAluOp and the emit assertion fails.
        let mut c = ctx_with_block();
        let prev = load_const_fixture(&[7]);
        let one = load_const_fixture(&[1]);
        let add = alu_vec_fixture(
            nir_op_nir_op_iadd,
            &[
                std::ptr::from_mut(&mut prev.def),
                std::ptr::from_mut(&mut one.def),
            ],
            0,
        );
        assert_eq!(c.emit_alu(add), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 1);
        assert_eq!(ins[0].opcode, Opcode::VAddU32);
        assert_eq!(
            ins[0].dst,
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(ins[0].src[0], Operand::ImmI32(7));
        assert_eq!(ins[0].src[1], Operand::ImmI32(1));
        assert_eq!(c.vals.len(), 1);
        assert_eq!(c.vals[0].reg_class, RegClass::Vgpr);
    }

    #[test]
    fn emit_alu_scalarizes_a_boolean_iand_to_sop2() {
        // R3 (C++ :2470): a bit_size 1 iand with two scalar operands emits
        // s_and_b32, keeping the condition scalar for the bcsel path. The two
        // immediate sources are scalar, so the SOP2 arm fires and the def
        // registers in the value table as an SGPR. Raising the def bit_size to 32
        // skips this arm and emits v_and_b32 instead, so the opcode and the
        // register class assertions fail.
        let mut c = ctx_with_block();
        let a = load_const_fixture(&[1]);
        let b = load_const_fixture(&[1]);
        let and = alu_vec_fixture(
            nir_op_nir_op_iand,
            &[
                std::ptr::from_mut(&mut a.def),
                std::ptr::from_mut(&mut b.def),
            ],
            0,
        );
        and.def.bit_size = 1;
        assert_eq!(c.emit_alu(and), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 1);
        assert_eq!(ins[0].opcode, Opcode::SAndB32);
        assert_eq!(
            ins[0].dst,
            Operand::Temp {
                id: 0,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(ins[0].src[0], Operand::ImmI32(1));
        assert_eq!(ins[0].src[1], Operand::ImmI32(1));
        assert_eq!(c.vals.len(), 1);
        assert_eq!(c.vals[0].reg_class, RegClass::Sgpr);
    }

    #[test]
    fn emit_alu_scalarizes_a_boolean_ior_to_sop2() {
        // R3 (C++ :2494): the ior sibling of the iand SOP2 arm, a bit_size 1 ior
        // with two scalar operands emits s_or_b32. The two immediate sources are
        // scalar, so the SOP2 arm fires. Sending the ior arm to s_xor_b32, or
        // dropping it into the xor catch-all, changes the opcode and this fails.
        let mut c = ctx_with_block();
        let a = load_const_fixture(&[1]);
        let b = load_const_fixture(&[1]);
        let or = alu_vec_fixture(
            nir_op_nir_op_ior,
            &[
                std::ptr::from_mut(&mut a.def),
                std::ptr::from_mut(&mut b.def),
            ],
            0,
        );
        or.def.bit_size = 1;
        assert_eq!(c.emit_alu(or), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 1);
        assert_eq!(ins[0].opcode, Opcode::SOrB32);
        assert_eq!(
            ins[0].dst,
            Operand::Temp {
                id: 0,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(c.vals[0].reg_class, RegClass::Sgpr);
    }

    #[test]
    fn emit_alu_scalarizes_a_boolean_ixor_to_sop2() {
        // R3 (C++ :2495): the ixor sibling of the iand SOP2 arm, a bit_size 1 ixor
        // with two scalar operands emits s_xor_b32. The two immediate sources are
        // scalar, so the SOP2 arm fires. Swapping the ixor arm with s_or_b32
        // changes the opcode and this fails.
        let mut c = ctx_with_block();
        let a = load_const_fixture(&[1]);
        let b = load_const_fixture(&[1]);
        let xor = alu_vec_fixture(
            nir_op_nir_op_ixor,
            &[
                std::ptr::from_mut(&mut a.def),
                std::ptr::from_mut(&mut b.def),
            ],
            0,
        );
        xor.def.bit_size = 1;
        assert_eq!(c.emit_alu(xor), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 1);
        assert_eq!(ins[0].opcode, Opcode::SXorB32);
        assert_eq!(
            ins[0].dst,
            Operand::Temp {
                id: 0,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(c.vals[0].reg_class, RegClass::Sgpr);
    }

    #[test]
    fn emit_alu_keeps_a_vgpr_boolean_on_the_vop3_path() {
        // R3 (C++ :2489) scalar guard: a bit_size 1 iand with a non-scalar operand
        // keeps the VOP3 path, so no illegal scalar SOP2 operand is ever emitted
        // (the C++ comment at :2478). The first source is an iadd result, a VGPR,
        // so the scalar guard fails and the regular path emits v_and_b32 into a
        // VGPR. Removing or inverting the guard sends this VGPR boolean to
        // s_and_b32 and the opcode and register class assertions fail.
        let mut c = ctx_with_block();
        let prev = load_const_fixture(&[7]);
        let one = load_const_fixture(&[1]);
        let add = alu_vec_fixture(
            nir_op_nir_op_iadd,
            &[
                std::ptr::from_mut(&mut prev.def),
                std::ptr::from_mut(&mut one.def),
            ],
            0,
        );
        assert_eq!(c.emit_alu(add), Ok(()));
        let a = load_const_fixture(&[1]);
        let and = alu_vec_fixture(
            nir_op_nir_op_iand,
            &[
                std::ptr::from_mut(&mut add.def),
                std::ptr::from_mut(&mut a.def),
            ],
            0,
        );
        and.def.bit_size = 1;
        assert_eq!(c.emit_alu(and), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        // The iadd emitted v_add_u32, then the boolean iand falls through R3 to
        // v_and_b32, not s_and_b32.
        assert_eq!(ins.len(), 2);
        assert_eq!(ins[1].opcode, Opcode::VAndB32);
        assert_eq!(
            ins[1].dst,
            Operand::Temp {
                id: 1,
                class: RegClass::Vgpr
            }
        );
    }

    #[test]
    fn emit_alu_keeps_a_32bit_iand_on_the_vop3_path() {
        // R3 (C++ :2481) gate: only bit_size 1 booleans take the SOP2 scalar path.
        // A bit_size 32 iand with two scalar operands skips the R3 arm and the
        // regular path emits v_and_b32. Setting the def bit_size to 1 makes this
        // take the SOP2 arm (s_and_b32) instead and the opcode assertion fails.
        let mut c = ctx_with_block();
        let a = load_const_fixture(&[1]);
        let b = load_const_fixture(&[1]);
        let and = alu_vec_fixture(
            nir_op_nir_op_iand,
            &[
                std::ptr::from_mut(&mut a.def),
                std::ptr::from_mut(&mut b.def),
            ],
            0,
        );
        and.def.bit_size = 32;
        assert_eq!(c.emit_alu(and), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 1);
        assert_eq!(ins[0].opcode, Opcode::VAndB32);
        assert_eq!(
            ins[0].dst,
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
    }

    #[test]
    fn emit_alu_scalarizes_a_boolean_iand_off_an_sgpr_def_to_sop2() {
        // R3 (C++ :2470) scalar guard, the Temp{Sgpr} branch: the second iand's
        // first source is the first iand's def, an SSA value already living in an
        // SGPR, so resolve_src returns a Temp SGPR and the scalar closure accepts
        // it. The arm fires and the second iand also emits s_and_b32. Dropping
        // Temp{Sgpr} from the closure sends the second iand to the regular path
        // as v_and_b32 into a VGPR and the opcode assertion fails.
        let mut c = ctx_with_block();
        let a = load_const_fixture(&[1]);
        let b = load_const_fixture(&[1]);
        let first = alu_vec_fixture(
            nir_op_nir_op_iand,
            &[
                std::ptr::from_mut(&mut a.def),
                std::ptr::from_mut(&mut b.def),
            ],
            0,
        );
        first.def.bit_size = 1;
        assert_eq!(c.emit_alu(first), Ok(()));
        let one = load_const_fixture(&[1]);
        let second = alu_vec_fixture(
            nir_op_nir_op_iand,
            &[
                std::ptr::from_mut(&mut first.def),
                std::ptr::from_mut(&mut one.def),
            ],
            0,
        );
        second.def.bit_size = 1;
        assert_eq!(c.emit_alu(second), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 2);
        assert_eq!(ins[0].opcode, Opcode::SAndB32);
        assert_eq!(ins[1].opcode, Opcode::SAndB32);
        assert_eq!(
            ins[1].src[0],
            Operand::Temp {
                id: 0,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(ins[1].src[1], Operand::ImmI32(1));
        assert_eq!(
            ins[1].dst,
            Operand::Temp {
                id: 1,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(c.vals.len(), 2);
        assert_eq!(c.vals[1].reg_class, RegClass::Sgpr);
    }

    #[test]
    fn emit_alu_scalarizes_a_boolean_iand_off_a_vcmp_mask_pair_to_sop2() {
        // R3 (C++ :2470), the Fixed{Sgpr} branch, the case this arm exists
        // for: a non-deferred compare lands its v_cmp in a fixed even SGPR
        // pair from the mask pool and registers the def as a fixed SGPR
        // ValEntry, so a boolean iand consuming that mask resolves src0 to a
        // Fixed SGPR operand, which the scalar closure accepts, and the iand
        // emits s_and_b32 instead of falling to the VOP3 path. Dropping
        // Fixed{Sgpr} from the closure changes the opcode and this fails.
        let mut c = ctx_with_block();
        let one = load_const_fixture(&[0x3f80_0000]);
        let two = load_const_fixture(&[0x4000_0000]);
        let cmp = alu_vec_fixture(
            nir_op_nir_op_flt,
            &[
                std::ptr::from_mut(&mut one.def),
                std::ptr::from_mut(&mut two.def),
            ],
            0,
        );
        assert_eq!(c.emit_alu(cmp), Ok(()));
        let b = load_const_fixture(&[1]);
        let and = alu_vec_fixture(
            nir_op_nir_op_iand,
            &[
                std::ptr::from_mut(&mut cmp.def),
                std::ptr::from_mut(&mut b.def),
            ],
            0,
        );
        and.def.bit_size = 1;
        assert_eq!(c.emit_alu(and), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 2);
        assert_eq!(ins[0].opcode, Opcode::VCmp);
        assert_eq!(
            ins[0].dst,
            Operand::Fixed {
                phys: MASK_PAIR_POOL_BASE,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(ins[1].opcode, Opcode::SAndB32);
        // The iand reads the v_cmp's fixed mask pair as src0, the Fixed{Sgpr}
        // branch of the scalar closure.
        assert_eq!(ins[1].src[0], ins[0].dst);
        assert_eq!(ins[1].src[1], Operand::ImmI32(1));
        assert_eq!(
            ins[1].dst,
            Operand::Temp {
                id: 0,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(c.vals.len(), 2);
        assert_eq!(c.vals[1].reg_class, RegClass::Sgpr);
    }

    #[test]
    fn emit_alu_materializes_an_inline_float_src0_for_a_float_op() {
        // VOP3 float ALU src0 does not take inline constants (C++ :2867). An fadd
        // whose src0 is the inline float 1.0 materializes it to a VGPR with
        // v_mov_b32 first, so the emission is v_mov_b32 then v_add_f32. Skipping
        // the materialization lets the inline float reach src0 and the two
        // instruction assertions fail.
        let mut c = ctx_with_block();
        let one = load_const_fixture(&[0x3f80_0000]);
        let two = load_const_fixture(&[0x4000_0000]);
        let add = alu_vec_fixture(
            nir_op_nir_op_fadd,
            &[
                std::ptr::from_mut(&mut one.def),
                std::ptr::from_mut(&mut two.def),
            ],
            0,
        );
        assert_eq!(c.emit_alu(add), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 2);
        assert_eq!(ins[0].opcode, Opcode::VMovB32);
        assert_eq!(ins[0].src[0], Operand::ImmF32(1.0));
        assert_eq!(ins[1].opcode, Opcode::VAddF32);
        // The regular path allocates the fadd destination first, so the
        // materialized src0 takes the next temp id.
        assert_eq!(
            ins[1].src[0],
            Operand::Temp {
                id: 1,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(ins[1].src[1], Operand::ImmF32(2.0));
    }

    #[test]
    fn emit_alu_materializes_a_zero_src0_with_v_mul() {
        // Inline 0 in a VOP3 float src0 is skipped by the hardware (phaseR), so
        // an fadd whose src0 is 0 materializes the zero with v_mul_f32 v, v0, 0
        // first, never a v_mov_b32 with an inline 0. The emission is v_mul_f32
        // then v_add_f32. Removing the zero branch routes the inline 0 through
        // materialize_src0_inline, which returns it unchanged, so the emission
        // is a single v_add_f32 and the instruction-count assertion fails.
        let mut c = ctx_with_block();
        let zero = load_const_fixture(&[0]);
        let two = load_const_fixture(&[0x4000_0000]);
        let add = alu_vec_fixture(
            nir_op_nir_op_fadd,
            &[
                std::ptr::from_mut(&mut zero.def),
                std::ptr::from_mut(&mut two.def),
            ],
            0,
        );
        assert_eq!(c.emit_alu(add), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 2);
        assert_eq!(ins[0].opcode, Opcode::VMulF32);
        assert_eq!(
            ins[0].src[0],
            Operand::Fixed {
                phys: 0,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(ins[0].src[1], Operand::ImmI32(0));
        assert_eq!(ins[1].opcode, Opcode::VAddF32);
    }

    #[test]
    fn emit_alu_keeps_an_inline_src0_for_a_conversion_op() {
        // Integer and conversion ops allow src0 inline, unlike the VOP3 float
        // ALU. An i2f32, a single-source conversion, with a constant src0 emits
        // one v_cvt_f32_i32 and no materialize move. Adding the conversion opcode
        // to the materialize_src0_inline float list emits a v_mov_b32 first and
        // the instruction count assertion fails.
        let mut c = ctx_with_block();
        let seven = load_const_fixture(&[7]);
        let cvt = alu_vec_fixture(
            nir_op_nir_op_i2f32,
            &[std::ptr::from_mut(&mut seven.def)],
            0,
        );
        assert_eq!(c.emit_alu(cvt), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 1);
        assert_eq!(ins[0].opcode, Opcode::VCvtF32I32);
        assert_eq!(ins[0].src[0], Operand::ImmI32(7));
    }

    #[test]
    fn emit_alu_resolves_three_sources_for_ffma() {
        // ffma is a three-source VOP3 op, the widest the regular ALU source walk
        // reads. Its src0 is an inline float, so it materializes to a VGPR first
        // and the emission is v_mov_b32 then v_fma_f32 carrying all three
        // sources. Capping the source walk at two drops src[2] and the fma
        // operands no longer match.
        let mut c = ctx_with_block();
        let a = load_const_fixture(&[0x3f80_0000]);
        let b = load_const_fixture(&[0x4000_0000]);
        let d = load_const_fixture(&[0x4080_0000]);
        let fma = alu_vec_fixture(
            nir_op_nir_op_ffma,
            &[
                std::ptr::from_mut(&mut a.def),
                std::ptr::from_mut(&mut b.def),
                std::ptr::from_mut(&mut d.def),
            ],
            0,
        );
        assert_eq!(c.emit_alu(fma), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 2);
        assert_eq!(ins[0].opcode, Opcode::VMovB32);
        assert_eq!(ins[1].opcode, Opcode::VFmaF32);
        assert_eq!(ins[1].src[1], Operand::ImmF32(2.0));
        assert_eq!(ins[1].src[2], Operand::ImmF32(4.0));
    }

    #[test]
    fn emit_alu_lowers_fneg_to_v_mul_f32_with_minus_one_src1() {
        // fneg (C++ :2757) is a single-op mapping with an operand override, not a
        // lowering sequence: op = v_mul_f32, src[1] = -1.0. Its src0 is the inline
        // float 2.0, so the materialization tail emits v_mov_b32 first and the
        // emission is v_mov_b32 then v_mul_f32. The override sets src[1] to
        // ImmF32(-1.0) after the op match. Removing it leaves src[1] as None,
        // since fneg carries one source, and the src1 assertion fails.
        let mut c = ctx_with_block();
        let two = load_const_fixture(&[0x4000_0000]);
        let neg = alu_vec_fixture(nir_op_nir_op_fneg, &[std::ptr::from_mut(&mut two.def)], 0);
        assert_eq!(c.emit_alu(neg), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 2);
        assert_eq!(ins[0].opcode, Opcode::VMovB32);
        assert_eq!(ins[0].src[0], Operand::ImmF32(2.0));
        assert_eq!(ins[1].opcode, Opcode::VMulF32);
        assert_eq!(ins[1].src[1], Operand::ImmF32(-1.0));
        assert_eq!(
            ins[1].dst,
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
    }

    /// An `Isel` with `n` leaked `mov` defs pre-registered as VGPR temps v0
    /// through v(n-1), clean register sources a lowering sequence reads without
    /// any constant materialization, and `next_vgpr` at n so the sequence's
    /// destination and its materialized constants allocate fresh VGPRs. The
    /// defs are `mov` fixtures, never constant-folded, and they leak, so the
    /// pointers stay valid for the value table and the `alu_vec_fixture` the
    /// caller builds from them.
    fn isel_with_vgpr_srcs(n: usize) -> (Isel, Vec<*mut nir_def>) {
        let mut c = ctx_with_block();
        let mut defs = Vec::with_capacity(n);
        for index in 0..n {
            let fixture = alu_fixture(nir_op_nir_op_mov);
            let def = std::ptr::from_mut(&mut fixture.def);
            c.vals.push(ValEntry {
                def,
                temp: u32::try_from(index).expect("the source index fits a u32"),
                reg_class: RegClass::Vgpr,
                fixed: false,
            });
            defs.push(def);
        }
        c.next_vgpr = u32::try_from(n).expect("the source count fits a u32");
        (c, defs)
    }

    #[test]
    fn emit_alu_lowers_fmax_to_v_max_f32_with_a_neg_inf_third_source() {
        // fmax (C++ :2555) lowers to v_max_f32(a, b, -inf), the third source a
        // real -inf VGPR because a left src2 slot encodes as s0 and the hardware
        // needs the max family's third operand. With register sources a=v0 and
        // b=v1 the only materialization is the -inf, an s_mov_b32 literal into
        // an SGPR then a v_mov_b32 into a fresh VGPR, so the emission is
        // s_mov_b32, v_mov_b32, v_max_f32 and the max carries all three sources.
        // Dropping the third source, emitting a v_min_f32, or skipping the -inf
        // materialization changes the sequence and this fails.
        let (mut c, defs) = isel_with_vgpr_srcs(2);
        let alu = alu_vec_fixture(nir_op_nir_op_fmax, &defs, 0);
        assert_eq!(c.emit_alu(alu), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 3);
        assert_eq!(ins[0].opcode, Opcode::SMovB32);
        assert_eq!(ins[1].opcode, Opcode::VMovB32);
        assert_eq!(
            ins[1].src[0],
            Operand::Temp {
                id: 0,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(ins[2].opcode, Opcode::VMaxF32);
        assert_eq!(
            ins[2].dst,
            Operand::Temp {
                id: 2,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[2].src[0],
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[2].src[1],
            Operand::Temp {
                id: 1,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[2].src[2],
            Operand::Temp {
                id: 3,
                class: RegClass::Vgpr
            }
        );
    }

    #[test]
    fn emit_alu_lowers_fmin_to_v_med3_f32_with_a_neg_inf_third_source() {
        // fmin (C++ :2583) lowers to v_med3_f32(a, b, -inf), the median of three
        // values being the minimum because -inf sorts below both, the 0x10B0 max
        // opcode unable to produce a minimum. The source materialization matches
        // fmax, only the third operand path and the final opcode differ, so the
        // emission is s_mov_b32, v_mov_b32, v_med3_f32. Emitting a v_max_f32 or a
        // v_min_f32 instead changes the final opcode and this fails.
        let (mut c, defs) = isel_with_vgpr_srcs(2);
        let alu = alu_vec_fixture(nir_op_nir_op_fmin, &defs, 0);
        assert_eq!(c.emit_alu(alu), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 3);
        assert_eq!(ins[0].opcode, Opcode::SMovB32);
        assert_eq!(ins[1].opcode, Opcode::VMovB32);
        assert_eq!(ins[2].opcode, Opcode::VMed3F32);
        assert_eq!(
            ins[2].dst,
            Operand::Temp {
                id: 2,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[2].src[0],
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[2].src[1],
            Operand::Temp {
                id: 1,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[2].src[2],
            Operand::Temp {
                id: 3,
                class: RegClass::Vgpr
            }
        );
    }

    #[test]
    fn emit_alu_fmin_allocates_a_fresh_neg_inf_vgpr_per_call() {
        // fmin takes its -inf through the non-pooled materialize_inf_vgpr (C++
        // :2597), a fresh VGPR per call, unlike the pooled max family (fmax, fabs,
        // fsat) that shares one -inf VGPR. Two fmin calls move the literal into two
        // distinct VGPRs, v3 then v5, the second reusing the cached -inf SGPR so it
        // adds only a v_mov and the med3. A lower_fmin switched to the pooled helper
        // would share one -inf VGPR, emit four instructions and reuse v3, fails.
        let (mut c, defs) = isel_with_vgpr_srcs(2);
        let first = alu_vec_fixture(nir_op_nir_op_fmin, &defs, 0);
        assert_eq!(c.emit_alu(first), Ok(()));
        let second = alu_vec_fixture(nir_op_nir_op_fmin, &defs, 0);
        assert_eq!(c.emit_alu(second), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 5);
        assert_eq!(
            ins[2].src[2],
            Operand::Temp {
                id: 3,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(ins[3].opcode, Opcode::VMovB32);
        assert_eq!(ins[4].opcode, Opcode::VMed3F32);
        assert_eq!(
            ins[4].src[2],
            Operand::Temp {
                id: 5,
                class: RegClass::Vgpr
            }
        );
    }

    #[test]
    fn emit_alu_lowers_fsat_to_v_max_f32_clamp_with_zero_and_neg_inf() {
        // fsat (C++ :2607) lowers to v_max_f32_clamp(x, 0, -inf), the clamp bit
        // restricting the result to [0, 1] and max(x, 0, -inf) lifting x to 0
        // from below. The zero second source is a v_mul_f32 of x by inline 0 and
        // the third the -inf identity, both real operands. With x=v0 the emission
        // is v_mul_f32 (zero), s_mov_b32, v_mov_b32 (-inf), v_max_f32_clamp, four
        // instructions. Dropping the zero, the -inf, or the clamp bit changes the
        // sequence and this fails.
        let (mut c, defs) = isel_with_vgpr_srcs(1);
        let alu = alu_vec_fixture(nir_op_nir_op_fsat, &defs, 0);
        assert_eq!(c.emit_alu(alu), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 4);
        assert_eq!(ins[0].opcode, Opcode::VMulF32);
        assert_eq!(
            ins[0].src[0],
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(ins[0].src[1], Operand::ImmI32(0));
        assert_eq!(ins[1].opcode, Opcode::SMovB32);
        assert_eq!(ins[2].opcode, Opcode::VMovB32);
        assert_eq!(ins[3].opcode, Opcode::VMaxF32Clamp);
        assert_eq!(
            ins[3].dst,
            Operand::Temp {
                id: 1,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[3].src[0],
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[3].src[1],
            Operand::Temp {
                id: 2,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[3].src[2],
            Operand::Temp {
                id: 3,
                class: RegClass::Vgpr
            }
        );
    }

    #[test]
    fn emit_alu_lowers_fabs_to_v_mul_f32_then_v_max_f32() {
        // fabs (C++ :2736) lowers to v_mul_f32(x, -1.0) then v_max_f32(x, -x,
        // -inf), the magnitude being max(x, -x) with -inf as the max identity in
        // the third slot. The C++ uses x directly in both src0 slots, no separate
        // materialization. With x=v0 the emission is v_mul_f32 (neg), s_mov_b32,
        // v_mov_b32 (-inf), v_max_f32, four instructions, the neg product riding a
        // temporary VGPR. Emitting a v_sub_f32 or dropping the max changes the
        // sequence and this fails.
        let (mut c, defs) = isel_with_vgpr_srcs(1);
        let alu = alu_vec_fixture(nir_op_nir_op_fabs, &defs, 0);
        assert_eq!(c.emit_alu(alu), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 4);
        assert_eq!(ins[0].opcode, Opcode::VMulF32);
        assert_eq!(ins[0].src[1], Operand::ImmF32(-1.0));
        assert_eq!(ins[1].opcode, Opcode::SMovB32);
        assert_eq!(ins[2].opcode, Opcode::VMovB32);
        assert_eq!(ins[3].opcode, Opcode::VMaxF32);
        assert_eq!(
            ins[3].dst,
            Operand::Temp {
                id: 1,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[3].src[1],
            Operand::Temp {
                id: 2,
                class: RegClass::Vgpr
            }
        );
    }

    #[test]
    fn emit_alu_lowers_fdiv_to_v_rcp_f32_then_v_mul_f32() {
        // fdiv (C++ :2636) lowers to v_rcp_f32(1/y) then v_mul_f32(x, rcp), the
        // hardware having no divide instruction. Both sources materialize their
        // inline constants first, the reciprocal feeding the multiply through a
        // temporary VGPR. With register sources a=v0 and b=v1 there is no
        // materialization, so the emission is v_rcp_f32 then v_mul_f32, two
        // instructions. Swapping the multiply operands or emitting a single
        // instruction changes the sequence and this fails.
        let (mut c, defs) = isel_with_vgpr_srcs(2);
        let alu = alu_vec_fixture(nir_op_nir_op_fdiv, &defs, 0);
        assert_eq!(c.emit_alu(alu), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 2);
        assert_eq!(ins[0].opcode, Opcode::VRcpF32);
        assert_eq!(
            ins[0].src[0],
            Operand::Temp {
                id: 1,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(ins[1].opcode, Opcode::VMulF32);
        assert_eq!(
            ins[1].dst,
            Operand::Temp {
                id: 2,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[1].src[0],
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[1].src[1],
            Operand::Temp {
                id: 3,
                class: RegClass::Vgpr
            }
        );
    }

    #[test]
    fn emit_alu_lowers_flrp_to_v_sub_f32_then_v_fma_f32() {
        // flrp (C++ :2653) lowers to v_sub_f32(b, a) then v_fma_f32(t, b-a, a),
        // the product t * (b - a) plus a being the lerp, the difference riding a
        // temporary VGPR. The C++ materializes a and b and uses t directly in the
        // fma src0. With register sources a=v0, b=v1, t=v2 the emission is
        // v_sub_f32 then v_fma_f32, two instructions, the sub carrying (b, a) and
        // the fma carrying (t, b-a, a). Swapping the sub operands or the fma
        // sources changes the sequence and this fails.
        let (mut c, defs) = isel_with_vgpr_srcs(3);
        let alu = alu_vec_fixture(nir_op_nir_op_flrp, &defs, 0);
        assert_eq!(c.emit_alu(alu), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 2);
        assert_eq!(ins[0].opcode, Opcode::VSubF32);
        assert_eq!(
            ins[0].src[0],
            Operand::Temp {
                id: 1,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[0].src[1],
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(ins[1].opcode, Opcode::VFmaF32);
        assert_eq!(
            ins[1].dst,
            Operand::Temp {
                id: 3,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[1].src[0],
            Operand::Temp {
                id: 2,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[1].src[1],
            Operand::Temp {
                id: 4,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[1].src[2],
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
    }

    #[test]
    fn emit_alu_lowers_fsign_to_two_mask_selects_then_v_sub_f32() {
        // fsign (C++ :2769) lowers to two mask selects then v_sub_f32(t1, t2), t1
        // being 1.0 where x >= 0 and t2 1.0 where x <= 0, so the difference is 1,
        // -1 or 0 for x > 0, x < 0 and x = 0, the >= / <= forms cancelling at
        // plus or minus zero. The constant 0 stays in src1, the phaseR rule. With
        // x=v0 the emission is v_cmp, v_cndmask_b32, v_cmp, v_cndmask_b32,
        // v_sub_f32, five instructions, the first compare condition 6 (ge) and
        // the second 3 (le), both domain 0 (float). Flipping a condition code or
        // the final opcode changes the sequence and this fails.
        let (mut c, defs) = isel_with_vgpr_srcs(1);
        let alu = alu_vec_fixture(nir_op_nir_op_fsign, &defs, 0);
        assert_eq!(c.emit_alu(alu), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 5);
        assert_eq!(ins[0].opcode, Opcode::VCmp);
        assert_eq!(ins[0].aux[0], 6);
        assert_eq!(ins[0].aux[2], 0);
        assert_eq!(ins[1].opcode, Opcode::VCndmaskB32);
        assert_eq!(ins[1].src[1], Operand::ImmF32(1.0));
        assert_eq!(ins[2].opcode, Opcode::VCmp);
        assert_eq!(ins[2].aux[0], 3);
        assert_eq!(ins[2].aux[2], 0);
        assert_eq!(ins[3].opcode, Opcode::VCndmaskB32);
        assert_eq!(ins[4].opcode, Opcode::VSubF32);
        assert_eq!(
            ins[4].dst,
            Operand::Temp {
                id: 1,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[4].src[0],
            Operand::Temp {
                id: 2,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[4].src[1],
            Operand::Temp {
                id: 3,
                class: RegClass::Vgpr
            }
        );
    }

    #[test]
    fn emit_alu_lowers_isign_to_two_mask_selects_then_v_add_u32() {
        // isign (C++ :2792) lowers to two mask selects then v_add_u32(t1, t2), t1
        // being 1 where x >= 0 and t2 -1 where x <= 0, the add over a -1 cndmask
        // replacing a subtraction the C++ avoids on purpose. This is the signed
        // integer domain, so no float src0 materialization runs and the constant 0
        // stays in src1. With x=v0 the emission is v_cmp, v_cndmask_b32, v_cmp,
        // v_cndmask_b32, v_add_u32, five instructions, the compares condition 6
        // (ge) and 3 (le), both domain 1 (signed int). Flipping the final opcode
        // to a subtraction or a domain changes the sequence and this fails.
        let (mut c, defs) = isel_with_vgpr_srcs(1);
        let alu = alu_vec_fixture(nir_op_nir_op_isign, &defs, 0);
        assert_eq!(c.emit_alu(alu), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 5);
        assert_eq!(ins[0].opcode, Opcode::VCmp);
        assert_eq!(ins[0].aux[0], 6);
        assert_eq!(ins[0].aux[2], 1);
        assert_eq!(ins[1].opcode, Opcode::VCndmaskB32);
        assert_eq!(ins[1].src[1], Operand::ImmI32(1));
        assert_eq!(ins[2].opcode, Opcode::VCmp);
        assert_eq!(ins[2].aux[0], 3);
        assert_eq!(ins[2].aux[2], 1);
        assert_eq!(ins[3].opcode, Opcode::VCndmaskB32);
        assert_eq!(ins[3].src[1], Operand::ImmI32(-1));
        assert_eq!(ins[4].opcode, Opcode::VAddU32);
        assert_eq!(
            ins[4].dst,
            Operand::Temp {
                id: 1,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[4].src[0],
            Operand::Temp {
                id: 2,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[4].src[1],
            Operand::Temp {
                id: 3,
                class: RegClass::Vgpr
            }
        );
    }

    #[test]
    fn emit_alu_lowers_fdot3_to_v_mul_f32_then_two_v_fma_f32() {
        // fdot3 (C++ :2684) lowers to v_mul_f32(a[2], b[2]), v_fma_f32(a[1],
        // b[1], t0) and v_fma_f32(a[0], b[0], t1), the dot product of the first
        // three components. Each component resolves through resolve_vgpr_operand
        // per swizzle[k], so this test gives src[0] the non-identity swizzle 2, 1,
        // 0 over v0, v1, v2 and src[1] the identity 0, 1, 2 over v3, v4, v5, and
        // pins that the multiply reads a[2] = v0 and b[2] = v5, which a port
        // reading the loop index instead of swizzle[k] gets wrong, and that t0 and
        // t1 chain into the two fused multiply-adds. A component-index swap, an
        // a/b swap or a dropped temp changes the operands and this fails.
        let (mut c, defs) = isel_with_vgpr_srcs(6);
        // Two vec3 source defs, a0 a1 a2 and b0 b1 b2, the components fdot3 reads.
        let vec_a = alu_vec_fixture(nir_op_nir_op_vec3, &[defs[0], defs[1], defs[2]], 0);
        let vec_b = alu_vec_fixture(nir_op_nir_op_vec3, &[defs[3], defs[4], defs[5]], 0);
        let alu = leak_with_tail(2, |p: &mut nir_alu_instr, tail: &mut [nir_alu_src]| {
            p.instr.type_ = nir_instr_type_nir_instr_type_alu;
            p.op = nir_op_nir_op_fdot3;
            p.def.num_components = 1;
            tail[0].src.ssa = std::ptr::from_mut(&mut vec_a.def);
            tail[0].swizzle[0] = 2;
            tail[0].swizzle[1] = 1;
            tail[0].swizzle[2] = 0;
            tail[1].src.ssa = std::ptr::from_mut(&mut vec_b.def);
            tail[1].swizzle[0] = 0;
            tail[1].swizzle[1] = 1;
            tail[1].swizzle[2] = 2;
        });
        assert_eq!(c.emit_alu(alu), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 3);
        // v_mul_f32 t0 = a[2] * b[2] = v0 * v5, the swizzle-selected product.
        assert_eq!(ins[0].opcode, Opcode::VMulF32);
        assert_eq!(
            ins[0].dst,
            Operand::Temp {
                id: 7,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[0].src[0],
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[0].src[1],
            Operand::Temp {
                id: 5,
                class: RegClass::Vgpr
            }
        );
        // v_fma_f32 t1 = a[1] * b[1] + t0 = v1 * v4 + v7.
        assert_eq!(ins[1].opcode, Opcode::VFmaF32);
        assert_eq!(
            ins[1].dst,
            Operand::Temp {
                id: 8,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[1].src[0],
            Operand::Temp {
                id: 1,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[1].src[1],
            Operand::Temp {
                id: 4,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[1].src[2],
            Operand::Temp {
                id: 7,
                class: RegClass::Vgpr
            }
        );
        // v_fma_f32 dst = a[0] * b[0] + t1 = v2 * v3 + v8.
        assert_eq!(ins[2].opcode, Opcode::VFmaF32);
        assert_eq!(
            ins[2].dst,
            Operand::Temp {
                id: 6,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[2].src[0],
            Operand::Temp {
                id: 2,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[2].src[1],
            Operand::Temp {
                id: 3,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[2].src[2],
            Operand::Temp {
                id: 8,
                class: RegClass::Vgpr
            }
        );
    }

    #[test]
    fn emit_alu_lowers_fpow_to_v_log_f32_v_mul_f32_then_v_exp_f32() {
        // fpow (C++ :2715) lowers to v_log_f32(x), v_mul_f32(y, log2x) and
        // v_exp_f32, pow(x, y) = exp2(y * log2(x)). With register sources x=v0
        // and y=v1 there is no materialization, so the emission is v_log_f32 then
        // v_mul_f32 then v_exp_f32, three instructions, the log reading x, the
        // multiply reading (y, log) and the exp reading the product. Swapping the
        // multiply operands or emitting a single instruction changes the sequence
        // and this fails.
        let (mut c, defs) = isel_with_vgpr_srcs(2);
        let alu = alu_vec_fixture(nir_op_nir_op_fpow, &defs, 0);
        assert_eq!(c.emit_alu(alu), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 3);
        assert_eq!(ins[0].opcode, Opcode::VLogF32);
        assert_eq!(
            ins[0].dst,
            Operand::Temp {
                id: 3,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[0].src[0],
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(ins[1].opcode, Opcode::VMulF32);
        assert_eq!(
            ins[1].dst,
            Operand::Temp {
                id: 4,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[1].src[0],
            Operand::Temp {
                id: 1,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[1].src[1],
            Operand::Temp {
                id: 3,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(ins[2].opcode, Opcode::VExpF32);
        assert_eq!(
            ins[2].dst,
            Operand::Temp {
                id: 2,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[2].src[0],
            Operand::Temp {
                id: 4,
                class: RegClass::Vgpr
            }
        );
    }

    #[test]
    fn emit_alu_lowers_fmod_to_v_rcp_v_mul_v_floor_v_mul_v_sub() {
        // fmod (C++ :2817) lowers to a - b * ffloor(a * rcp(b)), the Mesa
        // lowering definition, the quotient riding this backend's fdiv form. With
        // register sources a=v0 and b=v1 there is no materialization, so the
        // emission is v_rcp_f32, v_mul_f32, v_floor_f32, v_mul_f32, v_sub_f32,
        // five instructions, the round reading v_floor_f32 for fmod. Emitting a
        // v_trunc_f32, swapping the subtract operands or dropping a step changes
        // the sequence and this fails.
        let (mut c, defs) = isel_with_vgpr_srcs(2);
        let alu = alu_vec_fixture(nir_op_nir_op_fmod, &defs, 0);
        assert_eq!(c.emit_alu(alu), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 5);
        assert_eq!(ins[0].opcode, Opcode::VRcpF32);
        assert_eq!(
            ins[0].src[0],
            Operand::Temp {
                id: 1,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(ins[1].opcode, Opcode::VMulF32);
        assert_eq!(
            ins[1].src[0],
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[1].src[1],
            Operand::Temp {
                id: 3,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(ins[2].opcode, Opcode::VFloorF32);
        assert_eq!(
            ins[2].src[0],
            Operand::Temp {
                id: 4,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(ins[3].opcode, Opcode::VMulF32);
        assert_eq!(
            ins[3].src[0],
            Operand::Temp {
                id: 1,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[3].src[1],
            Operand::Temp {
                id: 5,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(ins[4].opcode, Opcode::VSubF32);
        assert_eq!(
            ins[4].dst,
            Operand::Temp {
                id: 2,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[4].src[0],
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins[4].src[1],
            Operand::Temp {
                id: 6,
                class: RegClass::Vgpr
            }
        );
    }

    #[test]
    fn emit_alu_lowers_frem_to_v_rcp_v_mul_v_trunc_v_mul_v_sub() {
        // frem (C++ :2817) shares the fmod sequence but the round reads
        // v_trunc_f32, the C fmod definition a - b * ftrunc(a * rcp(b)). With
        // register sources a=v0 and b=v1 the emission is five instructions and
        // the third is v_trunc_f32, not the v_floor_f32 fmod uses. Emitting a
        // v_floor_f32 for frem changes the opcode and this fails.
        let (mut c, defs) = isel_with_vgpr_srcs(2);
        let alu = alu_vec_fixture(nir_op_nir_op_frem, &defs, 0);
        assert_eq!(c.emit_alu(alu), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 5);
        assert_eq!(ins[2].opcode, Opcode::VTruncF32);
        assert_eq!(
            ins[2].src[0],
            Operand::Temp {
                id: 4,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(ins[4].opcode, Opcode::VSubF32);
        assert_eq!(
            ins[4].dst,
            Operand::Temp {
                id: 2,
                class: RegClass::Vgpr
            }
        );
    }

    #[test]
    fn materialize_neg_inf_vgpr_materializes_minus_inf_through_the_pool() {
        // materialize_neg_inf_vgpr (C++ :620) is the max-family third source, a
        // -inf VGPR through the constant pool, so the first call emits an
        // s_mov_b32 carrying the -inf literal into an SGPR and a v_mov_b32 into a
        // fresh VGPR, and a second call is a pool hit returning the same VGPR with
        // no new instruction. The dedup is the point, N max-family emissions cost
        // one -inf, not N. Skipping the pool or emitting a fresh -inf per call
        // changes the second call's instruction count and this fails.
        let mut c = ctx_with_block();
        let first = c.materialize_neg_inf_vgpr().expect("a VGPR is free");
        assert_eq!(
            first,
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 2);
        assert_eq!(ins[0].opcode, Opcode::SMovB32);
        // -8_388_608 is 0xff800000, the -inf bit pattern, as the i32 literal the
        // SOP1 path carries.
        assert_eq!(ins[0].src[0], Operand::ImmI32(-8_388_608));
        assert_eq!(ins[1].opcode, Opcode::VMovB32);
        let second = c.materialize_neg_inf_vgpr().expect("the pool holds -inf");
        assert_eq!(second, first);
        assert_eq!(c.prog.blocks[0].instructions.len(), 2);
    }

    #[test]
    fn materialize_inf_vgpr_moves_an_sgpr_literal_into_a_fresh_vgpr() {
        // materialize_inf_vgpr (C++ :590) is the fmin med3 third operand: an
        // s_mov_b32 carries the inf literal into an SGPR, a v_mov_b32 moves it
        // into a fresh VGPR, and the positive flag picks 0x7f800000 over
        // 0xff800000. The VGPR is fresh each call, the med3 operand consumed by
        // one med3, the SGPR cached per bit pattern. The negative call moves
        // v0, the positive call a distinct literal and SGPR into v1, and a second
        // negative call reuses the cached SGPR but still moves a fresh v2.
        let mut c = ctx_with_block();
        let neg = c.materialize_inf_vgpr(false).expect("registers are free");
        assert_eq!(
            neg,
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 2);
        assert_eq!(ins[0].opcode, Opcode::SMovB32);
        assert_eq!(ins[0].src[0], Operand::ImmI32(-8_388_608));
        assert_eq!(ins[1].opcode, Opcode::VMovB32);
        let pos = c.materialize_inf_vgpr(true).expect("registers are free");
        assert_eq!(
            pos,
            Operand::Temp {
                id: 1,
                class: RegClass::Vgpr
            }
        );
        let ins2 = &c.prog.blocks[0].instructions;
        assert_eq!(ins2.len(), 4);
        assert_eq!(ins2[2].opcode, Opcode::SMovB32);
        // 2_139_095_040 is 0x7f800000, the +inf bit pattern, as an i32 literal.
        assert_eq!(ins2[2].src[0], Operand::ImmI32(2_139_095_040));
        assert_eq!(ins2[3].opcode, Opcode::VMovB32);
        let neg2 = c.materialize_inf_vgpr(false).expect("registers are free");
        assert_eq!(
            neg2,
            Operand::Temp {
                id: 2,
                class: RegClass::Vgpr
            }
        );
        let ins3 = &c.prog.blocks[0].instructions;
        // The cached -inf SGPR means no new s_mov_b32, only the fresh v2 move.
        assert_eq!(ins3.len(), 5);
        assert_eq!(ins3[4].opcode, Opcode::VMovB32);
    }

    #[test]
    fn materialize_float_alu_src0_moves_inline_constants_and_keeps_registers() {
        // materialize_float_alu_src0 (C++ :684) is the multi-instruction twin of
        // the regular path's src0 tail: a register src0 stays put, an inline 0
        // becomes a v_mul_f32 zero, any other inline becomes a v_mov_b32 into a
        // fresh VGPR, because the VOP3 float src0 slot rejects inline constants.
        // A register source emits nothing, an inline float moves one v_mov_b32,
        // and an inline 0 moves one v_mul_f32. Dropping the zero branch or the
        // register check changes the emission and this fails.
        let mut c = ctx_with_block();
        let mut reg = Operand::Temp {
            id: 3,
            class: RegClass::Vgpr,
        };
        c.materialize_float_alu_src0(&mut reg)
            .expect("registers are free");
        assert_eq!(
            reg,
            Operand::Temp {
                id: 3,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(c.prog.blocks[0].instructions.len(), 0);
        let mut f = Operand::ImmF32(1.0);
        c.materialize_float_alu_src0(&mut f)
            .expect("a VGPR is free");
        assert_eq!(
            f,
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 1);
        assert_eq!(ins[0].opcode, Opcode::VMovB32);
        assert_eq!(ins[0].src[0], Operand::ImmF32(1.0));
        let mut z = Operand::ImmI32(0);
        c.materialize_float_alu_src0(&mut z)
            .expect("a VGPR is free");
        assert_eq!(
            z,
            Operand::Temp {
                id: 1,
                class: RegClass::Vgpr
            }
        );
        let ins2 = &c.prog.blocks[0].instructions;
        assert_eq!(ins2.len(), 2);
        assert_eq!(ins2[1].opcode, Opcode::VMulF32);
        assert_eq!(ins2[1].src[1], Operand::ImmI32(0));
    }

    #[test]
    fn emit_cmp_select_emits_a_vcmp_and_cndmask_over_vcc() {
        // emit_cmp_select (C++ :2164) is the fsign/isign building block: a v_cmp
        // writing VCC, then a v_cndmask_b32 selecting the true and false values
        // over VCC into the destination temp. The C++ mask_operand picks VCC by
        // default, the pair form a deferred knob this port does not emit, so the
        // mask is VCC and the cndmask src2 is VCC. Swapping the true and false
        // values swaps src1 and src0, and dropping the v_cmp leaves the cndmask
        // over an unwritten mask.
        let mut c = ctx_with_block();
        c.emit_cmp_select(
            6,
            0,
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr,
            },
            Operand::ImmI32(0),
            Operand::ImmI32(0),
            Operand::ImmF32(1.0),
            1,
        );
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 2);
        assert_eq!(ins[0].opcode, Opcode::VCmp);
        assert_eq!(ins[0].dst, Operand::Special(SpecialReg::Vcc));
        assert_eq!(ins[0].aux[0], 6);
        assert_eq!(ins[0].aux[2], 0);
        assert_eq!(ins[1].opcode, Opcode::VCndmaskB32);
        assert_eq!(
            ins[1].dst,
            Operand::Temp {
                id: 1,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(ins[1].src[0], Operand::ImmI32(0));
        assert_eq!(ins[1].src[1], Operand::ImmF32(1.0));
        assert_eq!(ins[1].src[2], Operand::Special(SpecialReg::Vcc));
    }

    #[test]
    fn emit_alu_maps_every_single_op_nir_op_to_its_opcode() {
        // The regular ALU path lowers each single-op NIR op to one VOP opcode, the
        // C++ emit_alu op switch (lg1xx_aco_isel.cpp:2520 to :2865). This table
        // pins every mapping: a typo in an arm, a swapped opcode pair, or a
        // dropped op changes the emission and this fails. Each row's source count
        // comes from the owner, ALU_NUM_INPUTS through divergence::alu_num_inputs,
        // the value emit_alu reads, and the divergence test pins that table against
        // hand-checked counts. For a VOP3 float ALU op an inline-constant src0
        // materializes into a VGPR with a v_mov_b32 first, so the mapped op is the
        // last instruction and the row emits two. Integer, conversion and mov ops
        // keep src0 inline and emit one. The owner, op_src0_is_register_only,
        // predicts the count each row expects, so an emission change, a float op
        // that stops materializing or a non-float op that starts, changes the count
        // and fails here, and a dedicated test pins the owner's set against the C++
        // list.
        // The lowering sequences are multi-instruction, not single-op mappings,
        // so they are not in this table. fmax, fmin, fsat, fabs, fdiv, flrp,
        // fsign, isign, fdot3, fpow, fmod and frem each have their own lowering
        // test.
        let table: &[(u32, Opcode)] = &[
            (nir_op_nir_op_mov, Opcode::VMovB32),
            (nir_op_nir_op_fadd, Opcode::VAddF32),
            (nir_op_nir_op_fsub, Opcode::VSubF32),
            (nir_op_nir_op_fmul, Opcode::VMulF32),
            (nir_op_nir_op_ffma, Opcode::VFmaF32),
            (nir_op_nir_op_fsqrt, Opcode::VSqrtF32),
            (nir_op_nir_op_frcp, Opcode::VRcpF32),
            (nir_op_nir_op_ffract, Opcode::VFractF32),
            (nir_op_nir_op_ftrunc, Opcode::VTruncF32),
            (nir_op_nir_op_fceil, Opcode::VCeilF32),
            (nir_op_nir_op_ffloor, Opcode::VFloorF32),
            (nir_op_nir_op_fexp2, Opcode::VExpF32),
            (nir_op_nir_op_flog2, Opcode::VLogF32),
            (nir_op_nir_op_frsq, Opcode::VRsqF32),
            (nir_op_nir_op_fsin, Opcode::VSinF32),
            (nir_op_nir_op_fcos, Opcode::VCosF32),
            (nir_op_nir_op_fneg, Opcode::VMulF32),
            (nir_op_nir_op_iand, Opcode::VAndB32),
            (nir_op_nir_op_ior, Opcode::VOrB32),
            (nir_op_nir_op_ixor, Opcode::VXorB32),
            (nir_op_nir_op_ishl, Opcode::VLshlrevB32),
            (nir_op_nir_op_ushr, Opcode::VLshrrevB32),
            (nir_op_nir_op_ishr, Opcode::VAshrrevI32),
            (nir_op_nir_op_i2f32, Opcode::VCvtF32I32),
            (nir_op_nir_op_u2f32, Opcode::VCvtF32U32),
            (nir_op_nir_op_f2i32, Opcode::VCvtI32F32),
            (nir_op_nir_op_f2u32, Opcode::VCvtU32F32),
            (nir_op_nir_op_iadd, Opcode::VAddU32),
        ];
        for &(op, expected) in table {
            let num_srcs =
                divergence::alu_num_inputs(op).expect("every table op is in ALU_NUM_INPUTS");
            let mut c = ctx_with_block();
            let mut defs: Vec<*mut nir_def> = Vec::new();
            for _ in 0..num_srcs {
                let src = load_const_fixture(&[1]);
                // SAFETY: src is a leaked 'static fixture, its def lives for the
                // process lifetime, so this pointer stays valid for emit_alu.
                defs.push(std::ptr::from_mut(&mut src.def));
            }
            let alu = alu_vec_fixture(op, &defs, 0);
            assert_eq!(c.emit_alu(alu), Ok(()), "the op {op:?} lowers");
            let ins = &c.prog.blocks[0].instructions;
            if op_src0_is_register_only(expected) {
                assert_eq!(
                    ins.len(),
                    2,
                    "the op {op:?} materializes its inline src0 into two instructions"
                );
                assert_eq!(
                    ins[0].opcode,
                    Opcode::VMovB32,
                    "the op {op:?} materializes with a v_mov_b32 first"
                );
            } else {
                assert_eq!(
                    ins.len(),
                    1,
                    "the op {op:?} keeps its inline src0 in one instruction"
                );
            }
            let last = ins.last().expect("the op emits at least one instruction");
            assert_eq!(last.opcode, expected, "the op {op:?} maps to {expected:?}");
        }
    }

    #[test]
    fn op_src0_is_register_only_pins_the_cxx_float_src0_list() {
        // The C++ materialize_src0_inline float case list
        // (lg1xx_aco_isel.cpp:636) owns which opcodes move an inline src0 into a
        // VGPR. The emit_alu table test reads this predicate to predict each row's
        // count, so it cannot catch an edit to the predicate itself. This test
        // pins the predicate against the C++ list in both directions: every listed
        // float opcode materializes, and every non-float opcode the regular ALU
        // path emits keeps its src0 inline, so dropping a float opcode or adding a
        // non-float one fails here.
        let register_only = [
            Opcode::VAddF32,
            Opcode::VSubF32,
            Opcode::VMulF32,
            Opcode::VMinF32,
            Opcode::VMaxF32,
            Opcode::VMacF32,
            Opcode::VMadF32,
            Opcode::VFmaF32,
            Opcode::VSqrtF32,
            Opcode::VRcpF32,
            Opcode::VFractF32,
            Opcode::VTruncF32,
            Opcode::VCeilF32,
            Opcode::VFloorF32,
            Opcode::VExpF32,
            Opcode::VLogF32,
            Opcode::VRsqF32,
            Opcode::VSinF32,
            Opcode::VCosF32,
        ];
        for op in register_only {
            assert!(
                op_src0_is_register_only(op),
                "the C++ float src0 opcode {op:?} materializes"
            );
        }
        // Mirrors the emit_alu op switch: every op it emits that keeps src0 inline
        // belongs here, so a new one must be added or its src0 goes unpinned.
        let inline_ok = [
            Opcode::VMovB32,
            Opcode::VAndB32,
            Opcode::VOrB32,
            Opcode::VXorB32,
            Opcode::VLshlrevB32,
            Opcode::VLshrrevB32,
            Opcode::VAshrrevI32,
            Opcode::VCvtF32I32,
            Opcode::VCvtF32U32,
            Opcode::VCvtI32F32,
            Opcode::VCvtU32F32,
            Opcode::VAddU32,
        ];
        for op in inline_ok {
            assert!(
                !op_src0_is_register_only(op),
                "the non-float opcode {op:?} keeps its src0 inline"
            );
        }
    }

    #[test]
    fn materialize_zero_vgpr_routes_a_non_register_finite_through_sgpr() {
        // materialize_zero_vgpr multiplies a finite register by inline 0 to get a
        // VGPR zero, but a non-register finite (the both-inline-constants case the
        // fmin/fmax lowering sequences hit) cannot supply a finite
        // factor, so it routes through materialize_zero_via_sgpr: s_mov_b32 carries
        // the 0 literal into an SGPR, then v_mov_b32 moves it into a VGPR. Passing
        // an immediate pins that routing and the two-instruction emission. The
        // register path is the zero materialization test above.
        let mut c = ctx_with_block();
        let zero = c.materialize_zero_vgpr(Operand::ImmI32(5));
        assert!(zero.is_some());
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 2);
        assert_eq!(ins[0].opcode, Opcode::SMovB32);
        assert_eq!(ins[0].src[0], Operand::ImmI32(0));
        assert_eq!(ins[1].opcode, Opcode::VMovB32);
        assert_eq!(
            ins[1].src[0],
            Operand::Temp {
                id: 0,
                class: RegClass::Sgpr
            }
        );
    }

    #[test]
    fn select_loop_lowers_a_canonical_loop() {
        // B2 P2 (C++ :3364): the canonical loop lowers to
        // [preheader][header][latch][exit]. The header carries a uniform ieq
        // exit condition that select_loop skips and re-emits as s_cmp plus
        // s_cbranch_scc1 to exit, and the exit block ends in s_endpgm. This
        // loop has no phis, so it pins the block order, the s_cmp operands and
        // the two backfilled branch targets. The phi, iadd and edge-copy paths
        // are covered by select_loop_lowers_the_counter_chain.
        let (shader, _impl_, _loop_node, _exit_if, _header, _latch, _preheader, _cond) =
            loop_fixture();
        let prog = select_nir(shader, &[]).expect("a canonical loop lowers");
        assert_eq!(
            prog.blocks.len(),
            4,
            "the blocks are [pre][header][latch][exit]"
        );
        // header (block 1): the s_cmp over the two immediates, then the
        // conditional branch to exit (block 3).
        assert_eq!(prog.blocks[1].instructions.len(), 1);
        let scmp = &prog.blocks[1].instructions[0];
        assert_eq!(scmp.opcode, Opcode::SCmp);
        assert_eq!(scmp.src[0], Operand::ImmI32(0));
        assert_eq!(scmp.src[1], Operand::ImmI32(1));
        assert_eq!(scmp.aux[0], 0, "ieq maps to SOPC cond 0");
        assert_eq!(scmp.aux[1], 0, "ieq is signed");
        assert_eq!(prog.blocks[1].term.kind, Term::CBranch);
        assert_eq!(prog.blocks[1].term.opcode, Opcode::SCbranchScc1);
        assert_eq!(
            prog.blocks[1].term.target, 3,
            "backfilled to the exit block"
        );
        // latch (block 2): no instructions, the back branch to header (block 1).
        assert_eq!(prog.blocks[2].instructions.len(), 0);
        assert_eq!(prog.blocks[2].term.kind, Term::Branch);
        assert_eq!(prog.blocks[2].term.opcode, Opcode::SBranch);
        assert_eq!(prog.blocks[2].term.target, 1, "the back edge to the header");
        // exit (block 3): the trailing s_endpgm.
        assert_eq!(prog.blocks[3].instructions.len(), 1);
        assert_eq!(prog.blocks[3].instructions[0].opcode, Opcode::SEndpgm);
    }

    #[test]
    fn select_loop_lowers_the_counter_chain() {
        // The full counter path (C++ :3429): an SGPR header phi whose preheader
        // edge is a constant and whose latch edge is an iadd of the phi itself
        // plus one. phi_scalar_flags keeps the phi SGPR, select_loop marks the
        // iadd loop uniform so emit_alu emits its s_add_i32, and the preheader
        // and latch edge copies feed the phi temp. The block order is
        // [preheader][header][latch][exit]: the preheader holds the phi's
        // constant edge copy, the header the s_cmp, the latch the s_add_i32 then
        // the phi's latch edge copy then the back branch, and the exit s_endpgm.
        // Reverting the marking leaves the iadd unmarked and the regular ALU
        // path lowers it as v_add_u32 into a VGPR. The SGPR phi's latch edge
        // copy then rejects that VGPR source, so select_loop errors with
        // Select::ControlFlow before the latch assertions. Reverting the phi
        // registration or an edge copy drops an instruction here.
        let (shader, _impl_, _loop_node, _exit_if, header, latch, preheader, cond) = loop_fixture();
        // The SGPR counter phi, the preheader edge const 0, the latch edge the
        // iadd def. The iadd lives in the latch, src[0] the phi (loop-carried),
        // src[1] const 1.
        let phi = leak_with(|ph: &mut nir_phi_instr| {
            ph.instr.type_ = nir_instr_type_nir_instr_type_phi;
        });
        let phi_instr = std::ptr::from_mut(phi).cast::<nir_instr>();
        let const_pre = load_const_fixture(&[0]);
        let src_pre = leak_with(|_: &mut nir_phi_src| {});
        src_pre.pred = std::ptr::from_mut(preheader);
        src_pre.src.ssa = std::ptr::from_mut(&mut const_pre.def);
        src_pre.src._parent = instr_parent(phi_instr);
        let one = load_const_fixture(&[1]);
        let add = alu_vec_fixture(
            nir_op_nir_op_iadd,
            &[
                std::ptr::from_mut(&mut phi.def),
                std::ptr::from_mut(&mut one.def),
            ],
            0,
        );
        add.instr.block = std::ptr::from_mut(latch);
        let src_latch = leak_with(|_: &mut nir_phi_src| {});
        src_latch.pred = std::ptr::from_mut(latch);
        src_latch.src.ssa = std::ptr::from_mut(&mut add.def);
        src_latch.src._parent = instr_parent(phi_instr);
        wire_doubly(&mut phi.srcs, &mut [&mut src_pre.node, &mut src_latch.node]);
        // The header gains the phi ahead of the condition compare, the latch
        // gains the iadd.
        wire_doubly(
            &mut header.instr_list,
            &mut [&mut phi.instr.node, &mut cond.instr.node],
        );
        wire_forward(&mut latch.instr_list, &mut [&mut add.instr.node]);

        let prog = select_nir(shader, &[]).expect("the counter chain lowers");
        assert_eq!(prog.blocks.len(), 4);
        // preheader (block 0): the phi's constant edge copy s_mov_b32 s0, #0.
        assert_eq!(prog.blocks[0].instructions.len(), 1);
        assert_eq!(prog.blocks[0].instructions[0].opcode, Opcode::SMovB32);
        assert_eq!(
            prog.blocks[0].instructions[0].dst,
            Operand::Temp {
                id: 0,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(prog.blocks[0].instructions[0].src[0], Operand::ImmI32(0));
        // header (block 1): the s_cmp, the conditional branch to exit.
        assert_eq!(prog.blocks[1].instructions.len(), 1);
        assert_eq!(prog.blocks[1].instructions[0].opcode, Opcode::SCmp);
        assert_eq!(prog.blocks[1].term.kind, Term::CBranch);
        assert_eq!(prog.blocks[1].term.target, 3);
        // latch (block 2): the counter s_add_i32 s1, s0, #1, then the phi's
        // latch edge copy s_mov_b32 s0, s1, then the back branch to header.
        assert_eq!(prog.blocks[2].instructions.len(), 2);
        assert_eq!(prog.blocks[2].instructions[0].opcode, Opcode::SAddI32);
        assert_eq!(
            prog.blocks[2].instructions[0].dst,
            Operand::Temp {
                id: 1,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(
            prog.blocks[2].instructions[0].src[0],
            Operand::Temp {
                id: 0,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(prog.blocks[2].instructions[0].src[1], Operand::ImmI32(1));
        assert_eq!(prog.blocks[2].instructions[1].opcode, Opcode::SMovB32);
        assert_eq!(
            prog.blocks[2].instructions[1].dst,
            Operand::Temp {
                id: 0,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(
            prog.blocks[2].instructions[1].src[0],
            Operand::Temp {
                id: 1,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(prog.blocks[2].term.kind, Term::Branch);
        assert_eq!(prog.blocks[2].term.target, 1);
        // exit (block 3): the trailing s_endpgm.
        assert_eq!(prog.blocks[3].instructions.len(), 1);
        assert_eq!(prog.blocks[3].instructions[0].opcode, Opcode::SEndpgm);
    }

    #[test]
    fn select_loop_rejects_more_than_four_header_phis() {
        // The header phi cap (C++ :3408): a loop with five header phis rejects
        // with ControlFlow before any block is emitted. The five phis carry
        // valid constant edges, so the cap is the only thing that rejects them.
        // Reverting the cap lets all five classify, register and resolve, and
        // the loop lowers, so the ControlFlow assertion fails.
        let (shader, _impl_, _loop_node, _exit_if, header, latch, preheader, cond) = loop_fixture();
        let phi0 = phi_with_const_edges(preheader, latch);
        let phi1 = phi_with_const_edges(preheader, latch);
        let phi2 = phi_with_const_edges(preheader, latch);
        let phi3 = phi_with_const_edges(preheader, latch);
        let phi4 = phi_with_const_edges(preheader, latch);
        wire_doubly(
            &mut header.instr_list,
            &mut [
                &mut phi0.instr.node,
                &mut phi1.instr.node,
                &mut phi2.instr.node,
                &mut phi3.instr.node,
                &mut phi4.instr.node,
                &mut cond.instr.node,
            ],
        );
        assert_eq!(select_nir(shader, &[]), Err(Select::ControlFlow));
    }

    #[test]
    fn select_loop_rejects_a_divergent_condition() {
        // A divergent exit condition must not take a whole-wave s_cmp plus
        // s_cbranch_scc1, it would branch silently wrong (the C++ R1 guard at
        // :3402). The singular body skips the divergence analysis, so the fixture
        // sets the divergent flag by hand and select_loop reads it divergent and
        // rejects with ControlFlow. Reverting the is_divergent_at_use_block
        // guard lets the compare resolve to immediates and lowers, so this test
        // fails on the revert.
        let (shader, _impl_, _loop_node, _exit_if, _header, _latch, _preheader, cond) =
            loop_fixture();
        cond.def.divergent = true;
        assert_eq!(select_nir(shader, &[]), Err(Select::ControlFlow));
    }

    #[test]
    fn sopc_cond_of_nir_maps_the_six_base_integer_compares() {
        // The SOPC condition codes differ from the VOPC ones, SOPC ge is 3 while
        // VOPC ige is 6, and only the six base integer compares map. The 32-bit
        // and float variants fall through to None.
        assert_eq!(sopc_cond_of_nir(nir_op_nir_op_ieq), Some((0, 0)));
        assert_eq!(sopc_cond_of_nir(nir_op_nir_op_ine), Some((1, 0)));
        assert_eq!(sopc_cond_of_nir(nir_op_nir_op_ige), Some((3, 0)));
        assert_eq!(sopc_cond_of_nir(nir_op_nir_op_ilt), Some((4, 0)));
        assert_eq!(sopc_cond_of_nir(nir_op_nir_op_uge), Some((3, 1)));
        assert_eq!(sopc_cond_of_nir(nir_op_nir_op_ult), Some((4, 1)));
        assert_eq!(sopc_cond_of_nir(nir_op_nir_op_ieq32), None);
        assert_eq!(sopc_cond_of_nir(nir_op_nir_op_feq), None);
        assert_eq!(sopc_cond_of_nir(nir_op_nir_op_fadd), None);
    }

    #[test]
    fn if_cond_skippable_needs_a_single_use_mappable_compare_in_the_block() {
        // The condition must live in the block, be a mappable integer compare,
        // and be used exactly once (the if), so select_block can skip it and
        // select_if re-emit the s_cmp instead of leaving a dead v_cmp.
        let b = block();
        let other = block();
        let iff = leak_with(|i: &mut nir_if| {
            i.cf_node.type_ = nir_cf_node_type_nir_cf_node_if;
        });
        let lc0 = load_const_fixture(&[0]);
        let lc1 = load_const_fixture(&[1]);
        let cond = alu_vec_fixture(
            nir_op_nir_op_ieq,
            &[
                std::ptr::from_mut(&mut lc0.def),
                std::ptr::from_mut(&mut lc1.def),
            ],
            0,
        );
        cond.instr.block = std::ptr::from_mut(b);
        iff.condition.ssa = std::ptr::from_mut(&mut cond.def);
        // The use list is empty, not singular, so not skippable yet.
        assert!(!if_cond_skippable(b, iff));
        // The single use is the if, so skippable.
        wire_uses(&mut cond.def, &mut [&mut iff.condition]);
        assert!(if_cond_skippable(b, iff));
        // The condition in another block is not skippable from b.
        cond.instr.block = std::ptr::from_mut(other);
        assert!(!if_cond_skippable(b, iff));
        cond.instr.block = std::ptr::from_mut(b);
        // A float compare, even single-use, is not mappable, so not skippable.
        let fcond = alu_vec_fixture(
            nir_op_nir_op_fadd,
            &[
                std::ptr::from_mut(&mut lc0.def),
                std::ptr::from_mut(&mut lc1.def),
            ],
            0,
        );
        fcond.instr.block = std::ptr::from_mut(b);
        let float_iff = leak_with(|i: &mut nir_if| {
            i.cf_node.type_ = nir_cf_node_type_nir_cf_node_if;
        });
        float_iff.condition.ssa = std::ptr::from_mut(&mut fcond.def);
        wire_uses(&mut fcond.def, &mut [&mut float_iff.condition]);
        assert!(!if_cond_skippable(b, float_iff));
        // A non-ALU condition (a load_const), even single-use and in the block,
        // is rejected by the instruction type check, not the mappability check,
        // so a plain value used as a condition is never skipped.
        let lc_cond = load_const_fixture(&[7]);
        lc_cond.instr.block = std::ptr::from_mut(b);
        let lc_iff = leak_with(|i: &mut nir_if| {
            i.cf_node.type_ = nir_cf_node_type_nir_cf_node_if;
        });
        lc_iff.condition.ssa = std::ptr::from_mut(&mut lc_cond.def);
        wire_uses(&mut lc_cond.def, &mut [&mut lc_iff.condition]);
        assert!(!if_cond_skippable(b, lc_iff));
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
        assert_eq!(select_block(&mut c, b, None), Ok(()));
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
        assert_eq!(select_block(&mut c, b, None), Ok(()));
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
            select_block(&mut c, b, None),
            Err(Select::UnsupportedInstrType(
                nir_instr_type_nir_instr_type_call
            ))
        );
    }

    #[test]
    fn select_block_rejects_an_unsupported_intrinsic() {
        // store_shared has no emit arm in this port, so select_intrinsic
        // rejects it through the block walk.
        let b = block();
        let intr = intrinsic_fixture(nir_intrinsic_op_nir_intrinsic_store_shared);
        wire_forward(&mut b.instr_list, &mut [&mut intr.instr.node]);
        let mut c = ctx_with_block();
        assert_eq!(
            select_block(&mut c, b, None),
            Err(Select::UnsupportedIntrinsic(
                nir_intrinsic_op_nir_intrinsic_store_shared
            ))
        );
    }

    #[test]
    fn select_block_rejects_an_unsupported_alu_op() {
        // The regular ALU path lowers the single-op mappings, so the op that
        // still rejects through the block walk is one the C++ emit_alu switch
        // has no case for and its default arm rejects (lg1xx_aco_isel.cpp:2859).
        // ineg, 0 - x, has no case. Its one source resolves to an inline
        // constant, so the reject comes from the op arm, not a failed source
        // resolve. Adding an ineg arm makes this emit and the assert fails.
        let b = block();
        let one = load_const_fixture(&[1]);
        let ineg = alu_vec_fixture(nir_op_nir_op_ineg, &[std::ptr::from_mut(&mut one.def)], 0);
        wire_forward(&mut b.instr_list, &mut [&mut ineg.instr.node]);
        let mut c = ctx_with_block();
        assert_eq!(
            select_block(&mut c, b, None),
            Err(Select::UnsupportedAluOp(nir_op_nir_op_ineg))
        );
    }

    #[test]
    fn select_block_rejects_a_tex_instr() {
        // select_block routes a tex instr to emit_tex, which rejects a txd (this
        // slice emits only tex and txf) with its tex op, and the reject propagates.
        let b = block();
        let tex = tex_fixture(nir_texop_nir_texop_txd);
        wire_forward(&mut b.instr_list, &mut [&mut tex.instr.node]);
        let mut c = ctx_with_block();
        assert_eq!(
            select_block(&mut c, b, None),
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
        // store_shared has no emit arm in this port, so select_intrinsic returns
        // UnsupportedIntrinsic for it.
        let mut c = ctx_with_block();
        let intr = intrinsic_fixture(nir_intrinsic_op_nir_intrinsic_store_shared);
        assert_eq!(
            select_intrinsic(&mut c, intr),
            Err(Select::UnsupportedIntrinsic(
                nir_intrinsic_op_nir_intrinsic_store_shared
            ))
        );
    }

    #[test]
    fn select_intrinsic_routes_an_fs_load_input_to_interp() {
        // Slice 6 made the FS flat-varying load_input the default Interp mode,
        // so an FS load_input routes through emit_load_input to emit_interp, the
        // C++ emit_load_input (lg1xx_aco_isel.cpp:1415). The knob is
        // process-global, so this test holds ENV_KNOB_LOCK and clears it to pin
        // the unset default. Reverting emit_load_input to the slice-5 reject arm
        // returns UnsupportedIntrinsic and fails the Ok assertion.
        let _lock = lock_env_knobs();
        // SAFETY: the key is a 'static str. ENV_KNOB_LOCK serializes this
        // mutation against the knob-flipping dispatch tests below, and this
        // pure-Rust test process reaches the environment only through std::env.
        unsafe {
            std::env::remove_var("LG1XX_FS_FLAT_INTERP");
        }
        let mut c = ctx_with_block();
        c.is_fs = true;
        let intr = load_input_fixture(0, 0);
        assert_eq!(select_intrinsic(&mut c, intr), Ok(()));
        // emit_m0_setup emits the s_mov_b32 m0, s9, then emit_interp emits the
        // v_interp_p1, the closed-source fs_text.bin interpolation prologue.
        let instrs = &c.prog.blocks[0].instructions;
        assert_eq!(instrs.len(), 2);
        assert_eq!(instrs[0].opcode, Opcode::SMovB32);
        assert_eq!(instrs[0].dst, Operand::Special(SpecialReg::M0));
        assert_eq!(
            instrs[0].src[0],
            Operand::Fixed {
                phys: FS_INTERP_PARAM_SGPR,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(instrs[1].opcode, Opcode::InterpP1);
        assert_eq!(
            instrs[1].dst,
            Operand::Fixed {
                phys: FS_INTERP_RESULT_VGPR,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(instrs[1].aux[0], 0); // attr
        assert_eq!(instrs[1].aux[1], 0); // chan
        assert_eq!(instrs[1].aux[2], 0); // slot 0 = p10 = the I barycentric
        // The dest registers as a Fixed VGPR ValEntry at v2 and a pending interp
        // whose p1 is out, so a later flush_interp_p2 emits the p2.
        assert_eq!(c.vals.len(), 1);
        assert_eq!(c.vals[0].temp, FS_INTERP_RESULT_VGPR);
        assert!(c.vals[0].fixed);
        assert_eq!(c.vals[0].reg_class, RegClass::Vgpr);
        assert_eq!(c.pending_interps.len(), 1);
        assert!(c.pending_interps[0].p1_emitted);
        assert_eq!(c.pending_interps[0].attr, 0);
        assert_eq!(c.pending_interps[0].chan, 0);
        assert_eq!(c.pending_interps[0].phys, FS_INTERP_RESULT_VGPR);
        assert!(std::ptr::eq(
            c.pending_interps[0].def,
            std::ptr::from_ref(&intr.def)
        ));
        assert!(c.m0_ready);
    }

    #[test]
    fn emit_load_input_reject_mode_rejects() {
        // With LG1XX_FS_FLAT_INTERP=reject, an FS load_input fails the compile
        // with UnsupportedIntrinsic, the C++ `emit_load_input` REJECT arm
        // (lg1xx_aco_isel.cpp:1422), which parses the value at :864. The knob is
        // process-global, so this test holds ENV_KNOB_LOCK across the set and
        // remove. Reverting the Reject arm to Interp emits a p1 and returns Ok,
        // failing the Err assertion.
        let _lock = lock_env_knobs();
        // SAFETY: the key and value are 'static strs. ENV_KNOB_LOCK serializes
        // this mutation against the other knob tests, and this pure-Rust test
        // process reaches the environment only through std::env.
        unsafe {
            std::env::set_var("LG1XX_FS_FLAT_INTERP", "reject");
        }
        let mut c = ctx_with_block();
        c.is_fs = true;
        let intr = load_input_fixture(0, 0);
        assert_eq!(
            select_intrinsic(&mut c, intr),
            Err(Select::UnsupportedIntrinsic(
                nir_intrinsic_op_nir_intrinsic_load_input
            ))
        );
        // SAFETY: the key is a 'static str, the lock still guards the window,
        // and the std::env-only reasoning of the set_var above applies.
        unsafe {
            std::env::remove_var("LG1XX_FS_FLAT_INTERP");
        }
    }

    #[test]
    fn emit_load_input_legacy_mode_fetches() {
        // With LG1XX_FS_FLAT_INTERP=0, an FS load_input takes the legacy escape
        // valve and routes to emit_buffer_load, the old vertex fetch, the C++
        // `emit_load_input` legacy path (lg1xx_aco_isel.cpp:1442), which parses
        // the value at :862. The knob is process-global, so this test holds
        // ENV_KNOB_LOCK across the set and remove. Reverting the Legacy arm to
        // Interp emits a p1 instead of the fetch and fails the opcode assertion.
        let _lock = lock_env_knobs();
        // SAFETY: the key and value are 'static strs. ENV_KNOB_LOCK serializes
        // this mutation against the other knob tests, and this pure-Rust test
        // process reaches the environment only through std::env.
        unsafe {
            std::env::set_var("LG1XX_FS_FLAT_INTERP", "0");
        }
        let mut c = ctx_with_block();
        c.is_fs = true;
        c.vs_attr_bases.push(0);
        c.vs_attr_vbase.push(0);
        c.vs_attr_comps.push(2);
        c.vs_attr_conservative.push(true);
        c.vs_attr_srd.push(0);
        c.vs_attr_vaddr = VS_ATTR_VADDR_DEFAULT;
        let intr = load_input_fixture(0, 0);
        assert_eq!(select_intrinsic(&mut c, intr), Ok(()));
        // The N=1 single-attribute fetch, not an interp: s_load, v_add, waitcnt,
        // buffer_load, waitcnt.
        let instrs = &c.prog.blocks[0].instructions;
        assert_eq!(instrs.len(), 5);
        assert_eq!(instrs[0].opcode, Opcode::SLoadDwordx4);
        assert_eq!(instrs[3].opcode, Opcode::BufferLoadFormatXy);
        // No interp was emitted and nothing is pending.
        assert!(c.pending_interps.is_empty());
        assert!(!c.m0_ready);
        // SAFETY: the key is a 'static str, the lock still guards the window,
        // and the std::env-only reasoning of the set_var above applies.
        unsafe {
            std::env::remove_var("LG1XX_FS_FLAT_INTERP");
        }
    }

    #[test]
    fn emit_interp_emits_p1_and_registers_pending() {
        // The non-textured eager emit_interp (lg1xx_aco_isel.cpp:960): the m0
        // setup, the v_interp_p1 at v2 with attr and chan in aux0/aux1 and slot 0
        // in aux2, the Fixed VGPR ValEntry and the p1_emitted PendingInterp. The
        // load_interpolated_input component sits at const_index[1] (slot 2), not
        // the load_input const_index[2] (slot 3). Reverting the p1 emission
        // leaves one instruction and fails the length assertion.
        let mut c = ctx_with_block();
        c.is_fs = true;
        let intr = load_interpolated_input_fixture(3, 1);
        assert_eq!(select_intrinsic(&mut c, intr), Ok(()));
        let instrs = &c.prog.blocks[0].instructions;
        assert_eq!(instrs.len(), 2);
        assert_eq!(instrs[0].opcode, Opcode::SMovB32);
        assert_eq!(instrs[1].opcode, Opcode::InterpP1);
        assert_eq!(
            instrs[1].dst,
            Operand::Fixed {
                phys: FS_INTERP_RESULT_VGPR,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(instrs[1].aux[0], 3); // attr = base
        assert_eq!(instrs[1].aux[1], 1); // chan = component
        assert_eq!(instrs[1].aux[2], 0); // slot 0 = p10
        assert_eq!(c.pending_interps.len(), 1);
        assert_eq!(c.pending_interps[0].attr, 3);
        assert_eq!(c.pending_interps[0].chan, 1);
        assert_eq!(c.pending_interps[0].phys, FS_INTERP_RESULT_VGPR);
        assert!(c.pending_interps[0].p1_emitted);
        // A second interp lands on the next VGPR past the first.
        let intr2 = load_interpolated_input_fixture(3, 2);
        assert_eq!(select_intrinsic(&mut c, intr2), Ok(()));
        assert_eq!(c.pending_interps[0].phys, FS_INTERP_RESULT_VGPR);
        assert_eq!(c.pending_interps[1].phys, FS_INTERP_RESULT_VGPR + 1);
        assert_eq!(c.next_vgpr, FS_INTERP_RESULT_VGPR + 2);
    }

    #[test]
    fn emit_interp_rejects_a_non_fragment_stage() {
        // The interp is FS-only, it reads the barycentric v0/v1 and m0, the C++
        // !is_fs guard (lg1xx_aco_isel.cpp:965). A VS load_interpolated_input is
        // invalid NIR, but the guard stops it silently emitting wrong code.
        // Removing the guard makes a VS emit a p1 and return Ok, failing the Err
        // assertion.
        let mut c = ctx_with_block();
        c.is_fs = false;
        let intr = load_interpolated_input_fixture(0, 0);
        assert_eq!(
            select_intrinsic(&mut c, intr),
            Err(Select::UnsupportedIntrinsic(
                nir_intrinsic_op_nir_intrinsic_load_interpolated_input
            ))
        );
        assert_eq!(c.prog.blocks[0].instructions.len(), 0);
        assert!(!c.m0_ready);
    }

    #[test]
    fn emit_interp_rejects_out_of_range_attr_and_chan() {
        // attr and chan stay within the 8-bit (attr<<2|chan) field, the C++
        // (attr > 63 || chan > 3) guard (lg1xx_aco_isel.cpp:983). An attr of 64
        // or a chan of 4 returns UnsupportedIntrinsic. Dropping the guard emits a
        // p1 with an out-of-range aux and returns Ok, failing the Err assertion.
        let mut c = ctx_with_block();
        c.is_fs = true;
        let attr_over = load_interpolated_input_fixture(64, 0);
        assert_eq!(
            select_intrinsic(&mut c, attr_over),
            Err(Select::UnsupportedIntrinsic(
                nir_intrinsic_op_nir_intrinsic_load_interpolated_input
            ))
        );
        let chan_over = load_interpolated_input_fixture(0, 4);
        assert_eq!(
            select_intrinsic(&mut c, chan_over),
            Err(Select::UnsupportedIntrinsic(
                nir_intrinsic_op_nir_intrinsic_load_interpolated_input
            ))
        );
        // The boundary sits on the correct side. attr 63 and chan 3 are the
        // largest values the 8-bit (attr<<2|chan) field encodes and emit a p1,
        // so an off-by-one rewrite of the C++ guard to `>=` would wrongly reject
        // them and fail this. A fresh context keeps it off the over-side block.
        let mut c_at = ctx_with_block();
        c_at.is_fs = true;
        let at_boundary = load_interpolated_input_fixture(63, 3);
        assert_eq!(select_intrinsic(&mut c_at, at_boundary), Ok(()));
        let at_instrs = &c_at.prog.blocks[0].instructions;
        assert_eq!(at_instrs.len(), 2); // m0 + p1
        assert_eq!(at_instrs[1].opcode, Opcode::InterpP1);
        assert_eq!(at_instrs[1].aux[0], 63);
        assert_eq!(at_instrs[1].aux[1], 3);
        // The m0 setup still ran before the bound check, so the block carries the
        // s_mov_b32 m0, s9 but no p1.
        let instrs = &c.prog.blocks[0].instructions;
        assert_eq!(instrs.len(), 1);
        assert_eq!(instrs[0].opcode, Opcode::SMovB32);
        assert!(c.pending_interps.is_empty());
    }

    #[test]
    fn emit_interp_rejects_when_the_result_vgpr_overflows() {
        // A result VGPR that would reach MAX_REGS returns UnsupportedIntrinsic,
        // the C++ (phys >= kMaxRegs) guard (lg1xx_aco_isel.cpp:997). Seeding
        // next_vgpr at MAX_REGS makes the first result phys MAX_REGS. Dropping
        // the overflow check emits a p1 at an unencodable register, failing the
        // Err assertion.
        let mut c = ctx_with_block();
        c.is_fs = true;
        c.next_vgpr = MAX_REGS;
        let intr = load_interpolated_input_fixture(0, 0);
        assert_eq!(
            select_intrinsic(&mut c, intr),
            Err(Select::UnsupportedIntrinsic(
                nir_intrinsic_op_nir_intrinsic_load_interpolated_input
            ))
        );
        assert!(c.pending_interps.is_empty());
        assert!(c.vals.is_empty());
    }

    #[test]
    fn emit_m0_setup_is_idempotent() {
        // emit_m0_setup (lg1xx_aco_isel.cpp:715) loads m0 from s9 once behind
        // m0_ready. A second call emits nothing. Dropping the m0_ready guard
        // emits a second s_mov_b32, failing the count assertion.
        let mut c = ctx_with_block();
        c.emit_m0_setup();
        c.emit_m0_setup();
        c.emit_m0_setup();
        let instrs = &c.prog.blocks[0].instructions;
        assert_eq!(instrs.len(), 1);
        assert_eq!(instrs[0].opcode, Opcode::SMovB32);
        assert_eq!(instrs[0].dst, Operand::Special(SpecialReg::M0));
        assert!(c.m0_ready);
    }

    #[test]
    fn flush_interp_p2_emits_p2_after_all_p1() {
        // Two eager interps put both p1 first, then flush_interp_p2 emits the p2
        // for each, the all-p1-before-all-p2 order (lg1xx_aco_isel.cpp:935). The
        // sequence is p1, p1, p2, p2, matching the captured closed FS. Flushing
        // after each emit_interp instead would give p1, p2, p1, p2 and fail the
        // opcode order assertion.
        let mut c = ctx_with_block();
        c.is_fs = true;
        let a = load_interpolated_input_fixture(0, 0);
        let b = load_interpolated_input_fixture(0, 1);
        assert_eq!(select_intrinsic(&mut c, a), Ok(()));
        assert_eq!(select_intrinsic(&mut c, b), Ok(()));
        // p1, p1 so far.
        assert_eq!(c.prog.blocks[0].instructions.len(), 3); // m0 + two p1
        c.flush_interp_p2();
        let instrs = &c.prog.blocks[0].instructions;
        assert_eq!(instrs.len(), 5); // m0 + two p1 + two p2
        assert_eq!(instrs[1].opcode, Opcode::InterpP1);
        assert_eq!(instrs[2].opcode, Opcode::InterpP1);
        assert_eq!(instrs[3].opcode, Opcode::InterpP2);
        assert_eq!(instrs[4].opcode, Opcode::InterpP2);
        // The p2 dst matches the p1 dst, p2 accumulates onto p1.
        assert_eq!(instrs[3].dst, instrs[1].dst);
        assert_eq!(instrs[4].dst, instrs[2].dst);
        assert_eq!(instrs[3].aux[2], 1); // slot 1 = p20 = the J barycentric
        // The flush copies each pending entry's attr and chan onto its p2, so
        // the p2 of interp a carries (0, 0) and the p2 of interp b (0, 1). A
        // flush that swapped or mis-copied those fields would fail here, the p1
        // tests pin the same fields on the p1 side.
        assert_eq!(instrs[3].aux[0], 0);
        assert_eq!(instrs[3].aux[1], 0);
        assert_eq!(instrs[4].aux[0], 0);
        assert_eq!(instrs[4].aux[1], 1);
        // Every pending interp is consumed by the flush.
        assert_eq!(c.pending_interps.len(), 0);
    }

    #[test]
    fn flush_interp_p2_leaves_a_deferred_interp_in_place() {
        // A pending interp whose p1 is not yet emitted (the textured-FS diffuse
        // deferral, lg1xx_aco_isel.cpp:938) is left in place for a later consumer.
        // Seeding one with p1_emitted false and flushing emits no p2 for it and
        // keeps it pending. Treating a deferred interp as emitted would emit a p2
        // and drop it, failing both assertions.
        let mut c = ctx_with_block();
        c.pending_interps.push(PendingInterp {
            def: std::ptr::null(),
            attr: 0,
            chan: 0,
            phys: FS_INTERP_RESULT_VGPR,
            p1_emitted: false,
        });
        c.flush_interp_p2();
        assert_eq!(c.prog.blocks[0].instructions.len(), 0);
        assert_eq!(c.pending_interps.len(), 1);
        assert!(!c.pending_interps[0].p1_emitted);
    }

    // ---------------------------------------------------------------------
    // Slice 7: FS texture sampling and the FS interpolation integration.
    // ---------------------------------------------------------------------

    #[test]
    fn fs_ubo_env_off_from_value_matches_the_cpp_parse() {
        // The pure parse of the LG1XX_FS_UBO_FIX "turn off" predicate, the C++
        // lg1xx_fs_ubo_env_off (lg1xx_aco_isel.cpp:1664): an unset or empty
        // value keeps the fix on (false), only the exact strings 0, off, no and
        // false turn it off (true), each case-insensitive through the |0x20 byte
        // trick. The negative control is dropping the |0x20 compare, which makes
        // "OFF" read on and fails the true assertion.
        assert!(!fs_ubo_env_off_from_value(None));
        assert!(!fs_ubo_env_off_from_value(Some(b"")));
        assert!(fs_ubo_env_off_from_value(Some(b"0")));
        assert!(fs_ubo_env_off_from_value(Some(b"off")));
        assert!(fs_ubo_env_off_from_value(Some(b"OFF")));
        assert!(fs_ubo_env_off_from_value(Some(b"oFf")));
        assert!(fs_ubo_env_off_from_value(Some(b"no")));
        assert!(fs_ubo_env_off_from_value(Some(b"NO")));
        assert!(fs_ubo_env_off_from_value(Some(b"false")));
        assert!(fs_ubo_env_off_from_value(Some(b"FALSE")));
        // Anything else keeps the fix on, including a prefix of an off word.
        assert!(!fs_ubo_env_off_from_value(Some(b"1")));
        assert!(!fs_ubo_env_off_from_value(Some(b"of")));
        assert!(!fs_ubo_env_off_from_value(Some(b"offf")));
        assert!(!fs_ubo_env_off_from_value(Some(b"01")));
    }

    #[test]
    fn fs_ubo_fix_from_value_is_the_off_negation() {
        // lg1xx_fs_ubo_fix (lg1xx_aco_isel.cpp:1674) is !lg1xx_fs_ubo_env_off,
        // the default-on shape. Dropping the negation flips every case, failing
        // the default-on assertion for an unset value.
        assert!(fs_ubo_fix_from_value(None));
        assert!(fs_ubo_fix_from_value(Some(b"")));
        assert!(fs_ubo_fix_from_value(Some(b"1")));
        assert!(!fs_ubo_fix_from_value(Some(b"0")));
        assert!(!fs_ubo_fix_from_value(Some(b"off")));
        assert!(!fs_ubo_fix_from_value(Some(b"no")));
        assert!(!fs_ubo_fix_from_value(Some(b"false")));
    }

    #[test]
    fn fs_mimg_exec_hi_from_value_matches_the_cpp_parse() {
        // lg1xx_fs_mimg_exec_hi (lg1xx_aco_isel.cpp:1682):
        // (mimg && mimg[0] && strcmp(mimg, "0") != 0) || lg1xx_fs_ubo_fix(). The
        // exec save moves to s[62:63] when LG1XX_FS_MIMG_EXEC is a non-empty
        // value other than "0", or when the UBO fix is on. The negative control
        // is dropping the ubo_fix term, which makes an unset MIMG with the fix
        // off read false and fails that assertion.
        // MIMG on, fix irrelevant.
        assert!(fs_mimg_exec_hi_from_value(Some(b"1"), false));
        assert!(fs_mimg_exec_hi_from_value(Some(b"01"), false));
        assert!(fs_mimg_exec_hi_from_value(Some(b"x"), true));
        // MIMG "0" or empty is not on, so only the fix decides.
        assert!(!fs_mimg_exec_hi_from_value(Some(b"0"), false));
        assert!(fs_mimg_exec_hi_from_value(Some(b"0"), true));
        assert!(!fs_mimg_exec_hi_from_value(Some(b""), false));
        assert!(fs_mimg_exec_hi_from_value(Some(b""), true));
        // MIMG unset, only the fix decides.
        assert!(!fs_mimg_exec_hi_from_value(None, false));
        assert!(fs_mimg_exec_hi_from_value(None, true));
    }

    #[test]
    fn wqm_prologue_cond_from_value_matches_the_cpp_parse() {
        // The C++ WQM prologue gate (lg1xx_aco_isel.cpp:3797):
        // wqm_cond = (wqm && wqm[0] == '0') || lg1xx_fs_ubo_fix(). The conditional
        // form (emit only when the FS has a MIMG) is on when
        // LG1XX_FS_WQM_PROLOGUE starts with '0' or the UBO fix is on. The negative
        // control is checking wqm[0] == '0' as the whole string "0", which makes
        // "01" read on and fails that assertion.
        assert!(wqm_prologue_cond_from_value(Some(b"0"), false));
        assert!(wqm_prologue_cond_from_value(Some(b"01"), false));
        assert!(wqm_prologue_cond_from_value(Some(b"0reject"), false));
        assert!(wqm_prologue_cond_from_value(None, true));
        assert!(wqm_prologue_cond_from_value(Some(b"1"), true));
        // A leading non-'0' with the fix off is the unconditional form.
        assert!(!wqm_prologue_cond_from_value(None, false));
        assert!(!wqm_prologue_cond_from_value(Some(b"1"), false));
        assert!(!wqm_prologue_cond_from_value(Some(b""), false));
        assert!(!wqm_prologue_cond_from_value(Some(b"reject"), false));
    }

    #[test]
    fn emit_tex_srd_emits_the_image_and_sampler_srd_loads() {
        // emit_tex_srd (lg1xx_aco_isel.cpp:786): the image SRD 8dw s_load_dwordx8
        // to s[8:15] at offset 0x40*unit and the sampler SRD 4dw
        // s_load_dwordx4 to s[0:3] at 0x40*unit+0x30, both read from the
        // descriptor-table pointer s[6:7]. Dropping either load shortens the
        // sequence and fails the length and opcode assertions.
        let mut c = ctx_with_block();
        c.emit_tex_srd(0);
        let instrs = &c.prog.blocks[0].instructions;
        assert_eq!(instrs.len(), 2);
        assert_eq!(instrs[0].opcode, Opcode::SLoadDwordx8);
        assert_eq!(
            instrs[0].dst,
            Operand::Fixed {
                phys: FS_IMAGE_SRD_SGPR,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(
            instrs[0].src[0],
            Operand::Fixed {
                phys: FS_DESC_TABLE_SGPR,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(instrs[0].aux[0], 0); // image offset 0x40*0
        assert_eq!(instrs[1].opcode, Opcode::SLoadDwordx4);
        assert_eq!(
            instrs[1].dst,
            Operand::Fixed {
                phys: FS_SAMPLER_SRD_SGPR,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(
            instrs[1].src[0],
            Operand::Fixed {
                phys: FS_DESC_TABLE_SGPR,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(instrs[1].aux[0], FS_TEX_SAMPLER_OFFSET); // sampler offset 0x30
        // A unit-1 load shifts both offsets by one stride, 0x40 and 0x70.
        let mut c1 = ctx_with_block();
        c1.emit_tex_srd(1);
        let u1 = &c1.prog.blocks[0].instructions;
        assert_eq!(u1[0].aux[0], FS_TEX_UNIT_STRIDE);
        assert_eq!(u1[1].aux[0], FS_TEX_UNIT_STRIDE + FS_TEX_SAMPLER_OFFSET);
    }

    #[test]
    fn emit_fs_srd_is_idempotent_and_unit_zero() {
        // emit_fs_srd (lg1xx_aco_isel.cpp:808) is the idempotent unit-0 wrapper,
        // the FS texture prologue and emit_tex call. A second call emits nothing.
        // Dropping the fs_srd_ready guard emits a second pair and fails the count.
        let mut c = ctx_with_block();
        c.emit_fs_srd();
        c.emit_fs_srd();
        c.emit_fs_srd();
        let instrs = &c.prog.blocks[0].instructions;
        assert_eq!(instrs.len(), 2);
        assert!(c.fs_srd_ready);
    }

    #[test]
    fn emit_fs_mimg_group_emits_the_full_single_tex_sequence() {
        // emit_fs_mimg_group (lg1xx_aco_isel.cpp:1689), reserve=false, the
        // single-tex path: the s_and_b64 WQM epilogue, the SRD waitcnt, the s16
        // zero and exec save, four s_mov_b32 exec plus image_sample pairs, the
        // exec restore and the result waitcnt, 14 instructions. The save base
        // follows the MIMG exec knob, so this pins LG1XX_FS_MIMG_EXEC=1 under the
        // lock for the s[62:63] save. Dropping the epilogue or collapsing the
        // quad unroll changes the length and fails the assertions.
        let _lock = lock_env_knobs();
        // SAFETY: the key and value are 'static strs. ENV_KNOB_LOCK serializes
        // this mutation against the knob tests, and this pure-Rust test process
        // reaches the environment only through std::env.
        unsafe {
            std::env::set_var("LG1XX_FS_MIMG_EXEC", "1");
        }
        let mut c = ctx_with_block();
        let vaddr = Operand::Fixed {
            phys: 2,
            class: RegClass::Vgpr,
        };
        c.emit_fs_mimg_group(vaddr, 0, false);
        let instrs = &c.prog.blocks[0].instructions;
        assert_eq!(instrs.len(), 14);
        // The WQM epilogue exits whole-quad mode, the save base is s[62:63].
        assert_eq!(instrs[0].opcode, Opcode::SAndB64);
        assert_eq!(instrs[0].dst, Operand::Special(SpecialReg::Exec));
        assert_eq!(instrs[0].src[0], Operand::Special(SpecialReg::Exec));
        assert_eq!(
            instrs[0].src[1],
            Operand::Fixed {
                phys: FS_EXEC_SAVE_HI_SGPR,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(instrs[1].opcode, Opcode::SWaitcnt);
        assert_eq!(instrs[1].aux[0], 0);
        // The closed-source artifact, a redundant s16 zero before the exec save.
        assert_eq!(instrs[2].opcode, Opcode::SMovB32);
        assert_eq!(
            instrs[2].dst,
            Operand::Fixed {
                phys: FS_MIMG_PROBE_SGPR,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(instrs[2].src[0], Operand::ImmI32(0));
        assert_eq!(instrs[3].opcode, Opcode::SMovB32);
        assert_eq!(instrs[3].src[0], Operand::Special(SpecialReg::Exec));
        // Four mask plus image_sample pairs, the masks in wave32-union order.
        let masks = [
            const_bits_to_i32(0xf000_f000),
            const_bits_to_i32(0x0f00_0f00),
            const_bits_to_i32(0x00f0_00f0),
            const_bits_to_i32(0x000f_000f),
        ];
        for (pair, mask) in masks.iter().enumerate() {
            let mov = &instrs[4 + pair * 2];
            let img = &instrs[5 + pair * 2];
            assert_eq!(mov.opcode, Opcode::SMovB32);
            assert_eq!(mov.dst, Operand::Special(SpecialReg::Exec));
            assert_eq!(mov.src[0], Operand::ImmI32(*mask));
            assert_eq!(img.opcode, Opcode::ImageSample);
            assert_eq!(img.dst, vaddr);
            assert_eq!(img.src[0], vaddr);
            assert_eq!(img.aux[0], FS_IMAGE_SRD_SGPR); // srsrc = s8
            assert_eq!(img.aux[1], FS_SAMPLER_SRD_SGPR); // ssamp = s0
            assert_eq!(img.aux[2], 0xF); // dmask RGBA
            assert_eq!(img.aux[3], 0); // vdata = result_base
            // reserve=false adds no src declarations past src[0].
            assert_eq!(img.src[1], Operand::None);
        }
        // The exec restore and the result waitcnt.
        assert_eq!(instrs[12].opcode, Opcode::SMovB32);
        assert_eq!(instrs[12].dst, Operand::Special(SpecialReg::Exec));
        assert_eq!(
            instrs[12].src[0],
            Operand::Fixed {
                phys: FS_MIMG_PROBE_SGPR,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(instrs[13].opcode, Opcode::SWaitcnt);
        assert_eq!(instrs[13].aux[0], 0);
        // SAFETY: the key is a 'static str, the lock still guards the window, and
        // the std::env-only reasoning of the set_var above applies.
        unsafe {
            std::env::remove_var("LG1XX_FS_MIMG_EXEC");
        }
    }

    #[test]
    fn emit_fs_mimg_group_reserve_declares_the_result_lanes() {
        // reserve=true (the multi-tex path) declares each image_sample's result
        // lane and the first two v0/v1 as Fixed sources for RA precolouring, the
        // C++ (lg1xx_aco_isel.cpp:1725-1731). Zero encoding impact, the assembler reads
        // only dst and aux. Dropping the declarations leaves src[1] None and fails
        // the assertions. The instruction count is identical to reserve=false.
        let _lock = lock_env_knobs();
        // SAFETY: the key and value are 'static strs. ENV_KNOB_LOCK serializes
        // this mutation against the knob tests, and this pure-Rust test process
        // reaches the environment only through std::env.
        unsafe {
            std::env::set_var("LG1XX_FS_MIMG_EXEC", "1");
        }
        let mut c = ctx_with_block();
        let vaddr = Operand::Fixed {
            phys: 2,
            class: RegClass::Vgpr,
        };
        c.emit_fs_mimg_group(vaddr, 4, true);
        let instrs = &c.prog.blocks[0].instructions;
        assert_eq!(instrs.len(), 14);
        for pair in 0..4 {
            let img = &instrs[5 + pair * 2];
            // Each MIMG claims one result lane at result_base + pair.
            assert_eq!(
                img.src[1],
                Operand::Fixed {
                    phys: 4 + u32::try_from(pair).expect("the pair index fits a u32"),
                    class: RegClass::Vgpr
                }
            );
            // The first two also pin v0 and v1, the deferred-interp spots.
            if pair < 2 {
                assert_eq!(
                    img.src[2 + pair],
                    Operand::Fixed {
                        phys: u32::try_from(pair).expect("the pair index fits a u32"),
                        class: RegClass::Vgpr
                    }
                );
            }
        }
        // The last two MIMG leave src[2] and src[3] unclaimed.
        assert_eq!(instrs[9].src[2], Operand::None);
        assert_eq!(instrs[9].src[3], Operand::None);
        assert_eq!(instrs[11].src[2], Operand::None);
        assert_eq!(instrs[11].src[3], Operand::None);
        // SAFETY: the key is a 'static str, the lock still guards the window, and
        // the std::env-only reasoning of the set_var above applies.
        unsafe {
            std::env::remove_var("LG1XX_FS_MIMG_EXEC");
        }
    }

    #[test]
    fn materialize_tex_const_coord_lands_an_inline_pair() {
        // materialize_tex_const_coord (lg1xx_aco_isel.cpp:1580), the R8 path. Two
        // inline constants move directly with v_mov_b32, the pair lands on two
        // Fixed physical registers at or above v2 so the barycentric v0/v1 stay
        // reserved. Dropping the next_vgpr raise lets the pair land on v0/v1 and
        // fails the base assertion.
        let mut c = ctx_with_block();
        let (u, v) = c
            .materialize_tex_const_coord(0x3f80_0000, 0x4000_0000)
            .expect("the inline pair materializes");
        assert_eq!(
            u,
            Operand::Fixed {
                phys: FS_INTERP_RESULT_VGPR,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            v,
            Operand::Fixed {
                phys: FS_INTERP_RESULT_VGPR + 1,
                class: RegClass::Vgpr
            }
        );
        let instrs = &c.prog.blocks[0].instructions;
        assert_eq!(instrs.len(), 2);
        assert_eq!(instrs[0].opcode, Opcode::VMovB32);
        assert_eq!(instrs[0].dst, u);
        assert_eq!(instrs[0].src[0], const_operand(0x3f80_0000));
        assert_eq!(instrs[1].dst, v);
        assert_eq!(instrs[1].src[0], const_operand(0x4000_0000));
        assert_eq!(c.next_vgpr, FS_INTERP_RESULT_VGPR + 2);
    }

    #[test]
    fn materialize_tex_const_coord_zero_and_non_inline_use_sgpr() {
        // An inline 0 (an inline 0x80 in src0 is illegal) and a non-inline constant
        // go through s_mov_b32 (the SOP1 literal) plus v_mov_b32 v, s, the C++
        // (lg1xx_aco_isel.cpp:1596). Treating a zero as inline emits a v_mov imm
        // and fails the SGPR source assertion.
        let mut c = ctx_with_block();
        // 0x4049_0fdb is the float 1.25f, a non-inline constant, and 0 is the
        // zero the inline path must reject.
        let (u, v) = c
            .materialize_tex_const_coord(0, 0x4049_0fdb)
            .expect("the zero and non-inline pair materializes");
        let instrs = &c.prog.blocks[0].instructions;
        // Each source materializes its SGPR before the v_mov reads it, so the
        // stream interleaves s_mov, v_mov, s_mov, v_mov.
        assert_eq!(instrs.len(), 4);
        assert_eq!(instrs[0].opcode, Opcode::SMovB32); // materialize 0 to an SGPR
        assert_eq!(instrs[1].opcode, Opcode::VMovB32); // u <- that SGPR
        assert_eq!(instrs[1].dst, u);
        assert!(matches!(
            instrs[1].src[0],
            Operand::Temp {
                class: RegClass::Sgpr,
                ..
            }
        ));
        assert_eq!(instrs[2].opcode, Opcode::SMovB32); // materialize 1.25f
        assert_eq!(instrs[3].opcode, Opcode::VMovB32); // v <- that SGPR
        assert_eq!(instrs[3].dst, v);
        assert!(matches!(
            instrs[3].src[0],
            Operand::Temp {
                class: RegClass::Sgpr,
                ..
            }
        ));
    }

    #[test]
    fn materialize_tex_const_coord_rejects_on_overflow() {
        // A register bound reached returns None, the C++ "spill unsupported"
        // (lg1xx_aco_isel.cpp:1587). Seeding next_vgpr at MAX_REGS-1 makes base
        // MAX_REGS-1 and base+1 MAX_REGS, past the bound. Dropping the bound check
        // returns Some and fails the None assertion.
        let mut c = ctx_with_block();
        c.next_vgpr = MAX_REGS - 1;
        assert!(
            c.materialize_tex_const_coord(0x3f80_0000, 0x4000_0000)
                .is_none()
        );
    }

    #[test]
    fn resolve_interp_def_reads_an_interp_directly() {
        // resolve_interp_def (lg1xx_aco_isel.cpp:879) bottoms out at a
        // load_interpolated_input def and returns it unchanged. A load_const has
        // no interp chain and rejects. Dropping the intrinsic arm returns None and
        // fails the Some assertion.
        let intr = load_interpolated_input_fixture(0, 0);
        let def = std::ptr::from_mut(&mut intr.def);
        // SAFETY: the fixture leaks, so the def pointer stays valid.
        let got = unsafe { resolve_interp_def(&*def, 0) };
        assert_eq!(got.map(std::ptr::from_ref), Some(def.cast_const()));
        let lc = load_const_fixture(&[0x1111_1111]);
        let lc_def = std::ptr::from_mut(&mut lc.def);
        // SAFETY: the fixture leaks, so the def pointer stays valid.
        assert!(unsafe { resolve_interp_def(&*lc_def, 0) }.is_none());
    }

    #[test]
    fn resolve_interp_def_follows_a_vec2_pack() {
        // A vec2 coord packs two load_interpolated_input defs, resolve_interp_def
        // recurses into src[comp] with the source's swizzle and bottoms out at the
        // interp (lg1xx_aco_isel.cpp:908). Dropping the vecN arm returns None and
        // fails the Some assertions.
        let lo = load_interpolated_input_fixture(0, 0);
        let hi = load_interpolated_input_fixture(0, 1);
        let lo_def = std::ptr::from_mut(&mut lo.def);
        let hi_def = std::ptr::from_mut(&mut hi.def);
        let pack = alu_vec_fixture(nir_op_nir_op_vec2, &[lo_def, hi_def], 0);
        let pack_def = std::ptr::from_mut(&mut pack.def);
        // SAFETY: the fixtures leak, so the def pointers stay valid.
        let resolved_lo = unsafe { resolve_interp_def(&*pack_def, 0) };
        // SAFETY: the fixtures leak, so the def pointers stay valid.
        let resolved_hi = unsafe { resolve_interp_def(&*pack_def, 1) };
        assert_eq!(
            resolved_lo.map(std::ptr::from_ref),
            Some(lo_def.cast_const())
        );
        assert_eq!(
            resolved_hi.map(std::ptr::from_ref),
            Some(hi_def.cast_const())
        );
    }

    #[test]
    fn resolve_interp_def_rejects_a_const_pack() {
        // A vec2 of load_consts has no interp chain, the recursion bottoms out at a
        // load_const and rejects (lg1xx_aco_isel.cpp:901). Following a const pack as
        // an interp chain returns Some and fails the None assertion.
        let one = load_const_fixture(&[0x1111_1111]);
        let two = load_const_fixture(&[0x2222_2222]);
        let const_pack = alu_vec_fixture(
            nir_op_nir_op_vec2,
            &[
                std::ptr::from_mut(&mut one.def),
                std::ptr::from_mut(&mut two.def),
            ],
            0,
        );
        let const_pack_def = std::ptr::from_mut(&mut const_pack.def);
        // SAFETY: the fixture leaks, so the def pointer stays valid.
        assert!(unsafe { resolve_interp_def(&*const_pack_def, 0) }.is_none());
    }

    #[test]
    fn resolve_interp_def_follows_a_mov_swizzle() {
        // A mov repacks one source, resolve_interp_def reads src[0] and recurses
        // with swizzle[comp] (lg1xx_aco_isel.cpp:918). A mov over an interp
        // resolves to that interp. Dropping the mov arm returns None and fails the
        // Some assertion.
        let interp = load_interpolated_input_fixture(0, 0);
        let interp_def = std::ptr::from_mut(&mut interp.def);
        let mov = alu_vec_fixture(nir_op_nir_op_mov, &[interp_def], 0);
        let mov_def = std::ptr::from_mut(&mut mov.def);
        // SAFETY: the fixtures leak, so the def pointers stay valid.
        let got = unsafe { resolve_interp_def(&*mov_def, 0) };
        assert_eq!(got.map(std::ptr::from_ref), Some(interp_def.cast_const()));
    }

    #[test]
    fn resolve_interp_def_rejects_an_out_of_range_component() {
        // A vec2 has two inputs, component 2 is past the bound the enum-position
        // count gives (lg1xx_aco_isel.cpp:908), so it rejects before the recursion.
        // An off-by-one count (vec2 reading three inputs) reads src[2] out of the
        // two-element array and fails the None assertion.
        let u = load_interpolated_input_fixture(0, 0);
        let v = load_interpolated_input_fixture(0, 1);
        let u_def = std::ptr::from_mut(&mut u.def);
        let v_def = std::ptr::from_mut(&mut v.def);
        let vec2 = alu_vec_fixture(nir_op_nir_op_vec2, &[u_def, v_def], 0);
        let vec2_def = std::ptr::from_mut(&mut vec2.def);
        // SAFETY: the fixtures leak, so the def pointer stays valid.
        assert!(unsafe { resolve_interp_def(&*vec2_def, 2) }.is_none());
    }

    #[test]
    fn resolve_interp_def_reads_a_flat_load_under_the_interp_knob() {
        // A flat load_input resolves only under the interp knob, the C++
        // (lg1xx_aco_isel.cpp:895-896). The default is Interp, so this test holds
        // ENV_KNOB_LOCK and clears the knob to pin it. Dropping the load_input
        // carve-out returns None and fails the Some assertion.
        let _lock = lock_env_knobs();
        // SAFETY: the key is a 'static str. ENV_KNOB_LOCK serializes this mutation
        // against the knob-flipping tests, and this pure-Rust test process reaches
        // the environment only through std::env.
        unsafe {
            std::env::remove_var("LG1XX_FS_FLAT_INTERP");
        }
        let flat = load_input_fixture(0, 0);
        let flat_def = std::ptr::from_mut(&mut flat.def);
        // SAFETY: the fixture leaks, so the def pointer stays valid.
        let got = unsafe { resolve_interp_def(&*flat_def, 0) };
        assert_eq!(got.map(std::ptr::from_ref), Some(flat_def.cast_const()));
    }

    #[test]
    fn is_tex_coord_matches_the_registered_defs() {
        // is_tex_coord (lg1xx_aco_isel.cpp:924) compares the def against the
        // registered tex_coord_defs by address. An unregistered def is not a coord.
        // Returning true unconditionally fails the false assertion.
        let mut c = ctx_with_block();
        let a = load_interpolated_input_fixture(0, 0);
        let b = load_interpolated_input_fixture(0, 1);
        let a_def = std::ptr::from_mut(&mut a.def);
        let b_def = std::ptr::from_mut(&mut b.def);
        c.tex_coord_defs.push(a_def);
        // SAFETY: the fixtures leak, so the def pointers stay valid.
        assert!(is_tex_coord(&c, unsafe { &*a_def }));
        // SAFETY: the fixtures leak, so the def pointers stay valid.
        assert!(!is_tex_coord(&c, unsafe { &*b_def }));
    }

    #[test]
    fn val_entry_operand_reads_fixed_and_temp() {
        // val_entry_operand (lg1xx_aco_isel.cpp:704) adds the component past the
        // entry's register, a Fixed entry becomes Operand::Fixed and an SSA temp
        // entry Operand::Temp. Flipping the fixed flag swaps the variant and fails.
        let fixed = ValEntry {
            def: std::ptr::null(),
            temp: 2,
            reg_class: RegClass::Vgpr,
            fixed: true,
        };
        let temp = ValEntry {
            def: std::ptr::null(),
            temp: 3,
            reg_class: RegClass::Vgpr,
            fixed: false,
        };
        assert_eq!(
            val_entry_operand(&fixed, 0),
            Operand::Fixed {
                phys: 2,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            val_entry_operand(&fixed, 2),
            Operand::Fixed {
                phys: 4,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            val_entry_operand(&temp, 1),
            Operand::Temp {
                id: 4,
                class: RegClass::Vgpr
            }
        );
    }

    #[test]
    fn emit_tex_rejects_bias_and_lod() {
        // R3-B: txb (bias) and txl (explicit lod) have no isel path, the default
        // rejects them (lg1xx_aco_isel.cpp:1763), and so does a txd, which has no
        // coord path in this slice. The coord is a real constant so dropping the
        // reject emits an MIMG and returns Ok, a clean failure of the Err assertion,
        // rather than reading a null coord.
        let mut c = ctx_with_block();
        c.is_fs = true;
        let coord = load_const_fixture(&[0x3f80_0000, 0x3f00_0000]);
        let coord_def = std::ptr::from_mut(&mut coord.def);
        let txb = tex_coord_fixture(nir_texop_nir_texop_txb, coord_def);
        assert_eq!(
            c.emit_tex(txb),
            Err(Select::UnsupportedTexOp(nir_texop_nir_texop_txb))
        );
        let txl = tex_coord_fixture(nir_texop_nir_texop_txl, coord_def);
        assert_eq!(
            c.emit_tex(txl),
            Err(Select::UnsupportedTexOp(nir_texop_nir_texop_txl))
        );
        let txd = tex_fixture(nir_texop_nir_texop_txd);
        assert_eq!(
            c.emit_tex(txd),
            Err(Select::UnsupportedTexOp(nir_texop_nir_texop_txd))
        );
        assert_eq!(c.prog.blocks[0].instructions.len(), 0);
    }

    #[test]
    fn emit_tex_rejects_a_vs_tex_under_vtf() {
        // The C++ emit_tex branches to the VTF MIMG path under vs_vtf_on
        // (lg1xx_aco_isel.cpp:1802), a branch this port has not landed. A VS
        // texture sample under the VTF knob must reject instead of falling
        // through to the FS path, whose WQM epilogue, quad unroll and FS SRD
        // offsets are wrong for a vertex stage. The coord is a real constant so
        // dropping the reject emits an MIMG and returns Ok, a clean failure of
        // the Err assertion.
        let mut c = ctx_with_block();
        c.vs_vtf_on = true;
        let coord = load_const_fixture(&[0x3f80_0000, 0x3f00_0000]);
        let coord_def = std::ptr::from_mut(&mut coord.def);
        let tex = tex_coord_fixture(nir_texop_nir_texop_tex, coord_def);
        assert_eq!(c.emit_tex(tex), Err(Select::VsVtfNotLanded));
        assert_eq!(c.prog.blocks[0].instructions.len(), 0);
    }

    #[test]
    fn emit_tex_emits_the_mimg_group_and_registers_the_def() {
        // The FS single-unit emit_tex (lg1xx_aco_isel.cpp:1748) with a constant
        // coord: resolve_tex_coord materializes the u,v pair, emit_fs_srd loads the
        // unit-0 SRD, emit_fs_mimg_group runs once behind fs_mimg_ready, and the tex
        // def registers as a Fixed ValEntry at result_base, v0 with no deferred
        // interp. Dropping the MIMG group or the registration fails the assertions.
        let mut c = ctx_with_block();
        c.is_fs = true;
        let coord = load_const_fixture(&[0x3f80_0000, 0x3f00_0000]);
        let coord_def = std::ptr::from_mut(&mut coord.def);
        let tex = tex_coord_fixture(nir_texop_nir_texop_tex, coord_def);
        assert_eq!(c.emit_tex(tex), Ok(()));
        assert!(c.fs_srd_ready);
        assert!(c.fs_mimg_ready);
        // The four MIMG image samples, the quad unroll, and the SRD content loads.
        let block = &c.prog.blocks[0].instructions;
        assert_eq!(
            block
                .iter()
                .filter(|i| i.opcode == Opcode::ImageSample)
                .count(),
            4
        );
        assert!(block.iter().any(|i| i.opcode == Opcode::SLoadDwordx8));
        assert!(block.iter().any(|i| i.opcode == Opcode::SLoadDwordx4));
        // The tex def registers as a Fixed ValEntry at result_base 0.
        assert_eq!(c.vals.len(), 1);
        assert!(c.vals[0].fixed);
        assert_eq!(c.vals[0].temp, 0);
        assert_eq!(c.vals[0].reg_class, RegClass::Vgpr);
        assert!(std::ptr::eq(c.vals[0].def, std::ptr::from_ref(&tex.def)));
    }

    #[test]
    fn emit_tex_result_base_is_v0_without_a_deferred_interp() {
        // Without a deferred interp the MIMG result lands on v0, the m3q
        // single-texture path (lg1xx_aco_isel.cpp:1861-1867). Seeding next_vgpr at 3
        // still, the const coord materializes to temp 3 but result_base is 0.
        // Collapsing result_base to the coord base always fails this.
        let mut c = ctx_with_block();
        c.is_fs = true;
        c.next_vgpr = 3;
        let coord = load_const_fixture(&[0x3f80_0000, 0x3f00_0000]);
        let coord_def = std::ptr::from_mut(&mut coord.def);
        let tex = tex_coord_fixture(nir_texop_nir_texop_tex, coord_def);
        assert_eq!(c.emit_tex(tex), Ok(()));
        assert_eq!(c.vals[0].temp, 0);
        assert!(c.pending_interps.is_empty());
    }

    #[test]
    fn emit_tex_result_base_keeps_v0_v1_for_a_deferred_interp() {
        // A fully-deferred interp (a diffuse) pending sends the MIMG result to the
        // coord base instead of v0, keeping v0/v1 for the post-MIMG diffuse (the
        // C++ result_base logic, lg1xx_aco_isel.cpp:1861-1867). Seeding next_vgpr at 3
        // makes the const coord materialize to temp 3, so result_base is 3 with a
        // deferred interp. Collapsing the two to always-0 fails this.
        let mut c = ctx_with_block();
        c.is_fs = true;
        c.next_vgpr = 3;
        c.pending_interps.push(PendingInterp {
            def: std::ptr::null(),
            attr: 0,
            chan: 0,
            phys: 0,
            p1_emitted: false,
        });
        let coord = load_const_fixture(&[0x3f80_0000, 0x3f00_0000]);
        let coord_def = std::ptr::from_mut(&mut coord.def);
        let tex = tex_coord_fixture(nir_texop_nir_texop_tex, coord_def);
        assert_eq!(c.emit_tex(tex), Ok(()));
        // result_base is the coord base 3, not v0, and the deferred interp stays.
        assert_eq!(c.vals[0].temp, 3);
        assert_eq!(c.pending_interps.len(), 1);
        assert!(!c.pending_interps[0].p1_emitted);
    }

    #[test]
    fn fs_wqm_prologue_emits_for_an_fs_with_a_tex() {
        // The WQM prologue (lg1xx_aco_isel.cpp:3791) saves exec with s_mov_b64 then
        // enters whole-quad mode with s_wqm_b64, and under the UBO fix (default on)
        // it emits only when the FS has a nir_tex. This pins the default knobs and
        // builds an FS with a tex. Dropping the prologue emits nothing and fails the
        // count.
        let _lock = lock_env_knobs();
        // The knob vars are process-global, this clears the three the WQM prologue
        // and the MIMG exec read so the test pins the default. ENV_KNOB_LOCK
        // serializes the mutation against the knob tests.
        for key in [
            "LG1XX_FS_UBO_FIX",
            "LG1XX_FS_MIMG_EXEC",
            "LG1XX_FS_WQM_PROLOGUE",
        ] {
            // SAFETY: the key is a 'static str. ENV_KNOB_LOCK serializes this
            // mutation against the knob tests, and this pure-Rust test process
            // reaches the environment only through std::env.
            unsafe {
                std::env::remove_var(key);
            }
        }
        let (_shader, impl_) = entrypoint_shader();
        let b = block();
        let tex = tex_fixture(nir_texop_nir_texop_tex);
        wire_forward(&mut b.instr_list, &mut [&mut tex.instr.node]);
        wire_forward(&mut impl_.body, &mut [&mut b.cf_node.node]);
        let mut c = ctx_with_block();
        c.fs_wqm_prologue(impl_);
        let instrs = &c.prog.blocks[0].instructions;
        assert_eq!(instrs.len(), 2);
        assert_eq!(instrs[0].opcode, Opcode::SMovB64);
        // The exec save lands in the SGPR pair the MIMG exec knob picks, s[62:63]
        // under the default (the UBO fix on), src is exec.
        assert_eq!(
            instrs[0].dst,
            Operand::Fixed {
                phys: FS_EXEC_SAVE_HI_SGPR,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(instrs[0].src[0], Operand::Special(SpecialReg::Exec));
        assert_eq!(instrs[1].opcode, Opcode::SWqmB64);
        assert_eq!(instrs[1].dst, Operand::Special(SpecialReg::Exec));
    }

    #[test]
    fn fs_wqm_prologue_skips_a_texless_fs_under_the_ubo_fix() {
        // Under the UBO fix (default on) the WQM prologue is conditional, it emits
        // only when the FS has a nir_tex (lg1xx_aco_isel.cpp:3799-3805). A texless FS
        // emits nothing, matching the closed no-MIMG conditionals FS that has none.
        // Dropping the fs_has_tex gate emits the prologue for a texless FS and fails
        // the count.
        let _lock = lock_env_knobs();
        // The knob vars are process-global, this clears the three the WQM prologue
        // and the MIMG exec read so the test pins the default. ENV_KNOB_LOCK
        // serializes the mutation against the knob tests.
        for key in [
            "LG1XX_FS_UBO_FIX",
            "LG1XX_FS_MIMG_EXEC",
            "LG1XX_FS_WQM_PROLOGUE",
        ] {
            // SAFETY: the key is a 'static str. ENV_KNOB_LOCK serializes this
            // mutation against the knob tests, and this pure-Rust test process
            // reaches the environment only through std::env.
            unsafe {
                std::env::remove_var(key);
            }
        }
        let (_shader, impl_) = entrypoint_shader();
        let b = block();
        let lc = load_const_fixture(&[0x1111_1111]);
        wire_forward(&mut b.instr_list, &mut [&mut lc.instr.node]);
        wire_forward(&mut impl_.body, &mut [&mut b.cf_node.node]);
        let mut c = ctx_with_block();
        c.fs_wqm_prologue(impl_);
        assert_eq!(c.prog.blocks[0].instructions.len(), 0);
    }

    #[test]
    fn fs_textured_interp_prologue_lands_m0_and_srd() {
        // The textured/interp prologue (lg1xx_aco_isel.cpp:3826): an FS block with a
        // load_interpolated_input emits m0, and with a nir_tex emits the unit-0 SRD
        // content load and sets fs_has_tex, m0 landing before the SRD. Dropping the
        // m0 or SRD emission fails the count and order assertions.
        let _lock = lock_env_knobs();
        // SAFETY: the key is a 'static str. ENV_KNOB_LOCK serializes this mutation
        // against the knob tests, and this pure-Rust test process reaches the
        // environment only through std::env.
        unsafe {
            std::env::remove_var("LG1XX_FS_FLAT_INTERP");
        }
        let b = block();
        let interp = load_interpolated_input_fixture(0, 0);
        let coord = load_const_fixture(&[0x3f80_0000, 0x3f00_0000]);
        let coord_def = std::ptr::from_mut(&mut coord.def);
        let tex = tex_coord_fixture(nir_texop_nir_texop_tex, coord_def);
        wire_forward(
            &mut b.instr_list,
            &mut [&mut interp.instr.node, &mut tex.instr.node],
        );
        let mut c = ctx_with_block();
        c.fs_textured_interp_prologue(b);
        assert!(c.fs_has_tex);
        let instrs = &c.prog.blocks[0].instructions;
        // m0 (s_mov_b32 m0, s9) then the SRD pair, m0 before the SRD.
        assert_eq!(instrs.len(), 3);
        assert_eq!(instrs[0].opcode, Opcode::SMovB32);
        assert_eq!(instrs[0].dst, Operand::Special(SpecialReg::M0));
        assert_eq!(instrs[1].opcode, Opcode::SLoadDwordx8);
        assert_eq!(instrs[2].opcode, Opcode::SLoadDwordx4);
    }

    #[test]
    fn fs_textured_interp_prologue_registers_the_coord_interps() {
        // The prologue registers the texture coord interp defs into tex_coord_defs
        // through resolve_interp_def, which follows the vec2 pack to the two
        // load_interpolated_input sources (lg1xx_aco_isel.cpp:3856-3862). Dropping the
        // registration leaves tex_coord_defs empty and is_tex_coord fails.
        let _lock = lock_env_knobs();
        // SAFETY: the key is a 'static str. ENV_KNOB_LOCK serializes this mutation
        // against the knob tests, and this pure-Rust test process reaches the
        // environment only through std::env.
        unsafe {
            std::env::remove_var("LG1XX_FS_FLAT_INTERP");
        }
        let b = block();
        let lo = load_interpolated_input_fixture(0, 0);
        let hi = load_interpolated_input_fixture(0, 1);
        let lo_def = std::ptr::from_mut(&mut lo.def);
        let hi_def = std::ptr::from_mut(&mut hi.def);
        let coord = alu_vec_fixture(nir_op_nir_op_vec2, &[lo_def, hi_def], 0);
        let coord_def = std::ptr::from_mut(&mut coord.def);
        let tex = tex_coord_fixture(nir_texop_nir_texop_tex, coord_def);
        wire_forward(&mut b.instr_list, &mut [&mut tex.instr.node]);
        let mut c = ctx_with_block();
        c.fs_textured_interp_prologue(b);
        assert_eq!(c.tex_coord_defs.len(), 2);
        // SAFETY: the fixtures leak, so the def pointers stay valid.
        assert!(is_tex_coord(&c, unsafe { &*lo_def }));
        // SAFETY: the fixtures leak, so the def pointers stay valid.
        assert!(is_tex_coord(&c, unsafe { &*hi_def }));
    }

    #[test]
    fn emit_interp_defers_a_diffuse_in_a_textured_fs() {
        // In a textured FS an interp that is not a texture coord is a diffuse, fully
        // deferred past the WQM epilogue and the MIMG (lg1xx_aco_isel.cpp:976): it
        // takes phys 0, p1_emitted false, and emits no p1 now. A texture coord stays
        // eager. Dropping the deferral emits a p1 on v2 and fails the assertions.
        let mut c = ctx_with_block();
        c.is_fs = true;
        c.fs_has_tex = true;
        let diffuse = load_interpolated_input_fixture(3, 1);
        assert_eq!(select_intrinsic(&mut c, diffuse), Ok(()));
        // m0 only, no p1, the pending interp deferred on phys 0.
        let instrs = &c.prog.blocks[0].instructions;
        assert_eq!(instrs.len(), 1);
        assert_eq!(instrs[0].opcode, Opcode::SMovB32);
        assert_eq!(instrs[0].dst, Operand::Special(SpecialReg::M0));
        assert_eq!(c.pending_interps.len(), 1);
        assert!(!c.pending_interps[0].p1_emitted);
        assert_eq!(c.pending_interps[0].phys, 0);
        // A texture coord stays eager even in a textured FS.
        let mut c2 = ctx_with_block();
        c2.is_fs = true;
        c2.fs_has_tex = true;
        let coord = load_interpolated_input_fixture(0, 0);
        let coord_def = std::ptr::from_mut(&mut coord.def);
        c2.tex_coord_defs.push(coord_def);
        assert_eq!(select_intrinsic(&mut c2, coord), Ok(()));
        // m0 + p1, eager on v2.
        let instrs2 = &c2.prog.blocks[0].instructions;
        assert_eq!(instrs2.len(), 2);
        assert_eq!(instrs2[1].opcode, Opcode::InterpP1);
        assert!(c2.pending_interps[0].p1_emitted);
    }

    #[test]
    fn resolve_vgpr_operand_emits_a_deferred_p1_at_the_consumer() {
        // A fully-deferred interp (a diffuse) emits its p1 when its consumer
        // resolves it, after the MIMG for the textured path (lg1xx_aco_isel.cpp:1501).
        // Seeding a deferred pending interp and resolving its def emits the p1 now
        // and flips p1_emitted. A textured FS leaves p2 pending. Dropping the
        // consumer emit leaves the p1 out and fails.
        let mut c = ctx_with_block();
        c.is_fs = true;
        c.fs_has_tex = true;
        let diffuse = load_interpolated_input_fixture(3, 1);
        let diffuse_def = std::ptr::from_mut(&mut diffuse.def);
        c.pending_interps.push(PendingInterp {
            def: diffuse_def,
            attr: 3,
            chan: 1,
            phys: 0,
            p1_emitted: false,
        });
        c.vals.push(ValEntry {
            def: diffuse_def,
            temp: 0,
            reg_class: RegClass::Vgpr,
            fixed: true,
        });
        // SAFETY: the fixture leaks, so the def pointer stays valid.
        let op = c.resolve_vgpr_operand(unsafe { &*diffuse_def }, 0);
        assert_eq!(
            op,
            Some(Operand::Fixed {
                phys: 0,
                class: RegClass::Vgpr
            })
        );
        // The p1 was emitted with the pending entry's attr and chan, the p2 stays.
        let block = &c.prog.blocks[0].instructions;
        assert_eq!(
            block
                .iter()
                .filter(|i| i.opcode == Opcode::InterpP1)
                .count(),
            1
        );
        assert_eq!(
            block
                .iter()
                .filter(|i| i.opcode == Opcode::InterpP2)
                .count(),
            0
        );
        assert!(c.pending_interps[0].p1_emitted);
    }

    #[test]
    fn resolve_vgpr_operand_flushes_p2_in_a_non_textured_fs() {
        // A non-textured FS keeps the historical order, flushing p2 at the consumer
        // so the J term is live before it (lg1xx_aco_isel.cpp:1513). Seeding an eager
        // pending interp (p1 out) in a non-textured FS and resolving its def emits
        // the p2 and consumes the entry. Dropping the flush leaves it out and fails.
        let mut c = ctx_with_block();
        c.is_fs = true;
        c.fs_has_tex = false;
        let interp = load_interpolated_input_fixture(0, 0);
        let interp_def = std::ptr::from_mut(&mut interp.def);
        c.pending_interps.push(PendingInterp {
            def: interp_def,
            attr: 0,
            chan: 0,
            phys: 2,
            p1_emitted: true,
        });
        c.vals.push(ValEntry {
            def: interp_def,
            temp: 2,
            reg_class: RegClass::Vgpr,
            fixed: true,
        });
        // SAFETY: the fixture leaks, so the def pointer stays valid.
        let op = c.resolve_vgpr_operand(unsafe { &*interp_def }, 0);
        assert_eq!(
            op,
            Some(Operand::Fixed {
                phys: 2,
                class: RegClass::Vgpr
            })
        );
        // The p2 was emitted and the pending consumed.
        let block = &c.prog.blocks[0].instructions;
        assert_eq!(
            block
                .iter()
                .filter(|i| i.opcode == Opcode::InterpP2)
                .count(),
            1
        );
        assert!(c.pending_interps.is_empty());
    }

    #[test]
    fn fs_flat_mode_from_value_matches_the_cpp_parse() {
        // The pure parse of LG1XX_FS_FLAT_INTERP, the C++ lg1xx_fs_flat_mode
        // (lg1xx_aco_isel.cpp:856): unset and empty are the default Interp, a
        // leading '0' is the Legacy escape valve, the whole string "reject" is
        // Reject, and any other value is Interp. The leading-'0' and "reject"
        // conditions are mutually exclusive, a value cannot both start with '0'
        // and equal "reject", so their order changes no result. The negative
        // control is dropping the leading-'0' check, which makes "0" read Interp
        // and fails the Some(b"0") assertion.
        assert_eq!(fs_flat_mode_from_value(None), FsFlatMode::Interp);
        assert_eq!(fs_flat_mode_from_value(Some(b"")), FsFlatMode::Interp);
        assert_eq!(fs_flat_mode_from_value(Some(b"0")), FsFlatMode::Legacy);
        assert_eq!(fs_flat_mode_from_value(Some(b"01")), FsFlatMode::Legacy);
        assert_eq!(
            fs_flat_mode_from_value(Some(b"0reject")),
            FsFlatMode::Legacy
        );
        assert_eq!(fs_flat_mode_from_value(Some(b"reject")), FsFlatMode::Reject);
        assert_eq!(fs_flat_mode_from_value(Some(b"1")), FsFlatMode::Interp);
        assert_eq!(fs_flat_mode_from_value(Some(b"x")), FsFlatMode::Interp);
        // The C++ strcmp is case-sensitive, so a non-lowercase reject is Interp.
        assert_eq!(fs_flat_mode_from_value(Some(b"REJECT")), FsFlatMode::Interp);
    }

    #[test]
    fn select_intrinsic_dispatches_load_interpolated_input() {
        // The select_intrinsic dispatch arm routes load_interpolated_input to
        // emit_interp (lg1xx_aco_isel.cpp:3278). Dropping the arm rejects with
        // UnsupportedIntrinsic and leaves the block empty, failing the Ok and
        // opcode assertions.
        let mut c = ctx_with_block();
        c.is_fs = true;
        let intr = load_interpolated_input_fixture(0, 0);
        assert_eq!(select_intrinsic(&mut c, intr), Ok(()));
        let instrs = &c.prog.blocks[0].instructions;
        assert_eq!(instrs.len(), 2);
        assert_eq!(instrs[1].opcode, Opcode::InterpP1);
    }

    #[test]
    fn select_intrinsic_fetches_a_vs_load_input() {
        // A VS load_input routes through the emit_load_input non-fragment arm
        // to emit_buffer_load (lg1xx_aco_isel.cpp:1415), so the fetch runs and
        // the dest registers as a Fixed VGPR ValEntry at vbase(0) + comp(0) =
        // v0. Dropping the load_input dispatch arm in select_intrinsic would
        // reject with UnsupportedIntrinsic and leave the table empty.
        let mut c = ctx_with_block();
        c.is_fs = false;
        c.vs_attr_bases.push(0);
        c.vs_attr_vbase.push(0);
        c.vs_attr_comps.push(2);
        c.vs_attr_conservative.push(true);
        c.vs_attr_srd.push(0);
        c.vs_attr_vaddr = VS_ATTR_VADDR_DEFAULT;
        let intr = load_input_fixture(0, 0);
        assert_eq!(select_intrinsic(&mut c, intr), Ok(()));
        // The N=1 single-attribute fetch: s_load, v_add, waitcnt, buffer_load,
        // waitcnt, the closed-source vs_text.bin sequence.
        assert_eq!(c.prog.blocks[0].instructions.len(), 5);
        assert_eq!(c.vals.len(), 1);
        assert_eq!(c.vals[0].temp, 0);
        assert!(c.vals[0].fixed);
        assert_eq!(c.vals[0].reg_class, RegClass::Vgpr);
    }

    #[test]
    fn select_alu_skips_vecn() {
        // vec2 through vec4 emit nothing, the operand resolver reads them per
        // component.
        let mut c = Isel::default();
        let v2 = alu_fixture(nir_op_nir_op_vec2);
        let v3 = alu_fixture(nir_op_nir_op_vec3);
        let v4 = alu_fixture(nir_op_nir_op_vec4);
        assert_eq!(select_alu(&mut c, v2), Ok(()));
        assert_eq!(select_alu(&mut c, v3), Ok(()));
        assert_eq!(select_alu(&mut c, v4), Ok(()));
    }

    #[test]
    fn select_alu_rejects_other_ops() {
        // The regular ALU path lowers the single-op mappings, so the ops that
        // still reject are the ones the C++ emit_alu switch has no case for and
        // its default arm rejects (lg1xx_aco_isel.cpp:2859). ineg, 0 - x, has no
        // case. Its one source resolves to an inline constant, so the reject
        // comes from the op arm, not a failed source resolve. Adding an ineg arm
        // makes this emit and the assert fails.
        let mut c = Isel::default();
        let one = load_const_fixture(&[1]);
        let ineg = alu_vec_fixture(nir_op_nir_op_ineg, &[std::ptr::from_mut(&mut one.def)], 0);
        assert_eq!(
            select_alu(&mut c, ineg),
            Err(Select::UnsupportedAluOp(nir_op_nir_op_ineg))
        );
    }

    #[test]
    fn cmp_cond_of_maps_every_compare_op() {
        // The C++ cmp_cond_of switch (lg1xx_aco_isel.cpp:1925): the condition
        // code is the GCN verbatim value (lt=1, eq=2, le=3, gt=4, ne=5, ge=6),
        // and the two flags name the domain. Each NIR compare op and its 32-bit
        // variant map to one tuple. A non-compare op returns None. Dropping any
        // arm returns None and fails the Some assertion for that op.
        let cases: &[(nir_op, (u8, bool, bool))] = &[
            (nir_op_nir_op_flt, (1, false, true)),
            (nir_op_nir_op_flt32, (1, false, true)),
            (nir_op_nir_op_feq, (2, false, true)),
            (nir_op_nir_op_feq32, (2, false, true)),
            (nir_op_nir_op_fneu, (5, false, true)),
            (nir_op_nir_op_fneu32, (5, false, true)),
            (nir_op_nir_op_fge, (6, false, true)),
            (nir_op_nir_op_fge32, (6, false, true)),
            (nir_op_nir_op_ilt, (1, false, false)),
            (nir_op_nir_op_ilt32, (1, false, false)),
            (nir_op_nir_op_ieq, (2, true, false)),
            (nir_op_nir_op_ieq32, (2, true, false)),
            (nir_op_nir_op_ine, (5, true, false)),
            (nir_op_nir_op_ine32, (5, true, false)),
            (nir_op_nir_op_ige, (6, false, false)),
            (nir_op_nir_op_ige32, (6, false, false)),
            (nir_op_nir_op_ult, (1, true, false)),
            (nir_op_nir_op_ult32, (1, true, false)),
            (nir_op_nir_op_uge, (6, true, false)),
            (nir_op_nir_op_uge32, (6, true, false)),
        ];
        for &(op, want) in cases {
            assert_eq!(cmp_cond_of(op), Some(want), "op {op}");
        }
        assert_eq!(cmp_cond_of(nir_op_nir_op_fadd), None);
        assert_eq!(cmp_cond_of(nir_op_nir_op_mov), None);
    }

    #[test]
    fn swap_cond_swaps_the_ordered_pairs() {
        // VOPC swaps lt<->gt and le<->ge, eq and ne are symmetric, the C++
        // swap_cond (lg1xx_aco_isel.cpp:1942). A wrong mapping would flip the
        // comparison direction when normalize_cmp_src0 moves a register to src0.
        assert_eq!(swap_cond(1), 4); // lt -> gt
        assert_eq!(swap_cond(3), 6); // le -> ge
        assert_eq!(swap_cond(4), 1); // gt -> lt
        assert_eq!(swap_cond(6), 3); // ge -> le
        assert_eq!(swap_cond(2), 2); // eq symmetric
        assert_eq!(swap_cond(5), 5); // ne symmetric
    }

    #[test]
    fn normalize_cmp_src0_moves_a_register_to_src0() {
        // The phaseR rule that an inline 0x80 in src0 is skipped by hardware, so
        // a register operand goes to src0 and an inline constant to src1, the
        // C++ normalize_cmp_src0 (lg1xx_aco_isel.cpp:1959). Swapping the
        // operands swaps the condition code.
        let reg = Operand::Temp {
            id: 3,
            class: RegClass::Sgpr,
        };
        let imm = const_operand(0x3f80_0000); // ImmF32(1.0), not a register
        // A register already in src0 is normalized, no swap, cond unchanged.
        let (mut a, mut b, mut cond) = (reg, imm, 1u8);
        normalize_cmp_src0(&mut a, &mut b, &mut cond);
        assert_eq!(a, reg);
        assert_eq!(b, imm);
        assert_eq!(cond, 1);
        // An immediate in src0 and a register in src1 swaps both, lt -> gt.
        let (mut a, mut b, mut cond) = (imm, reg, 1u8);
        normalize_cmp_src0(&mut a, &mut b, &mut cond);
        assert_eq!(a, reg);
        assert_eq!(b, imm);
        assert_eq!(cond, 4);
        // Two registers never swap, the condition is unchanged.
        let other = Operand::Temp {
            id: 4,
            class: RegClass::Sgpr,
        };
        let (mut a, mut b, mut cond) = (reg, other, 3u8);
        normalize_cmp_src0(&mut a, &mut b, &mut cond);
        assert_eq!(cond, 3);
    }

    #[test]
    fn cmp_domain_maps_the_flags_to_the_three_domain_bytes() {
        // The v_cmp domain byte aux[2]: 0 f32, 1 i32, 2 u32, the C++
        // is_float ? 0 : (is_unsigned ? 2 : 1). cmp_domain is the single owner
        // the deferred and non-deferred call sites share, so this pins all
        // three branches. A flipped mapping would emit the wrong domain and fail
        // the v_cmp domain assertion in the terminate_if test.
        assert_eq!(cmp_domain(true, false), 0); // f32
        assert_eq!(cmp_domain(false, false), 1); // i32
        assert_eq!(cmp_domain(false, true), 2); // u32
        assert_eq!(cmp_domain(true, true), 0); // float wins, the C++ order
    }

    #[test]
    fn sole_cond_consumer_finds_a_terminate_if_consumer() {
        // A compare whose sole use is a terminate_if src[0] defers to it, the
        // C++ sole_cond_consumer (lg1xx_aco_isel.cpp:2046). The use list wires
        // the terminate_if condition source into the compare def, and the
        // recovered consumer is the terminate_if instruction.
        let one = load_const_fixture(&[0x3f80_0000]);
        let two = load_const_fixture(&[0x4000_0000]);
        let cmp = alu_vec_fixture(
            nir_op_nir_op_flt,
            &[
                std::ptr::from_mut(&mut one.def),
                std::ptr::from_mut(&mut two.def),
            ],
            0,
        );
        let ti = terminate_if_fixture(std::ptr::from_mut(&mut cmp.def));
        wire_uses(&mut cmp.def, &mut [intrinsic_src_ref(ti, 0)]);
        let got = sole_cond_consumer(&cmp.def);
        let expected = std::ptr::from_mut(ti).cast::<nir_instr>();
        assert_eq!(got.map(std::ptr::from_ref), Some(expected.cast_const()));
    }

    #[test]
    fn sole_cond_consumer_finds_a_bcsel_condition_slot() {
        // A compare whose sole use is a bcsel src[0], the condition slot, defers,
        // the C++ sole_cond_consumer bcsel arm (lg1xx_aco_isel.cpp:2058). The
        // bcsel carries the compare as src[0] and two value sources after it.
        let one = load_const_fixture(&[0x3f80_0000]);
        let two = load_const_fixture(&[0x4000_0000]);
        let cmp = alu_vec_fixture(
            nir_op_nir_op_flt,
            &[
                std::ptr::from_mut(&mut one.def),
                std::ptr::from_mut(&mut two.def),
            ],
            0,
        );
        let cmp_def = std::ptr::from_mut(&mut cmp.def);
        let tval = load_const_fixture(&[0x3f80_0000]);
        let fval = load_const_fixture(&[0x4000_0000]);
        let bcsel = alu_vec_fixture(
            nir_op_nir_op_bcsel,
            &[
                cmp_def,
                std::ptr::from_mut(&mut tval.def),
                std::ptr::from_mut(&mut fval.def),
            ],
            0,
        );
        set_alu_parents(bcsel, 3);
        wire_uses(&mut cmp.def, &mut [alu_src_ref(bcsel, 0)]);
        let got = sole_cond_consumer(&cmp.def);
        let expected = std::ptr::from_mut(bcsel).cast::<nir_instr>();
        assert_eq!(got.map(std::ptr::from_ref), Some(expected.cast_const()));
    }

    #[test]
    fn sole_cond_consumer_finds_a_b2f32_condition_slot() {
        // A compare whose sole use is a b2f32 src[0], the condition slot, defers,
        // the C++ sole_cond_consumer b2f32 arm. b2f32 carries one source.
        let one = load_const_fixture(&[0x3f80_0000]);
        let two = load_const_fixture(&[0x4000_0000]);
        let cmp = alu_vec_fixture(
            nir_op_nir_op_flt,
            &[
                std::ptr::from_mut(&mut one.def),
                std::ptr::from_mut(&mut two.def),
            ],
            0,
        );
        let cmp_def = std::ptr::from_mut(&mut cmp.def);
        let b2f32 = alu_vec_fixture(nir_op_nir_op_b2f32, &[cmp_def], 0);
        set_alu_parents(b2f32, 1);
        wire_uses(&mut cmp.def, &mut [alu_src_ref(b2f32, 0)]);
        let got = sole_cond_consumer(&cmp.def);
        let expected = std::ptr::from_mut(b2f32).cast::<nir_instr>();
        assert_eq!(got.map(std::ptr::from_ref), Some(expected.cast_const()));
    }

    #[test]
    fn sole_cond_consumer_rejects_a_second_consumer() {
        // Two consumers: the compare cannot defer, the C++ returns NULL on the
        // second use. Dropping the multi-consumer guard would return the first
        // consumer and fail the None assertion.
        let one = load_const_fixture(&[0x3f80_0000]);
        let two = load_const_fixture(&[0x4000_0000]);
        let cmp = alu_vec_fixture(
            nir_op_nir_op_flt,
            &[
                std::ptr::from_mut(&mut one.def),
                std::ptr::from_mut(&mut two.def),
            ],
            0,
        );
        let cmp_def = std::ptr::from_mut(&mut cmp.def);
        let ti1 = terminate_if_fixture(cmp_def);
        let ti2 = terminate_if_fixture(cmp_def);
        wire_uses(
            &mut cmp.def,
            &mut [intrinsic_src_ref(ti1, 0), intrinsic_src_ref(ti2, 0)],
        );
        assert!(sole_cond_consumer(&cmp.def).is_none());
    }

    #[test]
    fn sole_cond_consumer_rejects_a_non_condition_slot_consumer() {
        // An fadd consumes the compare, but fadd is not a condition-slot op
        // (bcsel, b2f32 or terminate_if), so the compare cannot defer. The
        // fadd source carries its parent so the walk reaches the op check.
        let one = load_const_fixture(&[0x3f80_0000]);
        let two = load_const_fixture(&[0x4000_0000]);
        let cmp = alu_vec_fixture(
            nir_op_nir_op_flt,
            &[
                std::ptr::from_mut(&mut one.def),
                std::ptr::from_mut(&mut two.def),
            ],
            0,
        );
        let cmp_def = std::ptr::from_mut(&mut cmp.def);
        let fadd = alu_vec_fixture(nir_op_nir_op_fadd, &[cmp_def], 0);
        set_alu_parents(fadd, 1);
        wire_uses(&mut cmp.def, &mut [alu_src_ref(fadd, 0)]);
        assert!(sole_cond_consumer(&cmp.def).is_none());
    }

    #[test]
    fn emit_alu_defers_a_compare_whose_sole_consumer_is_terminate_if() {
        // The deferral: a compare whose sole consumer is a terminate_if
        // condition slot is not emitted at its own position, emit_alu records
        // its def and emits nothing. The v_cmp lands at the consumer instead.
        let mut c = ctx_with_block();
        let one = load_const_fixture(&[0x3f80_0000]);
        let two = load_const_fixture(&[0x4000_0000]);
        let cmp = alu_vec_fixture(
            nir_op_nir_op_flt,
            &[
                std::ptr::from_mut(&mut one.def),
                std::ptr::from_mut(&mut two.def),
            ],
            0,
        );
        let ti = terminate_if_fixture(std::ptr::from_mut(&mut cmp.def));
        wire_uses(&mut cmp.def, &mut [intrinsic_src_ref(ti, 0)]);
        assert_eq!(c.emit_alu(cmp), Ok(()));
        assert_eq!(c.prog.blocks[0].instructions.len(), 0);
        assert_eq!(c.deferred_cmp_defs.len(), 1);
        assert!(std::ptr::eq(
            c.deferred_cmp_defs[0],
            std::ptr::from_ref(&cmp.def)
        ));
    }

    #[test]
    fn terminate_if_emits_vcmp_and_s_andn2_for_a_deferred_compare() {
        // The full discard path through the block walk: the compare defers, then
        // the terminate_if emits the deferred v_cmp to VCC adjacent to the kill
        // and the s_andn2_b64 that deactivates the killed lanes, the C++
        // terminate_if arm (lg1xx_aco_isel.cpp:3313). Two instructions, nothing
        // else. Reverting the terminate_if arm or the deferral returns an
        // UnsupportedIntrinsic or a different instruction count.
        let mut c = ctx_with_block();
        let one = load_const_fixture(&[0x3f80_0000]);
        let two = load_const_fixture(&[0x4000_0000]);
        let cmp = alu_vec_fixture(
            nir_op_nir_op_flt,
            &[
                std::ptr::from_mut(&mut one.def),
                std::ptr::from_mut(&mut two.def),
            ],
            0,
        );
        let ti = terminate_if_fixture(std::ptr::from_mut(&mut cmp.def));
        wire_uses(&mut cmp.def, &mut [intrinsic_src_ref(ti, 0)]);
        let b = block();
        wire_forward(
            &mut b.instr_list,
            &mut [&mut cmp.instr.node, &mut ti.instr.node],
        );
        assert_eq!(select_block(&mut c, b, None), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 2);
        assert_eq!(ins[0].opcode, Opcode::VCmp);
        assert_eq!(ins[0].dst, Operand::Special(SpecialReg::Vcc));
        assert_eq!(ins[0].aux[0], 1); // flt: lt condition code
        assert_eq!(ins[0].aux[2], 0); // f32 domain
        assert_eq!(ins[1].opcode, Opcode::SAndn2B64);
        assert_eq!(ins[1].dst, Operand::Special(SpecialReg::Exec));
        assert_eq!(ins[1].src[0], Operand::Special(SpecialReg::Exec));
        assert_eq!(ins[1].src[1], Operand::Special(SpecialReg::Vcc));
    }

    #[test]
    fn emit_alu_emits_a_compare_with_no_consumer_to_a_mask_pair() {
        // A compare with no condition-slot consumer is not deferred, it emits a
        // v_cmp into a fixed even SGPR pair from the mask pool and registers the
        // result, the C++ multi-consumer branch (lg1xx_aco_isel.cpp:2394). The
        // pair base is even by construction, the linear-scan RA does not align
        // width-2 runs.
        let mut c = ctx_with_block();
        let one = load_const_fixture(&[0x3f80_0000]);
        let two = load_const_fixture(&[0x4000_0000]);
        let cmp = alu_vec_fixture(
            nir_op_nir_op_flt,
            &[
                std::ptr::from_mut(&mut one.def),
                std::ptr::from_mut(&mut two.def),
            ],
            0,
        );
        assert_eq!(c.emit_alu(cmp), Ok(()));
        assert_eq!(c.deferred_cmp_defs.len(), 0);
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 1);
        assert_eq!(ins[0].opcode, Opcode::VCmp);
        assert_eq!(
            ins[0].dst,
            Operand::Fixed {
                phys: MASK_PAIR_POOL_BASE,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(c.vals.len(), 1);
        assert!(c.vals[0].fixed);
        assert_eq!(c.vals[0].reg_class, RegClass::Sgpr);
    }

    #[test]
    fn emit_mask_to_vcc_copies_a_cached_sgpr_compare_to_vcc() {
        // The non-deferred emit_mask_to_vcc branch: a condition already cached
        // as an SGPR (a non-deferred compare emitted to a mask pair) copies to
        // VCC with s_mov_b64, the C++ vcc form (lg1xx_aco_isel.cpp:2134). A
        // non-scalar condition would reject, this one is a fixed SGPR.
        let mut c = ctx_with_block();
        let one = load_const_fixture(&[0x3f80_0000]);
        let two = load_const_fixture(&[0x4000_0000]);
        let cmp = alu_vec_fixture(
            nir_op_nir_op_flt,
            &[
                std::ptr::from_mut(&mut one.def),
                std::ptr::from_mut(&mut two.def),
            ],
            0,
        );
        let cmp_def = std::ptr::from_mut(&mut cmp.def);
        assert_eq!(c.emit_alu(cmp), Ok(()));
        // SAFETY: the fixture leaks, so the def pointer stays valid for the call.
        let mask = c.emit_mask_to_vcc(unsafe { &*cmp_def }).unwrap();
        assert_eq!(mask, Operand::Special(SpecialReg::Vcc));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 2);
        assert_eq!(ins[0].opcode, Opcode::VCmp);
        assert_eq!(ins[1].opcode, Opcode::SMovB64);
        assert_eq!(ins[1].dst, Operand::Special(SpecialReg::Vcc));
        assert_eq!(
            ins[1].src[0],
            Operand::Fixed {
                phys: MASK_PAIR_POOL_BASE,
                class: RegClass::Sgpr
            }
        );
    }

    #[test]
    fn emit_mask_to_vcc_rejects_a_non_scalar_condition() {
        // The non-scalar reject branch: a condition cached as a VGPR is not a
        // scalar lane mask, emit_mask_to_vcc rejects it and emits nothing, the
        // C++ `cv->reg_class != RegClass::SGPR` false
        // (lg1xx_aco_isel.cpp:2113). A future change that emitted a wrong mask
        // for a VGPR condition would fail both the None assertion and the
        // empty-block assertion.
        let mut c = ctx_with_block();
        let one = load_const_fixture(&[0x3f80_0000]);
        let two = load_const_fixture(&[0x4000_0000]);
        let cmp = alu_vec_fixture(
            nir_op_nir_op_flt,
            &[
                std::ptr::from_mut(&mut one.def),
                std::ptr::from_mut(&mut two.def),
            ],
            0,
        );
        // Register the compare def as a VGPR value, not a scalar mask, so the
        // non-scalar reject is the only path emit_mask_to_vcc can take.
        let cmp_def: *const nir_def = std::ptr::from_ref(&cmp.def);
        c.vals.push(ValEntry {
            def: cmp_def,
            temp: 0,
            reg_class: RegClass::Vgpr,
            fixed: false,
        });
        // SAFETY: the fixture leaks, so the def pointer stays valid for the call.
        assert!(c.emit_mask_to_vcc(unsafe { &*cmp_def }).is_none());
        // The reject happens before any v_cmp or s_mov_b64, the block stays empty.
        assert_eq!(c.prog.blocks[0].instructions.len(), 0);
    }

    #[test]
    fn resolve_bool_def_returns_a_scalar_def_unchanged() {
        // A compare def is already a scalar bool def, resolve_bool_def returns it
        // unchanged, the C++ resolve_bool_def non-vecN non-mov return def
        // (lg1xx_aco_isel.cpp:2039). Returning None for a scalar def, or drilling
        // into a compare's sources, fails the Some assertion.
        let one = load_const_fixture(&[0x3f80_0000]);
        let two = load_const_fixture(&[0x4000_0000]);
        let cmp = alu_vec_fixture(
            nir_op_nir_op_flt,
            &[
                std::ptr::from_mut(&mut one.def),
                std::ptr::from_mut(&mut two.def),
            ],
            0,
        );
        let cmp_def = std::ptr::from_mut(&mut cmp.def);
        // SAFETY: the fixture leaks, so the def pointer stays valid for the call.
        let got = unsafe { resolve_bool_def(&*cmp_def, 0) };
        assert_eq!(got.map(std::ptr::from_ref), Some(cmp_def.cast_const()));
    }

    #[test]
    fn resolve_bool_def_returns_a_non_alu_def_unchanged() {
        // A non-ALU def, a load_const for example, resolves to itself through the
        // type_ != alu arm, the C++ resolve_bool_def non-alu return def
        // (lg1xx_aco_isel.cpp:2027). Removing the arm lets the walk reach
        // nir::as_alu, which returns None for the load_const, and the Some
        // assertion fails.
        let c = load_const_fixture(&[0x3f80_0000]);
        let def = std::ptr::from_ref(&c.def);
        // SAFETY: the fixture leaks, so the def pointer stays valid for the call.
        let got = unsafe { resolve_bool_def(&*def, 0) };
        assert_eq!(got.map(std::ptr::from_ref), Some(def));
    }

    #[test]
    fn resolve_bool_def_drills_through_a_vec2_pack() {
        // A vecN packed def, a mix(vec, bvec) product, drills to the scalar compare
        // it packs, the C++ resolve_bool_def vecN arm (lg1xx_aco_isel.cpp:2029).
        // The vec2 carries the compare as src[0] and the walk recurses into
        // src[comp] with the source swizzle. Dropping the vecN arm returns the pack
        // def and fails the assertion.
        let one = load_const_fixture(&[0x3f80_0000]);
        let two = load_const_fixture(&[0x4000_0000]);
        let cmp = alu_vec_fixture(
            nir_op_nir_op_flt,
            &[
                std::ptr::from_mut(&mut one.def),
                std::ptr::from_mut(&mut two.def),
            ],
            0,
        );
        let cmp_def = std::ptr::from_mut(&mut cmp.def);
        let pack = alu_vec_fixture(nir_op_nir_op_vec2, &[cmp_def, cmp_def], 0);
        let pack_def = std::ptr::from_mut(&mut pack.def);
        // SAFETY: the fixtures leak, so the def pointers stay valid for the call.
        let got = unsafe { resolve_bool_def(&*pack_def, 0) };
        assert_eq!(got.map(std::ptr::from_ref), Some(cmp_def.cast_const()));
    }

    #[test]
    fn resolve_bool_def_drills_through_a_mov() {
        // A mov repacks one source, resolve_bool_def reads src[0] and recurses with
        // the source swizzle, the C++ resolve_bool_def mov arm
        // (lg1xx_aco_isel.cpp:2034). Dropping the mov arm returns the mov def and
        // fails the assertion.
        let one = load_const_fixture(&[0x3f80_0000]);
        let two = load_const_fixture(&[0x4000_0000]);
        let cmp = alu_vec_fixture(
            nir_op_nir_op_flt,
            &[
                std::ptr::from_mut(&mut one.def),
                std::ptr::from_mut(&mut two.def),
            ],
            0,
        );
        let cmp_def = std::ptr::from_mut(&mut cmp.def);
        let mv = alu_vec_fixture(nir_op_nir_op_mov, &[cmp_def], 0);
        let mv_def = std::ptr::from_mut(&mut mv.def);
        // SAFETY: the fixtures leak, so the def pointers stay valid for the call.
        let got = unsafe { resolve_bool_def(&*mv_def, 0) };
        assert_eq!(got.map(std::ptr::from_ref), Some(cmp_def.cast_const()));
    }

    #[test]
    fn resolve_bool_def_rejects_an_out_of_range_component() {
        // A vec2 has two inputs, component 2 is past the bound the enum-position
        // count gives (lg1xx_aco_isel.cpp:2030), so the walk rejects before any
        // recursion. Removing the vecN arm returns the pack def and fails the
        // None assertion.
        let one = load_const_fixture(&[0x3f80_0000]);
        let two = load_const_fixture(&[0x4000_0000]);
        let pack = alu_vec_fixture(
            nir_op_nir_op_vec2,
            &[
                std::ptr::from_mut(&mut one.def),
                std::ptr::from_mut(&mut two.def),
            ],
            0,
        );
        let pack_def = std::ptr::from_mut(&mut pack.def);
        // SAFETY: the fixture leaks, so the def pointer stays valid for the call.
        assert!(unsafe { resolve_bool_def(&*pack_def, 2) }.is_none());
    }

    #[test]
    fn cond_is_mask_accepts_a_deferred_compare_and_a_cached_sgpr() {
        // cond_is_mask (lg1xx_aco_isel.cpp:2142) accepts a deferred compare and a
        // condition already cached as an SGPR, and rejects a VGPR cache and an
        // uncached def. Returning true unconditionally fails the two false cases,
        // returning false always fails the two true cases.
        let mut c = ctx_with_block();
        let one = load_const_fixture(&[0x3f80_0000]);
        let two = load_const_fixture(&[0x4000_0000]);
        let cmp = alu_vec_fixture(
            nir_op_nir_op_flt,
            &[
                std::ptr::from_mut(&mut one.def),
                std::ptr::from_mut(&mut two.def),
            ],
            0,
        );
        let cmp_def = std::ptr::from_ref(&cmp.def);
        // A deferred compare is a mask.
        c.deferred_cmp_defs.push(cmp_def);
        // SAFETY: the fixture leaks, so the def pointer stays valid for the call.
        assert!(c.cond_is_mask(unsafe { &*cmp_def }));
        // A cached SGPR is a mask.
        c.deferred_cmp_defs.clear();
        c.vals.push(ValEntry {
            def: cmp_def,
            temp: 0,
            reg_class: RegClass::Sgpr,
            fixed: true,
        });
        // SAFETY: the fixture leaks, so the def pointer stays valid for the call.
        assert!(c.cond_is_mask(unsafe { &*cmp_def }));
        // A VGPR cache is not a mask.
        c.vals.clear();
        c.vals.push(ValEntry {
            def: cmp_def,
            temp: 0,
            reg_class: RegClass::Vgpr,
            fixed: false,
        });
        // SAFETY: the fixture leaks, so the def pointer stays valid for the call.
        assert!(!c.cond_is_mask(unsafe { &*cmp_def }));
        // An uncached def is not a mask.
        c.vals.clear();
        // SAFETY: the fixture leaks, so the def pointer stays valid for the call.
        assert!(!c.cond_is_mask(unsafe { &*cmp_def }));
    }

    #[test]
    fn emit_alu_emits_a_bcsel_over_a_deferred_compare() {
        // The select path: a compare whose sole consumer is a bcsel condition slot
        // defers, then the bcsel resolves the deferred compare as its mask and
        // emits a v_cmp to VCC adjacent to a v_cndmask_b32 reading that VCC from
        // src2, the C++ emit_alu bcsel branch (lg1xx_aco_isel.cpp:2420). Two
        // instructions. Reverting the bcsel branch returns UnsupportedAluOp and
        // emits nothing, failing the Ok assertion.
        let mut c = ctx_with_block();
        let one = load_const_fixture(&[0x3f80_0000]);
        let two = load_const_fixture(&[0x4000_0000]);
        let cmp = alu_vec_fixture(
            nir_op_nir_op_flt,
            &[
                std::ptr::from_mut(&mut one.def),
                std::ptr::from_mut(&mut two.def),
            ],
            0,
        );
        let cmp_def = std::ptr::from_mut(&mut cmp.def);
        let tval = load_const_fixture(&[0x3f80_0000]);
        let fval = load_const_fixture(&[0x4000_0000]);
        let bcsel = alu_vec_fixture(
            nir_op_nir_op_bcsel,
            &[
                cmp_def,
                std::ptr::from_mut(&mut tval.def),
                std::ptr::from_mut(&mut fval.def),
            ],
            0,
        );
        set_alu_parents(bcsel, 3);
        wire_uses(&mut cmp.def, &mut [alu_src_ref(bcsel, 0)]);
        // The compare defers to the bcsel condition slot, emitting nothing.
        assert_eq!(c.emit_alu(cmp), Ok(()));
        assert_eq!(c.prog.blocks[0].instructions.len(), 0);
        assert_eq!(c.deferred_cmp_defs.len(), 1);
        // The bcsel emits the deferred v_cmp to VCC and the v_cndmask over it.
        assert_eq!(c.emit_alu(bcsel), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 2);
        assert_eq!(ins[0].opcode, Opcode::VCmp);
        assert_eq!(ins[0].dst, Operand::Special(SpecialReg::Vcc));
        assert_eq!(ins[1].opcode, Opcode::VCndmaskB32);
        assert_eq!(ins[1].src[2], Operand::Special(SpecialReg::Vcc));
        // The false value b (fval, 2.0) lands in src0 and the true value a
        // (tval, 1.0) in src1, the LG1xx cndmask dst = vcc ? src1 : src0. A
        // false/true swap at the emit_select_vcc call site fails these two.
        assert_eq!(ins[1].src[0], Operand::ImmF32(2.0));
        assert_eq!(ins[1].src[1], Operand::ImmF32(1.0));
        assert!(matches!(
            ins[1].dst,
            Operand::Temp {
                class: RegClass::Vgpr,
                ..
            }
        ));
        assert_eq!(c.vals.len(), 1);
        assert_eq!(c.vals[0].reg_class, RegClass::Vgpr);
        assert!(!c.vals[0].fixed);
    }

    #[test]
    fn emit_alu_emits_a_b2f32_as_zero_or_one() {
        // b2f32(cond) = cond ? 1.0 : 0.0, emitted as a v_cndmask over a deferred
        // compare mask, the C++ emit_alu b2f32 branch (lg1xx_aco_isel.cpp:2451).
        // The false value is imm_i32(0) and the true value imm_f32(1.0), the C++
        // operands, so src0 and src1 pin them. Reverting the b2f32 branch returns
        // UnsupportedAluOp, failing the Ok assertion.
        let mut c = ctx_with_block();
        let one = load_const_fixture(&[0x3f80_0000]);
        let two = load_const_fixture(&[0x4000_0000]);
        let cmp = alu_vec_fixture(
            nir_op_nir_op_flt,
            &[
                std::ptr::from_mut(&mut one.def),
                std::ptr::from_mut(&mut two.def),
            ],
            0,
        );
        let cmp_def = std::ptr::from_mut(&mut cmp.def);
        let b2f32 = alu_vec_fixture(nir_op_nir_op_b2f32, &[cmp_def], 0);
        set_alu_parents(b2f32, 1);
        wire_uses(&mut cmp.def, &mut [alu_src_ref(b2f32, 0)]);
        assert_eq!(c.emit_alu(cmp), Ok(()));
        assert_eq!(c.emit_alu(b2f32), Ok(()));
        let ins = &c.prog.blocks[0].instructions;
        assert_eq!(ins.len(), 2);
        assert_eq!(ins[0].opcode, Opcode::VCmp);
        assert_eq!(ins[0].dst, Operand::Special(SpecialReg::Vcc));
        assert_eq!(ins[1].opcode, Opcode::VCndmaskB32);
        assert_eq!(ins[1].src[0], Operand::ImmI32(0));
        assert_eq!(ins[1].src[1], Operand::ImmF32(1.0));
        assert_eq!(ins[1].src[2], Operand::Special(SpecialReg::Vcc));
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
    fn the_vs_fetch_constants_match_the_cpp_values() {
        // Literal pins against the C++ fixed-register ABI the closed-source
        // vs_text.bin N=1 fetch is matched byte for byte (lg1xx_aco_isel.cpp
        // :1190, :1191, :1195, :1197, :1250, :270). The emit tests reference
        // these same constants, so a value change would move the emission and
        // the assertions together, and this literal pin is the only check that
        // catches the drift from the closed-source layout.
        assert_eq!(VS_VERTEX_ID_VGPR, 0);
        assert_eq!(VS_VBO_SRD_SGPR, 8);
        assert_eq!(VS_VERTEX_OFFSET_SGPR, 10);
        assert_eq!(VS_ATTR0_SRD_SGPR, 0);
        assert_eq!(VS_SRD_REUSE_SBASE_SGPR, 8);
        assert_eq!(VS_ATTR_VADDR_DEFAULT, 7);
    }

    #[test]
    fn the_fs_interp_constants_match_the_cpp_values() {
        // Literal pins against the C++ FS interp fixed-register layout
        // (lg1xx_aco_isel.cpp :721, :994). m0 reads s9, the interp param at
        // slot 109, and the interp result starts at v2, past the v0/v1
        // barycentric hardware inputs, where the closed-source fs_text.bin
        // lands the results (v2/v3, :990-993). The emit tests reference these
        // same constants, so a value change would move the emission and the
        // assertions together, and this literal pin is the only check that
        // catches the drift from the closed-source layout.
        assert_eq!(FS_INTERP_PARAM_SGPR, 9);
        assert_eq!(FS_INTERP_RESULT_VGPR, 2);
    }

    #[test]
    fn the_frag_result_constants_match_mesa() {
        // Literal pins for the two shader_enums.h values the FS export path
        // hand-copies, FRAG_RESULT_COLOR = 2 (gl_FragColor) and
        // FRAG_RESULT_DATA0 = 4 (gl_FragData[0]), the bindgen allowlist does
        // not carry them. The emit tests reference these same constants as
        // fixture locations, so a value change would move the emission and the
        // assertions together, and this literal pin is the only check that
        // catches the drift.
        assert_eq!(FRAG_RESULT_COLOR, 2);
        assert_eq!(FRAG_RESULT_DATA0, 4);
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

    // ==================== slice 5: the VS vertex fetch ====================

    #[test]
    fn src_format_comps_matches_the_cpp_mapping() {
        // Literal pins against the C++ src_format_comps (lg1xx_aco_isel.cpp:3005):
        // the four float formats map one to one and an unknown format returns 0,
        // which the attribute pre-scan falls back to maxcomp with.
        assert_eq!(src_format_comps(pipe_format_PIPE_FORMAT_R32_FLOAT), 1);
        assert_eq!(src_format_comps(pipe_format_PIPE_FORMAT_R32G32_FLOAT), 2);
        assert_eq!(src_format_comps(pipe_format_PIPE_FORMAT_R32G32B32_FLOAT), 3);
        assert_eq!(
            src_format_comps(pipe_format_PIPE_FORMAT_R32G32B32A32_FLOAT),
            4
        );
        assert_eq!(src_format_comps(0), 0);
        assert_eq!(src_format_comps(9999), 0);
    }

    #[test]
    fn buffer_load_format_maps_comps_to_opcode_and_width() {
        // The known mapping (lg1xx_aco_isel.cpp:1039, :1070): 1 to x, 2 to xy, 3
        // and 4 to xyzw, and an unknown count falls back to xy. The conservative
        // mapping treats 4 as ambiguous (st/mesa pads a vec2 or vec3 input to
        // component 3) and maps it to xy.
        assert_eq!(
            buffer_load_format_for_comps(1, false),
            Opcode::BufferLoadFormatX
        );
        assert_eq!(
            buffer_load_format_for_comps(2, false),
            Opcode::BufferLoadFormatXy
        );
        assert_eq!(
            buffer_load_format_for_comps(3, false),
            Opcode::BufferLoadFormatXyzw
        );
        assert_eq!(
            buffer_load_format_for_comps(4, false),
            Opcode::BufferLoadFormatXyzw
        );
        assert_eq!(
            buffer_load_format_for_comps(0, false),
            Opcode::BufferLoadFormatXy
        );
        assert_eq!(
            buffer_load_format_for_comps(1, true),
            Opcode::BufferLoadFormatX
        );
        assert_eq!(
            buffer_load_format_for_comps(3, true),
            Opcode::BufferLoadFormatXyzw
        );
        assert_eq!(
            buffer_load_format_for_comps(2, true),
            Opcode::BufferLoadFormatXy
        );
        assert_eq!(
            buffer_load_format_for_comps(4, true),
            Opcode::BufferLoadFormatXy
        );
        // The widths pair with the formats. A vec3 has a logical count of 3 but
        // writes 4 registers, which the VADDR overlap and serialization rules read.
        assert_eq!(buffer_load_format_width(1, false), 1);
        assert_eq!(buffer_load_format_width(2, false), 2);
        assert_eq!(buffer_load_format_width(3, false), 4);
        assert_eq!(buffer_load_format_width(4, false), 4);
        assert_eq!(buffer_load_format_width(0, false), 2);
        assert_eq!(buffer_load_format_width(1, true), 1);
        assert_eq!(buffer_load_format_width(3, true), 4);
        assert_eq!(buffer_load_format_width(2, true), 2);
        assert_eq!(buffer_load_format_width(4, true), 2);
    }

    #[test]
    fn vs_srd_sgpr_from_value_matches_the_cpp_parse() {
        // The C++ lg1xx_vs_srd_sgpr (lg1xx_aco_isel.cpp:3673) is the default-on
        // whole-value shape: unset and empty are on and only an explicit "0"
        // turns it off.
        assert!(vs_srd_sgpr_from_value(None));
        assert!(vs_srd_sgpr_from_value(Some(b"")));
        assert!(!vs_srd_sgpr_from_value(Some(b"0")));
        assert!(vs_srd_sgpr_from_value(Some(b"1")));
        assert!(vs_srd_sgpr_from_value(Some(b"01")));
        assert!(vs_srd_sgpr_from_value(Some(b"x")));
    }

    #[test]
    fn vs_srd_sgpr_n4_from_value_matches_the_cpp_parse() {
        // The C++ lg1xx_vs_srd_sgpr_n4 (:3685) is the default-off whole-value
        // shape: unset, empty and "0" are off and any other value is on.
        assert!(!vs_srd_sgpr_n4_from_value(None));
        assert!(!vs_srd_sgpr_n4_from_value(Some(b"")));
        assert!(!vs_srd_sgpr_n4_from_value(Some(b"0")));
        assert!(vs_srd_sgpr_n4_from_value(Some(b"1")));
        assert!(vs_srd_sgpr_n4_from_value(Some(b"01")));
        assert!(vs_srd_sgpr_n4_from_value(Some(b"x")));
    }

    #[test]
    fn test_d4_single_fetch_from_value_matches_the_cpp_parse() {
        // The C++ lg1xx_test_d4_single_fetch (:1022) is the default-off first-byte
        // shape: an explicitly empty value is off and "01" reads the first byte
        // '0' as off, unlike the whole-value knobs.
        assert!(!test_d4_single_fetch_from_value(None));
        assert!(!test_d4_single_fetch_from_value(Some(b"")));
        assert!(!test_d4_single_fetch_from_value(Some(b"0")));
        assert!(!test_d4_single_fetch_from_value(Some(b"01")));
        assert!(test_d4_single_fetch_from_value(Some(b"1")));
        assert!(test_d4_single_fetch_from_value(Some(b"x")));
    }

    #[test]
    fn vs_srd_allattr_sgpr_from_value_matches_the_cpp_parse() {
        // The C++ lg1xx_vs_srd_allattr_sgpr (:3704) combines the three env vars:
        // all three unset is on (the default), a leading '0' on the allattr var
        // turns it off, and the chain-only or sgpr-only vars turn it off or on.
        assert!(vs_srd_allattr_sgpr_from_value(None, None, None));
        assert!(!vs_srd_allattr_sgpr_from_value(Some(b"0"), None, None));
        assert!(!vs_srd_allattr_sgpr_from_value(None, Some(b"1"), None));
        assert!(vs_srd_allattr_sgpr_from_value(None, Some(b"0"), None));
        assert!(vs_srd_allattr_sgpr_from_value(None, None, Some(b"1")));
    }

    #[test]
    fn prescan_vs_attributes_single_attribute_layout() {
        // One distinct base (0) seen at components 0 and 1, so maxcomp is 2. No
        // formats means the conservative inference, ncomp = maxcomp = 2. N=1, so
        // the SRD pair is 0 and the VADDR keeps the default v7. Removing the
        // conservative fallback would leave ncomp 0 here.
        let (_shader, impl_) = entrypoint_shader();
        let b = block();
        let li0 = load_input_fixture(0, 0);
        let li1 = load_input_fixture(0, 1);
        wire_forward(
            &mut b.instr_list,
            &mut [&mut li0.instr.node, &mut li1.instr.node],
        );
        wire_forward(&mut impl_.body, &mut [&mut b.cf_node.node]);
        let mut c = ctx_with_block();
        c.prescan_vs_attributes(impl_, &[]);
        assert_eq!(c.vs_attr_bases, vec![0]);
        assert_eq!(c.vs_attr_vbase, vec![0]);
        assert_eq!(c.vs_attr_comps, vec![2]);
        assert_eq!(c.vs_attr_conservative, vec![true]);
        assert_eq!(c.vs_attr_srd, vec![0]);
        assert_eq!(c.vs_attr_vaddr, VS_ATTR_VADDR_DEFAULT);
    }

    #[test]
    fn prescan_vs_attributes_two_attribute_srd_pair() {
        // prescan_vs_attributes reads LG1XX_VS_SRD_SGPR, so this test holds
        // ENV_KNOB_LOCK against the knob-off test that flips it.
        let _lock = lock_env_knobs();
        // Two distinct bases (0 and 1), each a vec2. N=2 uses the desktop SRD
        // pair: attr0 at s[0:3], attr1 at s[12:15] under the default-on
        // LG1XX_VS_SRD_SGPR. The VADDR reuses vbase[1] = v2 for the 2attr-vec2
        // case, and the dest ranges [0,2) and [2,4) do not overlap it.
        let (_shader, impl_) = entrypoint_shader();
        let b = block();
        let li0 = load_input_fixture(0, 0);
        let li1 = load_input_fixture(0, 1);
        let li2 = load_input_fixture(1, 0);
        let li3 = load_input_fixture(1, 1);
        wire_forward(
            &mut b.instr_list,
            &mut [
                &mut li0.instr.node,
                &mut li1.instr.node,
                &mut li2.instr.node,
                &mut li3.instr.node,
            ],
        );
        wire_forward(&mut impl_.body, &mut [&mut b.cf_node.node]);
        let mut c = ctx_with_block();
        c.prescan_vs_attributes(impl_, &[]);
        assert_eq!(c.vs_attr_bases, vec![0, 1]);
        assert_eq!(c.vs_attr_vbase, vec![0, 2]);
        assert_eq!(c.vs_attr_comps, vec![2, 2]);
        assert_eq!(c.vs_attr_conservative, vec![true, true]);
        assert_eq!(c.vs_attr_srd, vec![0, 12]);
        assert_eq!(c.vs_attr_vaddr, 2);
    }

    #[test]
    fn prescan_vs_attributes_two_attribute_srd_pair_knob_off() {
        // With LG1XX_VS_SRD_SGPR explicitly "0", the two-attribute path moves
        // attr1's SRD to base 4 (s[4:7]) instead of the default-on base 12
        // (s[12:15]). The knob is process-global, so this test holds
        // ENV_KNOB_LOCK across the set, prescan and remove. Reverting the off
        // branch to base 12 fails the srd assertion.
        let _lock = lock_env_knobs();
        // SAFETY: the key and value are 'static strs. ENV_KNOB_LOCK serializes
        // this mutation against the N=2 prescan test that reads the knob, and
        // this pure-Rust test process reaches the environment only through
        // std::env, which the stdlib serializes against this write.
        unsafe {
            std::env::set_var("LG1XX_VS_SRD_SGPR", "0");
        }
        let (_shader, impl_) = entrypoint_shader();
        let b = block();
        let li0 = load_input_fixture(0, 0);
        let li1 = load_input_fixture(0, 1);
        let li2 = load_input_fixture(1, 0);
        let li3 = load_input_fixture(1, 1);
        wire_forward(
            &mut b.instr_list,
            &mut [
                &mut li0.instr.node,
                &mut li1.instr.node,
                &mut li2.instr.node,
                &mut li3.instr.node,
            ],
        );
        wire_forward(&mut impl_.body, &mut [&mut b.cf_node.node]);
        let mut c = ctx_with_block();
        c.prescan_vs_attributes(impl_, &[]);
        // SAFETY: the key is a 'static str, the lock still guards the window,
        // and the std::env-only reasoning of the set_var above applies.
        unsafe {
            std::env::remove_var("LG1XX_VS_SRD_SGPR");
        }
        assert_eq!(c.vs_attr_bases, vec![0, 1]);
        assert_eq!(c.vs_attr_srd, vec![0, 4]);
    }

    #[test]
    fn prescan_vs_attributes_known_format_overrides_maxcomp() {
        // A known vec4 format at base 0 sets ncomp = 4 and clears the
        // conservative flag, overriding the maxcomp fallback. N=1 keeps vaddr 7.
        let (_shader, impl_) = entrypoint_shader();
        let b = block();
        let li = load_input_fixture(0, 0);
        wire_forward(&mut b.instr_list, &mut [&mut li.instr.node]);
        wire_forward(&mut impl_.body, &mut [&mut b.cf_node.node]);
        let mut c = ctx_with_block();
        let formats = [pipe_format_PIPE_FORMAT_R32G32B32A32_FLOAT];
        c.prescan_vs_attributes(impl_, &formats);
        assert_eq!(c.vs_attr_comps, vec![4]);
        assert_eq!(c.vs_attr_conservative, vec![false]);
        assert_eq!(c.vs_attr_vaddr, VS_ATTR_VADDR_DEFAULT);
    }

    #[test]
    fn prescan_vs_attributes_vaddr_moves_past_overlapped_dest() {
        // Four attributes, each a vec3 (maxcomp 3, conservative width 4), so the
        // vbase steps are [0, 3, 6, 9]. The default vaddr 7 falls inside attr2's
        // dest range [6, 10), so it moves past every dest to dest_end 13. The
        // 2/3-attribute paths do not trigger this and stay byte-identical.
        let (_shader, impl_) = entrypoint_shader();
        let b = block();
        let li0 = load_input_fixture(0, 2);
        let li1 = load_input_fixture(1, 2);
        let li2 = load_input_fixture(2, 2);
        let li3 = load_input_fixture(3, 2);
        wire_forward(
            &mut b.instr_list,
            &mut [
                &mut li0.instr.node,
                &mut li1.instr.node,
                &mut li2.instr.node,
                &mut li3.instr.node,
            ],
        );
        wire_forward(&mut impl_.body, &mut [&mut b.cf_node.node]);
        let mut c = ctx_with_block();
        c.prescan_vs_attributes(impl_, &[]);
        assert_eq!(c.vs_attr_vbase, vec![0, 3, 6, 9]);
        assert_eq!(c.vs_attr_vaddr, 13);
    }

    #[test]
    fn prescan_vs_attributes_three_attribute_srd_layout() {
        // Three distinct bases, each a vec2. N=3 is neither the two-attribute
        // nor the four-or-more branch, so the SRD pairs fall to the default
        // layout: attr0 s[0:3], attr1 s[12:15], attr2 s[8:11], the sbase-reuse
        // pair the emit path loads after the v_add. Reverting the k>=2 arm to a
        // different base fails the srd assertion.
        let (_shader, impl_) = entrypoint_shader();
        let b = block();
        let li0 = load_input_fixture(0, 0);
        let li1 = load_input_fixture(0, 1);
        let li2 = load_input_fixture(1, 0);
        let li3 = load_input_fixture(1, 1);
        let li4 = load_input_fixture(2, 0);
        let li5 = load_input_fixture(2, 1);
        wire_forward(
            &mut b.instr_list,
            &mut [
                &mut li0.instr.node,
                &mut li1.instr.node,
                &mut li2.instr.node,
                &mut li3.instr.node,
                &mut li4.instr.node,
                &mut li5.instr.node,
            ],
        );
        wire_forward(&mut impl_.body, &mut [&mut b.cf_node.node]);
        let mut c = ctx_with_block();
        c.prescan_vs_attributes(impl_, &[]);
        assert_eq!(c.vs_attr_bases, vec![0, 1, 2]);
        assert_eq!(c.vs_attr_vbase, vec![0, 2, 4]);
        assert_eq!(c.vs_attr_comps, vec![2, 2, 2]);
        assert_eq!(c.vs_attr_srd, vec![0, 12, 8]);
    }

    #[test]
    fn prescan_vs_attributes_four_attribute_srd_layout() {
        // Four distinct bases, each a vec2. N=4 takes the four-or-more branch
        // under the default-on LG1XX_VS_SRD_ALLATTR_SGPR knob: attr0 s[0:3],
        // attr1 s[12:15], attr2 s[16:19], attr3 s[20:23]. Reverting the
        // 16 + 4*(k-2) arm fails the srd assertion.
        let (_shader, impl_) = entrypoint_shader();
        let b = block();
        let li0 = load_input_fixture(0, 0);
        let li1 = load_input_fixture(0, 1);
        let li2 = load_input_fixture(1, 0);
        let li3 = load_input_fixture(1, 1);
        let li4 = load_input_fixture(2, 0);
        let li5 = load_input_fixture(2, 1);
        let li6 = load_input_fixture(3, 0);
        let li7 = load_input_fixture(3, 1);
        wire_forward(
            &mut b.instr_list,
            &mut [
                &mut li0.instr.node,
                &mut li1.instr.node,
                &mut li2.instr.node,
                &mut li3.instr.node,
                &mut li4.instr.node,
                &mut li5.instr.node,
                &mut li6.instr.node,
                &mut li7.instr.node,
            ],
        );
        wire_forward(&mut impl_.body, &mut [&mut b.cf_node.node]);
        let mut c = ctx_with_block();
        c.prescan_vs_attributes(impl_, &[]);
        assert_eq!(c.vs_attr_bases, vec![0, 1, 2, 3]);
        assert_eq!(c.vs_attr_vbase, vec![0, 2, 4, 6]);
        assert_eq!(c.vs_attr_comps, vec![2, 2, 2, 2]);
        assert_eq!(c.vs_attr_srd, vec![0, 12, 16, 20]);
    }

    #[test]
    fn prescan_load_vertex_id_reserves_v0() {
        // A vertex shader with a load_vertex_id registers its def at v0 and
        // raises next_vgpr to 1, so the allocator never hands v0 out as a temp.
        // The C++ registers it as a non-fixed VGPR entry (lg1xx_aco_isel.cpp:3893).
        let (_shader, impl_) = entrypoint_shader();
        let b = block();
        let vi = intrinsic_fixture(nir_intrinsic_op_nir_intrinsic_load_vertex_id);
        wire_forward(&mut b.instr_list, &mut [&mut vi.instr.node]);
        wire_forward(&mut impl_.body, &mut [&mut b.cf_node.node]);
        let mut c = ctx_with_block();
        c.is_fs = false;
        c.prescan_load_vertex_id(impl_);
        assert_eq!(c.vals.len(), 1);
        assert_eq!(c.vals[0].temp, VS_VERTEX_ID_VGPR);
        assert_eq!(c.vals[0].reg_class, RegClass::Vgpr);
        assert!(!c.vals[0].fixed);
        assert_eq!(c.next_vgpr, 1);
    }

    #[test]
    fn prescan_load_vertex_id_skips_fs() {
        // An FS load_vertex_id is illegal GLSL that nir_lower_system_values can
        // produce. The stage guard keeps it from registering at v0, which the FS
        // barycentric coords also use (lg1xx_aco_isel.cpp:3892).
        let (_shader, impl_) = entrypoint_shader();
        let b = block();
        let vi = intrinsic_fixture(nir_intrinsic_op_nir_intrinsic_load_vertex_id);
        wire_forward(&mut b.instr_list, &mut [&mut vi.instr.node]);
        wire_forward(&mut impl_.body, &mut [&mut b.cf_node.node]);
        let mut c = ctx_with_block();
        c.is_fs = true;
        c.prescan_load_vertex_id(impl_);
        assert!(c.vals.is_empty());
        assert_eq!(c.next_vgpr, 0);
    }

    #[test]
    fn emit_buffer_load_single_attribute_sequence() {
        // The N=1 fetch is the byte-critical closed-source vs_text.bin reference:
        // s_load_dwordx4 s[0:3] from s[8:9], v_add_u32 v0 with s10, waitcnt, the
        // buffer_load at v0, waitcnt. A vec2 attribute fetches xy. The dest is
        // registered as a Fixed VGPR ValEntry at vbase(0) + comp(0) = v0.
        let mut c = ctx_with_block();
        c.vs_attr_bases.push(0);
        c.vs_attr_vbase.push(0);
        c.vs_attr_comps.push(2);
        c.vs_attr_conservative.push(true);
        c.vs_attr_srd.push(0);
        c.vs_attr_vaddr = VS_ATTR_VADDR_DEFAULT;
        let li = load_input_fixture(0, 0);
        assert!(c.emit_buffer_load(li).is_ok());
        let instrs = &c.prog.blocks[c.cur_block].instructions;
        assert_eq!(instrs.len(), 5);
        assert_eq!(instrs[0].opcode, Opcode::SLoadDwordx4);
        assert_eq!(
            instrs[0].dst,
            Operand::Fixed {
                phys: VS_ATTR0_SRD_SGPR,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(
            instrs[0].src[0],
            Operand::Fixed {
                phys: VS_VBO_SRD_SGPR,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(instrs[1].opcode, Opcode::VAddU32);
        assert_eq!(
            instrs[1].dst,
            Operand::Fixed {
                phys: VS_VERTEX_ID_VGPR,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            instrs[1].src[1],
            Operand::Fixed {
                phys: VS_VERTEX_OFFSET_SGPR,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(instrs[2].opcode, Opcode::SWaitcnt);
        assert_eq!(instrs[3].opcode, Opcode::BufferLoadFormatXy);
        assert_eq!(
            instrs[3].dst,
            Operand::Fixed {
                phys: VS_VERTEX_ID_VGPR,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            instrs[3].src[1],
            Operand::Fixed {
                phys: VS_ATTR0_SRD_SGPR,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(
            instrs[3].src[2],
            Operand::Fixed {
                phys: VS_VERTEX_ID_VGPR,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(instrs[4].opcode, Opcode::SWaitcnt);
        assert!(c.vs_fetch_ready);
        assert_eq!(c.vals.len(), 1);
        assert_eq!(c.vals[0].temp, 0);
        assert!(c.vals[0].fixed);
        assert_eq!(c.vals[0].reg_class, RegClass::Vgpr);
    }

    #[test]
    fn emit_buffer_load_two_attribute_sequence() {
        // The N>=2 fetch prologue for the desktop 2attr layout: attr0 SRD to
        // s[0:3], attr1 SRD (srd 12, not the sbase-overwrite value 8) before the
        // v_add, the vertex index into vaddr = vbase[1] = v2, waitcnt, then one
        // buffer_load per attribute and a single trailing waitcnt (no
        // serialization for two vec2 attributes).
        // The N>=2 emit reads the D4 knob, so this test holds ENV_KNOB_LOCK
        // against the test that flips it.
        let _lock = lock_env_knobs();
        let mut c = ctx_with_block();
        c.vs_attr_bases.push(0);
        c.vs_attr_vbase.push(0);
        c.vs_attr_comps.push(2);
        c.vs_attr_conservative.push(true);
        c.vs_attr_srd.push(0);
        c.vs_attr_bases.push(1);
        c.vs_attr_vbase.push(2);
        c.vs_attr_comps.push(2);
        c.vs_attr_conservative.push(true);
        c.vs_attr_srd.push(12);
        c.vs_attr_vaddr = 2;
        let li = load_input_fixture(0, 0);
        assert!(c.emit_buffer_load(li).is_ok());
        let instrs = &c.prog.blocks[c.cur_block].instructions;
        assert_eq!(instrs.len(), 7);
        // attr0 SRD -> s[0:3]
        assert_eq!(instrs[0].opcode, Opcode::SLoadDwordx4);
        assert_eq!(
            instrs[0].dst,
            Operand::Fixed {
                phys: VS_ATTR0_SRD_SGPR,
                class: RegClass::Sgpr
            }
        );
        // attr1 SRD -> s[12:15], offset 0x10, before the v_add (srd != 8)
        assert_eq!(instrs[1].opcode, Opcode::SLoadDwordx4);
        assert_eq!(
            instrs[1].dst,
            Operand::Fixed {
                phys: 12,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(instrs[1].aux[0], 0x10);
        // v_add_u32 v2, v0, s10
        assert_eq!(instrs[2].opcode, Opcode::VAddU32);
        assert_eq!(
            instrs[2].dst,
            Operand::Fixed {
                phys: 2,
                class: RegClass::Vgpr
            }
        );
        // waitcnt for the SRD loads
        assert_eq!(instrs[3].opcode, Opcode::SWaitcnt);
        // attr0 buffer_load xy v0, s[0:3], v2
        assert_eq!(instrs[4].opcode, Opcode::BufferLoadFormatXy);
        assert_eq!(
            instrs[4].dst,
            Operand::Fixed {
                phys: VS_VERTEX_ID_VGPR,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            instrs[4].src[2],
            Operand::Fixed {
                phys: 2,
                class: RegClass::Vgpr
            }
        );
        // attr1 buffer_load xy v2, s[12:15], v2
        assert_eq!(instrs[5].opcode, Opcode::BufferLoadFormatXy);
        assert_eq!(
            instrs[5].dst,
            Operand::Fixed {
                phys: 2,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            instrs[5].src[1],
            Operand::Fixed {
                phys: 12,
                class: RegClass::Sgpr
            }
        );
        // trailing waitcnt (no serialization)
        assert_eq!(instrs[6].opcode, Opcode::SWaitcnt);
        // the dest registered is attr0's, at vbase(0) + comp(0) = v0
        assert_eq!(c.vals.len(), 1);
        assert_eq!(c.vals[0].temp, 0);
        assert!(c.vals[0].fixed);
    }

    #[test]
    fn emit_buffer_load_srd_reuse_lands_after_the_vertex_add() {
        // The N>=2 fetch with a three-attribute layout {0,12,8}. The srd==8 pair
        // reuses the sbase SGPRs and overwrites the s10 vertex offset, so the
        // emit path must load it after the v_add that reads s10 (the C++ calls
        // getting this order wrong a fatal uniform-client bug,
        // lg1xx_aco_isel.cpp:4024). The srd!=8 pair (attr1, srd 12) loads before
        // the v_add. Moving the srd==8 load above the v_add fails the index
        // asserts. The N>=2 emit reads the D4 knob, so this holds ENV_KNOB_LOCK.
        let _lock = lock_env_knobs();
        let mut c = ctx_with_block();
        c.vs_attr_bases.push(0);
        c.vs_attr_vbase.push(0);
        c.vs_attr_comps.push(2);
        c.vs_attr_conservative.push(true);
        c.vs_attr_srd.push(0);
        c.vs_attr_bases.push(1);
        c.vs_attr_vbase.push(2);
        c.vs_attr_comps.push(2);
        c.vs_attr_conservative.push(true);
        c.vs_attr_srd.push(12);
        c.vs_attr_bases.push(2);
        c.vs_attr_vbase.push(4);
        c.vs_attr_comps.push(2);
        c.vs_attr_conservative.push(true);
        c.vs_attr_srd.push(8);
        c.vs_attr_vaddr = 7;
        let li = load_input_fixture(0, 0);
        assert!(c.emit_buffer_load(li).is_ok());
        let instrs = &c.prog.blocks[c.cur_block].instructions;
        assert_eq!(instrs.len(), 9);
        // attr0 SRD -> s[0:3]
        assert_eq!(instrs[0].opcode, Opcode::SLoadDwordx4);
        // attr1 SRD -> s[12:15], srd != 8, before the v_add
        assert_eq!(instrs[1].opcode, Opcode::SLoadDwordx4);
        assert_eq!(
            instrs[1].dst,
            Operand::Fixed {
                phys: 12,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(instrs[1].aux[0], 0x10);
        // v_add_u32 v7, v0, s10
        assert_eq!(instrs[2].opcode, Opcode::VAddU32);
        // attr2 SRD -> s[8:11], the sbase reuse, AFTER the v_add, offset 0x20
        assert_eq!(instrs[3].opcode, Opcode::SLoadDwordx4);
        assert_eq!(
            instrs[3].dst,
            Operand::Fixed {
                phys: VS_SRD_REUSE_SBASE_SGPR,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(instrs[3].aux[0], 0x20);
        // waitcnt for the SRD loads
        assert_eq!(instrs[4].opcode, Opcode::SWaitcnt);
        // one buffer_load per attribute, then the trailing waitcnt
        assert_eq!(instrs[5].opcode, Opcode::BufferLoadFormatXy);
        assert_eq!(instrs[6].opcode, Opcode::BufferLoadFormatXy);
        assert_eq!(instrs[7].opcode, Opcode::BufferLoadFormatXy);
        assert_eq!(instrs[8].opcode, Opcode::SWaitcnt);
    }

    #[test]
    fn emit_buffer_load_serializes_overlapped_dests() {
        // Two vec3 attributes. The vbase steps by the logical count 3, but each
        // fetch writes the conservative width 4, so attr0's dest [0,4) overlaps
        // attr1's vbase 3 and the C++ serialization rule (:1284) puts a waitcnt
        // after every buffer_load instead of one trailing one (the 3attr
        // zero-writes bug). A vec2 pair would not overlap and stays unserialized.
        // Forcing serialize off would move attr1's buffer_load into index 5 and
        // fail the opcode asserts. The N>=2 emit reads the D4 knob, so this
        // holds ENV_KNOB_LOCK.
        let _lock = lock_env_knobs();
        let mut c = ctx_with_block();
        c.vs_attr_bases.push(0);
        c.vs_attr_vbase.push(0);
        c.vs_attr_comps.push(3);
        c.vs_attr_conservative.push(true);
        c.vs_attr_srd.push(0);
        c.vs_attr_bases.push(1);
        c.vs_attr_vbase.push(3);
        c.vs_attr_comps.push(3);
        c.vs_attr_conservative.push(true);
        c.vs_attr_srd.push(12);
        c.vs_attr_vaddr = 7;
        let li = load_input_fixture(0, 0);
        assert!(c.emit_buffer_load(li).is_ok());
        let instrs = &c.prog.blocks[c.cur_block].instructions;
        assert_eq!(instrs.len(), 8);
        // attr0 SRD -> s[0:3], attr1 SRD -> s[12:15] before the v_add
        assert_eq!(instrs[0].opcode, Opcode::SLoadDwordx4);
        assert_eq!(instrs[1].opcode, Opcode::SLoadDwordx4);
        // v_add_u32 v7, v0, s10, then the SRD waitcnt
        assert_eq!(instrs[2].opcode, Opcode::VAddU32);
        assert_eq!(instrs[3].opcode, Opcode::SWaitcnt);
        // attr0 fetch, then a per-load serialization waitcnt (not a buffer_load)
        assert_eq!(instrs[4].opcode, Opcode::BufferLoadFormatXyzw);
        assert_eq!(instrs[5].opcode, Opcode::SWaitcnt);
        // attr1 fetch, then its serialization waitcnt, and no trailing one
        assert_eq!(instrs[6].opcode, Opcode::BufferLoadFormatXyzw);
        assert_eq!(instrs[7].opcode, Opcode::SWaitcnt);
    }

    #[test]
    fn emit_buffer_load_d4_single_fetch_skips_attr1_onward() {
        // The LG1XX_TEST_D4_SINGLE_FETCH knob (the C++ lg1xx_test_d4_single_fetch,
        // :1022) emits only the attr0 fetch for an N-or-more-attribute VS. With
        // the knob on and two attributes, the attr1 SRD load and buffer_load are
        // dropped, leaving 5 instructions instead of the 7 of the two-attribute
        // sequence. Removing the !d4_single guards would emit all 7 and fail the
        // count. The knob is process-global, so this test holds ENV_KNOB_LOCK
        // across the set, emit and remove.
        let _lock = lock_env_knobs();
        // SAFETY: the key and value are 'static strs. ENV_KNOB_LOCK serializes
        // this mutation against the N>=2 emit tests that read the D4 knob, and
        // this pure-Rust test process reaches the environment only through
        // std::env, which the stdlib serializes against this write.
        unsafe {
            std::env::set_var("LG1XX_TEST_D4_SINGLE_FETCH", "1");
        }
        let mut c = ctx_with_block();
        c.vs_attr_bases.push(0);
        c.vs_attr_vbase.push(0);
        c.vs_attr_comps.push(2);
        c.vs_attr_conservative.push(true);
        c.vs_attr_srd.push(0);
        c.vs_attr_bases.push(1);
        c.vs_attr_vbase.push(2);
        c.vs_attr_comps.push(2);
        c.vs_attr_conservative.push(true);
        c.vs_attr_srd.push(12);
        c.vs_attr_vaddr = 2;
        let li = load_input_fixture(0, 0);
        let emitted = c.emit_buffer_load(li);
        // SAFETY: the key is a 'static str, the lock still guards the window,
        // and the std::env-only reasoning of the set_var above applies.
        unsafe {
            std::env::remove_var("LG1XX_TEST_D4_SINGLE_FETCH");
        }
        assert!(emitted.is_ok());
        let instrs = &c.prog.blocks[c.cur_block].instructions;
        assert_eq!(instrs.len(), 5);
        // attr0 SRD -> s[0:3], the only SRD load
        assert_eq!(instrs[0].opcode, Opcode::SLoadDwordx4);
        // v_add_u32 v2, v0, s10, then the SRD waitcnt
        assert_eq!(instrs[1].opcode, Opcode::VAddU32);
        assert_eq!(instrs[2].opcode, Opcode::SWaitcnt);
        // the only buffer_load, attr0 at v0, then the trailing waitcnt
        assert_eq!(instrs[3].opcode, Opcode::BufferLoadFormatXy);
        assert_eq!(
            instrs[3].dst,
            Operand::Fixed {
                phys: VS_VERTEX_ID_VGPR,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(instrs[4].opcode, Opcode::SWaitcnt);
        // only attr0's dest is registered
        assert_eq!(c.vals.len(), 1);
        assert_eq!(c.vals[0].temp, 0);
    }

    #[test]
    fn try_alias_fetch_mov_aliases_a_fixed_fetch_dest() {
        // A scalar mov whose source is a load_input fetch dest registers the mov
        // def as a Fixed VGPR alias of the same physical register, no v_mov. The
        // fetch dest at attr0 comp 0 is v0 (fixed), and with one attribute there
        // is no later fetch to overlap it. Removing the alias would leave only
        // the fetch dest in the table.
        let mut c = ctx_with_block();
        c.is_fs = false;
        c.vs_attr_bases.push(0);
        c.vs_attr_vbase.push(0);
        c.vs_attr_comps.push(2);
        c.vs_attr_conservative.push(true);
        c.vs_attr_srd.push(0);
        c.vs_attr_vaddr = VS_ATTR_VADDR_DEFAULT;
        let li = load_input_fixture(0, 0);
        li.def.num_components = 1;
        assert!(c.emit_buffer_load(li).is_ok());
        let li_def: *mut nir_def = std::ptr::from_mut(&mut li.def);
        let mov = leak_with_tail(1, move |p: &mut nir_alu_instr, tail: &mut [nir_alu_src]| {
            p.instr.type_ = nir_instr_type_nir_instr_type_alu;
            p.op = nir_op_nir_op_mov;
            p.def.bit_size = 32;
            p.def.num_components = 1;
            tail[0].src.ssa = li_def;
            tail[0].swizzle[0] = 0;
        });
        assert!(try_alias_fetch_mov(&mut c, mov));
        // The alias entry is the mov def at the same physical register v0.
        assert_eq!(c.vals.len(), 2);
        assert_eq!(c.vals[1].temp, 0);
        assert!(c.vals[1].fixed);
        assert_eq!(c.vals[1].reg_class, RegClass::Vgpr);
    }

    #[test]
    fn try_alias_fetch_mov_rejects_an_overlapped_fetch_dest() {
        // emit_buffer_load reads the D4 knob, so this test holds ENV_KNOB_LOCK.
        let _lock = lock_env_knobs();
        // attr0 is a vec3 (conservative width 4, dest [0,4)) and attr1 steps to
        // vbase 3 with a vec2 (dest [3,5)). A mov whose source is attr0's fetch
        // dest at comp 3 reads reg 3, which falls inside attr1's dest range, so
        // the alias is rejected and the original v_mov snapshot is kept. Removing
        // the overlap check would push the alias here.
        let mut c = ctx_with_block();
        c.is_fs = false;
        c.vs_attr_bases.push(0);
        c.vs_attr_vbase.push(0);
        c.vs_attr_comps.push(3);
        c.vs_attr_conservative.push(true);
        c.vs_attr_srd.push(0);
        c.vs_attr_bases.push(1);
        c.vs_attr_vbase.push(3);
        c.vs_attr_comps.push(2);
        c.vs_attr_conservative.push(true);
        c.vs_attr_srd.push(12);
        c.vs_attr_vaddr = VS_ATTR_VADDR_DEFAULT;
        let li = load_input_fixture(0, 3); // attr0 comp 3 -> reg 3
        li.def.num_components = 1;
        assert!(c.emit_buffer_load(li).is_ok());
        assert_eq!(c.vals[0].temp, 3);
        let li_def: *mut nir_def = std::ptr::from_mut(&mut li.def);
        let mov = leak_with_tail(1, move |p: &mut nir_alu_instr, tail: &mut [nir_alu_src]| {
            p.instr.type_ = nir_instr_type_nir_instr_type_alu;
            p.op = nir_op_nir_op_mov;
            p.def.bit_size = 32;
            p.def.num_components = 1;
            tail[0].src.ssa = li_def;
            tail[0].swizzle[0] = 0;
        });
        assert!(!try_alias_fetch_mov(&mut c, mov));
        // No alias entry was pushed. Only the fetch dest remains.
        assert_eq!(c.vals.len(), 1);
    }

    #[test]
    fn try_alias_fetch_mov_rejects_a_non_fetch_source() {
        // A mov whose source is a load_const, not a load_input chain, does not
        // resolve to a fetch scalar, so no alias is registered. Removing the
        // resolve_fetch_scalar call would still reject here (the src is not a
        // fixed VGPR entry), but the non-scalar path stays pinned.
        let mut c = ctx_with_block();
        c.is_fs = false;
        let lc = load_const_fixture(&[42]);
        let lc_def: *mut nir_def = std::ptr::from_mut(&mut lc.def);
        let mov = leak_with_tail(1, move |p: &mut nir_alu_instr, tail: &mut [nir_alu_src]| {
            p.instr.type_ = nir_instr_type_nir_instr_type_alu;
            p.op = nir_op_nir_op_mov;
            p.def.bit_size = 32;
            p.def.num_components = 1;
            tail[0].src.ssa = lc_def;
            tail[0].swizzle[0] = 0;
        });
        assert!(!try_alias_fetch_mov(&mut c, mov));
        assert!(c.vals.is_empty());
    }

    #[test]
    fn try_alias_fetch_mov_rejects_fs_and_vector_defs() {
        // An FS mov never aliases, the FS fixed VGPR file is shared with the
        // interp and MIMG results the overlap model does not cover, and a vector
        // mov def (num_components != 1) cannot be expressed as one alias entry.
        // Each case carries the full one-attribute fetch setup so its guard is
        // the only reject: revert that guard and the alias succeeds, failing the
        // assert, the negative control for each guard.
        //
        // FS case: is_fs true rejects at the FS guard, before the fetch lookups.
        let mut c = ctx_with_block();
        c.is_fs = true;
        c.vs_attr_bases.push(0);
        c.vs_attr_vbase.push(0);
        c.vs_attr_comps.push(2);
        c.vs_attr_conservative.push(true);
        c.vs_attr_srd.push(0);
        c.vs_attr_vaddr = VS_ATTR_VADDR_DEFAULT;
        let li = load_input_fixture(0, 0);
        li.def.num_components = 1;
        assert!(c.emit_buffer_load(li).is_ok());
        let li_def: *mut nir_def = std::ptr::from_mut(&mut li.def);
        let mov = leak_with_tail(1, move |p: &mut nir_alu_instr, tail: &mut [nir_alu_src]| {
            p.instr.type_ = nir_instr_type_nir_instr_type_alu;
            p.op = nir_op_nir_op_mov;
            p.def.bit_size = 32;
            p.def.num_components = 1;
            tail[0].src.ssa = li_def;
            tail[0].swizzle[0] = 0;
        });
        assert!(!try_alias_fetch_mov(&mut c, mov));
        //
        // Vector case: is_fs false and a vector mov def rejects at the scalar guard.
        let mut c = ctx_with_block();
        c.is_fs = false;
        c.vs_attr_bases.push(0);
        c.vs_attr_vbase.push(0);
        c.vs_attr_comps.push(2);
        c.vs_attr_conservative.push(true);
        c.vs_attr_srd.push(0);
        c.vs_attr_vaddr = VS_ATTR_VADDR_DEFAULT;
        let li = load_input_fixture(0, 0);
        li.def.num_components = 1;
        assert!(c.emit_buffer_load(li).is_ok());
        let li_def: *mut nir_def = std::ptr::from_mut(&mut li.def);
        let mov = leak_with_tail(1, move |p: &mut nir_alu_instr, tail: &mut [nir_alu_src]| {
            p.instr.type_ = nir_instr_type_nir_instr_type_alu;
            p.op = nir_op_nir_op_mov;
            p.def.bit_size = 32;
            p.def.num_components = 2;
            tail[0].src.ssa = li_def;
            tail[0].swizzle[0] = 0;
        });
        assert!(!try_alias_fetch_mov(&mut c, mov));
    }

    #[test]
    fn resolve_fetch_scalar_walks_the_vecn_pack_to_the_load_input() {
        // A vec2 pack whose sources are two scalar load_inputs: component 1 of
        // the pack resolves to the second load_input, and the C++ num_inputs
        // bound (derived from the enum position here) rejects component 2. The
        // mov branch is covered by its own mov-chain test below.
        let li0 = load_input_fixture(0, 0);
        let li1 = load_input_fixture(0, 1);
        let defs: [*mut nir_def; 2] = [
            std::ptr::from_mut(&mut li0.def),
            std::ptr::from_mut(&mut li1.def),
        ];
        let pack = alu_vec_fixture(nir_op_nir_op_vec2, &defs, 0);
        let comp1 = resolve_fetch_scalar(&pack.def, 1).expect("comp 1 resolves");
        assert!(std::ptr::eq(comp1, std::ptr::from_ref(&li1.def)));
        assert!(resolve_fetch_scalar(&pack.def, 2).is_none());
    }

    #[test]
    fn resolve_fetch_scalar_walks_a_mov_chain_to_the_load_input() {
        // The C++ resolve_fetch_scalar mov branch (lg1xx_aco_isel.cpp:3168)
        // reads swizzle[comp] and recurses, reached when a mov's source is
        // itself a mov. A mov-of-mov chain bottoming at a scalar load_input
        // resolves to that load_input. Reverting the mov branch to a bare None
        // fails the expect here, the negative control.
        let li = load_input_fixture(0, 0);
        li.def.num_components = 1;
        let li_def: *mut nir_def = std::ptr::from_mut(&mut li.def);
        let inner = leak_with_tail(1, move |p: &mut nir_alu_instr, tail: &mut [nir_alu_src]| {
            p.instr.type_ = nir_instr_type_nir_instr_type_alu;
            p.op = nir_op_nir_op_mov;
            p.def.bit_size = 32;
            p.def.num_components = 1;
            tail[0].src.ssa = li_def;
            tail[0].swizzle[0] = 0;
        });
        let inner_def: *mut nir_def = std::ptr::from_mut(&mut inner.def);
        let outer = leak_with_tail(1, move |p: &mut nir_alu_instr, tail: &mut [nir_alu_src]| {
            p.instr.type_ = nir_instr_type_nir_instr_type_alu;
            p.op = nir_op_nir_op_mov;
            p.def.bit_size = 32;
            p.def.num_components = 1;
            tail[0].src.ssa = inner_def;
            tail[0].swizzle[0] = 0;
        });
        let resolved = resolve_fetch_scalar(&outer.def, 0).expect("comp 0 resolves");
        assert!(std::ptr::eq(resolved, std::ptr::from_ref(&li.def)));
    }

    #[test]
    fn the_vecn_ops_are_consecutive_for_the_num_inputs_derivation() {
        // resolve_fetch_scalar derives the vecN input count as the enum
        // position from vec2 plus two, because nir_op_infos is an extern the
        // cargo tests cannot link. That is correct only while vec2, vec3 and
        // vec4 stay consecutive, so this pins the premise a bindings
        // regeneration would have to keep (RUST_PORT.md 6.2).
        assert_eq!(nir_op_nir_op_vec3 - nir_op_nir_op_vec2, 1);
        assert_eq!(nir_op_nir_op_vec4 - nir_op_nir_op_vec3, 1);
    }

    #[test]
    fn vs_psiz_drop_from_value_matches_the_cpp_parse() {
        // Unset, empty and "0" are off, anything else is on, mirroring the C++
        // `v && v[0] && strcmp(v, "0") != 0` (lg1xx_aco_isel.cpp:2181). A parse
        // that dropped the empty or "0" arm flips one of those assertions.
        assert!(!vs_psiz_drop_from_value(None));
        assert!(!vs_psiz_drop_from_value(Some(b"")));
        assert!(!vs_psiz_drop_from_value(Some(b"0")));
        assert!(vs_psiz_drop_from_value(Some(b"1")));
        assert!(vs_psiz_drop_from_value(Some(b"01")));
        assert!(vs_psiz_drop_from_value(Some(b"x")));
    }

    #[test]
    fn exp_done_last_mrt_from_value_matches_the_cpp_parse() {
        // The same whole-value default-off shape as the PSIZ drop knob, the C++
        // `v && v[0] && strcmp(v, "0") != 0` (lg1xx_aco_isel.cpp:2213).
        assert!(!exp_done_last_mrt_from_value(None));
        assert!(!exp_done_last_mrt_from_value(Some(b"")));
        assert!(!exp_done_last_mrt_from_value(Some(b"0")));
        assert!(exp_done_last_mrt_from_value(Some(b"1")));
        assert!(exp_done_last_mrt_from_value(Some(b"01")));
        assert!(exp_done_last_mrt_from_value(Some(b"x")));
    }

    #[test]
    fn uniform_off_fix_from_value_matches_the_cpp_parse() {
        // The default-on whole-value shape, the C++
        // `!(v && v[0] && strcmp(v, "0") == 0)` (lg1xx_aco_isel.cpp:1363), so
        // unset and empty are on and only an explicit "0" turns it off. A parse
        // that flipped the default-on shape flips the None and empty assertions.
        assert!(uniform_off_fix_from_value(None));
        assert!(uniform_off_fix_from_value(Some(b"")));
        assert!(!uniform_off_fix_from_value(Some(b"0")));
        assert!(uniform_off_fix_from_value(Some(b"1")));
        assert!(uniform_off_fix_from_value(Some(b"01")));
        assert!(uniform_off_fix_from_value(Some(b"x")));
    }

    #[test]
    fn fs_color_index_maps_color_and_data0_to_zero_and_datai_to_i() {
        // FRAG_RESULT_COLOR and FRAG_RESULT_DATA0 give 0, DATAi gives i, and a
        // location that is not a color output gives -1. Dropping the COLOR or
        // DATA0 arm makes gl_FragColor (2) and gl_FragData[0] (4) read as -1,
        // because neither location is greater than `FRAG_RESULT_DATA0`.
        let idx = |loc: u32| {
            let intr = store_output_fixture_with_location(0, 0, std::ptr::null_mut(), loc);
            fs_color_index(intr)
        };
        assert_eq!(idx(FRAG_RESULT_COLOR), 0);
        assert_eq!(idx(FRAG_RESULT_DATA0), 0);
        assert_eq!(idx(FRAG_RESULT_DATA0 + 3), 3);
        assert_eq!(idx(FRAG_RESULT_DATA0 + 7), 7);
        assert_eq!(idx(0), -1);
        assert_eq!(idx(3), -1);
        assert_eq!(idx(FRAG_RESULT_DATA0 + 8), -1);
    }

    #[test]
    fn fs_last_color_output_takes_the_max_ordinal_and_skips_zero_masks() {
        // DATA2 (2) is wired before DATA0 (0), both with a write mask, so the
        // max is 2 and a "last seen" assignment walks 2 then 0 and would
        // surface 0. A DATA5 (5) store_output with a zero write mask is last
        // and skipped, so reverting the zero-mask skip surfaces 5 here.
        let (_shader, impl_) = entrypoint_shader();
        let b = block();
        let so0 =
            store_output_fixture_with_location(0b1111, 0, std::ptr::null_mut(), FRAG_RESULT_DATA0);
        let so2 = store_output_fixture_with_location(
            0b1111,
            0,
            std::ptr::null_mut(),
            FRAG_RESULT_DATA0 + 2,
        );
        let so5 = store_output_fixture_with_location(
            0b0000,
            0,
            std::ptr::null_mut(),
            FRAG_RESULT_DATA0 + 5,
        );
        wire_forward(
            &mut b.instr_list,
            &mut [
                &mut so2.instr.node,
                &mut so0.instr.node,
                &mut so5.instr.node,
            ],
        );
        wire_forward(&mut impl_.body, &mut [&mut b.cf_node.node]);
        assert_eq!(fs_last_color_output(impl_), 2);
    }

    #[test]
    fn fs_last_color_output_returns_minus_one_when_no_color_output_counts() {
        // A single store_output with a zero write mask contributes nothing, so
        // the highest enabled color output stays the -1 sentinel. Reverting the
        // zero-mask skip surfaces 0 here.
        let (_shader, impl_) = entrypoint_shader();
        let b = block();
        let so =
            store_output_fixture_with_location(0b0000, 0, std::ptr::null_mut(), FRAG_RESULT_DATA0);
        wire_forward(&mut b.instr_list, &mut [&mut so.instr.node]);
        wire_forward(&mut impl_.body, &mut [&mut b.cf_node.node]);
        assert_eq!(fs_last_color_output(impl_), -1);
    }

    #[test]
    fn emit_store_output_fs_color_maps_to_tgt0_with_done_and_vm() {
        // FRAG_RESULT_COLOR maps to MRT0, done and vm both set, en is the write
        // mask, and the two written channels resolve while the other two stay
        // None. Reverting the tgt mapping, the done/vm rule or the channel loop
        // fails one of these assertions.
        let mut c = ctx_with_block();
        c.is_fs = true;
        c.consts.push(ConstEntry {
            bits: 0xAAAA_0000,
            vgpr: 0,
            uses: 1,
        });
        c.consts.push(ConstEntry {
            bits: 0xBBBB_0000,
            vgpr: 1,
            uses: 1,
        });
        let lc = load_const_fixture(&[0xAAAA_0000, 0xBBBB_0000]);
        let value_def = std::ptr::from_mut(&mut lc.def);
        let intr = store_output_fixture_with_location(0b0011, 0, value_def, FRAG_RESULT_COLOR);
        c.emit_store_output(intr)
            .expect("a resolvable FS color export emits");
        let ins = &c.prog.blocks[0].instructions[0];
        assert_eq!(ins.opcode, Opcode::Exp);
        assert_eq!(ins.aux[0], 0);
        assert_eq!(ins.aux[1], 0b0011);
        assert_eq!(ins.aux[2], 1);
        assert_eq!(ins.aux[3], 1);
        assert_eq!(
            ins.src[0],
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins.src[1],
            Operand::Temp {
                id: 1,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(ins.src[2], Operand::None);
        assert_eq!(ins.src[3], Operand::None);
    }

    #[test]
    fn emit_store_output_fs_datai_maps_to_the_mrt_ordinal() {
        // FRAG_RESULT_DATA2 (DATA0 + 2) maps to MRT2, and done and vm stay 0
        // because the target is neither 0 nor 12. Reverting the `loc - DATA0`
        // subtraction to a fixed 0 fails the tgt assertion.
        let mut c = ctx_with_block();
        c.is_fs = true;
        c.consts.push(ConstEntry {
            bits: 0xCCCC_0000,
            vgpr: 0,
            uses: 1,
        });
        let lc = load_const_fixture(&[0xCCCC_0000]);
        let value_def = std::ptr::from_mut(&mut lc.def);
        let intr = store_output_fixture_with_location(0b0001, 0, value_def, FRAG_RESULT_DATA0 + 2);
        c.emit_store_output(intr)
            .expect("a resolvable FS export emits");
        let ins = &c.prog.blocks[0].instructions[0];
        assert_eq!(ins.opcode, Opcode::Exp);
        assert_eq!(ins.aux[0], 2);
        assert_eq!(ins.aux[1], 0b0001);
        assert_eq!(ins.aux[2], 0);
        assert_eq!(ins.aux[3], 0);
    }

    #[test]
    fn emit_store_output_last_mrt_puts_done_and_vm_on_the_last_target_only() {
        // With fs_last_mrt 2, only the EXP whose target is 2 gets done and vm,
        // the tgt 0 export gets neither. Reverting the last-MRT branch to the
        // fixed rule puts done on tgt 0 and fails both pairs of assertions.
        let mut c = ctx_with_block();
        c.is_fs = true;
        c.fs_last_mrt = 2;
        c.consts.push(ConstEntry {
            bits: 0x1000_0000,
            vgpr: 0,
            uses: 1,
        });
        c.consts.push(ConstEntry {
            bits: 0x2000_0000,
            vgpr: 1,
            uses: 1,
        });
        let lc0 = load_const_fixture(&[0x1000_0000]);
        let def0 = std::ptr::from_mut(&mut lc0.def);
        let intr0 = store_output_fixture_with_location(0b0001, 0, def0, FRAG_RESULT_COLOR);
        c.emit_store_output(intr0).expect("the tgt 0 export emits");
        let lc2 = load_const_fixture(&[0x2000_0000]);
        let def2 = std::ptr::from_mut(&mut lc2.def);
        let intr2 = store_output_fixture_with_location(0b0001, 0, def2, FRAG_RESULT_DATA0 + 2);
        c.emit_store_output(intr2).expect("the tgt 2 export emits");
        let ins0 = &c.prog.blocks[0].instructions[0];
        let ins2 = &c.prog.blocks[0].instructions[1];
        assert_eq!(ins0.aux[0], 0);
        assert_eq!(ins0.aux[2], 0);
        assert_eq!(ins0.aux[3], 0);
        assert_eq!(ins2.aux[0], 2);
        assert_eq!(ins2.aux[2], 1);
        assert_eq!(ins2.aux[3], 1);
    }

    #[test]
    fn emit_store_output_vs_pos_maps_to_tgt12_with_a_trailing_waitcnt() {
        // VARYING_SLOT_POS maps to EXP target 12, done is set (tgt 12), vm is
        // not (tgt is not 0), and a VS POS0 export appends an s_waitcnt with
        // aux 0 after the EXP. Reverting the waitcnt or the tgt mapping fails.
        let mut c = ctx_with_block();
        c.is_fs = false;
        c.consts.push(ConstEntry {
            bits: 0x1111_0000,
            vgpr: 0,
            uses: 1,
        });
        let lc = load_const_fixture(&[0x1111_0000]);
        let value_def = std::ptr::from_mut(&mut lc.def);
        let intr = store_output_fixture_with_location(
            0b0001,
            0,
            value_def,
            gl_varying_slot_VARYING_SLOT_POS,
        );
        c.emit_store_output(intr).expect("a VS POS export emits");
        let exp = &c.prog.blocks[0].instructions[0];
        assert_eq!(exp.opcode, Opcode::Exp);
        assert_eq!(exp.aux[0], 12);
        assert_eq!(exp.aux[1], 0b0001);
        assert_eq!(exp.aux[2], 1);
        assert_eq!(exp.aux[3], 0);
        let wc = &c.prog.blocks[0].instructions[1];
        assert_eq!(wc.opcode, Opcode::SWaitcnt);
        assert_eq!(wc.aux[0], 0);
    }

    #[test]
    fn emit_store_output_vs_vari_maps_to_param_with_en_0xf_and_padding() {
        // VARYING_SLOT_VAR1 maps to EXP target 33, a VS param export, so en is
        // 0xF and the two unwritten src slots are padded with the last valid
        // source. Reverting the padding leaves src 2 and 3 None, reverting en
        // to the write mask surfaces 0b0011.
        let mut c = ctx_with_block();
        c.is_fs = false;
        c.consts.push(ConstEntry {
            bits: 0x2222_0000,
            vgpr: 0,
            uses: 1,
        });
        c.consts.push(ConstEntry {
            bits: 0x3333_0000,
            vgpr: 1,
            uses: 1,
        });
        let lc = load_const_fixture(&[0x2222_0000, 0x3333_0000]);
        let value_def = std::ptr::from_mut(&mut lc.def);
        let intr = store_output_fixture_with_location(
            0b0011,
            0,
            value_def,
            gl_varying_slot_VARYING_SLOT_VAR0 + 1,
        );
        c.emit_store_output(intr).expect("a VS VAR export emits");
        let exp = &c.prog.blocks[0].instructions[0];
        assert_eq!(exp.opcode, Opcode::Exp);
        assert_eq!(exp.aux[0], 33);
        assert_eq!(exp.aux[1], 0xF);
        assert_eq!(exp.aux[2], 0);
        assert_eq!(exp.aux[3], 0);
        assert_eq!(
            exp.src[0],
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            exp.src[1],
            Operand::Temp {
                id: 1,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(exp.src[2], exp.src[1]);
        assert_eq!(exp.src[3], exp.src[1]);
    }

    #[test]
    fn emit_store_output_vs_psiz_drops_under_the_knob_and_rejects_without_it() {
        // Without LG1XX_VS_PSIZ_DROP a VS point-size export rejects with
        // UnsupportedIntrinsic, the C++ return false. With the knob on it drops,
        // Ok and no EXP. The knob is process-global, so this test holds
        // ENV_KNOB_LOCK across the set and remove. Reverting the drop arm to the
        // reject fails the Ok assertion, reverting the reject fails the Err one.
        let _lock = lock_env_knobs();
        let lc = load_const_fixture(&[0x0]);
        let value_def = std::ptr::from_mut(&mut lc.def);
        let mut c = ctx_with_block();
        c.is_fs = false;
        let intr = store_output_fixture_with_location(
            0b1111,
            0,
            value_def,
            gl_varying_slot_VARYING_SLOT_PSIZ,
        );
        assert_eq!(
            c.emit_store_output(intr),
            Err(Select::UnsupportedIntrinsic(
                nir_intrinsic_op_nir_intrinsic_store_output
            ))
        );
        // SAFETY: the key and value are 'static strs. ENV_KNOB_LOCK serializes
        // this mutation against the other knob tests, and this pure-Rust test
        // process reaches the environment only through std::env.
        unsafe {
            std::env::set_var("LG1XX_VS_PSIZ_DROP", "1");
        }
        let mut c2 = ctx_with_block();
        c2.is_fs = false;
        let intr2 = store_output_fixture_with_location(
            0b1111,
            0,
            value_def,
            gl_varying_slot_VARYING_SLOT_PSIZ,
        );
        c2.emit_store_output(intr2)
            .expect("the knob drops the PSIZ export");
        assert_eq!(c2.prog.blocks[0].instructions.len(), 0);
        // SAFETY: the key is a 'static str, the lock still guards the window,
        // and the std::env-only reasoning of the set_var above applies.
        unsafe {
            std::env::remove_var("LG1XX_VS_PSIZ_DROP");
        }
    }

    #[test]
    fn emit_store_output_en_shifts_the_write_mask_by_the_component() {
        // A packed varying whose value starts at component 1 writes EXP
        // src[ch + comp], and en is the write mask shifted by the component,
        // (0b0111 << 1) & 0xF = 0b1110. Reverting the shift to the bare write
        // mask surfaces 0b0111, reverting the slot offset puts the channels at
        // src 0..2.
        let mut c = ctx_with_block();
        c.is_fs = true;
        c.consts.push(ConstEntry {
            bits: 0x4100_0000,
            vgpr: 0,
            uses: 1,
        });
        c.consts.push(ConstEntry {
            bits: 0x4200_0000,
            vgpr: 1,
            uses: 1,
        });
        c.consts.push(ConstEntry {
            bits: 0x4300_0000,
            vgpr: 2,
            uses: 1,
        });
        let lc = load_const_fixture(&[0x4100_0000, 0x4200_0000, 0x4300_0000, 0x0]);
        let value_def = std::ptr::from_mut(&mut lc.def);
        let intr = store_output_fixture_with_location(0b0111, 1, value_def, FRAG_RESULT_COLOR);
        c.emit_store_output(intr).expect("a packed FS export emits");
        let ins = &c.prog.blocks[0].instructions[0];
        assert_eq!(ins.aux[1], 0b1110);
        assert_eq!(ins.src[0], Operand::None);
        assert_eq!(
            ins.src[1],
            Operand::Temp {
                id: 0,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins.src[2],
            Operand::Temp {
                id: 1,
                class: RegClass::Vgpr
            }
        );
        assert_eq!(
            ins.src[3],
            Operand::Temp {
                id: 2,
                class: RegClass::Vgpr
            }
        );
    }

    #[test]
    fn emit_store_output_rejects_a_component_offset_that_overflows_the_exp() {
        // Channel 0 with component 4 puts the value at src[4], past the 4-slot
        // EXP, so the `ch + comp >= 4` guard rejects. Removing the guard lets
        // the loop index src out of bounds and panic instead of returning the
        // Err this test asserts.
        let mut c = ctx_with_block();
        c.is_fs = true;
        let lc = load_const_fixture(&[0x0]);
        let value_def = std::ptr::from_mut(&mut lc.def);
        let intr = store_output_fixture_with_location(0b0001, 4, value_def, FRAG_RESULT_COLOR);
        assert_eq!(
            c.emit_store_output(intr),
            Err(Select::UnsupportedIntrinsic(
                nir_intrinsic_op_nir_intrinsic_store_output
            ))
        );
    }

    #[test]
    fn emit_store_output_rejects_a_null_value_source() {
        // src[0].ssa null, the C++ trusts it non-null and would crash on the
        // resolve, this rejects with UnsupportedIntrinsic before appending the
        // EXP. The empty block assertion pins that nothing is emitted.
        let mut c = ctx_with_block();
        c.is_fs = true;
        let intr =
            store_output_fixture_with_location(0b1111, 0, std::ptr::null_mut(), FRAG_RESULT_COLOR);
        assert_eq!(
            c.emit_store_output(intr),
            Err(Select::UnsupportedIntrinsic(
                nir_intrinsic_op_nir_intrinsic_store_output
            ))
        );
        assert_eq!(c.prog.blocks[0].instructions.len(), 0);
    }

    #[test]
    fn emit_uniform_load_with_a_static_offset_fixes_the_byte_offset() {
        // The default-on T-UNIFORM-OFFSET-FIX path: base 2 plus a const column 3
        // lands byte_off at (2 + 3) * 16 = 80, the dest is a fresh SGPR temp at
        // s[0:3] from next_sgpr, the load base is the fixed s[4:5] uniform VA, and
        // an s_waitcnt follows. Reverting the fix to base * 16 fails the aux
        // assertion, and dropping the temp ValEntry fails the vals check. The
        // knob is process-global, so this test holds ENV_KNOB_LOCK and clears it
        // to pin the default-on state against the off-fix test below.
        let _lock = lock_env_knobs();
        // SAFETY: the key is a 'static str. ENV_KNOB_LOCK serializes this
        // mutation against the knob-flipping tests, and this pure-Rust test
        // process reaches the environment only through std::env.
        unsafe {
            std::env::remove_var("LG1XX_UNIFORM_OFF_FIX");
        }
        let mut c = ctx_with_block();
        let lc = load_const_fixture(&[3]);
        let offset_def = std::ptr::from_mut(&mut lc.def);
        let intr = load_uniform_fixture(2, offset_def);
        c.emit_uniform_load(intr);
        let instrs = &c.prog.blocks[0].instructions;
        assert_eq!(instrs.len(), 2);
        assert_eq!(instrs[0].opcode, Opcode::SLoadDwordx4);
        assert_eq!(
            instrs[0].dst,
            Operand::Temp {
                id: 0,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(
            instrs[0].src[0],
            Operand::Fixed {
                phys: UNIFORM_BASE_SGPR,
                class: RegClass::Sgpr
            }
        );
        assert_eq!(instrs[0].aux[0], 80);
        assert_eq!(instrs[1].opcode, Opcode::SWaitcnt);
        assert_eq!(instrs[1].aux[0], 0);
        // The def registers as an SGPR temp, not a fixed register.
        assert_eq!(c.vals.len(), 1);
        assert_eq!(c.vals[0].temp, 0);
        assert_eq!(c.vals[0].reg_class, RegClass::Sgpr);
        assert!(!c.vals[0].fixed);
        // next_sgpr advanced by the dwordx4 width.
        assert_eq!(c.next_sgpr, 4);
    }

    #[test]
    fn emit_uniform_load_dynamic_offset_falls_back_to_base_times_16() {
        // A dynamic offset, a null src[0].ssa, falls back to base * 16 and drops
        // the column, the GOV-0681 no-new-failure path that keeps emitting the
        // load instead of rejecting the shader. Reverting the fallback to read a
        // column or to reject fails the base * 16 aux assertion. The knob is
        // process-global, so this test holds ENV_KNOB_LOCK against the off-fix
        // test even though its assertion holds under both knob states.
        let _lock = lock_env_knobs();
        let mut c = ctx_with_block();
        let intr = load_uniform_fixture(2, std::ptr::null_mut());
        c.emit_uniform_load(intr);
        let instrs = &c.prog.blocks[0].instructions;
        assert_eq!(instrs.len(), 2);
        assert_eq!(instrs[0].opcode, Opcode::SLoadDwordx4);
        assert_eq!(instrs[0].aux[0], 32);
    }

    #[test]
    fn emit_uniform_load_off_fix_uses_base_times_16_only() {
        // With LG1XX_UNIFORM_OFF_FIX=0 the fix is off, so even a static column is
        // dropped and byte_off stays base * 16. Reverting the knob to always-on
        // fails the aux assertion.
        let _lock = lock_env_knobs();
        // SAFETY: the key and value are 'static strs. ENV_KNOB_LOCK serializes
        // this mutation against the knob tests, and this pure-Rust test process
        // reaches the environment only through std::env.
        unsafe {
            std::env::set_var("LG1XX_UNIFORM_OFF_FIX", "0");
        }
        let mut c = ctx_with_block();
        let lc = load_const_fixture(&[3]);
        let offset_def = std::ptr::from_mut(&mut lc.def);
        let intr = load_uniform_fixture(2, offset_def);
        c.emit_uniform_load(intr);
        let instrs = &c.prog.blocks[0].instructions;
        assert_eq!(instrs[0].aux[0], 32);
        // SAFETY: the key is a 'static str, the lock still guards the window, and
        // the std::env-only reasoning of the set_var above applies.
        unsafe {
            std::env::remove_var("LG1XX_UNIFORM_OFF_FIX");
        }
    }

    #[test]
    fn select_intrinsic_dispatches_load_uniform() {
        // The load_uniform arm of select_intrinsic routes to emit_uniform_load,
        // the C++ select_block case (lg1xx_aco_isel.cpp:3289). The emit tests
        // call emit_uniform_load directly and bypass the arm, so this is the
        // only test that pins the dispatch. Deleting the arm back to the
        // UnsupportedIntrinsic fallback fails the Ok assertion. The null offset
        // makes the emitted byte offset knob-independent, the knob is still
        // process-global so this test holds ENV_KNOB_LOCK.
        let _lock = lock_env_knobs();
        let mut c = ctx_with_block();
        let intr = load_uniform_fixture(2, std::ptr::null_mut());
        assert_eq!(select_intrinsic(&mut c, intr), Ok(()));
        let instrs = &c.prog.blocks[0].instructions;
        assert_eq!(instrs.len(), 2);
        assert_eq!(instrs[0].opcode, Opcode::SLoadDwordx4);
        assert_eq!(instrs[0].aux[0], 32);
        assert_eq!(instrs[1].opcode, Opcode::SWaitcnt);
    }

    #[test]
    fn emit_uniform_load_non_const_offset_def_falls_back_to_base_times_16() {
        // A dynamic offset whose src[0].ssa is a def that is not a load_const, an
        // ALU result for a variable index, also falls back to base * 16, the
        // realistic case nir_src_as_const_value returns NULL for. The null-offset
        // test only exercises the null source, so this is the only test that drives
        // src_const_u32's non-load_const None path. A regression that read the
        // value from the arbitrary def instead would fail the base * 16 aux
        // assertion. The knob must be on for src_const_u32 to run, so this test
        // pins the default-on state.
        let _lock = lock_env_knobs();
        // SAFETY: the key is a 'static str. ENV_KNOB_LOCK serializes this
        // mutation against the knob-flipping tests, and this pure-Rust test
        // process reaches the environment only through std::env.
        unsafe {
            std::env::remove_var("LG1XX_UNIFORM_OFF_FIX");
        }
        let mut c = ctx_with_block();
        let alu = alu_fixture(nir_op_nir_op_mov);
        let offset_def = std::ptr::from_mut(&mut alu.def);
        let intr = load_uniform_fixture(2, offset_def);
        c.emit_uniform_load(intr);
        let instrs = &c.prog.blocks[0].instructions;
        assert_eq!(instrs[0].aux[0], 32);
    }

    #[test]
    fn select_nir_materializes_a_store_output_constant_before_the_exp() {
        // The constant pass (pass 1) runs before the walk, so a store_output
        // load_const value materializes ahead of the EXP rather than on demand
        // after it. Reverting the wiring to on-demand materialization appends
        // the move after the EXP and fails the order assertion.
        let (shader, impl_) = entrypoint_shader();
        let b = block();
        let lc = load_const_fixture(&[0x5555_0000]);
        let value_def = std::ptr::from_mut(&mut lc.def);
        let so = store_output_fixture_with_location(
            0b0001,
            0,
            value_def,
            gl_varying_slot_VARYING_SLOT_VAR0,
        );
        wire_forward(&mut b.instr_list, &mut [&mut so.instr.node]);
        wire_forward(&mut impl_.body, &mut [&mut b.cf_node.node]);
        let prog = select_nir(shader, &[]).expect("a VS store_output with a constant selects");
        let block0 = &prog.blocks[0];
        let exp_index = block0
            .instructions
            .iter()
            .position(|i| i.opcode == Opcode::Exp)
            .expect("the walk emits the EXP");
        let mov_index = block0
            .instructions
            .iter()
            .position(|i| i.opcode == Opcode::VMovB32)
            .expect("the constant pass materializes the constant");
        assert!(
            mov_index < exp_index,
            "the constant move must precede the EXP"
        );
    }

    #[test]
    fn constants_pass_maps_vgpr_exhaustion_to_register_exhausted() {
        // Seed the VGPR cap so materialize_constants cannot allocate, the C++
        // false return becomes the RegisterExhausted reject that select_nir
        // propagates. Reverting the mapping to a different variant or dropping
        // it fails the assertion.
        let (_shader, impl_) = entrypoint_shader();
        wire_empty(&mut impl_.body);
        let mut c = ctx_with_block();
        c.next_vgpr = MAX_VIRTUAL_REGS;
        c.consts.push(ConstEntry {
            bits: 5,
            vgpr: 0,
            uses: 1,
        });
        assert_eq!(c.constants_pass(impl_), Err(Select::RegisterExhausted));
    }

    #[test]
    fn select_nir_last_mrt_prescan_puts_done_and_vm_on_the_highest_color_output() {
        // With LG1XX_EXP_DONE_LAST_MRT on, select_nir pre-scans the highest
        // enabled color output and sets fs_last_mrt, so the EXP done and vm land
        // only on the EXP whose target equals it. The DATA0 export (tgt 0) gets
        // neither, the DATA0+2 export (tgt 2) gets both. Reverting the prescan
        // wiring leaves fs_last_mrt at -1, the fixed rule puts done and vm on the
        // tgt 0 export instead, and both pairs of assertions fail.
        let _lock = lock_env_knobs();
        // SAFETY: the key and value are 'static strs. ENV_KNOB_LOCK serializes
        // this mutation against the other knob tests, and this pure-Rust test
        // process reaches the environment only through std::env.
        unsafe {
            std::env::set_var(EXP_DONE_LAST_MRT_ENV, "1");
        }
        let (shader, impl_) = entrypoint_shader_fs();
        let b = block();
        let lc0 = load_const_fixture(&[0x1000_0000]);
        let def0 = std::ptr::from_mut(&mut lc0.def);
        let so0 = store_output_fixture_with_location(0b0001, 0, def0, FRAG_RESULT_DATA0);
        let lc2 = load_const_fixture(&[0x2000_0000]);
        let def2 = std::ptr::from_mut(&mut lc2.def);
        let so2 = store_output_fixture_with_location(0b0001, 0, def2, FRAG_RESULT_DATA0 + 2);
        wire_forward(
            &mut b.instr_list,
            &mut [&mut so0.instr.node, &mut so2.instr.node],
        );
        wire_forward(&mut impl_.body, &mut [&mut b.cf_node.node]);
        let prog = select_nir(shader, &[]).expect("an FS shader with two exports selects");
        let block0 = &prog.blocks[0];
        let exp_count = block0
            .instructions
            .iter()
            .filter(|i| i.opcode == Opcode::Exp)
            .count();
        assert_eq!(exp_count, 2, "the walk emits both EXPs");
        let exp0 = block0
            .instructions
            .iter()
            .find(|i| i.opcode == Opcode::Exp && i.aux[0] == 0)
            .expect("the tgt 0 EXP");
        let exp2 = block0
            .instructions
            .iter()
            .find(|i| i.opcode == Opcode::Exp && i.aux[0] == 2)
            .expect("the tgt 2 EXP");
        assert_eq!(
            (exp0.aux[2], exp0.aux[3]),
            (0, 0),
            "tgt 0 is not the last MRT, so no done and no vm"
        );
        assert_eq!(
            (exp2.aux[2], exp2.aux[3]),
            (1, 1),
            "tgt 2 is the last MRT, so done and vm"
        );
        // SAFETY: the key is a 'static str, the lock still guards the window,
        // and the std::env-only reasoning of the set_var above applies.
        unsafe {
            std::env::remove_var(EXP_DONE_LAST_MRT_ENV);
        }
    }
}
