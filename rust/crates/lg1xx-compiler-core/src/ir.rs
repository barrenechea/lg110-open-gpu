//! The semantic SSA IR: the "which instruction, which operands, which register
//! file" layer of the compiler. This is the LG110 mirror of ACO's `aco_ir.h`.
//!
//! The pipeline is NIR to this IR (isel, phase P4), then scheduling, then
//! register allocation, then assembly.

use alloc::vec::Vec;

/// Register file. `LG1xx` is wave32 with a strict SGPR/VGPR split, like GCN's
/// scalar and vector register files, so the register-allocation semantics carry
/// over unchanged. `Ord` is declared so the scheduler can key its lookup maps
/// by (register file, temp id) in a `no_std` `BTreeMap`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RegClass {
    Sgpr,
    Vgpr,
}

/// A semantic opcode: what an instruction does. These are not the `LG1xx` encoded
/// opcode numbers, which live in `lg1xx-isa`. The assembler maps each semantic
/// opcode to the right encoder call.
///
/// Variant names keep the instruction family prefix (`S` scalar, `V` vector,
/// `Buffer`, `Ds`, `Interp`) because the flat enum must stay unambiguous: the
/// scalar and vector files both have a `mov_b32`, an `and_b32` and friends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opcode {
    /// SOPP. `aux[0]` is an imm16, normally 0.
    SEndpgm,
    /// SOPP unconditional branch. `aux[0]` is the branch offset in words.
    SBranch,
    /// SOPP. `aux[0]` is the waitcnt bitfield.
    SWaitcnt,
    /// SOPP workgroup barrier. Vendor name `llvm.loonggpu.s.barrier`. The
    /// encoder op already exists as `LG1XX_SOPP_BARRIER` (0x0A).
    SBarrier,
    /// SMEM. `dst` is scalar, `src[0]` is the scalar base, `aux[0]` is the imm
    /// offset.
    SLoadDword,
    /// SMEM, a four-dword load.
    SLoadDwordx4,
    /// SMEM, an eight-dword load. The FS image SRD content load uses
    /// `s[8:15]`, `s[6:7]`, 0.
    SLoadDwordx8,
    /// SOP1. `dst` is scalar, `src[0]` is scalar or an immediate.
    SMovB32,
    /// SOP1, a two-scalar move. The WQM prologue saves exec with it.
    SMovB64,
    /// SOP1, the whole-quad-mode exec move.
    SWqmB64,
    /// SOP2 integer add.
    SAddI32,
    SAndB32,
    /// SOP2, the scalarized boolean or (0x14E).
    SOrB32,
    /// SOP2, the scalarized boolean xor (0x150).
    SXorB32,
    SAndB64,
    /// SOP2, `exec = exec & ~vcc`, the lane kill for `terminate_if` and discard
    /// (0x153). The closed-source divergence convention is
    /// `s_and_b64 vcc,exec,vcc`.
    SAndn2B64,
    SMulI32,
    SLshlB32,
    /// VOP1. `dst` is vector, `src[0]` is vector, scalar or an immediate.
    VMovB32,
    /// VOP3 float add.
    VAddF32,
    VSubF32,
    VMulF32,
    VSinF32,
    VCosF32,
    /// VOP3 float sqrt, a single source.
    VSqrtF32,
    /// VOP3 float reciprocal, a single source.
    VRcpF32,
    /// VOP3 single-source float family, opcodes taken from the closed gpucomp
    /// (`v_fract`=0x15B0, trunc=0x15C0, ceil=0x15D0, floor=0x15F0, exp2=0x1600,
    /// log2=0x1610, rsq=0x1640). rndne (0x15E0) is not wired: the closed fork
    /// reports "Not supported instr" with no evidence.
    VFractF32,
    VTruncF32,
    VCeilF32,
    VFloorF32,
    /// exp2.
    VExpF32,
    /// log2.
    VLogF32,
    VRsqF32,
    VCvtF32Ubyte0,
    VMulI32I24,
    VMulU32U24,
    VMulHiI32,
    /// VOP3 fused multiply-add, three sources.
    VFmaF32,
    /// VOP3 `dst += a*b`, the destination is the accumulator and the result.
    VMacF32,
    /// VOP3 non-fused `dst = a*b + c`.
    VMadF32,
    VMinF32,
    /// VOP3 max (0x10B0). `src[2]` must be a VGPR (flags bit6 = 1): leaving it
    /// None encodes as s0 with bit6 = 0, which the hardware regression gate
    /// proved produces a wrong frame. isel always fills a -inf VGPR, the max
    /// identity.
    VMaxF32,
    /// VOP3 three-source median (0x1D60). `min(a,b)` routes here as
    /// `med3(a,b,-inf)`, because 0x10B0 cannot do min and 0x10A0 is disproved
    /// on hardware.
    VMed3F32,
    /// VOP3 max with clamp to `[0,1]` (0x10B8). `src[2]` must be a VGPR like
    /// `VMaxF32`. `fsat(x)` routes here as `clamp(max(x,0),0,1)`.
    VMaxF32Clamp,
    /// VOP3 integer add (0x1190). Used by the VS vertex-fetch index
    /// (`v0 = vertex_id + offset`) and by integer index arithmetic.
    VAddU32,
    VAndB32,
    VOrB32,
    VXorB32,
    /// VOP3 `dst = src1 << src0`. NIR `ishl a<<b` maps to src0 = b, src1 = a.
    VLshlrevB32,
    VLshrrevB32,
    VAshrrevI32,
    VCvtF32I32,
    VCvtF32U32,
    VCvtU32F32,
    VCvtI32F32,
    /// VOP3 cndmask. `LG1xx` cndmask is GCN-reversed: `dst = src2 ? src1 : src0`,
    /// with src2 the VCC SGPR pair. isel places false in src0 and true in
    /// src1.
    VCndmaskB32,
    /// VOPC. `dst` is the SGPR pair the mask lands in, `aux[0]` is the VOPC
    /// condition code (lt=1, eq=2, le=3, gt=4, ne=5, ge=6), `aux[1]` is 1 for
    /// unsigned, `aux[2]` is the domain (0 = f32, 1 = i32, 2 = u32).
    VCmp,
    /// EXP export. `src[0..3]` are vectors, `aux[0]` is tgt, `aux[1]` is en,
    /// `aux[2]` is done, `aux[3]` is vm.
    Exp,
    /// MUBUF buffer load. `src[0]` is vdata, `src[1]` is the srsrc SRD SGPR
    /// pair, `src[2]` is the VADDR index VGPR, `aux[0]` is the offset. Every
    /// in-tree emitter uses IDXEN with an inline-0 soffset. Opcode numbering is
    /// GCN VI/GFX8, not SI.
    BufferLoadDword,
    BufferLoadDwordx4,
    BufferLoadFormatX,
    BufferLoadFormatXy,
    BufferLoadFormatXyzw,
    BufferStoreFormatX,
    BufferStoreFormatXy,
    BufferStoreFormatXyzw,
    BufferStoreDword,
    BufferStoreDwordx2,
    BufferStoreDwordx4,
    /// DS read. `src[0]` is the address VGPR, `dst` is the read value.
    DsReadB32,
    DsReadB64,
    DsReadU8,
    DsReadI16,
    /// DS write. `src[0]` is the address VGPR, `src[1]` is the data VGPR, `dst`
    /// is None.
    DsWriteB32,
    /// DS atomic add with return.
    DsAddRtnU32,
    DsMinRtnU32,
    DsMaxRtnI32,
    DsXorRtnB32,
    /// VINTRP move. `aux[0]` is attr, `aux[1]` is chan, `aux[2]` is param.
    InterpMov,
    /// VINTRP p1 interpolation. `aux[2]` is the slot: 0 = p10 (I barycentric),
    /// 1 = p20 (J), 2 = p0 (raw). p1 and p2 are settled on hardware.
    InterpP1,
    /// VINTRP p2 interpolation, same slot convention as `InterpP1`.
    InterpP2,
    /// MIMG texture sample. The assembler encodes vaddr from `dst`, vdata
    /// (result base) from `aux[3]`, srsrc from `aux[0]` (image SRD content
    /// `s[8:15]`), ssamp from `aux[1]` (sampler SRD content `s[0:3]`), and
    /// dmask from `aux[2]` (0xF). `src[0]` is not read by the assembler. The
    /// result base is `aux[3]`, chosen by the instruction selector, not
    /// hardware-fixed. MIMG reads SRD content, not an SRD VA pointer.
    ImageSample,
    /// SOPC scalar compare. `aux[0]` is the base condition 0..5 (eq, lg, gt,
    /// ge, lt, le), `aux[1]` is 1 for unsigned (encoding adds 6).
    SCmp,
    /// SOPP conditional branch terminator, taken when SCC is 0. The assembler
    /// encodes the target-relative offset `target-(pc+1)` into the branch
    /// word's imm16.
    SCbranchScc0,
    /// SOPP conditional branch terminator, taken when SCC is 1.
    SCbranchScc1,
}

impl Opcode {
    /// The number of physical registers a defining instruction writes into its
    /// destination, 1 for a 32-bit result. The single source of dst width, it
    /// replaces the C++ `dst_width` table in `lg1xx_aco_ra.cpp` and the
    /// duplicated `dump_dst_width` in the C++ assembler. A 64-bit or multi-register
    /// destination widens the register-allocation peak so the
    /// `.LoongGPU.config RSRC1` granulation is exact.
    #[must_use]
    pub const fn dst_width(self) -> u32 {
        match self {
            // SGPR pairs: v_cmp (the VCC mask), s_and_b64, s_mov_b64 (the WQM
            // prologue saves exec), s_wqm_b64 (whole-quad exec), and the xy MUBUF
            // load.
            Self::VCmp
            | Self::SAndB64
            | Self::SMovB64
            | Self::SWqmB64
            | Self::BufferLoadFormatXy => 2,
            // Multi-register loads: s_load_dwordx4, buffer_load_dwordx4, and the
            // xyzw MUBUF load.
            Self::SLoadDwordx4 | Self::BufferLoadDwordx4 | Self::BufferLoadFormatXyzw => 4,
            Self::SLoadDwordx8 => 8, // SGPR x8, the FS image SRD content
            // image_sample dst is the vaddr, a single VGPR, so dst width stays
            // 1. The RGBA result starts at the aux[3] vdata base the instruction
            // selector chose. Treating it as 4 is the bug that made the liveness
            // RA place the v-coordinate at v6 instead of v3. Everything else is
            // a 32-bit result.
            _ => 1,
        }
    }

    /// The width of the source operand in `slot`, 1 for a 32-bit operand. The
    /// single source of src width, it replaces the C++ `src_width` table in
    /// `lg1xx_aco_ra.cpp` and the duplicated `dump_src_width` in the C++ assembler.
    /// An SMEM load takes a 64-bit SGPR pair as its base (sbase) in slot 0, so
    /// the scan must reserve two SGPRs for it. The B64 ops read and write 64-bit
    /// SGPR pairs on their scalar operands.
    #[must_use]
    pub const fn src_width(self, slot: usize) -> u32 {
        if slot == 0
            && matches!(
                self,
                Self::SLoadDword | Self::SLoadDwordx4 | Self::SLoadDwordx8
            )
        {
            return 2; // sbase, the 64-bit SGPR pair
        }
        if matches!(self, Self::SMovB64 | Self::SWqmB64 | Self::SAndB64) {
            return 2; // the B64 scalar operands are 64-bit pairs
        }
        1
    }
}

/// A special (non-allocated) scalar register. `exec` drives the FS WQM
/// prologue and epilogue, `m0` carries interpolation parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecialReg {
    M0,
    Vcc,
    Exec,
    Scc,
}

/// An SSA operand: a virtual temp that register allocation maps to a physical
/// register in its class, an inline integer or float immediate, a special scalar
/// register, or a fixed physical register the allocator must not move.
///
/// The `Fixed` variant models hardware ABI inputs (the VS vertex id in v0,
/// driver user SGPRs) that are pre-colored. Encoding detail, an inline constant
/// field versus a 32-bit literal word, is resolved by the encoder at assembly
/// time, not here.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Operand {
    /// An unused slot.
    None,
    /// An SSA temp: `id` is the temp number, `class` the register file. The
    /// `id` stays a raw u32 until a typed SSA reference lands with the RA.
    Temp { id: u32, class: RegClass },
    /// A 32-bit integer immediate.
    ImmI32(i32),
    /// A 32-bit float immediate. The encoder reads its bits at assembly time.
    /// Comparison is IEEE value semantics, so `NaN` is not equal to itself and
    /// `0.0` equals `-0.0` even though their encodings differ.
    ImmF32(f32),
    /// A special scalar register. The enum makes an out-of-range special
    /// unrepresentable, so the C++ `validate` range check has nothing to reject
    /// here.
    Special(SpecialReg),
    /// A fixed physical register: `phys` is the physical number, `class` the
    /// register file.
    Fixed { phys: u32, class: RegClass },
}

impl Operand {
    /// The register class of a `Temp` or `Fixed` operand, or `None` for the
    /// kinds that carry no class.
    #[must_use]
    pub const fn reg_class(self) -> Option<RegClass> {
        match self {
            Self::Temp { class, .. } | Self::Fixed { class, .. } => Some(class),
            Self::None | Self::ImmI32(_) | Self::ImmF32(_) | Self::Special(_) => None,
        }
    }
}

/// One semantic instruction. Operand slots follow a per-family convention
/// documented next to each `Opcode`. `aux` carries the family scalar fields
/// (imm16, imm offset, exp target, mubuf offset, interp attr+chan+param). The
/// typed replacement for `aux` is deferred, see the `asm.rs` module docs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Instruction {
    pub opcode: Opcode,
    /// `src[0..3]`. EXP uses all four.
    pub src: [Operand; 4],
    /// The destination temp, `None` for SOPP and endpgm.
    pub dst: Operand,
    /// The family scalar fields, four u32 slots.
    pub aux: [u32; 4],
}

impl Instruction {
    /// The default instruction: `opcode` is `SEndpgm`, every slot is `None`,
    /// `aux` is all zero, matching the C++ default member initializers.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            opcode: Opcode::SEndpgm,
            src: [Operand::None; 4],
            dst: Operand::None,
            aux: [0; 4],
        }
    }
}

impl Default for Instruction {
    fn default() -> Self {
        Self::new()
    }
}

/// The block-level terminator kind. Control flow is a block-level terminator,
/// not an instruction in `instructions`, because a terminator needs a target
/// block id and `Instruction` has no free semantic field for it (`s_branch`
/// already uses `aux[0]` for the raw-word offset).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Term {
    /// Fall through to `blocks[i+1]`. The default, which keeps a single-block
    /// program's IR, RA and assembler path byte-identical to the no-terminator
    /// form.
    Fallthrough,
    /// An unconditional `s_branch` to the target.
    Branch,
    /// A conditional `s_cbranch_scc0` or `s_cbranch_scc1` to the target, falling
    /// through when the condition is false.
    CBranch,
}

/// A block terminator: the kind, the opcode that is valid for a `Branch` or
/// `CBranch`, and the target block id (`u32::MAX` means none).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Terminator {
    pub kind: Term,
    pub opcode: Opcode,
    pub target: u32,
}

impl Default for Terminator {
    fn default() -> Self {
        Self {
            kind: Term::Fallthrough,
            opcode: Opcode::SBranch,
            target: u32::MAX,
        }
    }
}

/// A basic block: a linear instruction list plus an optional block-level
/// terminator and the explicit branch targets.
///
/// Blocks are stored in RPO order, so a fall-through target is `blocks[i+1]`.
/// `successors` records only the branch targets, for the RA's CFG liveness
/// dataflow, and must agree with the terminator.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Block {
    pub instructions: Vec<Instruction>,
    pub term: Terminator,
    pub successors: Vec<u32>,
}

/// The whole shader: the SSA basic blocks in RPO order. The RA's CFG data
/// lives in each `Block::successors`.
///
/// The C++ `Program::append` helper has no counterpart here. The isel port
/// pushes `Instruction`s onto `Block::instructions` directly.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Program {
    pub blocks: Vec<Block>,
}

impl Program {
    /// Append an empty block and return its index. Index-based mutation keeps
    /// the borrow checker happy where the C++ hands out `Block&`.
    #[must_use]
    pub fn add_block(&mut self) -> usize {
        self.blocks.push(Block::default());
        self.blocks.len() - 1
    }
}

/// The implausible-temp-id ceiling the C++ `validate` uses. A temp id at or
/// above this is rejected as implausibly large.
const MAX_TEMP_ID: u32 = 1 << 20;

/// Light structural validation: every temp reference is in range and every
/// terminator is consistent. Deliberately permissive, a skeleton gate, not a
/// full ACO verifier. It does not check that a family-required source slot is
/// filled. That belongs to the assembler's per-opcode switch.
#[must_use]
pub fn validate(prog: &Program) -> bool {
    if prog.blocks.is_empty() {
        return false;
    }
    for block in &prog.blocks {
        for ins in &block.instructions {
            if !ins.src.iter().all(|&op| temp_in_range(op)) || !temp_in_range(ins.dst) {
                return false;
            }
        }
    }
    for block in &prog.blocks {
        if block.term.kind == Term::Fallthrough {
            continue;
        }
        // INFALLIBLE: usize is at least 32 bits on every supported target
        // (the x86_64 host and loongarch64), so try_from cannot fail. The
        // arm is the clippy-clean alternative to an `as` cast.
        let Ok(target) = usize::try_from(block.term.target) else {
            return false;
        };
        if target >= prog.blocks.len() {
            return false;
        }
        let ok = match block.term.kind {
            Term::Branch => block.term.opcode == Opcode::SBranch,
            Term::CBranch => {
                block.term.opcode == Opcode::SCbranchScc0
                    || block.term.opcode == Opcode::SCbranchScc1
            }
            // INFALLIBLE: the loop above skips Fallthrough blocks, so this
            // arm only exists to satisfy match exhaustiveness.
            Term::Fallthrough => true,
        };
        if !ok {
            return false;
        }
    }
    true
}

/// Whether an operand's temp id is below the `MAX_TEMP_ID` ceiling. Only
/// `Temp` operands carry an id. A `Special` is always in range because
/// `SpecialReg` cannot hold an out-of-range value.
fn temp_in_range(op: Operand) -> bool {
    match op {
        Operand::Temp { id, .. } => id < MAX_TEMP_ID,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(id: u32, class: RegClass) -> Operand {
        Operand::Temp { id, class }
    }

    fn instruction(opcode: Opcode, src: [Operand; 4], dst: Operand) -> Instruction {
        Instruction {
            opcode,
            src,
            dst,
            aux: [0; 4],
        }
    }

    #[test]
    fn instruction_new_matches_the_cpp_default_members() {
        let ins = Instruction::new();
        assert_eq!(ins.opcode, Opcode::SEndpgm);
        assert_eq!(ins.dst, Operand::None);
        assert!(ins.src.iter().all(|&op| op == Operand::None));
        assert_eq!(ins.aux, [0; 4]);
        assert_eq!(Instruction::default(), Instruction::new());
    }

    #[test]
    fn block_default_is_a_fallthrough_block_with_no_successors() {
        let block = Block::default();
        assert!(
            block.instructions.is_empty(),
            "default instructions should be empty"
        );
        assert_eq!(block.term.kind, Term::Fallthrough);
        assert_eq!(block.term.opcode, Opcode::SBranch);
        assert_eq!(block.term.target, u32::MAX);
        assert!(
            block.successors.is_empty(),
            "default successors should be empty"
        );
    }

    #[test]
    fn program_add_block_hands_out_consecutive_indices() {
        let mut prog = Program::default();
        assert_eq!(prog.add_block(), 0);
        assert_eq!(prog.add_block(), 1);
        assert_eq!(prog.add_block(), 2);
        assert_eq!(prog.blocks.len(), 3);
    }

    #[test]
    fn reg_class_reports_the_file_for_temp_and_fixed_and_none_otherwise() {
        assert_eq!(temp(0, RegClass::Sgpr).reg_class(), Some(RegClass::Sgpr));
        assert_eq!(
            Operand::Fixed {
                phys: 3,
                class: RegClass::Vgpr
            }
            .reg_class(),
            Some(RegClass::Vgpr)
        );
        assert_eq!(Operand::None.reg_class(), None);
        assert_eq!(Operand::ImmI32(1).reg_class(), None);
        assert_eq!(Operand::ImmF32(1.0).reg_class(), None);
        assert_eq!(Operand::Special(SpecialReg::Exec).reg_class(), None);
    }

    #[test]
    fn validate_rejects_an_empty_program() {
        assert!(!validate(&Program::default()));
    }

    #[test]
    fn validate_accepts_a_single_fallthrough_block() {
        let mut prog = Program::default();
        let _ = prog.add_block();
        assert!(validate(&prog));
    }

    #[test]
    fn validate_accepts_an_instruction_with_in_range_operands() {
        let mut prog = Program::default();
        let b = prog.add_block();
        prog.blocks[b].instructions.push(instruction(
            Opcode::VAddF32,
            [temp(0, RegClass::Vgpr); 4],
            temp(1, RegClass::Vgpr),
        ));
        assert!(validate(&prog));
    }

    #[test]
    fn validate_accepts_immediate_operands() {
        // The C++ validate caps only Temp ids, so immediates pass
        // (lg1xx_aco_ir.cpp:27-38). Pins the permissive side.
        let mut prog = Program::default();
        let b = prog.add_block();
        prog.blocks[b].instructions.push(instruction(
            Opcode::VAddF32,
            [
                Operand::ImmI32(1),
                Operand::ImmF32(2.5),
                Operand::None,
                Operand::None,
            ],
            temp(0, RegClass::Vgpr),
        ));
        assert!(validate(&prog));
    }

    #[test]
    fn validate_accepts_a_fixed_phys_at_or_above_the_temp_ceiling() {
        // The C++ ceiling at lg1xx_aco_ir.cpp:28 and :34 applies to Temp ids
        // only, so a Fixed operand with any phys value is accepted.
        let mut prog = Program::default();
        let b = prog.add_block();
        prog.blocks[b].instructions.push(instruction(
            Opcode::VAddF32,
            [Operand::None; 4],
            Operand::Fixed {
                phys: u32::MAX,
                class: RegClass::Vgpr,
            },
        ));
        assert!(validate(&prog));
    }

    #[test]
    fn validate_rejects_a_temp_id_at_the_ceiling() {
        let mut prog = Program::default();
        let b = prog.add_block();
        prog.blocks[b].instructions.push(instruction(
            Opcode::VAddF32,
            [temp(MAX_TEMP_ID, RegClass::Vgpr); 4],
            Operand::None,
        ));
        assert!(!validate(&prog));
    }

    #[test]
    fn validate_rejects_a_temp_dst_id_at_the_ceiling() {
        let mut prog = Program::default();
        let b = prog.add_block();
        prog.blocks[b].instructions.push(instruction(
            Opcode::VAddF32,
            [Operand::None; 4],
            temp(MAX_TEMP_ID, RegClass::Vgpr),
        ));
        assert!(!validate(&prog));
    }

    #[test]
    fn validate_accepts_a_temp_id_just_below_the_ceiling() {
        let mut prog = Program::default();
        let b = prog.add_block();
        prog.blocks[b].instructions.push(instruction(
            Opcode::VAddF32,
            [temp(MAX_TEMP_ID - 1, RegClass::Vgpr); 4],
            Operand::None,
        ));
        assert!(validate(&prog));
    }

    #[test]
    fn max_temp_id_matches_the_cpp_ceiling() {
        // Pins MAX_TEMP_ID against edits to the value the C++ validate uses,
        // 1u << 20 (lg1xx_aco_ir.cpp:28 and :34). This is a literal pin, not a
        // read of the C++, so it does not catch a C++-side change.
        assert_eq!(MAX_TEMP_ID, 1 << 20);
    }

    #[test]
    fn validate_rejects_a_terminator_targeting_past_the_last_block() {
        let mut prog = Program::default();
        let _ = prog.add_block();
        prog.blocks[0].term = Terminator {
            kind: Term::Branch,
            opcode: Opcode::SBranch,
            target: 1,
        };
        assert!(!validate(&prog));
    }

    #[test]
    fn validate_rejects_a_terminator_with_the_none_target() {
        // u32::MAX is the "no target" default, so a terminator whose target was
        // never set carries it. Both branch kinds must reject that.
        for (kind, opcode) in [
            (Term::Branch, Opcode::SBranch),
            (Term::CBranch, Opcode::SCbranchScc0),
        ] {
            let mut prog = Program::default();
            let _ = prog.add_block();
            prog.blocks[0].term = Terminator {
                kind,
                opcode,
                target: u32::MAX,
            };
            assert!(
                !validate(&prog),
                "{kind:?} with target u32::MAX must be rejected"
            );
        }
    }

    #[test]
    fn validate_rejects_a_branch_terminator_with_a_wrong_opcode() {
        let mut prog = Program::default();
        let _ = prog.add_block();
        let _ = prog.add_block();
        prog.blocks[0].term = Terminator {
            kind: Term::Branch,
            opcode: Opcode::SCbranchScc0,
            target: 1,
        };
        assert!(!validate(&prog));
    }

    #[test]
    fn validate_rejects_a_cbranch_terminator_with_a_wrong_opcode() {
        let mut prog = Program::default();
        let _ = prog.add_block();
        let _ = prog.add_block();
        prog.blocks[0].term = Terminator {
            kind: Term::CBranch,
            opcode: Opcode::SBranch,
            target: 1,
        };
        assert!(!validate(&prog));
    }

    #[test]
    fn validate_accepts_a_branch_terminator_with_s_branch() {
        let mut prog = Program::default();
        let _ = prog.add_block();
        let _ = prog.add_block();
        prog.blocks[0].term = Terminator {
            kind: Term::Branch,
            opcode: Opcode::SBranch,
            target: 1,
        };
        assert!(validate(&prog));
    }

    #[test]
    fn validate_accepts_a_cbranch_terminator_with_scc0_or_scc1() {
        for opcode in [Opcode::SCbranchScc0, Opcode::SCbranchScc1] {
            let mut prog = Program::default();
            let _ = prog.add_block();
            let _ = prog.add_block();
            prog.blocks[0].term = Terminator {
                kind: Term::CBranch,
                opcode,
                target: 1,
            };
            assert!(validate(&prog), "opcode {opcode:?} should be accepted");
        }
    }

    #[test]
    fn validate_accepts_special_and_fixed_operands_without_temp_checks() {
        let mut prog = Program::default();
        let b = prog.add_block();
        prog.blocks[b].instructions.push(instruction(
            Opcode::SBarrier,
            [Operand::None; 4],
            Operand::None,
        ));
        prog.blocks[b].instructions.push(instruction(
            Opcode::SMovB32,
            [Operand::Special(SpecialReg::Exec); 4],
            Operand::Fixed {
                phys: 2,
                class: RegClass::Sgpr,
            },
        ));
        assert!(validate(&prog));
    }

    #[test]
    fn dst_width_widens_multi_register_destinations() {
        // Pins the dst_width table against the C++ dst_width in
        // lg1xx_aco_ra.cpp:167-189. A 64-bit or multi-register destination
        // widens the register-allocation peak.
        assert_eq!(Opcode::VCmp.dst_width(), 2);
        assert_eq!(Opcode::SAndB64.dst_width(), 2);
        assert_eq!(Opcode::SMovB64.dst_width(), 2);
        assert_eq!(Opcode::SWqmB64.dst_width(), 2);
        assert_eq!(Opcode::SLoadDwordx4.dst_width(), 4);
        assert_eq!(Opcode::SLoadDwordx8.dst_width(), 8);
        assert_eq!(Opcode::BufferLoadDwordx4.dst_width(), 4);
        assert_eq!(Opcode::BufferLoadFormatXy.dst_width(), 2);
        assert_eq!(Opcode::BufferLoadFormatXyzw.dst_width(), 4);
        // image_sample dst is the vaddr, a single VGPR, the RGBA result base is
        // the vdata in aux[3], so dst width stays 1.
        assert_eq!(Opcode::ImageSample.dst_width(), 1);
        // Everything else is a 32-bit result.
        assert_eq!(Opcode::VAddF32.dst_width(), 1);
        assert_eq!(Opcode::SMovB32.dst_width(), 1);
    }

    #[test]
    fn src_width_widens_the_64bit_base_and_b64_operands() {
        // Pins the src_width table against the C++ src_width in
        // lg1xx_aco_ra.cpp:195-206. An SMEM load takes a 64-bit SGPR pair
        // (sbase) in slot 0, so the scan reserves two SGPRs for it.
        assert_eq!(Opcode::SLoadDword.src_width(0), 2);
        assert_eq!(Opcode::SLoadDwordx4.src_width(0), 2);
        assert_eq!(Opcode::SLoadDwordx8.src_width(0), 2);
        // Only slot 0 is the base, so the other slots stay 32-bit.
        assert_eq!(Opcode::SLoadDwordx4.src_width(1), 1);
        // B64 ops read/write 64-bit pairs on every scalar operand slot.
        assert_eq!(Opcode::SMovB64.src_width(0), 2);
        assert_eq!(Opcode::SMovB64.src_width(2), 2);
        assert_eq!(Opcode::SWqmB64.src_width(0), 2);
        assert_eq!(Opcode::SAndB64.src_width(0), 2);
        // Everything else is 32-bit.
        assert_eq!(Opcode::VAddF32.src_width(0), 1);
        assert_eq!(Opcode::BufferLoadDwordx4.src_width(0), 1);
    }
}
