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
//! earlier slices. This slice lands the FS barycentric interpolation. The
//! allocation hands
//! out consecutive virtual temp ids, the invariant the register allocator's
//! wide-def aliasing assumes.
//!
//! The instruction bodies, the wiring of the collection into the walk, the
//! textured-FS diffuse deferral, the textures, the exports, the ALU ops and the
//! control flow are later slices. Until they land, every instruction the
//! dispatch does not accept is rejected with a [`Select`] reason, so a
//! single-block shader whose instructions are all skips still selects into a
//! program ending in `s_endpgm`, and the pipeline and the C bridge remain
//! provable end to end.
//! The NIR traversal and cast helpers live in the crate-private `nir` module.

use lg1xx_compiler_core::ir::{Instruction, Opcode, Operand, Program, RegClass, SpecialReg, Term};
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
    nir_intrinsic_op_nir_intrinsic_load_input,
    nir_intrinsic_op_nir_intrinsic_load_interpolated_input,
    nir_intrinsic_op_nir_intrinsic_load_vertex_id, nir_intrinsic_op_nir_intrinsic_store_output,
    nir_op, nir_op_nir_op_mov, nir_op_nir_op_vec2, nir_op_nir_op_vec4, nir_shader, nir_texop,
    pipe_format_PIPE_FORMAT_R32_FLOAT, pipe_format_PIPE_FORMAT_R32G32_FLOAT,
    pipe_format_PIPE_FORMAT_R32G32B32_FLOAT, pipe_format_PIPE_FORMAT_R32G32B32A32_FLOAT,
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

/// One entry of the value table: a NIR def mapped to the register it lives in,
/// the C++ `ValEntry` (`lg1xx_aco_isel.cpp:192`). `temp` is the temp id in the
/// def's register class, or the physical register number when `fixed` is set.
/// `reg_class` is which register file the temp lives in. `fixed` is true when
/// `temp` is a FIXED hardware-ABI register (the VS fetch dest, the FS interp
/// result) rather than an SSA temp the register allocator assigns. `def` is
/// the def pointer `ctx_val` compares, the C++ `v.def == def` pointer
/// compare.
#[derive(Debug)]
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
/// this true. The textured-FS diffuse path (a consumer-point deferral, lands
/// with the textures slice) leaves it false.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the consumer-point flush that reads these lands with the ALU, export and texture slices"
    )
)]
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
/// per-shader state the walk carries. The instruction bodies that consume the
/// texture and interpolation state land with their slices. The field names
/// mirror the C++ `Isel` members (`lg1xx_aco_isel.cpp:216`, `:217`, `:222` for
/// the next_ counters, `:241` and `:244` for the vs_ flags), so the shared
/// next_ prefix marks each counter as the next id or base to hand out in its
/// register file, and the shared vs_ prefix marks each flag as vertex-shader
/// texture-fetch state.
#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "these five bools are the independent flags of the C++ Isel context (is_fs, vs_has_tex, vs_vtf_on, vs_fetch_ready and m0_ready), not mutually exclusive states, so a state-machine enum does not fit"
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
    /// into `v_mov`/`v_mul` moves. The collection is implemented, but nothing
    /// wires it into the walk yet. That wiring lands with the export slice.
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

    /// Pre-scan reserve v0 for the VS vertex id, the C++ `load_vertex_id`
    /// pre-scan (`lg1xx_aco_isel.cpp:3873`). For a non-fragment stage, each
    /// `load_vertex_id` registers its def in the value table at v0 and raises
    /// `next_vgpr` to 1, so the register allocator never hands v0 out as a temp.
    /// The stage guard keeps an FS `load_vertex_id`, illegal GLSL that
    /// `nir_lower_system_values` can produce, from colliding with the FS
    /// barycentric v0. The C++ registers the vertex id as a non-fixed VGPR
    /// entry, the `ValEntry` `fixed` default, and reserves v0 through the
    /// `next_vgpr` raise. The C++ walks every block of the CF tree with
    /// `nir_foreach_block`, and this top-level walk matches it only while the
    /// skeleton rejects non-block bodies, the same deferral `prescan_vtf`
    /// carries.
    fn prescan_load_vertex_id(&mut self, func_impl: &nir_function_impl) {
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
    /// CF tree, and this top-level walk matches it only while the skeleton
    /// rejects non-block bodies.
    #[expect(
        clippy::too_many_lines,
        reason = "a faithful port of the C++ attribute pre-scan (lg1xx_aco_isel.cpp:3947), one walk that collects the distinct load_input bases, the per-attribute component counts, the vbase steps, the SRD pairs and the VADDR landing, splitting the walk would diverge from the C++ control flow"
    )]
    fn prescan_vs_attributes(&mut self, func_impl: &nir_function_impl, attr_src_formats: &[u32]) {
        let mut bases: Vec<u32> = Vec::new();
        let mut maxcomp: Vec<u32> = Vec::new();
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
                if intr.intrinsic != nir_intrinsic_op_nir_intrinsic_load_input {
                    continue;
                }
                // The C++ reads base and component unchecked. A load_input maps
                // both flags, so a read fails only on a negative const_index,
                // invalid NIR, which this skips defensively the way
                // count_constants does instead of wrapping like the C++.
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

    /// Emit the FS barycentric interpolation `v_interp_p1` for a
    /// `load_interpolated_input`, the C++ `emit_interp`
    /// (`lg1xx_aco_isel.cpp:960`). `v_interp_p1` (the I barycentric, slot 0) and
    /// `v_interp_p2` (the J barycentric, slot 1) both write the same dst, p2
    /// accumulating onto p1. This is the non-textured eager path: p1 emits now,
    /// the dest is a fixed VGPR from v2 (raise `next_vgpr` past the v0/v1
    /// barycentric hardware inputs), and the dest is registered as a `Fixed`
    /// `ValEntry` and a `PendingInterp` whose `p1_emitted` is set. The
    /// `v_interp_p2` is deferred to [`Isel::flush_interp_p2`], which a consumer
    /// calls before it reads the accumulated value, so every p1 precedes every
    /// p2. The textured-FS diffuse deferral (p1 and p2 both deferred past the
    /// WQM epilogue and MIMG, landing on v0) and the `fs_has_tex` and
    /// `is_tex_coord` machinery land with the textures slice.
    ///
    /// # Errors
    ///
    /// [`Select::UnsupportedIntrinsic`] when the stage is not a fragment shader
    /// (the C++ `!is_fs` guard), when `attr` or `chan` overflows the 8-bit
    /// `attr<<2|chan` field, or when the result VGPR would reach [`MAX_REGS`],
    /// the three C++ false returns, reported through the one reason the walk
    /// carries for an intrinsic it cannot emit here.
    fn emit_interp(&mut self, intr: &nir_intrinsic_instr) -> Result<(), Select> {
        // The interp is FS-only, it reads the barycentric v0/v1 and m0. Valid
        // NIR never puts a load_interpolated_input in a VS, the C++ guards the
        // stage anyway so illegal NIR cannot silently emit wrong code.
        if !self.is_fs {
            return Err(Select::UnsupportedIntrinsic(intr.intrinsic));
        }
        // The C++ reads base and component unchecked, this port falls back to 0
        // on a negative const_index the way emit_buffer_load does.
        let attr = nir::intrinsic_base(intr).unwrap_or(0);
        let chan = nir::intrinsic_component(intr).unwrap_or(0);
        self.emit_m0_setup();
        // Keep attr and chan within the 8-bit (attr<<2|chan) field.
        if attr > 63 || chan > 3 {
            return Err(Select::UnsupportedIntrinsic(intr.intrinsic));
        }
        // v0 and v1 are the FS barycentric I/J hardware inputs, the interp
        // results start at v2, so raise next_vgpr past them. The non-textured
        // FS is never deferred (fs_has_tex lands with the textures slice), so
        // p1 emits now and the result is a fixed VGPR.
        if self.next_vgpr < FS_INTERP_RESULT_VGPR {
            self.next_vgpr = FS_INTERP_RESULT_VGPR;
        }
        let phys = self.next_vgpr;
        self.next_vgpr += 1;
        if phys >= MAX_REGS {
            return Err(Select::UnsupportedIntrinsic(intr.intrinsic));
        }
        let def = std::ptr::from_ref(&intr.def);
        self.pending_interps.push(PendingInterp {
            def,
            attr,
            chan,
            phys,
            p1_emitted: true,
        });
        self.vals.push(ValEntry {
            def,
            temp: phys,
            reg_class: RegClass::Vgpr,
            fixed: true,
        });
        let p1 = self.append(Opcode::InterpP1);
        p1.dst = Operand::Fixed {
            phys,
            class: RegClass::Vgpr,
        };
        p1.aux[0] = attr;
        p1.aux[1] = chan;
        p1.aux[2] = 0; // slot 0 = p10 = the I barycentric
        Ok(())
    }

    /// Emit the `v_interp_p2` for every pending interp whose `v_interp_p1` is
    /// already out, the C++ `flush_interp_p2` (`lg1xx_aco_isel.cpp:935`). All p1
    /// precede all p2, the closed-source `p1u,p1v,p2u,p2v` order, so by the time
    /// a consumer reads the accumulated value the J term is in. The C++ returns
    /// true unconditionally, so this is infallible.
    ///
    /// The consumer that calls this (the operand resolution, the ALU, the
    /// texture and the export paths) lands in a later slice, so the lib build
    /// has no caller until then. The expectation is gated to the non-test build
    /// because the unit tests call this directly, which a plain `expect` would
    /// leave unfulfilled, and therefore denied, in the test target.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the consumer-point flush that calls this lands with the ALU, export and texture slices"
        )
    )]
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
        // The C++ reads base and component unchecked. A load_input maps both, so
        // a read fails only on a negative const_index, invalid NIR, which this
        // falls back to 0 defensively the way the pre-scan skips it instead of
        // wrapping like the C++.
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

/// Select a NIR shader into the semantic IR, ported from the C++ `select_nir`
/// (`lg1xx_aco_isel.cpp:3716`). This is the walk skeleton: the entry checks,
/// the single-block requirement, the pre-scans, the control-flow walk, the
/// per-instruction dispatch and the `s_endpgm` terminator. The instruction
/// bodies beyond the VS vertex fetch and the FS barycentric interpolation,
/// the constant collection and its wiring into the walk, the textures, the
/// exports, the ALU ops and the control flow land in later slices. Until they
/// do, every instruction
/// the dispatch does not accept is rejected with a [`Select`] reason, so a
/// single-block shader whose instructions are all skips still selects into a
/// program ending in `s_endpgm`.
///
/// The `attr_src_formats` argument is the VS vertex-fetch format array the real
/// isel reads, one `pipe_format` per attribute location. The attribute pre-scan
/// consumes it, and an empty slice runs the conservative inference.
///
/// # Errors
///
/// A [`Select`] naming the unsupported NIR feature, or the empty-body and
/// multi-block rejections the skeleton makes before the walk.
pub fn select_nir(nir: &nir_shader, attr_src_formats: &[u32]) -> Result<Program, Select> {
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

    // The pre-scans between the entry checks and the walk, the C++ order: the
    // load_vertex_id reservation (:3884), the VTF survey (:3913), the VS
    // attribute layout (:3955). The load_uniform pre-scan (:3903) and the FS
    // prologues land with the uniform and texture slices. The VTF pre-scan runs
    // only under LG1XX_VTF, default off, and raises the mask-pool-base the
    // allocator reads. The attribute pre-scan runs for every stage and wires
    // attr_src_formats into the fetch the VS walk reads.
    c.prescan_load_vertex_id(func_impl);
    if !c.is_fs && vs_tex_fetch_policy() {
        c.prescan_vtf(func_impl);
    }
    c.prescan_vs_attributes(func_impl, attr_src_formats);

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
                select_alu(c, alu)?;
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
        // The load_input dispatch (C++ :3282). A non-fragment stage fetches
        // through emit_buffer_load, an FS flat varying routes through the
        // FsFlatMode knob to the interp or the legacy fetch.
        nir_intrinsic_op_nir_intrinsic_load_input => c.emit_load_input(intr),
        // The FS barycentric interpolation (C++ :3278), emit_interp at :3279.
        nir_intrinsic_op_nir_intrinsic_load_interpolated_input => c.emit_interp(intr),
        // store_output, load_uniform and terminate_if have emit functions that
        // land with the export, uniform and compare slices.
        _ => Err(Select::UnsupportedIntrinsic(intr.intrinsic)),
    }
}

/// Dispatch one ALU instruction, the C++ `select_block` ALU case (`:3337`). The
/// vecN ops emit nothing, the operand resolver reads them per component. A
/// scalar mov whose source traces back to a `Fixed` fetch dest aliases the same
/// physical register instead of emitting a `v_mov_b32`, the C++
/// `try_alias_fetch_mov` call (`:3343`). `emit_alu` (C++ `:2356`) lands with the
/// ALU slice, so every other ALU op is rejected here.
fn select_alu(c: &mut Isel, alu: &nir_alu_instr) -> Result<(), Select> {
    if alu.op >= nir_op_nir_op_vec2 && alu.op <= nir_op_nir_op_vec4 {
        return Ok(());
    }
    if try_alias_fetch_mov(c, alu) {
        return Ok(());
    }
    Err(Select::UnsupportedAluOp(alu.op))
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
        // The vecN input count is the enum position from vec2 plus two.
        let num_inputs = alu.op - nir_op_nir_op_vec2 + 2;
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
    // The C++ reads base unchecked. A load_input maps the base flag, so a read
    // fails only on a negative const_index, invalid NIR, which this rejects
    // defensively instead of wrapping like the C++.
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{
        alu_fixture, alu_vec_fixture, block, entrypoint_shader, instr, intrinsic_fixture,
        leak_with, leak_with_tail, load_const_fixture, load_input_fixture,
        load_interpolated_input_fixture, store_output_fixture, tex_fixture, wire_empty,
        wire_forward,
    };
    use lg1xx_nir_bindings::generated::{
        nir_alu_instr, nir_alu_src, nir_cf_node_type_nir_cf_node_if, nir_if, nir_instr,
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
        nir_intrinsic_op_nir_intrinsic_load_uniform, nir_intrinsic_op_nir_intrinsic_load_vertex_id,
        nir_intrinsic_op_nir_intrinsic_store_pixel_local, nir_op_nir_op_fadd, nir_op_nir_op_mov,
        nir_op_nir_op_vec2, nir_op_nir_op_vec3, nir_op_nir_op_vec4, nir_op_nir_op_vec5, nir_shader,
        nir_texop_nir_texop_txd,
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
        let mut c = Isel::default();
        let fadd = alu_fixture(nir_op_nir_op_fadd);
        assert_eq!(
            select_alu(&mut c, fadd),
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
}
