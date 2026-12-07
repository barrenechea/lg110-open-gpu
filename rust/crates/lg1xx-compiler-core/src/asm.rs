//! Assembly: map a semantic [`Program`] plus a register [`AllocResult`] to
//! `LG1xx` machine dwords. This is the LG110 assembler, ported from the C++
//! `lg1xx_aco_assembler.cpp`, the reference it is diffed against for parity.
//!
//! The assembler knows only which `lg1xx-isa` encoder family a semantic opcode
//! belongs to and how the operand slots map to that family's arguments. Every
//! bit decision (opcode numbers, inline constant fields, literal words, the
//! SGPR/VGPR flags) is delegated to the `lg1xx-isa` encoder, which is the
//! byte-exact port of `lg1xx_encoder.c`. No field layout lives here.
//!
//! Two passes, like the C++. Pass 1 measures the word length of every block so
//! the branch backfill knows each block's word offset. It must run the real
//! encoder because the SOP1, SOP2, SOPC, VOP1 and VOP2 families can emit a
//! 32-bit literal, so the length is variable and a hand-count would mis-place
//! the offset. Pass 2 emits the words and backfills each branch with
//! `target_word - (branch_word + 1)`, the `LG1xx` SOPP imm16 convention,
//! rejecting an offset that does not fit the signed imm16.
//!
//! The result is appended to `out`, never clearing it, matching the C++ append
//! semantics so a caller that passes its own vector keeps any prior content and
//! a block with no terminator produces no extra word.
//!
//! Operand resolution mirrors the C++ `reg_name` and `to_encoder_operand`. The
//! C++ formats a physical register as a `"s<N>"`/`"v<N>"` name string and lets
//! the encoder parse it. The typed `lg1xx-isa` encoder takes a [`Reg`] directly,
//! so the port resolves a `Temp` or `Fixed` operand to its physical [`Reg`] with
//! no string. A `Special` operand resolves to the GCN-verbatim special (m0,
//! vcc, exec, scc). The register bound is the encoder's: `parse_reg` rejects a
//! number at or above 0x67, surfaced as [`EncError::BadRegister`].
//!
//! Deferred, recorded as watch items. The C++ `LG1XX_DUMP_CFG` stderr CFG dump
//! and `cfg_verify` structural check have no `no_std` stderr sink, so they are
//! not ported. They only affect diagnostics, never the emitted words, and
//! `ir::validate` is a lighter structural gate that checks id range and
//! terminator legality, but not the reachability and last-block rules that
//! `cfg_verify` checked. The typed
//! `Aux` and `SsaRef` representation changes planned for the assembler are also
//! deferred, because they are cross-cutting changes to the IR the committed
//! scheduler and register allocator consume, and this port keeps the C++ raw
//! `aux[0..4]` representation for byte-exact parity first.

use alloc::vec;
use alloc::vec::Vec;

use crate::ir::{Instruction, Opcode, Operand, Program, RegClass, SpecialReg, Term};
use crate::ra::AllocResult;
use lg1xx_isa::encoder::Operand as EncOperand;
use lg1xx_isa::encoder::SpecialReg as EncSpecialReg;
use lg1xx_isa::encoder::{
    DsOp, EncError, Inst, MimgOp, MubufOp, Reg, SmemOp, Sop1Op, Sop2Op, SopcOp, SoppOp, Vop1Op,
    Vop3Op, VopcCond, VopcDomain, enc_ds, enc_exp, enc_interp_mov, enc_interp_p1, enc_interp_p2,
    enc_mimg, enc_mubuf, enc_smem, enc_sop1, enc_sop2, enc_sopc, enc_sopp, enc_vop1, enc_vop3,
    enc_vopc,
};

/// Assembly failed. Each variant names one of the C++ `assemble` or
/// `emit_instruction` false returns, so a caller can tell what went wrong
/// without a stderr channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AsmError {
    /// The opcode has no encoder mapping, the C++ `emit_instruction` default
    /// arm, or a conditional branch terminator carried an opcode that is
    /// neither `s_cbranch_scc0` nor `s_cbranch_scc1`.
    UnsupportedOpcode(Opcode),
    /// An `s_cmp` condition or unsigned flag was out of range, the C++ `sopc_of`
    /// false: the condition must be 0..5 and the unsigned flag 0..1.
    BadSopcCondition(u32, u32),
    /// A VOPC condition code was not one the encoder enum carries. The C++ casts
    /// the raw `aux[0]` to the condition enum. The typed port rejects a value
    /// outside the enum's discriminants instead of casting into undefined
    /// behaviour.
    BadVopcCond(u32),
    /// A branch terminator targeted a block past the end, the C++ Pass 2 guard.
    BranchTargetOutOfRange(u32),
    /// A branch offset did not fit the signed imm16, the C++ -32768..32767 check.
    BranchOffsetOverflow(i64),
    /// The `lg1xx-isa` encoder rejected an operand, the C++ encoder -1: a bad
    /// register, a forbidden literal, a missing DS operand, or a non-register
    /// MUBUF vaddr.
    Encoder(EncError),
}

/// A family scalar field as the u8 the encoder takes. The C++ casts `aux[i]` to
/// `uint8_t`, keeping the low 8 bits, so the mask mirrors that truncation. The
/// masked value is at most 255, so the conversion is infallible and the
/// fallback unreachable.
fn aux_u8(v: u32) -> u8 {
    // INFALLIBLE: v & 0xFF is at most 255, so u8::try_from always succeeds.
    u8::try_from(v & 0xFF).unwrap_or(0)
}

/// A SOPP imm16 as the u16 the encoder takes. The C++ casts `aux[0]` to
/// `uint16_t`, keeping the low 16 bits. The masked value is at most 65535, so
/// the conversion is infallible and the fallback unreachable.
fn aux_u16(v: u32) -> u16 {
    // INFALLIBLE: v & 0xFFFF is at most 65535, so u16::try_from always succeeds.
    u16::try_from(v & 0xFFFF).unwrap_or(0)
}

/// A physical register number as the u8 the typed [`Reg`] takes. The C++
/// `reg_name` formats the number and the encoder `parse_reg` rejects a number at
/// or above 0x67, so the bound check stays in `reg_field`. A number above 255
/// cannot fit the u8 and saturates, which `reg_field` then rejects, matching the
/// C++ rejection.
fn phys_reg(class: RegClass, n: u32) -> Reg {
    // INFALLIBLE: the saturating fallback 255 is >= 0x67, so reg_field rejects
    // it, the same outcome as the C++ parse_reg rejecting the oversized number.
    let b = u8::try_from(n).unwrap_or(u8::MAX);
    match class {
        RegClass::Sgpr => Reg::Sgpr(b),
        RegClass::Vgpr => Reg::Vgpr(b),
    }
}

/// The `lg1xx-isa` special register an IR special maps to. The four are GCN
/// verbatim (m0=0x7C, vcc=0x6A, exec=0x7E, scc=0xFD), resolved by the encoder.
fn isa_special(s: SpecialReg) -> EncSpecialReg {
    match s {
        SpecialReg::M0 => EncSpecialReg::M0,
        SpecialReg::Vcc => EncSpecialReg::Vcc,
        SpecialReg::Exec => EncSpecialReg::Exec,
        SpecialReg::Scc => EncSpecialReg::Scc,
    }
}

/// Resolve an operand that must be a register to its physical [`Reg`], the
/// typed counterpart of the C++ `reg_name`. A `Temp` reads the per-class
/// physical map with the C++ bounds check (an out-of-range id falls back to 0),
/// a `Fixed` is already a physical number, and a `Special` resolves to the
/// GCN-verbatim special. The C++ `reg_name` has no case for `None` or an
/// immediate in a register slot. It defaults the number to 0 and the class
/// letter to `v` (a non-SGPR class), so the port mirrors that with `Vgpr(0)`.
/// That path is only reachable on malformed input, since every register slot of
/// a well-formed program is a `Temp`, `Fixed` or `Special`.
fn resolve_reg(o: Operand, alloc: &AllocResult) -> Reg {
    match o {
        Operand::Special(s) => Reg::Special(isa_special(s)),
        Operand::Fixed { phys, class } => phys_reg(class, phys),
        Operand::Temp { id, class } => {
            // INFALLIBLE: a u32 temp id fits usize, so the fallback is unreachable.
            let idx = usize::try_from(id).unwrap_or(usize::MAX);
            let map = match class {
                RegClass::Sgpr => &alloc.sgpr,
                RegClass::Vgpr => &alloc.vgpr,
            };
            phys_reg(class, *map.get(idx).unwrap_or(&0))
        }
        Operand::None | Operand::ImmI32(_) | Operand::ImmF32(_) => Reg::Vgpr(0),
    }
}

/// Convert a semantic operand into the typed `lg1xx-isa` source operand, the
/// counterpart of the C++ `to_encoder_operand`. An unused slot is `None`, a
/// `Temp`/`Fixed`/`Special` is a register, and the immediates carry through. The
/// C++ returns false only for an unknown special, which the typed
/// [`crate::ir::SpecialReg`] enum makes unrepresentable, so this is total.
fn to_encoder_operand(o: Operand, alloc: &AllocResult) -> EncOperand {
    match o {
        Operand::None => EncOperand::None,
        Operand::Temp { .. } | Operand::Fixed { .. } => EncOperand::Reg(resolve_reg(o, alloc)),
        Operand::Special(s) => EncOperand::Reg(Reg::Special(isa_special(s))),
        Operand::ImmI32(v) => EncOperand::Imm(v),
        Operand::ImmF32(v) => EncOperand::FImm(v),
    }
}

/// The SOPC opcode an `s_cmp` condition and unsigned flag select, the C++
/// `sopc_of`. The IR carries a base condition 0..5 (eq, lg, gt, ge, lt, le) and
/// an unsigned bit. Unsigned adds 6, selecting the `_u32` opcodes 0x06..0x0B.
fn sopc_of(cond: u32, is_unsigned: u32) -> Result<SopcOp, AsmError> {
    let op = match (cond, is_unsigned) {
        (0, 0) => SopcOp::CmpEqI32,
        (1, 0) => SopcOp::CmpLgI32,
        (2, 0) => SopcOp::CmpGtI32,
        (3, 0) => SopcOp::CmpGeI32,
        (4, 0) => SopcOp::CmpLtI32,
        (5, 0) => SopcOp::CmpLeI32,
        (0, 1) => SopcOp::CmpEqU32,
        (1, 1) => SopcOp::CmpLgU32,
        (2, 1) => SopcOp::CmpGtU32,
        (3, 1) => SopcOp::CmpGeU32,
        (4, 1) => SopcOp::CmpLtU32,
        (5, 1) => SopcOp::CmpLeU32,
        _ => return Err(AsmError::BadSopcCondition(cond, is_unsigned)),
    };
    Ok(op)
}

/// The VOPC condition enum a raw `aux[0]` selects. The C++ casts the raw value to
/// `lg1xx_vopc_cond`. The typed port maps the encoder enum's discriminants and
/// rejects anything else. The discriminants are GCN verbatim, unsigned is signed
/// plus 8 and handled by the encoder's `is_unsigned` flag, not here.
fn vopc_cond_of(v: u32) -> Option<VopcCond> {
    match v {
        1 => Some(VopcCond::Lt),
        2 => Some(VopcCond::Eq),
        3 => Some(VopcCond::Le),
        4 => Some(VopcCond::Gt),
        5 => Some(VopcCond::Ne),
        6 => Some(VopcCond::Ge),
        7 => Some(VopcCond::O),
        8 => Some(VopcCond::U),
        9 => Some(VopcCond::Nge),
        10 => Some(VopcCond::Nlg),
        11 => Some(VopcCond::Ngt),
        12 => Some(VopcCond::Nle),
        13 => Some(VopcCond::Neq),
        14 => Some(VopcCond::Nlt),
        _ => None,
    }
}

/// Emit one instruction into its encoded words, the C++ `emit_instruction`.
/// Returns the [`Inst`] or an error. The operand slots follow the per-family
/// convention documented next to each [`Opcode`].
#[expect(
    clippy::too_many_lines,
    reason = "faithful port of the C++ emit_instruction, one switch mapping every semantic opcode to its encoder family"
)]
fn emit_instruction(ins: &Instruction, alloc: &AllocResult) -> Result<Inst, AsmError> {
    let enc = |r: Result<Inst, EncError>| r.map_err(AsmError::Encoder);
    let s0 = || to_encoder_operand(ins.src[0], alloc);
    let s1 = || to_encoder_operand(ins.src[1], alloc);
    let s2 = || to_encoder_operand(ins.src[2], alloc);
    let dst = || resolve_reg(ins.dst, alloc);

    match ins.opcode {
        Opcode::SEndpgm => enc(enc_sopp(SoppOp::Endpgm, aux_u16(ins.aux[0]))),
        Opcode::SBranch => enc(enc_sopp(SoppOp::Branch, aux_u16(ins.aux[0]))),
        Opcode::SWaitcnt => enc(enc_sopp(SoppOp::Waitcnt, aux_u16(ins.aux[0]))),
        // s_barrier: the vendor llvm.loonggpu.s.barrier, imm16 is 0.
        Opcode::SBarrier => enc(enc_sopp(SoppOp::Barrier, 0)),

        Opcode::SLoadDword => enc(enc_smem(
            SmemOp::LoadDword,
            dst(),
            resolve_reg(ins.src[0], alloc),
            ins.aux[0],
        )),
        Opcode::SLoadDwordx4 => enc(enc_smem(
            SmemOp::LoadDwordx4,
            dst(),
            resolve_reg(ins.src[0], alloc),
            ins.aux[0],
        )),
        Opcode::SLoadDwordx8 => enc(enc_smem(
            SmemOp::LoadDwordx8,
            dst(),
            resolve_reg(ins.src[0], alloc),
            ins.aux[0],
        )),

        Opcode::SMovB32 => enc(enc_sop1(Sop1Op::MovB32, s0(), dst())),
        Opcode::SMovB64 => enc(enc_sop1(Sop1Op::MovB64, s0(), dst())),
        Opcode::SWqmB64 => enc(enc_sop1(Sop1Op::WqmB64, s0(), dst())),

        Opcode::SAddI32
        | Opcode::SAndB32
        | Opcode::SOrB32
        | Opcode::SXorB32
        | Opcode::SAndB64
        | Opcode::SAndn2B64
        | Opcode::SMulI32
        | Opcode::SLshlB32 => {
            let op = match ins.opcode {
                Opcode::SAddI32 => Sop2Op::AddI32,
                Opcode::SAndB32 => Sop2Op::AndB32,
                Opcode::SOrB32 => Sop2Op::OrB32,
                Opcode::SXorB32 => Sop2Op::XorB32,
                Opcode::SAndB64 => Sop2Op::AndB64,
                Opcode::SAndn2B64 => Sop2Op::Andn2B64,
                Opcode::SMulI32 => Sop2Op::MulI32,
                Opcode::SLshlB32 => Sop2Op::LshlB32,
                _ => return Err(AsmError::UnsupportedOpcode(ins.opcode)),
            };
            enc(enc_sop2(op, s0(), s1(), dst()))
        }

        Opcode::SCmp => {
            let op = sopc_of(ins.aux[0], ins.aux[1])?;
            enc(enc_sopc(op, s0(), s1()))
        }

        Opcode::VMovB32 => enc(enc_vop1(Vop1Op::MovB32, s0(), dst())),

        Opcode::VAddF32
        | Opcode::VSubF32
        | Opcode::VMulF32
        | Opcode::VSinF32
        | Opcode::VCosF32
        | Opcode::VSqrtF32
        | Opcode::VRcpF32
        | Opcode::VFractF32
        | Opcode::VTruncF32
        | Opcode::VCeilF32
        | Opcode::VFloorF32
        | Opcode::VExpF32
        | Opcode::VLogF32
        | Opcode::VRsqF32
        | Opcode::VCvtF32Ubyte0
        | Opcode::VMulI32I24
        | Opcode::VMulU32U24
        | Opcode::VMulHiI32
        | Opcode::VFmaF32
        | Opcode::VMacF32
        | Opcode::VMadF32
        | Opcode::VMinF32
        | Opcode::VMaxF32
        | Opcode::VMed3F32
        | Opcode::VMaxF32Clamp
        | Opcode::VAddU32
        | Opcode::VAndB32
        | Opcode::VOrB32
        | Opcode::VXorB32
        | Opcode::VLshlrevB32
        | Opcode::VLshrrevB32
        | Opcode::VAshrrevI32
        | Opcode::VCvtF32I32
        | Opcode::VCvtF32U32
        | Opcode::VCvtU32F32
        | Opcode::VCvtI32F32
        | Opcode::VCndmaskB32 => {
            let op = match ins.opcode {
                Opcode::VAddF32 => Vop3Op::AddF32,
                Opcode::VSubF32 => Vop3Op::SubF32,
                Opcode::VMulF32 => Vop3Op::MulF32,
                Opcode::VSinF32 => Vop3Op::SinF32,
                Opcode::VCosF32 => Vop3Op::CosF32,
                Opcode::VSqrtF32 => Vop3Op::SqrtF32,
                Opcode::VRcpF32 => Vop3Op::RcpF32,
                Opcode::VFractF32 => Vop3Op::FractF32,
                Opcode::VTruncF32 => Vop3Op::TruncF32,
                Opcode::VCeilF32 => Vop3Op::CeilF32,
                Opcode::VFloorF32 => Vop3Op::FloorF32,
                Opcode::VExpF32 => Vop3Op::ExpF32,
                Opcode::VLogF32 => Vop3Op::LogF32,
                Opcode::VRsqF32 => Vop3Op::RsqF32,
                Opcode::VCvtF32Ubyte0 => Vop3Op::CvtF32Ubyte0,
                Opcode::VMulI32I24 => Vop3Op::MulI32I24,
                Opcode::VMulU32U24 => Vop3Op::MulU32U24,
                Opcode::VMulHiI32 => Vop3Op::MulHiI32,
                Opcode::VFmaF32 => Vop3Op::FmaF32,
                Opcode::VMacF32 => Vop3Op::MacF32,
                Opcode::VMadF32 => Vop3Op::MadF32,
                Opcode::VMinF32 => Vop3Op::MinF32,
                Opcode::VMaxF32 => Vop3Op::MaxF32,
                Opcode::VMed3F32 => Vop3Op::Med3F32,
                Opcode::VMaxF32Clamp => Vop3Op::MaxF32Clamp,
                Opcode::VAddU32 => Vop3Op::AddU32,
                Opcode::VAndB32 => Vop3Op::AndB32,
                Opcode::VOrB32 => Vop3Op::OrB32,
                Opcode::VXorB32 => Vop3Op::XorB32,
                Opcode::VLshlrevB32 => Vop3Op::LshlrevB32,
                Opcode::VLshrrevB32 => Vop3Op::LshrrevB32,
                Opcode::VAshrrevI32 => Vop3Op::AshrrevI32,
                Opcode::VCvtF32I32 => Vop3Op::CvtF32I32,
                Opcode::VCvtF32U32 => Vop3Op::CvtF32U32,
                Opcode::VCvtU32F32 => Vop3Op::CvtU32F32,
                Opcode::VCvtI32F32 => Vop3Op::CvtI32F32,
                Opcode::VCndmaskB32 => Vop3Op::CndmaskB32,
                _ => return Err(AsmError::UnsupportedOpcode(ins.opcode)),
            };
            enc(enc_vop3(op, s0(), s1(), s2(), dst()))
        }

        Opcode::VCmp => {
            // aux[2] is the domain (0 = f32, else i32/u32), aux[0] the condition
            // code, aux[1] the unsigned flag. u32 keeps the +8 CC via the
            // unsigned flag, so LG1xx does not use GCN's distinct u32 group.
            let domain = if ins.aux[2] == 0 {
                VopcDomain::F32
            } else {
                VopcDomain::I32
            };
            let cond = vopc_cond_of(ins.aux[0]).ok_or(AsmError::BadVopcCond(ins.aux[0]))?;
            enc(enc_vopc(domain, cond, ins.aux[1] != 0, s0(), s1(), dst()))
        }

        // aux[0]=tgt, aux[1]=en, aux[2]=done, aux[3]=vm. The four sources are the
        // export data vectors.
        Opcode::Exp => enc(enc_exp(
            aux_u8(ins.aux[0]),
            aux_u8(ins.aux[1]),
            aux_u8(ins.aux[2]),
            aux_u8(ins.aux[3]),
            resolve_reg(ins.src[0], alloc),
            resolve_reg(ins.src[1], alloc),
            resolve_reg(ins.src[2], alloc),
            resolve_reg(ins.src[3], alloc),
        )),

        Opcode::BufferLoadDword
        | Opcode::BufferLoadDwordx4
        | Opcode::BufferLoadFormatX
        | Opcode::BufferLoadFormatXy
        | Opcode::BufferLoadFormatXyzw
        | Opcode::BufferStoreFormatX
        | Opcode::BufferStoreFormatXy
        | Opcode::BufferStoreFormatXyzw
        | Opcode::BufferStoreDword
        | Opcode::BufferStoreDwordx2
        | Opcode::BufferStoreDwordx4 => {
            let op = match ins.opcode {
                Opcode::BufferLoadDword => MubufOp::LoadDword,
                Opcode::BufferLoadDwordx4 => MubufOp::LoadDwordx4,
                Opcode::BufferLoadFormatX => MubufOp::LoadFormatX,
                Opcode::BufferLoadFormatXy => MubufOp::LoadFormatXy,
                Opcode::BufferLoadFormatXyzw => MubufOp::LoadFormatXyzw,
                Opcode::BufferStoreFormatX => MubufOp::StoreFormatX,
                Opcode::BufferStoreFormatXy => MubufOp::StoreFormatXy,
                Opcode::BufferStoreFormatXyzw => MubufOp::StoreFormatXyzw,
                Opcode::BufferStoreDword => MubufOp::StoreDword,
                Opcode::BufferStoreDwordx2 => MubufOp::StoreDwordx2,
                Opcode::BufferStoreDwordx4 => MubufOp::StoreDwordx4,
                _ => return Err(AsmError::UnsupportedOpcode(ins.opcode)),
            };
            enc(enc_mubuf(
                op,
                resolve_reg(ins.src[0], alloc),
                resolve_reg(ins.src[1], alloc),
                aux_u8(ins.aux[0]),
                s2(),
            ))
        }

        Opcode::DsReadB32 | Opcode::DsReadB64 | Opcode::DsReadU8 | Opcode::DsReadI16 => {
            let op = match ins.opcode {
                Opcode::DsReadB32 => DsOp::ReadB32,
                Opcode::DsReadB64 => DsOp::ReadB64,
                Opcode::DsReadU8 => DsOp::ReadU8,
                Opcode::DsReadI16 => DsOp::ReadI16,
                _ => return Err(AsmError::UnsupportedOpcode(ins.opcode)),
            };
            // A read has a destination and no data operand.
            enc(enc_ds(
                op,
                resolve_reg(ins.src[0], alloc),
                Some(dst()),
                None,
            ))
        }
        Opcode::DsWriteB32 => {
            // A write has a data operand and no destination.
            enc(enc_ds(
                DsOp::WriteB32,
                resolve_reg(ins.src[0], alloc),
                None,
                Some(resolve_reg(ins.src[1], alloc)),
            ))
        }
        Opcode::DsAddRtnU32 | Opcode::DsMinRtnU32 | Opcode::DsMaxRtnI32 | Opcode::DsXorRtnB32 => {
            let op = match ins.opcode {
                Opcode::DsAddRtnU32 => DsOp::AddRtnU32,
                Opcode::DsMinRtnU32 => DsOp::MinRtnU32,
                Opcode::DsMaxRtnI32 => DsOp::MaxRtnI32,
                Opcode::DsXorRtnB32 => DsOp::XorRtnB32,
                _ => return Err(AsmError::UnsupportedOpcode(ins.opcode)),
            };
            // An atomic-rtn has both a destination and a data operand.
            enc(enc_ds(
                op,
                resolve_reg(ins.src[0], alloc),
                Some(dst()),
                Some(resolve_reg(ins.src[1], alloc)),
            ))
        }

        // aux[0]=attr, aux[1]=chan, aux[2]=slot (0=p10, 1=p20, 2=p0).
        Opcode::InterpMov => enc(enc_interp_mov(
            aux_u8(ins.aux[0]),
            aux_u8(ins.aux[1]),
            dst(),
            aux_u8(ins.aux[2]),
        )),
        Opcode::InterpP1 => enc(enc_interp_p1(
            aux_u8(ins.aux[0]),
            aux_u8(ins.aux[1]),
            dst(),
            aux_u8(ins.aux[2]),
        )),
        Opcode::InterpP2 => enc(enc_interp_p2(
            aux_u8(ins.aux[0]),
            aux_u8(ins.aux[1]),
            dst(),
            aux_u8(ins.aux[2]),
        )),

        // dst is the vaddr VGPR, aux[0] the srsrc SGPR base, aux[1] the
        // ssamp SGPR base, aux[2] the dmask, aux[3] the vdata VGPR. The C++ spells
        // each register number as a full name and lets parse_reg apply the bound, so
        // the three register slots use the saturating phys_reg, while only the dmask
        // is a uint8_t cast. MIMG reads SRD content, not a VA.
        Opcode::ImageSample => enc(enc_mimg(
            MimgOp::ImageSample,
            aux_u8(ins.aux[2]),
            0, /* unorm */
            0, /* r128 */
            dst(),
            phys_reg(RegClass::Vgpr, ins.aux[3]),
            phys_reg(RegClass::Sgpr, ins.aux[0]),
            phys_reg(RegClass::Sgpr, ins.aux[1]),
        )),

        _ => Err(AsmError::UnsupportedOpcode(ins.opcode)),
    }
}

/// Assemble every instruction of `prog`, in schedule order, into `out`, using
/// `alloc` to resolve `Temp` operands to physical registers. The words are
/// appended to `out`, which is never cleared, matching the C++ append semantics.
/// Returns an error on an unsupported opcode, a malformed operand, a branch
/// target past the end, or a branch offset that does not fit the imm16.
///
/// # Errors
///
/// An [`AsmError`] naming the first instruction or branch that failed, or an
/// [`EncError`] from the `lg1xx-isa` encoder.
pub fn assemble(prog: &Program, alloc: &AllocResult, out: &mut Vec<u32>) -> Result<(), AsmError> {
    // ---- Pass 1: measure. A branch terminator is always one word, and block
    // offsets are measured from the program's first word. The real encoder runs
    // here because a literal-bearing instruction has a variable length.
    let mut block_off = vec![0u32; prog.blocks.len()];
    let mut pc = 0u32;
    for (i, block) in prog.blocks.iter().enumerate() {
        block_off[i] = pc;
        for ins in &block.instructions {
            let inst = emit_instruction(ins, alloc)?;
            // INFALLIBLE: an instruction word count fits u32, so the fallback is unreachable.
            pc += u32::try_from(inst.len()).unwrap_or(u32::MAX);
        }
        if block.term.kind != Term::Fallthrough {
            pc += 1;
        }
    }

    // ---- Pass 2: emit and backfill. out is not cleared, so a single-block
    // program is byte-identical to the no-terminator form.
    pc = 0;
    for block in &prog.blocks {
        for ins in &block.instructions {
            let inst = emit_instruction(ins, alloc)?;
            out.extend(inst.words());
            // INFALLIBLE: an instruction word count fits u32, so the fallback is unreachable.
            pc += u32::try_from(inst.len()).unwrap_or(u32::MAX);
        }

        let t = &block.term;
        if t.kind == Term::Fallthrough {
            continue;
        }
        // INFALLIBLE: a u32 block id fits usize, so the fallback is unreachable.
        let target = usize::try_from(t.target).unwrap_or(usize::MAX);
        if target >= prog.blocks.len() {
            return Err(AsmError::BranchTargetOutOfRange(t.target));
        }

        // The LG1xx SOPP imm16 is the target word address minus the branch word
        // address plus one, grouped as target minus (branch plus one), settled by
        // three empirical samples. u32 to i64 is infallible, so the offset
        // arithmetic is a plain signed subtraction.
        let off = i64::from(block_off[target]) - (i64::from(pc) + 1);
        if !(-32768..=32767).contains(&off) {
            return Err(AsmError::BranchOffsetOverflow(off));
        }

        let op = if t.kind == Term::Branch {
            SoppOp::Branch
        } else if t.opcode == Opcode::SCbranchScc0 {
            SoppOp::CbranchScc0
        } else if t.opcode == Opcode::SCbranchScc1 {
            SoppOp::CbranchScc1
        } else {
            return Err(AsmError::UnsupportedOpcode(t.opcode));
        };
        // off is in -32768..32767, so the low 16 bits are the imm16, the C++
        // static_cast<uint16_t> of the signed offset.
        // INFALLIBLE: off & 0xFFFF is in 0..65535, so u16::try_from succeeds.
        let imm16 = u16::try_from(off & 0xFFFF).unwrap_or(0);
        let inst = enc_sopp(op, imm16).map_err(AsmError::Encoder)?;
        out.extend(inst.words());
        pc += 1;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{
        Instruction, Opcode, Operand, Program, RegClass, SpecialReg, Term, Terminator,
    };
    use crate::ra::AllocResult;
    use lg1xx_isa::encoder::EncError;

    fn empty_alloc() -> AllocResult {
        AllocResult {
            sgpr: Vec::new(),
            vgpr: Vec::new(),
            num_sgprs: 0,
            num_vgprs: 0,
        }
    }

    fn single_block(ins: Instruction) -> Program {
        let mut prog = Program::default();
        let _ = prog.add_block();
        prog.blocks[0].instructions.push(ins);
        prog
    }

    #[test]
    fn aux_u8_masks_to_the_low_byte_and_aux_u16_to_the_low_half() {
        assert_eq!(aux_u8(0), 0);
        assert_eq!(aux_u8(255), 255);
        assert_eq!(aux_u8(256), 0);
        assert_eq!(aux_u8(0x1_0102), 0x02);
        assert_eq!(aux_u16(0), 0);
        assert_eq!(aux_u16(0xFFFF), 0xFFFF);
        assert_eq!(aux_u16(0x1_0001), 0x0001);
    }

    #[test]
    fn sopc_of_maps_the_twelve_signed_and_unsigned_conditions() {
        assert_eq!(sopc_of(0, 0), Ok(SopcOp::CmpEqI32));
        assert_eq!(sopc_of(1, 0), Ok(SopcOp::CmpLgI32));
        assert_eq!(sopc_of(2, 0), Ok(SopcOp::CmpGtI32));
        assert_eq!(sopc_of(3, 0), Ok(SopcOp::CmpGeI32));
        assert_eq!(sopc_of(4, 0), Ok(SopcOp::CmpLtI32));
        assert_eq!(sopc_of(5, 0), Ok(SopcOp::CmpLeI32));
        assert_eq!(sopc_of(0, 1), Ok(SopcOp::CmpEqU32));
        assert_eq!(sopc_of(1, 1), Ok(SopcOp::CmpLgU32));
        assert_eq!(sopc_of(2, 1), Ok(SopcOp::CmpGtU32));
        assert_eq!(sopc_of(3, 1), Ok(SopcOp::CmpGeU32));
        assert_eq!(sopc_of(4, 1), Ok(SopcOp::CmpLtU32));
        assert_eq!(sopc_of(5, 1), Ok(SopcOp::CmpLeU32));
        assert_eq!(sopc_of(6, 0), Err(AsmError::BadSopcCondition(6, 0)));
        assert_eq!(sopc_of(0, 2), Err(AsmError::BadSopcCondition(0, 2)));
    }

    #[test]
    fn vopc_cond_of_covers_the_encoder_discriminants_and_rejects_the_rest() {
        assert_eq!(vopc_cond_of(1), Some(VopcCond::Lt));
        assert_eq!(vopc_cond_of(2), Some(VopcCond::Eq));
        assert_eq!(vopc_cond_of(3), Some(VopcCond::Le));
        assert_eq!(vopc_cond_of(4), Some(VopcCond::Gt));
        assert_eq!(vopc_cond_of(5), Some(VopcCond::Ne));
        assert_eq!(vopc_cond_of(6), Some(VopcCond::Ge));
        assert_eq!(vopc_cond_of(7), Some(VopcCond::O));
        assert_eq!(vopc_cond_of(8), Some(VopcCond::U));
        assert_eq!(vopc_cond_of(9), Some(VopcCond::Nge));
        assert_eq!(vopc_cond_of(10), Some(VopcCond::Nlg));
        assert_eq!(vopc_cond_of(11), Some(VopcCond::Ngt));
        assert_eq!(vopc_cond_of(12), Some(VopcCond::Nle));
        assert_eq!(vopc_cond_of(13), Some(VopcCond::Neq));
        assert_eq!(vopc_cond_of(14), Some(VopcCond::Nlt));
        assert_eq!(vopc_cond_of(0), None);
        assert_eq!(vopc_cond_of(15), None);
    }

    #[test]
    fn resolve_reg_maps_temp_fixed_and_special_to_physical_registers() {
        let alloc = AllocResult {
            sgpr: vec![7, 8],
            vgpr: vec![3],
            num_sgprs: 2,
            num_vgprs: 1,
        };
        assert_eq!(
            resolve_reg(
                Operand::Temp {
                    id: 1,
                    class: RegClass::Sgpr
                },
                &alloc
            ),
            Reg::Sgpr(8)
        );
        assert_eq!(
            resolve_reg(
                Operand::Temp {
                    id: 0,
                    class: RegClass::Vgpr
                },
                &alloc
            ),
            Reg::Vgpr(3)
        );
        assert_eq!(
            resolve_reg(
                Operand::Fixed {
                    phys: 62,
                    class: RegClass::Vgpr
                },
                &alloc
            ),
            Reg::Vgpr(62)
        );
        assert_eq!(
            resolve_reg(Operand::Special(SpecialReg::Exec), &alloc),
            Reg::Special(EncSpecialReg::Exec)
        );
        // An out-of-range temp id falls back to physical 0, the C++ bounds check.
        assert_eq!(
            resolve_reg(
                Operand::Temp {
                    id: 99,
                    class: RegClass::Sgpr
                },
                &alloc
            ),
            Reg::Sgpr(0)
        );
        // A None or immediate in a register slot defaults to v0, mirroring the C++
        // reg_name default of a zero number and a non-SGPR class letter.
        assert_eq!(resolve_reg(Operand::None, &alloc), Reg::Vgpr(0));
        assert_eq!(resolve_reg(Operand::ImmI32(7), &alloc), Reg::Vgpr(0));
    }

    #[test]
    fn a_s_endpgm_encodes_to_one_word() {
        let prog = single_block(Instruction {
            opcode: Opcode::SEndpgm,
            ..Instruction::new()
        });
        let mut out = Vec::new();
        assemble(&prog, &empty_alloc(), &mut out).expect("assemble");
        assert_eq!(out.len(), 1);
        // SOPP byte0 is the opcode, s_endpgm is 0x01.
        assert_eq!(out[0] & 0xFF, 0x01);
    }

    #[test]
    fn the_wqm_prologue_matches_the_closed_source_samples() {
        // s_mov_b64 s[4:5], exec and s_wqm_b64 exec, exec, the two words of the
        // closed fs_text.bin prologue.
        let mut prog = Program::default();
        let _ = prog.add_block();
        prog.blocks[0].instructions.push(Instruction {
            opcode: Opcode::SMovB64,
            src: [
                Operand::Special(SpecialReg::Exec),
                Operand::None,
                Operand::None,
                Operand::None,
            ],
            dst: Operand::Fixed {
                phys: 4,
                class: RegClass::Sgpr,
            },
            aux: [0; 4],
        });
        prog.blocks[0].instructions.push(Instruction {
            opcode: Opcode::SWqmB64,
            src: [
                Operand::Special(SpecialReg::Exec),
                Operand::None,
                Operand::None,
                Operand::None,
            ],
            dst: Operand::Special(SpecialReg::Exec),
            aux: [0; 4],
        });
        let mut out = Vec::new();
        assemble(&prog, &empty_alloc(), &mut out).expect("assemble");
        assert_eq!(out.len(), 2);
        assert_eq!(out[0], 0xd401_7e04);
        assert_eq!(out[1], 0xd407_7e7e);
    }

    #[test]
    fn a_backward_branch_backfills_a_negative_imm16() {
        // Block 0 branches back to itself, giving a negative imm16. The one
        // barrier instruction keeps the offset small and deterministic.
        let mut prog = Program::default();
        let _ = prog.add_block();
        let _ = prog.add_block();
        // Block 0: one s_barrier (one word), then branch back to block 0.
        prog.blocks[0].instructions.push(Instruction {
            opcode: Opcode::SBarrier,
            ..Instruction::new()
        });
        prog.blocks[0].term = Terminator {
            kind: Term::Branch,
            opcode: Opcode::SBranch,
            target: 0,
        };
        // Block 1: an s_endpgm filler giving the program a second block.
        prog.blocks[1].instructions.push(Instruction {
            opcode: Opcode::SEndpgm,
            ..Instruction::new()
        });
        let mut out = Vec::new();
        assemble(&prog, &empty_alloc(), &mut out).expect("assemble");
        // Block 0 is one barrier word plus one branch word, then block 1's endpgm.
        assert_eq!(out.len(), 3);
        // The branch is s_branch (SOPP 0x02) with imm16 = target(0) - (pc(1)+1) = -2.
        // The SOPP word is [31:24]=0xE0, [23:8]=imm16, [7:0]=op, so the imm16 is
        // the low 16 bits after an 8-bit shift.
        assert_eq!(out[1] & 0xFF, 0x02);
        let imm16 = (out[1] >> 8) & 0xFFFF;
        assert_eq!(imm16, 0xFFFE);
    }

    #[test]
    fn a_branch_target_past_the_last_block_is_rejected() {
        // The Pass 2 target guard: a branch terminator whose target block id is
        // at or past the block count is rejected before any offset is computed.
        let mut prog = Program::default();
        let _ = prog.add_block();
        prog.blocks[0].instructions.push(Instruction {
            opcode: Opcode::SBarrier,
            ..Instruction::new()
        });
        prog.blocks[0].term = Terminator {
            kind: Term::Branch,
            opcode: Opcode::SBranch,
            target: 5,
        };
        let mut out = Vec::new();
        // Target 5 is past the single block, so the target guard fires first.
        assert_eq!(
            assemble(&prog, &empty_alloc(), &mut out),
            Err(AsmError::BranchTargetOutOfRange(5))
        );
    }

    #[test]
    fn a_branch_offset_beyond_the_signed_imm16_is_rejected() {
        // The imm16 backfill is a signed 16-bit offset, so a forward branch whose
        // target sits more than 32767 words away cannot be encoded. Block 1 holds
        // 32768 one-word instructions, pushing block 2 to word offset 32770, so
        // the branch in block 0 computes off = 32770 - 2 = 32768, one past the
        // signed imm16 range.
        let mut prog = Program::default();
        let _ = prog.add_block();
        let _ = prog.add_block();
        let _ = prog.add_block();
        prog.blocks[0].instructions.push(Instruction {
            opcode: Opcode::SBarrier,
            ..Instruction::new()
        });
        prog.blocks[0].term = Terminator {
            kind: Term::Branch,
            opcode: Opcode::SBranch,
            target: 2,
        };
        for _ in 0..32768 {
            prog.blocks[1].instructions.push(Instruction::new());
        }
        prog.blocks[2].instructions.push(Instruction::new());
        let mut out = Vec::new();
        assert_eq!(
            assemble(&prog, &empty_alloc(), &mut out),
            Err(AsmError::BranchOffsetOverflow(32768))
        );
    }

    #[test]
    fn an_unsupported_opcode_is_rejected() {
        // SCbranchScc0 is a terminator opcode, not an instruction, so an
        // instruction carrying it has no encoder mapping.
        let prog = single_block(Instruction {
            opcode: Opcode::SCbranchScc0,
            ..Instruction::new()
        });
        let mut out = Vec::new();
        assert_eq!(
            assemble(&prog, &empty_alloc(), &mut out),
            Err(AsmError::UnsupportedOpcode(Opcode::SCbranchScc0))
        );
    }

    #[test]
    fn a_register_above_the_encoder_bound_is_rejected() {
        // A fixed VGPR at 0x67 is the first unencodable register, the C++
        // parse_reg rejection surfaced as BadRegister.
        let prog = single_block(Instruction {
            opcode: Opcode::VMovB32,
            src: [Operand::None, Operand::None, Operand::None, Operand::None],
            dst: Operand::Fixed {
                phys: 0x67,
                class: RegClass::Vgpr,
            },
            aux: [0; 4],
        });
        let mut out = Vec::new();
        assert_eq!(
            assemble(&prog, &empty_alloc(), &mut out),
            Err(AsmError::Encoder(EncError::BadRegister))
        );
    }

    #[test]
    fn assemble_appends_without_clearing_the_output() {
        // The C++ append semantics: prior content is preserved.
        let prog = single_block(Instruction {
            opcode: Opcode::SEndpgm,
            ..Instruction::new()
        });
        let mut out = vec![0xAAAA_AAAA];
        assemble(&prog, &empty_alloc(), &mut out).expect("assemble");
        assert_eq!(out.len(), 2);
        assert_eq!(out[0], 0xAAAA_AAAA);
    }

    #[test]
    fn an_image_sample_encodes_the_documented_slots() {
        // dst is the vaddr, aux[0] the srsrc, aux[1] the ssamp, aux[2] the dmask
        // and aux[3] the vdata. word1 packs vaddr | vdata<<8 | (srsrc>>2)<<18 |
        // (ssamp>>2)<<26.
        let prog = single_block(Instruction {
            opcode: Opcode::ImageSample,
            src: [Operand::None, Operand::None, Operand::None, Operand::None],
            dst: Operand::Fixed {
                phys: 2,
                class: RegClass::Vgpr,
            },
            aux: [8, 0, 0xF, 4],
        });
        let mut out = Vec::new();
        assemble(&prog, &empty_alloc(), &mut out).expect("assemble");
        assert_eq!(out.len(), 2);
        assert_eq!(out[1], 0x0008_0402);
    }

    #[test]
    fn an_image_sample_register_above_the_bound_is_rejected() {
        // The C++ spells each MIMG register as a full name and parse_reg applies
        // the 0x67 bound, so an srsrc of 0x100 is rejected, not truncated to s0.
        let prog = single_block(Instruction {
            opcode: Opcode::ImageSample,
            src: [Operand::None, Operand::None, Operand::None, Operand::None],
            dst: Operand::Fixed {
                phys: 0,
                class: RegClass::Vgpr,
            },
            aux: [0x100, 0, 0xF, 2],
        });
        let mut out = Vec::new();
        assert_eq!(
            assemble(&prog, &empty_alloc(), &mut out),
            Err(AsmError::Encoder(EncError::BadRegister))
        );
    }

    #[test]
    fn a_non_inline_immediate_appends_a_literal_word() {
        // SOP1 with a src0 outside the inline 0..64 and -16..-1 range emits a
        // 0xFF field plus a trailing literal word, so the instruction is two
        // words and the two-pass measurement sees the variable length.
        let prog = single_block(Instruction {
            opcode: Opcode::SMovB32,
            src: [
                Operand::ImmI32(0x0123_4567),
                Operand::None,
                Operand::None,
                Operand::None,
            ],
            dst: Operand::Fixed {
                phys: 0,
                class: RegClass::Sgpr,
            },
            aux: [0; 4],
        });
        let mut out = Vec::new();
        assemble(&prog, &empty_alloc(), &mut out).expect("assemble");
        assert_eq!(out.len(), 2);
        assert_eq!(out[1], 0x0123_4567);
    }

    #[test]
    fn a_cbranch_terminator_encodes_the_scc_opcode() {
        // A CBranch terminator with s_cbranch_scc0 emits the SOPP scc0 opcode
        // byte 0x04 for a valid target.
        let mut prog = Program::default();
        let _ = prog.add_block();
        let _ = prog.add_block();
        prog.blocks[0].term = Terminator {
            kind: Term::CBranch,
            opcode: Opcode::SCbranchScc0,
            target: 1,
        };
        prog.blocks[1].instructions.push(Instruction {
            opcode: Opcode::SEndpgm,
            ..Instruction::new()
        });
        let mut out = Vec::new();
        assemble(&prog, &empty_alloc(), &mut out).expect("assemble");
        // Block 0 holds only the terminator, one word, then block 1's endpgm.
        assert_eq!(out.len(), 2);
        assert_eq!(out[0] & 0xFF, 0x04);
    }

    #[test]
    fn the_branch_offset_counts_a_literal_word_not_one() {
        // The two-pass measurement exists because a literal-bearing instruction
        // is two words, so a hand-count that assumes one word per instruction
        // would mis-place a later branch. Block 0 holds one such instruction,
        // then a CBranch to block 2, skipping block 1. Block 2 starts at word 4
        // and the branch word is word 2, so the offset is 4 - (2 + 1) = 1. A
        // one-word hand-count would put block 2 at word 3 and give an offset of 0.
        let mut prog = Program::default();
        let _ = prog.add_block();
        let _ = prog.add_block();
        let _ = prog.add_block();
        prog.blocks[0].instructions.push(Instruction {
            opcode: Opcode::SMovB32,
            src: [
                Operand::ImmI32(0x0123_4567),
                Operand::None,
                Operand::None,
                Operand::None,
            ],
            dst: Operand::Fixed {
                phys: 0,
                class: RegClass::Sgpr,
            },
            aux: [0; 4],
        });
        prog.blocks[0].term = Terminator {
            kind: Term::CBranch,
            opcode: Opcode::SCbranchScc0,
            target: 2,
        };
        prog.blocks[1].instructions.push(Instruction {
            opcode: Opcode::SEndpgm,
            ..Instruction::new()
        });
        prog.blocks[2].instructions.push(Instruction {
            opcode: Opcode::SEndpgm,
            ..Instruction::new()
        });
        let mut out = Vec::new();
        assemble(&prog, &empty_alloc(), &mut out).expect("assemble");
        assert_eq!(out.len(), 5);
        assert_eq!(out[1], 0x0123_4567);
        assert_eq!(out[2] & 0xFF, 0x04);
        assert_eq!((out[2] >> 8) & 0xFFFF, 1);
    }

    /// Assemble `ins` as a one-instruction program and require the words to
    /// equal the ones `expected` encodes. The semantic instruction and the
    /// encoder call are built from the same operands, so a mismatch means a
    /// wrong opcode-to-family mapping arm, not an operand bug.
    fn assert_maps_to(ins: Instruction, expected: Result<Inst, EncError>) {
        let opcode = ins.opcode;
        let mut out = Vec::new();
        assemble(&single_block(ins), &empty_alloc(), &mut out)
            .unwrap_or_else(|e| panic!("{opcode:?}: assemble {e:?}"));
        let expected = expected.unwrap_or_else(|e| panic!("{opcode:?}: encoder {e:?}"));
        assert_eq!(out, expected.words(), "{opcode:?}: words");
    }

    fn vgpr(n: u32) -> Operand {
        Operand::Fixed {
            phys: n,
            class: RegClass::Vgpr,
        }
    }

    fn sgpr(n: u32) -> Operand {
        Operand::Fixed {
            phys: n,
            class: RegClass::Sgpr,
        }
    }

    /// The shared signature of the three VINTRP encoders, factored out so the
    /// mapping table below can hold them as function pointers.
    type InterpFn = fn(u8, u8, Reg, u8) -> Result<Inst, EncError>;

    #[test]
    fn the_vop3_family_maps_every_semantic_opcode_to_its_encoder_op() {
        // The 37 VOP3 opcodes and the encoder op each must select. A transposed
        // arm, such as v_sub_f32 selecting AddF32, changes the opcode field and
        // fails here even though both encodings are valid words.
        let cases: &[(Opcode, Vop3Op)] = &[
            (Opcode::VAddF32, Vop3Op::AddF32),
            (Opcode::VSubF32, Vop3Op::SubF32),
            (Opcode::VMulF32, Vop3Op::MulF32),
            (Opcode::VSinF32, Vop3Op::SinF32),
            (Opcode::VCosF32, Vop3Op::CosF32),
            (Opcode::VSqrtF32, Vop3Op::SqrtF32),
            (Opcode::VRcpF32, Vop3Op::RcpF32),
            (Opcode::VFractF32, Vop3Op::FractF32),
            (Opcode::VTruncF32, Vop3Op::TruncF32),
            (Opcode::VCeilF32, Vop3Op::CeilF32),
            (Opcode::VFloorF32, Vop3Op::FloorF32),
            (Opcode::VExpF32, Vop3Op::ExpF32),
            (Opcode::VLogF32, Vop3Op::LogF32),
            (Opcode::VRsqF32, Vop3Op::RsqF32),
            (Opcode::VCvtF32Ubyte0, Vop3Op::CvtF32Ubyte0),
            (Opcode::VMulI32I24, Vop3Op::MulI32I24),
            (Opcode::VMulU32U24, Vop3Op::MulU32U24),
            (Opcode::VMulHiI32, Vop3Op::MulHiI32),
            (Opcode::VFmaF32, Vop3Op::FmaF32),
            (Opcode::VMacF32, Vop3Op::MacF32),
            (Opcode::VMadF32, Vop3Op::MadF32),
            (Opcode::VMinF32, Vop3Op::MinF32),
            (Opcode::VMaxF32, Vop3Op::MaxF32),
            (Opcode::VMed3F32, Vop3Op::Med3F32),
            (Opcode::VMaxF32Clamp, Vop3Op::MaxF32Clamp),
            (Opcode::VAddU32, Vop3Op::AddU32),
            (Opcode::VAndB32, Vop3Op::AndB32),
            (Opcode::VOrB32, Vop3Op::OrB32),
            (Opcode::VXorB32, Vop3Op::XorB32),
            (Opcode::VLshlrevB32, Vop3Op::LshlrevB32),
            (Opcode::VLshrrevB32, Vop3Op::LshrrevB32),
            (Opcode::VAshrrevI32, Vop3Op::AshrrevI32),
            (Opcode::VCvtF32I32, Vop3Op::CvtF32I32),
            (Opcode::VCvtF32U32, Vop3Op::CvtF32U32),
            (Opcode::VCvtU32F32, Vop3Op::CvtU32F32),
            (Opcode::VCvtI32F32, Vop3Op::CvtI32F32),
            (Opcode::VCndmaskB32, Vop3Op::CndmaskB32),
        ];
        for (opcode, expected) in cases {
            let ins = Instruction {
                opcode: *opcode,
                src: [vgpr(1), vgpr(2), vgpr(3), Operand::None],
                dst: vgpr(0),
                aux: [0; 4],
            };
            assert_maps_to(
                ins,
                enc_vop3(
                    *expected,
                    EncOperand::Reg(Reg::Vgpr(1)),
                    EncOperand::Reg(Reg::Vgpr(2)),
                    EncOperand::Reg(Reg::Vgpr(3)),
                    Reg::Vgpr(0),
                ),
            );
        }
    }

    #[test]
    fn the_sop2_family_maps_every_semantic_opcode_to_its_encoder_op() {
        let cases: &[(Opcode, Sop2Op)] = &[
            (Opcode::SAddI32, Sop2Op::AddI32),
            (Opcode::SAndB32, Sop2Op::AndB32),
            (Opcode::SOrB32, Sop2Op::OrB32),
            (Opcode::SXorB32, Sop2Op::XorB32),
            (Opcode::SAndB64, Sop2Op::AndB64),
            (Opcode::SAndn2B64, Sop2Op::Andn2B64),
            (Opcode::SMulI32, Sop2Op::MulI32),
            (Opcode::SLshlB32, Sop2Op::LshlB32),
        ];
        for (opcode, expected) in cases {
            let ins = Instruction {
                opcode: *opcode,
                src: [sgpr(1), sgpr(2), Operand::None, Operand::None],
                dst: sgpr(0),
                aux: [0; 4],
            };
            assert_maps_to(
                ins,
                enc_sop2(
                    *expected,
                    EncOperand::Reg(Reg::Sgpr(1)),
                    EncOperand::Reg(Reg::Sgpr(2)),
                    Reg::Sgpr(0),
                ),
            );
        }
    }

    #[test]
    fn the_mubuf_family_maps_every_semantic_opcode_to_its_encoder_op() {
        // vdata and srsrc are registers, the offset is aux[0] and the vaddr is
        // src[2]. Load and store variants of one number must not cross over.
        let cases: &[(Opcode, MubufOp)] = &[
            (Opcode::BufferLoadDword, MubufOp::LoadDword),
            (Opcode::BufferLoadDwordx4, MubufOp::LoadDwordx4),
            (Opcode::BufferLoadFormatX, MubufOp::LoadFormatX),
            (Opcode::BufferLoadFormatXy, MubufOp::LoadFormatXy),
            (Opcode::BufferLoadFormatXyzw, MubufOp::LoadFormatXyzw),
            (Opcode::BufferStoreFormatX, MubufOp::StoreFormatX),
            (Opcode::BufferStoreFormatXy, MubufOp::StoreFormatXy),
            (Opcode::BufferStoreFormatXyzw, MubufOp::StoreFormatXyzw),
            (Opcode::BufferStoreDword, MubufOp::StoreDword),
            (Opcode::BufferStoreDwordx2, MubufOp::StoreDwordx2),
            (Opcode::BufferStoreDwordx4, MubufOp::StoreDwordx4),
        ];
        for (opcode, expected) in cases {
            let ins = Instruction {
                opcode: *opcode,
                src: [vgpr(1), sgpr(2), vgpr(3), Operand::None],
                dst: vgpr(0),
                aux: [0x20, 0, 0, 0],
            };
            assert_maps_to(
                ins,
                enc_mubuf(
                    *expected,
                    Reg::Vgpr(1),
                    Reg::Sgpr(2),
                    0x20,
                    EncOperand::Reg(Reg::Vgpr(3)),
                ),
            );
        }
    }

    #[test]
    fn the_ds_family_maps_every_semantic_opcode_to_its_encoder_op() {
        // A read carries a destination and no data, a write carries data and no
        // destination, an atomic-rtn carries both. The three shapes must not
        // cross over within the family.
        let reads: &[(Opcode, DsOp)] = &[
            (Opcode::DsReadB32, DsOp::ReadB32),
            (Opcode::DsReadB64, DsOp::ReadB64),
            (Opcode::DsReadU8, DsOp::ReadU8),
            (Opcode::DsReadI16, DsOp::ReadI16),
        ];
        for (opcode, expected) in reads {
            let ins = Instruction {
                opcode: *opcode,
                src: [vgpr(1), Operand::None, Operand::None, Operand::None],
                dst: vgpr(0),
                aux: [0; 4],
            };
            assert_maps_to(
                ins,
                enc_ds(*expected, Reg::Vgpr(1), Some(Reg::Vgpr(0)), None),
            );
        }

        let writes: &[(Opcode, DsOp)] = &[(Opcode::DsWriteB32, DsOp::WriteB32)];
        for (opcode, expected) in writes {
            let ins = Instruction {
                opcode: *opcode,
                src: [vgpr(1), vgpr(2), Operand::None, Operand::None],
                dst: Operand::None,
                aux: [0; 4],
            };
            assert_maps_to(
                ins,
                enc_ds(*expected, Reg::Vgpr(1), None, Some(Reg::Vgpr(2))),
            );
        }

        let atomics: &[(Opcode, DsOp)] = &[
            (Opcode::DsAddRtnU32, DsOp::AddRtnU32),
            (Opcode::DsMinRtnU32, DsOp::MinRtnU32),
            (Opcode::DsMaxRtnI32, DsOp::MaxRtnI32),
            (Opcode::DsXorRtnB32, DsOp::XorRtnB32),
        ];
        for (opcode, expected) in atomics {
            let ins = Instruction {
                opcode: *opcode,
                src: [vgpr(1), vgpr(2), Operand::None, Operand::None],
                dst: vgpr(0),
                aux: [0; 4],
            };
            assert_maps_to(
                ins,
                enc_ds(
                    *expected,
                    Reg::Vgpr(1),
                    Some(Reg::Vgpr(0)),
                    Some(Reg::Vgpr(2)),
                ),
            );
        }
    }

    #[test]
    fn the_smem_and_sop1_and_vop1_families_map_their_semantic_opcodes() {
        assert_maps_to(
            Instruction {
                opcode: Opcode::SLoadDword,
                src: [sgpr(1), Operand::None, Operand::None, Operand::None],
                dst: sgpr(0),
                aux: [0x30, 0, 0, 0],
            },
            enc_smem(SmemOp::LoadDword, Reg::Sgpr(0), Reg::Sgpr(1), 0x30),
        );
        assert_maps_to(
            Instruction {
                opcode: Opcode::SLoadDwordx4,
                src: [sgpr(1), Operand::None, Operand::None, Operand::None],
                dst: sgpr(0),
                aux: [0x30, 0, 0, 0],
            },
            enc_smem(SmemOp::LoadDwordx4, Reg::Sgpr(0), Reg::Sgpr(1), 0x30),
        );
        assert_maps_to(
            Instruction {
                opcode: Opcode::SLoadDwordx8,
                src: [sgpr(1), Operand::None, Operand::None, Operand::None],
                dst: sgpr(0),
                aux: [0x30, 0, 0, 0],
            },
            enc_smem(SmemOp::LoadDwordx8, Reg::Sgpr(0), Reg::Sgpr(1), 0x30),
        );

        let sop1: &[(Opcode, Sop1Op)] = &[
            (Opcode::SMovB32, Sop1Op::MovB32),
            (Opcode::SMovB64, Sop1Op::MovB64),
            (Opcode::SWqmB64, Sop1Op::WqmB64),
        ];
        for (opcode, expected) in sop1 {
            let ins = Instruction {
                opcode: *opcode,
                src: [sgpr(1), Operand::None, Operand::None, Operand::None],
                dst: sgpr(0),
                aux: [0; 4],
            };
            assert_maps_to(
                ins,
                enc_sop1(*expected, EncOperand::Reg(Reg::Sgpr(1)), Reg::Sgpr(0)),
            );
        }

        assert_maps_to(
            Instruction {
                opcode: Opcode::VMovB32,
                src: [vgpr(1), Operand::None, Operand::None, Operand::None],
                dst: vgpr(0),
                aux: [0; 4],
            },
            enc_vop1(Vop1Op::MovB32, EncOperand::Reg(Reg::Vgpr(1)), Reg::Vgpr(0)),
        );
    }

    #[test]
    fn the_vopc_sopc_exp_and_interp_families_map_their_semantic_opcodes() {
        // v_cmp: aux[0] the condition, aux[1] unsigned, aux[2] the domain. An
        // eq f32 compare on two VGPR sources into an SGPR destination.
        assert_maps_to(
            Instruction {
                opcode: Opcode::VCmp,
                src: [vgpr(1), vgpr(2), Operand::None, Operand::None],
                dst: sgpr(0),
                aux: [2, 0, 0, 0],
            },
            enc_vopc(
                VopcDomain::F32,
                VopcCond::Eq,
                false,
                EncOperand::Reg(Reg::Vgpr(1)),
                EncOperand::Reg(Reg::Vgpr(2)),
                Reg::Sgpr(0),
            ),
        );

        // s_cmp: aux[0] the base condition, aux[1] unsigned. A signed eq compare.
        assert_maps_to(
            Instruction {
                opcode: Opcode::SCmp,
                src: [sgpr(1), sgpr(2), Operand::None, Operand::None],
                dst: sgpr(0),
                aux: [0, 0, 0, 0],
            },
            enc_sopc(
                SopcOp::CmpEqI32,
                EncOperand::Reg(Reg::Sgpr(1)),
                EncOperand::Reg(Reg::Sgpr(2)),
            ),
        );

        // exp: aux[0..3] are tgt, en, done and vm, the four sources are vectors.
        assert_maps_to(
            Instruction {
                opcode: Opcode::Exp,
                src: [vgpr(1), vgpr(2), vgpr(3), vgpr(4)],
                dst: Operand::None,
                aux: [1, 2, 3, 4],
            },
            enc_exp(
                1,
                2,
                3,
                4,
                Reg::Vgpr(1),
                Reg::Vgpr(2),
                Reg::Vgpr(3),
                Reg::Vgpr(4),
            ),
        );

        let interp: &[(Opcode, InterpFn)] = &[
            (Opcode::InterpMov, enc_interp_mov),
            (Opcode::InterpP1, enc_interp_p1),
            (Opcode::InterpP2, enc_interp_p2),
        ];
        for (opcode, enc) in interp {
            let ins = Instruction {
                opcode: *opcode,
                src: [Operand::None; 4],
                dst: vgpr(0),
                aux: [5, 6, 1, 0],
            };
            assert_maps_to(ins, enc(5, 6, Reg::Vgpr(0), 1));
        }
    }

    #[test]
    fn the_sopp_barrier_and_mimg_families_map_their_semantic_opcodes() {
        assert_maps_to(
            Instruction {
                opcode: Opcode::SBarrier,
                ..Instruction::new()
            },
            enc_sopp(SoppOp::Barrier, 0),
        );

        // image_sample: dst the vaddr, aux[3] the vdata, aux[0] srsrc and
        // aux[1] ssamp, aux[2] the dmask. Already pinned slot by slot in
        // an_image_sample_encodes_the_documented_slots. Here it joins the family
        // sweep against a direct encoder call.
        assert_maps_to(
            Instruction {
                opcode: Opcode::ImageSample,
                src: [Operand::None; 4],
                dst: vgpr(2),
                aux: [8, 0, 0xF, 4],
            },
            enc_mimg(
                MimgOp::ImageSample,
                0xF,
                0,
                0,
                Reg::Vgpr(2),
                Reg::Vgpr(4),
                Reg::Sgpr(8),
                Reg::Sgpr(0),
            ),
        );
    }
}
