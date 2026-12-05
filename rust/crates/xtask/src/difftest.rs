//! The encoder differential harness: the Rust `lg1xx-isa` family encoders against
//! the C `lg1xx_encoder.c`, byte for byte, on the host.
//!
//! `lg1xx-isa` is `no_std` with `forbid(unsafe_code)` and sits in the mesa profile,
//! which forbids build scripts, so the C encoder cannot be linked into it. This
//! harness lives in `xtask`, which the `ci` `LoongArch` cross steps exclude and which
//! already drives a host `cc` for `uapi-layout`. It is `forbid(unsafe_code)` too,
//! so there is no FFI: the harness generates a small C `main` that calls the C
//! encoders with the arguments baked in, compiles it with `cc` next to
//! `lg1xx_encoder.c`, runs it, and compares its words with the Rust encoders called
//! in-process for the same cases.
//!
//! One [`Case`] holds a family's typed inputs. It projects two ways, `c_call` for the
//! generated C and `rust_call` for the in-process Rust encoder, so both sides are
//! driven from one value and a divergence is a real encoding difference, not a
//! harness artifact. The generated C is transient and deterministic. On a mismatch
//! the harness prints its path so the exact C that ran can be inspected.
//!
//! The harness verifies the encoding formula and not the opcode table, since both sides
//! use a single Rust opcode value. A separate gate must pin the discriminants to the C
//! header constants (`RUST_PORT.md` section 6.2).

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::path::Path;
use std::process::Command;

use lg1xx_isa::encoder::{
    DsOp, EncError, Inst, MimgOp, MtbufOp, MubufAddrMode, MubufOp, OpcodeField, Operand, Reg,
    SmemOp, Sop1Op, Sop2Op, SopcOp, SopkOp, SoppOp, SpecialReg, VOP3_MOD_SRC0_ABS,
    VOP3_MOD_SRC2_NEG, Vop1Op, Vop2Op, Vop3Op, VopcCond, VopcDomain, enc_ds, enc_exp,
    enc_interp_mov, enc_interp_p1, enc_interp_p2, enc_mimg, enc_mtbuf, enc_mubuf, enc_mubuf_ex,
    enc_smem, enc_sop1, enc_sop2, enc_sopc, enc_sopk, enc_sopp, enc_vop1, enc_vop2, enc_vop3,
    enc_vop3_mod, enc_vopc,
};

/// The C encoder source directory, relative to the repository root.
const ENCODER_DIR: &str = "src/userspace/mesa-lg1xx/src/gallium/drivers/lg1xx";

/// One differential input: a family's typed operands and scalar fields. Each variant
/// mirrors one C `lg1xx_enc_*` signature, so `c_call` and `rust_call` agree on the
/// argument order by construction.
#[derive(Debug)]
enum Case {
    Sopp {
        op: SoppOp,
        imm16: u16,
    },
    Smem {
        op: SmemOp,
        sdst: Reg,
        sbase: Reg,
        imm: u32,
    },
    Sop1 {
        op: Sop1Op,
        src0: Operand,
        sdst: Reg,
    },
    Sop2 {
        op: Sop2Op,
        src0: Operand,
        src1: Operand,
        sdst: Reg,
    },
    Sopc {
        op: SopcOp,
        src0: Operand,
        src1: Operand,
    },
    Sopk {
        op: SopkOp,
        imm16: u16,
        sdst: Reg,
    },
    Vop1 {
        op: Vop1Op,
        src0: Operand,
        vdst: Reg,
    },
    Vop2 {
        op: Vop2Op,
        src0: Operand,
        src1: Operand,
        vdst: Reg,
    },
    Vop3 {
        op: Vop3Op,
        src0: Operand,
        src1: Operand,
        src2: Operand,
        vdst: Reg,
    },
    Vop3Mod {
        op: Vop3Op,
        src0: Operand,
        src1: Operand,
        src2: Operand,
        vdst: Reg,
        mods: u32,
    },
    Vopc {
        domain: VopcDomain,
        cond: VopcCond,
        is_unsigned: bool,
        src0: Operand,
        src1: Operand,
        sdst: Reg,
    },
    Exp {
        tgt: u8,
        en: u8,
        done: u8,
        vm: u8,
        s0: Reg,
        s1: Reg,
        s2: Reg,
        s3: Reg,
    },
    Mubuf {
        op: MubufOp,
        vdata: Reg,
        srsrc: Reg,
        offset: u8,
        vaddr: Operand,
    },
    MubufEx {
        op: MubufOp,
        vdata: Reg,
        srsrc: Reg,
        soffset: Option<Reg>,
        offset: u16,
        addr_mode: MubufAddrMode,
        vaddr: Operand,
    },
    Mtbuf {
        enabled: bool,
        op: MtbufOp,
        dfmt: u8,
        nfmt: u8,
        vdata: Reg,
        srsrc: Reg,
        soffset: Option<Reg>,
        offset: u16,
        addr_mode: MubufAddrMode,
        vaddr: Operand,
    },
    InterpP1 {
        attr: u8,
        chan: u8,
        vdst: Reg,
        slot: u8,
    },
    InterpP2 {
        attr: u8,
        chan: u8,
        vdst: Reg,
        slot: u8,
    },
    InterpMov {
        attr: u8,
        chan: u8,
        vdst: Reg,
        slot: u8,
    },
    Mimg {
        op: MimgOp,
        dmask: u8,
        unorm: u8,
        r128: u8,
        vaddr: Reg,
        vdata: Reg,
        srsrc: Reg,
        ssamp: Reg,
    },
    Ds {
        op: DsOp,
        addr: Reg,
        vdst: Option<Reg>,
        data: Option<Reg>,
    },
}

impl Case {
    /// The family name, for the per-family parity summary.
    fn family(&self) -> &'static str {
        match self {
            Case::Sopp { .. } => "sopp",
            Case::Smem { .. } => "smem",
            Case::Sop1 { .. } => "sop1",
            Case::Sop2 { .. } => "sop2",
            Case::Sopc { .. } => "sopc",
            Case::Sopk { .. } => "sopk",
            Case::Vop1 { .. } => "vop1",
            Case::Vop2 { .. } => "vop2",
            Case::Vop3 { .. } => "vop3",
            Case::Vop3Mod { .. } => "vop3_mod",
            Case::Vopc { .. } => "vopc",
            Case::Exp { .. } => "exp",
            Case::Mubuf { .. } => "mubuf",
            Case::MubufEx { .. } => "mubuf_ex",
            Case::Mtbuf { .. } => "mtbuf",
            Case::InterpP1 { .. } => "interp_p1",
            Case::InterpP2 { .. } => "interp_p2",
            Case::InterpMov { .. } => "interp_mov",
            Case::Mimg { .. } => "mimg",
            Case::Ds { .. } => "ds",
        }
    }

    /// The in-process Rust encode, the side under test.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per Case family, calling the matching lg1xx-isa encoder"
    )]
    fn rust_call(&self) -> Result<Inst, EncError> {
        match self {
            Case::Sopp { op, imm16 } => enc_sopp(*op, *imm16),
            Case::Smem {
                op,
                sdst,
                sbase,
                imm,
            } => enc_smem(*op, *sdst, *sbase, *imm),
            Case::Sop1 { op, src0, sdst } => enc_sop1(*op, *src0, *sdst),
            Case::Sop2 {
                op,
                src0,
                src1,
                sdst,
            } => enc_sop2(*op, *src0, *src1, *sdst),
            Case::Sopc { op, src0, src1 } => enc_sopc(*op, *src0, *src1),
            Case::Sopk { op, imm16, sdst } => enc_sopk(*op, *imm16, *sdst),
            Case::Vop1 { op, src0, vdst } => enc_vop1(*op, *src0, *vdst),
            Case::Vop2 {
                op,
                src0,
                src1,
                vdst,
            } => enc_vop2(*op, *src0, *src1, *vdst),
            Case::Vop3 {
                op,
                src0,
                src1,
                src2,
                vdst,
            } => enc_vop3(*op, *src0, *src1, *src2, *vdst),
            Case::Vop3Mod {
                op,
                src0,
                src1,
                src2,
                vdst,
                mods,
            } => enc_vop3_mod(*op, *src0, *src1, *src2, *vdst, *mods),
            Case::Vopc {
                domain,
                cond,
                is_unsigned,
                src0,
                src1,
                sdst,
            } => enc_vopc(*domain, *cond, *is_unsigned, *src0, *src1, *sdst),
            Case::Exp {
                tgt,
                en,
                done,
                vm,
                s0,
                s1,
                s2,
                s3,
            } => enc_exp(*tgt, *en, *done, *vm, *s0, *s1, *s2, *s3),
            Case::Mubuf {
                op,
                vdata,
                srsrc,
                offset,
                vaddr,
            } => enc_mubuf(*op, *vdata, *srsrc, *offset, *vaddr),
            Case::MubufEx {
                op,
                vdata,
                srsrc,
                soffset,
                offset,
                addr_mode,
                vaddr,
            } => enc_mubuf_ex(*op, *vdata, *srsrc, *soffset, *offset, *addr_mode, *vaddr),
            Case::Mtbuf {
                enabled,
                op,
                dfmt,
                nfmt,
                vdata,
                srsrc,
                soffset,
                offset,
                addr_mode,
                vaddr,
            } => enc_mtbuf(
                *enabled, *op, *dfmt, *nfmt, *vdata, *srsrc, *soffset, *offset, *addr_mode, *vaddr,
            ),
            Case::InterpP1 {
                attr,
                chan,
                vdst,
                slot,
            } => enc_interp_p1(*attr, *chan, *vdst, *slot),
            Case::InterpP2 {
                attr,
                chan,
                vdst,
                slot,
            } => enc_interp_p2(*attr, *chan, *vdst, *slot),
            Case::InterpMov {
                attr,
                chan,
                vdst,
                slot,
            } => enc_interp_mov(*attr, *chan, *vdst, *slot),
            Case::Mimg {
                op,
                dmask,
                unorm,
                r128,
                vaddr,
                vdata,
                srsrc,
                ssamp,
            } => enc_mimg(*op, *dmask, *unorm, *r128, *vaddr, *vdata, *srsrc, *ssamp),
            Case::Ds {
                op,
                addr,
                vdst,
                data,
            } => enc_ds(*op, *addr, *vdst, *data),
        }
    }

    /// The generated C block for this case, calling the C encoder with the arguments
    /// baked in. The MTBUF arm drives the C `LG1XX_MTBUF` environment gate from the
    /// same `enabled` value the Rust side takes.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per Case family, rendering the matching C lg1xx_enc_* call"
    )]
    fn c_call(&self, idx: usize) -> String {
        let prefix = match self {
            Case::Mtbuf { enabled, .. } => format!(
                "setenv(\"LG1XX_MTBUF\", \"{}\", 1); ",
                if *enabled { "1" } else { "0" }
            ),
            _ => String::new(),
        };
        let call = match self {
            Case::Sopp { op, imm16 } => plain("lg1xx_enc_sopp", &[opcode(*op), scalar(*imm16)]),
            Case::Smem {
                op,
                sdst,
                sbase,
                imm,
            } => plain(
                "lg1xx_enc_smem",
                &[opcode(*op), reg(*sdst), reg(*sbase), scalar(*imm)],
            ),
            Case::Sop1 { op, src0, sdst } => {
                plain("lg1xx_enc_sop1", &[opcode(*op), operand(*src0), reg(*sdst)])
            }
            Case::Sop2 {
                op,
                src0,
                src1,
                sdst,
            } => plain(
                "lg1xx_enc_sop2",
                &[opcode(*op), operand(*src0), operand(*src1), reg(*sdst)],
            ),
            Case::Sopc { op, src0, src1 } => plain(
                "lg1xx_enc_sopc",
                &[opcode(*op), operand(*src0), operand(*src1)],
            ),
            Case::Sopk { op, imm16, sdst } => {
                plain("lg1xx_enc_sopk", &[opcode(*op), scalar(*imm16), reg(*sdst)])
            }
            Case::Vop1 { op, src0, vdst } => {
                plain("lg1xx_enc_vop1", &[opcode(*op), operand(*src0), reg(*vdst)])
            }
            Case::Vop2 {
                op,
                src0,
                src1,
                vdst,
            } => plain(
                "lg1xx_enc_vop2",
                &[opcode(*op), operand(*src0), operand(*src1), reg(*vdst)],
            ),
            Case::Vop3 {
                op,
                src0,
                src1,
                src2,
                vdst,
            } => plain(
                "lg1xx_enc_vop3",
                &[
                    opcode(*op),
                    operand(*src0),
                    operand(*src1),
                    operand(*src2),
                    reg(*vdst),
                ],
            ),
            Case::Vop3Mod {
                op,
                src0,
                src1,
                src2,
                vdst,
                mods,
            } => plain(
                "lg1xx_enc_vop3_mod",
                &[
                    opcode(*op),
                    operand(*src0),
                    operand(*src1),
                    operand(*src2),
                    reg(*vdst),
                    scalar(*mods),
                ],
            ),
            Case::Vopc {
                domain,
                cond,
                is_unsigned,
                src0,
                src1,
                sdst,
            } => plain(
                "lg1xx_enc_vopc",
                &[
                    opcode(*domain),
                    opcode(*cond),
                    scalar(u32::from(*is_unsigned)),
                    operand(*src0),
                    operand(*src1),
                    reg(*sdst),
                ],
            ),
            Case::Exp {
                tgt,
                en,
                done,
                vm,
                s0,
                s1,
                s2,
                s3,
            } => plain(
                "lg1xx_enc_exp",
                &[
                    scalar(*tgt),
                    scalar(*en),
                    scalar(*done),
                    scalar(*vm),
                    reg(*s0),
                    reg(*s1),
                    reg(*s2),
                    reg(*s3),
                ],
            ),
            Case::Mubuf {
                op,
                vdata,
                srsrc,
                offset,
                vaddr,
            } => plain(
                "lg1xx_enc_mubuf",
                &[
                    opcode(*op),
                    reg(*vdata),
                    reg(*srsrc),
                    scalar(*offset),
                    operand(*vaddr),
                ],
            ),
            Case::MubufEx {
                op,
                vdata,
                srsrc,
                soffset,
                offset,
                addr_mode,
                vaddr,
            } => plain(
                "lg1xx_enc_mubuf_ex",
                &[
                    opcode(*op),
                    reg(*vdata),
                    reg(*srsrc),
                    optreg(soffset.as_ref()),
                    scalar(*offset),
                    scalar(addrmode(*addr_mode)),
                    operand(*vaddr),
                ],
            ),
            Case::Mtbuf {
                op,
                dfmt,
                nfmt,
                vdata,
                srsrc,
                soffset,
                offset,
                addr_mode,
                vaddr,
                ..
            } => plain(
                "lg1xx_enc_mtbuf",
                &[
                    opcode(*op),
                    scalar(*dfmt),
                    scalar(*nfmt),
                    reg(*vdata),
                    reg(*srsrc),
                    optreg(soffset.as_ref()),
                    scalar(*offset),
                    scalar(addrmode(*addr_mode)),
                    operand(*vaddr),
                ],
            ),
            Case::InterpP1 {
                attr,
                chan,
                vdst,
                slot,
            } => plain(
                "lg1xx_enc_interp_p1",
                &[scalar(*attr), scalar(*chan), reg(*vdst), scalar(*slot)],
            ),
            Case::InterpP2 {
                attr,
                chan,
                vdst,
                slot,
            } => plain(
                "lg1xx_enc_interp_p2",
                &[scalar(*attr), scalar(*chan), reg(*vdst), scalar(*slot)],
            ),
            Case::InterpMov {
                attr,
                chan,
                vdst,
                slot,
            } => plain(
                "lg1xx_enc_interp_mov",
                &[scalar(*attr), scalar(*chan), reg(*vdst), scalar(*slot)],
            ),
            Case::Mimg {
                op,
                dmask,
                unorm,
                r128,
                vaddr,
                vdata,
                srsrc,
                ssamp,
            } => {
                // The C d16 parameter is ignored by this fork, so it is baked as 0.
                plain(
                    "lg1xx_enc_mimg",
                    &[
                        opcode(*op),
                        scalar(*dmask),
                        scalar(*unorm),
                        scalar(*r128),
                        "0".to_owned(),
                        reg(*vaddr),
                        reg(*vdata),
                        reg(*srsrc),
                        reg(*ssamp),
                    ],
                )
            }
            Case::Ds {
                op,
                addr,
                vdst,
                data,
            } => plain(
                "lg1xx_enc_ds",
                &[
                    opcode(*op),
                    reg(*addr),
                    optreg(vdst.as_ref()),
                    optreg(data.as_ref()),
                ],
            ),
        };
        format!("    {{ {prefix}uint32_t out[8]; int n = {call}; emit({idx}, n, out); }}\n")
    }
}

/// Renders the C call `name(out, a0, a1, ...)`. Every `lg1xx_enc_*` writes the
/// encoded words into its first `uint32_t *out` argument and returns the count.
fn plain(name: &str, args: &[String]) -> String {
    let mut rendered = String::from("out");
    for arg in args {
        rendered.push_str(", ");
        rendered.push_str(arg);
    }
    format!("{name}({rendered})")
}

/// Renders an opcode enum argument as the decimal field the C encoder takes, read
/// through [`OpcodeField`], the one owner of that discriminant cast. Both sides
/// encode with this one value, so the harness checks the field arithmetic, not
/// whether the Rust discriminant matches the C header's enum constant.
fn opcode<T: OpcodeField>(value: T) -> String {
    format!("{}", value.opcode_field())
}

/// Renders a scalar argument (an immediate, a count or a flag) in decimal.
fn scalar<T: Into<u64>>(value: T) -> String {
    let value: u64 = value.into();
    format!("{value}")
}

/// The C register name a [`Reg`] maps to, the spellings the C `parse_reg` accepts.
fn reg_name(r: Reg) -> String {
    match r {
        Reg::Sgpr(n) => format!("s{n}"),
        Reg::Vgpr(n) => format!("v{n}"),
        Reg::Special(SpecialReg::M0) => "m0".into(),
        Reg::Special(SpecialReg::Vcc) => "vcc".into(),
        Reg::Special(SpecialReg::Exec) => "exec".into(),
        Reg::Special(SpecialReg::Scc) => "scc".into(),
    }
}

/// A plain C `const char *` register argument, quoted.
fn reg(r: Reg) -> String {
    format!("\"{}\"", reg_name(r))
}

/// A C `const char *` register argument that may be `NULL`.
fn optreg(opt: Option<&Reg>) -> String {
    match opt {
        None => "NULL".into(),
        Some(r) => reg(*r),
    }
}

/// A C `lg1xx_operand` argument. A float immediate travels as its `u32` bit pattern
/// through `f_from_bits`, so no float text is parsed on either side.
fn operand(op: Operand) -> String {
    match op {
        Operand::None => "lg1xx_none()".into(),
        Operand::Reg(r) => format!("lg1xx_reg({})", reg(r)),
        Operand::Imm(v) => format!("lg1xx_imm({v})"),
        Operand::FImm(f) => format!("lg1xx_fimm(f_from_bits(0x{:08x}u))", f.to_bits()),
    }
}

/// The C `addr_mode` integer for a [`MubufAddrMode`], the bitwise OR of the IDXEN
/// and OFFEN bits, which matches the enum's discriminants.
fn addrmode(mode: MubufAddrMode) -> u32 {
    u32::from(mode.idxen()) | (u32::from(mode.offen()) << 1)
}

/// The base case set: a representative operand shape and the error paths per family.
/// A later pass adds the exhaustive small fields and random cases that
/// `RUST_PORT.md` section 8.1 plans for the encoder differential test.
#[expect(
    clippy::too_many_lines,
    reason = "a flat table of base cases, one Case literal per input, grouped by family"
)]
fn base_cases() -> Vec<Case> {
    let s5 = Reg::Sgpr(5);
    let s9 = Reg::Sgpr(9);
    let v3 = Reg::Vgpr(3);
    let v4 = Reg::Vgpr(4);
    let m0 = Reg::Special(SpecialReg::M0);
    let vcc = Reg::Special(SpecialReg::Vcc);
    let scc = Reg::Special(SpecialReg::Scc);
    let exec = Reg::Special(SpecialReg::Exec);
    let big = Reg::Sgpr(0x67);

    vec![
        Case::Sopp {
            op: SoppOp::Nop,
            imm16: 0x1234,
        },
        Case::Sopp {
            op: SoppOp::Barrier,
            imm16: 0,
        },
        Case::Sopp {
            op: SoppOp::Setprio,
            imm16: 0xffff,
        },
        Case::Smem {
            op: SmemOp::LoadDword,
            sdst: s5,
            sbase: s9,
            imm: 0xdead_beef,
        },
        Case::Smem {
            op: SmemOp::BufferLoadDwordx4,
            sdst: vcc,
            sbase: s9,
            imm: 0,
        },
        Case::Smem {
            op: SmemOp::LoadDwordx2,
            sdst: s9,
            sbase: big,
            imm: 7,
        },
        Case::Sop1 {
            op: Sop1Op::MovB32,
            src0: Operand::Reg(s9),
            sdst: s5,
        },
        Case::Sop1 {
            op: Sop1Op::NotB32,
            src0: Operand::Imm(5),
            sdst: s5,
        },
        Case::Sop1 {
            op: Sop1Op::MovB32,
            src0: Operand::Imm(100),
            sdst: s5,
        },
        Case::Sop1 {
            op: Sop1Op::MovB32,
            src0: Operand::FImm(0.5),
            sdst: s5,
        },
        Case::Sop1 {
            op: Sop1Op::MovB32,
            src0: Operand::None,
            sdst: m0,
        },
        Case::Sop1 {
            op: Sop1Op::MovB32,
            src0: Operand::Reg(big),
            sdst: s5,
        },
        Case::Sop2 {
            op: Sop2Op::AddU32,
            src0: Operand::Reg(s5),
            src1: Operand::Reg(s9),
            sdst: s9,
        },
        Case::Sop2 {
            op: Sop2Op::SubU32,
            src0: Operand::Imm(-3),
            src1: Operand::Reg(s9),
            sdst: s9,
        },
        Case::Sop2 {
            op: Sop2Op::AndB32,
            src0: Operand::Imm(100),
            src1: Operand::Reg(s9),
            sdst: s9,
        },
        Case::Sop2 {
            op: Sop2Op::XorB32,
            src0: Operand::None,
            src1: Operand::None,
            sdst: vcc,
        },
        Case::Sopc {
            op: SopcOp::CmpEqI32,
            src0: Operand::Reg(s5),
            src1: Operand::Reg(s9),
        },
        Case::Sopc {
            op: SopcOp::CmpGtU32,
            src0: Operand::Imm(64),
            src1: Operand::Imm(65),
        },
        Case::Sopc {
            op: SopcOp::Bitcmp1B32,
            src0: Operand::FImm(3.0),
            src1: Operand::Reg(s5),
        },
        Case::Sopk {
            op: SopkOp::AddkI32,
            imm16: 0x1234,
            sdst: s5,
        },
        Case::Sopk {
            op: SopkOp::MovkI32,
            imm16: 0,
            sdst: m0,
        },
        Case::Sopk {
            op: SopkOp::CmpkEqI32,
            imm16: 0x8000,
            sdst: big,
        },
        Case::Vop1 {
            op: Vop1Op::MovB32,
            src0: Operand::Reg(v3),
            vdst: v4,
        },
        Case::Vop1 {
            op: Vop1Op::MovB32,
            src0: Operand::Imm(100),
            vdst: v4,
        },
        Case::Vop1 {
            op: Vop1Op::NotB32,
            src0: Operand::Reg(vcc),
            vdst: v4,
        },
        Case::Vop1 {
            op: Vop1Op::ReadfirstlaneB32,
            src0: Operand::Reg(s9),
            vdst: v4,
        },
        Case::Vop2 {
            op: Vop2Op::AddU32,
            src0: Operand::Reg(v3),
            src1: Operand::Reg(v4),
            vdst: v4,
        },
        Case::Vop2 {
            op: Vop2Op::SubU32,
            src0: Operand::Imm(5),
            src1: Operand::Reg(v4),
            vdst: v4,
        },
        Case::Vop2 {
            op: Vop2Op::XorB32,
            src0: Operand::Imm(100),
            src1: Operand::Reg(v3),
            vdst: v4,
        },
        Case::Vop3 {
            op: Vop3Op::FmaF32,
            src0: Operand::Reg(v3),
            src1: Operand::Reg(v4),
            src2: Operand::Reg(s9),
            vdst: v3,
        },
        Case::Vop3 {
            op: Vop3Op::MbcntLoU32B32,
            src0: Operand::Reg(s9),
            src1: Operand::Reg(v3),
            src2: Operand::None,
            vdst: v3,
        },
        Case::Vop3 {
            op: Vop3Op::AddF32,
            src0: Operand::Imm(100),
            src1: Operand::None,
            src2: Operand::None,
            vdst: v3,
        },
        Case::Vop3Mod {
            op: Vop3Op::FmaF32,
            src0: Operand::Reg(v3),
            src1: Operand::Reg(v4),
            src2: Operand::Reg(s9),
            vdst: v3,
            mods: VOP3_MOD_SRC0_ABS | VOP3_MOD_SRC2_NEG,
        },
        Case::Vopc {
            domain: VopcDomain::F32,
            cond: VopcCond::Eq,
            is_unsigned: false,
            src0: Operand::Reg(v3),
            src1: Operand::Reg(v4),
            sdst: s9,
        },
        Case::Vopc {
            domain: VopcDomain::I32,
            cond: VopcCond::Eq,
            is_unsigned: true,
            src0: Operand::Reg(v3),
            src1: Operand::Reg(s9),
            sdst: s9,
        },
        Case::Vopc {
            domain: VopcDomain::F32Cmpx,
            cond: VopcCond::Nlt,
            is_unsigned: false,
            src0: Operand::Imm(100),
            src1: Operand::None,
            sdst: s9,
        },
        Case::Exp {
            tgt: 33,
            en: 1,
            done: 0,
            vm: 1,
            s0: s5,
            s1: s9,
            s2: s9,
            s3: s9,
        },
        Case::Exp {
            tgt: 0,
            en: 0xf,
            done: 1,
            vm: 0,
            s0: m0,
            s1: vcc,
            s2: exec,
            s3: scc,
        },
        Case::Mubuf {
            op: MubufOp::LoadFormatX,
            vdata: v3,
            srsrc: s9,
            offset: 0x10,
            vaddr: Operand::Reg(v4),
        },
        Case::Mubuf {
            op: MubufOp::LoadDword,
            vdata: v3,
            srsrc: s9,
            offset: 0x20,
            vaddr: Operand::Reg(v4),
        },
        Case::Mubuf {
            op: MubufOp::StoreFormatXyzw,
            vdata: v3,
            srsrc: s9,
            offset: 0,
            vaddr: Operand::Imm(0),
        },
        Case::MubufEx {
            op: MubufOp::LoadDword,
            vdata: v3,
            srsrc: s9,
            soffset: Some(s5),
            offset: 0x30,
            addr_mode: MubufAddrMode::Bothen,
            vaddr: Operand::Reg(v4),
        },
        Case::MubufEx {
            op: MubufOp::AtomicAdd,
            vdata: v3,
            srsrc: s9,
            soffset: None,
            offset: 0xfff,
            addr_mode: MubufAddrMode::Offset,
            vaddr: Operand::Reg(v4),
        },
        Case::Mtbuf {
            enabled: true,
            op: MtbufOp::LoadFormatX,
            dfmt: 0,
            nfmt: 0,
            vdata: v3,
            srsrc: s9,
            soffset: None,
            offset: 0,
            addr_mode: MubufAddrMode::Offset,
            vaddr: Operand::Reg(v4),
        },
        Case::Mtbuf {
            enabled: true,
            op: MtbufOp::LoadFormatXy,
            dfmt: 5,
            nfmt: 3,
            vdata: v3,
            srsrc: s9,
            soffset: Some(s5),
            offset: 0x123,
            addr_mode: MubufAddrMode::Idxen,
            vaddr: Operand::Reg(v4),
        },
        Case::Mtbuf {
            enabled: false,
            op: MtbufOp::StoreFormatX,
            dfmt: 0,
            nfmt: 0,
            vdata: v3,
            srsrc: s9,
            soffset: None,
            offset: 0,
            addr_mode: MubufAddrMode::Offset,
            vaddr: Operand::Reg(v4),
        },
        Case::InterpP1 {
            attr: 0x2a,
            chan: 1,
            vdst: v4,
            slot: 0x10,
        },
        Case::InterpP2 {
            attr: 0x2a,
            chan: 1,
            vdst: v4,
            slot: 0x10,
        },
        Case::InterpMov {
            attr: 0x0c,
            chan: 2,
            vdst: v3,
            slot: 2,
        },
        Case::Mimg {
            op: MimgOp::ImageSample,
            dmask: 0xf,
            unorm: 1,
            r128: 0,
            vaddr: v3,
            vdata: v4,
            srsrc: s9,
            ssamp: s5,
        },
        Case::Mimg {
            op: MimgOp::ImageLoad,
            dmask: 0,
            unorm: 0,
            r128: 1,
            vaddr: v3,
            vdata: v4,
            srsrc: s9,
            ssamp: s5,
        },
        Case::Ds {
            op: DsOp::WriteB32,
            addr: v3,
            vdst: Some(v4),
            data: Some(s9),
        },
        Case::Ds {
            op: DsOp::ReadB32,
            addr: v3,
            vdst: Some(v4),
            data: None,
        },
        Case::Ds {
            op: DsOp::WriteB32,
            addr: v3,
            vdst: None,
            data: Some(s9),
        },
        Case::Ds {
            op: DsOp::AddRtnU32,
            addr: v3,
            vdst: None,
            data: None,
        },
    ]
}

/// The result of one C case: the word count, `-1` on the C `-1` return, and the words.
#[derive(Debug)]
struct CResult {
    count: i32,
    words: Vec<u32>,
}

impl fmt::Display for CResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.count < 0 {
            return write!(f, "an error");
        }
        write!(f, "{} word(s)", self.count)?;
        for word in &self.words {
            write!(f, " {word:08x}")?;
        }
        Ok(())
    }
}

/// The Rust words as a hex list, for a mismatch message.
fn hex_words(words: &[u32]) -> String {
    words
        .iter()
        .map(|w| format!("{w:08x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Generates the C `main` that runs every case and prints one line per case.
fn generate_main(cases: &[Case]) -> String {
    let mut main = String::from(
        r#"/* setenv is POSIX and -std=c11 hides it on glibc without a feature macro. */
#define _DEFAULT_SOURCE
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "lg1xx_encoder.h"

static float f_from_bits(uint32_t bits) {
    float f;
    memcpy(&f, &bits, sizeof(f));
    return f;
}

static void emit(int idx, int count, const uint32_t *out) {
    printf("%d %d", idx, count);
    for (int i = 0; i < count; i++) {
        printf(" %08x", out[i]);
    }
    printf("\n");
}

int main(void) {
"#,
    );
    for (idx, case) in cases.iter().enumerate() {
        main.push_str(&case.c_call(idx));
    }
    main.push_str("    return 0;\n}\n");
    main
}

/// Parses the driver output, one `idx count words...` line per case.
fn parse_results(stdout: &str) -> Result<Vec<CResult>, Box<dyn Error>> {
    let mut results = Vec::new();
    for (line_no, line) in stdout.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut fields = line.split_whitespace();
        let idx: usize = fields
            .next()
            .ok_or("driver line without an index")?
            .parse()
            .map_err(|e| format!("line {line_no}: bad index: {e}"))?;
        if idx != results.len() {
            return Err(format!("line {line_no}: index {idx} out of order").into());
        }
        let count: i32 = fields
            .next()
            .ok_or("driver line without a count")?
            .parse()
            .map_err(|e| format!("line {line_no}: bad count: {e}"))?;
        let mut words = Vec::new();
        for word in fields {
            words.push(
                u32::from_str_radix(word, 16)
                    .map_err(|e| format!("line {line_no}: bad word {word}: {e}"))?,
            );
        }
        if count >= 0 {
            let expected = usize::try_from(count).map_err(|e| format!("line {line_no}: {e}"))?;
            if words.len() != expected {
                return Err(
                    format!("line {line_no}: count {count} but {} words", words.len()).into(),
                );
            }
        }
        results.push(CResult { count, words });
    }
    Ok(results)
}

/// Compares the Rust and C results case by case and reports per-family parity.
fn compare(cases: &[Case], c_results: &[CResult], src_path: &Path) -> Result<(), Box<dyn Error>> {
    if c_results.len() != cases.len() {
        return Err(format!(
            "the driver produced {} results for {} cases",
            c_results.len(),
            cases.len()
        )
        .into());
    }
    let mut per_family: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    let mut mismatches = Vec::new();
    for (idx, case) in cases.iter().enumerate() {
        let c = &c_results[idx];
        let entry = per_family.entry(case.family()).or_default();
        entry.1 += 1;
        match compare_one(case, c) {
            Ok(()) => entry.0 += 1,
            Err(detail) => mismatches.push(format!("case {idx} ({}): {detail}", case.family())),
        }
    }

    let mut passed = 0;
    let mut total = 0;
    for (pass, count) in per_family.values() {
        passed += pass;
        total += count;
    }
    eprintln!(
        "encoder-difftest: {passed}/{total} cases match across {} families",
        per_family.len()
    );
    for (family, (pass, count)) in &per_family {
        eprintln!("  {family}: {pass}/{count}");
    }

    if mismatches.is_empty() {
        return Ok(());
    }
    for mismatch in &mismatches {
        eprintln!("  MISMATCH {mismatch}");
    }
    Err(format!(
        "{} of {} cases mismatch. The generated C is at {}",
        mismatches.len(),
        cases.len(),
        src_path.display()
    )
    .into())
}

/// One case's comparison: both sides must fail together, or agree on every word.
fn compare_one(case: &Case, c: &CResult) -> Result<(), String> {
    match case.rust_call() {
        Err(err) => {
            if c.count < 0 {
                Ok(())
            } else {
                Err(format!("rust {err:?}, C returned {c}"))
            }
        }
        Ok(inst) => {
            let words = inst.words();
            if c.count < 0 {
                return Err(format!("rust {} word(s), C returned an error", words.len()));
            }
            if words.len() != c.words.len() {
                return Err(format!(
                    "word count rust {} C {}: rust [{}], C {c}",
                    words.len(),
                    c.count,
                    hex_words(words)
                ));
            }
            if words != c.words.as_slice() {
                return Err(format!("word mismatch rust [{}], C {c}", hex_words(words)));
            }
            Ok(())
        }
    }
}

/// Builds, runs and compares the differential harness. Wired into `cargo xtask ci`.
pub(crate) fn run(paths: &crate::Paths) -> Result<(), Box<dyn Error>> {
    let cases = base_cases();
    let main_src = generate_main(&cases);

    let dir = std::env::temp_dir().join(format!("lg1xx-encoder-difftest-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let src_path = dir.join("main.c");
    std::fs::write(&src_path, &main_src)?;
    let bin_path = dir.join("driver");

    let encoder_dir = paths.repo.join(ENCODER_DIR);
    let encoder_c = encoder_dir.join("lg1xx_encoder.c");
    let compile = Command::new(crate::HOST_CC)
        .args(["-std=c11", "-DNDEBUG"])
        .arg("-I")
        .arg(&encoder_dir)
        .arg(&src_path)
        .arg(&encoder_c)
        .arg("-o")
        .arg(&bin_path)
        .output()?;
    if !compile.status.success() {
        return Err(format!(
            "cc failed to build the differential driver. The generated C is at {}. cc said: {}",
            dir.display(),
            String::from_utf8_lossy(&compile.stderr)
        )
        .into());
    }

    let ran = Command::new(&bin_path).output()?;
    if !ran.status.success() {
        return Err(format!("the differential driver exited with {}", ran.status).into());
    }
    let c_results = parse_results(&String::from_utf8_lossy(&ran.stdout))?;

    compare(&cases, &c_results, &src_path)?;
    drop(std::fs::remove_dir_all(&dir));
    Ok(())
}

// The base case set drives both sides from one value, so it only reaches the agree and
// both-fail paths. These tests call the comparison and parsing logic directly to cover
// the one-sided and malformed branches a consistent set cannot reach.
#[cfg(test)]
mod tests {
    use super::*;

    /// A case that always encodes, for the C-success side of a comparison.
    fn encoding_case() -> Case {
        Case::Sopp {
            op: SoppOp::Nop,
            imm16: 0x1234,
        }
    }

    /// A case that always errors (DS with neither vdst nor data), for the C-error side.
    fn erroring_case() -> Case {
        Case::Ds {
            op: DsOp::AddRtnU32,
            addr: Reg::Vgpr(3),
            vdst: None,
            data: None,
        }
    }

    /// A successful C result carrying the given words.
    fn c_words(words: &[u32]) -> CResult {
        CResult {
            count: i32::try_from(words.len()).expect("a test word count fits an i32"),
            words: words.to_vec(),
        }
    }

    /// A C result for the C `-1` error return.
    fn c_error() -> CResult {
        CResult {
            count: -1,
            words: Vec::new(),
        }
    }

    #[test]
    fn compare_one_passes_when_both_sides_error() {
        assert!(compare_one(&erroring_case(), &c_error()).is_ok());
    }

    #[test]
    fn compare_one_fails_when_rust_errors_and_c_succeeds() {
        assert!(compare_one(&erroring_case(), &c_words(&[0])).is_err());
    }

    #[test]
    fn compare_one_fails_when_rust_succeeds_and_c_errors() {
        assert!(compare_one(&encoding_case(), &c_error()).is_err());
    }

    #[test]
    fn compare_one_fails_on_a_word_count_mismatch() {
        // Sopp encodes one word, so a two-word C result is a count mismatch.
        assert!(compare_one(&encoding_case(), &c_words(&[0, 0])).is_err());
    }

    #[test]
    fn compare_one_fails_on_a_word_value_mismatch() {
        let case = encoding_case();
        let inst = case.rust_call().expect("the Sopp case always encodes");
        let mut wrong = inst.words().to_vec();
        wrong[0] ^= 1;
        assert!(compare_one(&case, &c_words(&wrong)).is_err());
    }

    #[test]
    fn compare_one_passes_on_matching_words() {
        let case = encoding_case();
        let inst = case.rust_call().expect("the Sopp case always encodes");
        assert!(compare_one(&case, &c_words(inst.words())).is_ok());
    }

    #[test]
    fn parse_results_reads_one_result_line() {
        let results = parse_results("0 1 e0123400\n").expect("a valid line parses");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].count, 1);
        assert_eq!(results[0].words, vec![0xe012_3400]);
    }

    #[test]
    fn parse_results_skips_blank_lines() {
        let results = parse_results("\n\n0 1 e0123400\n\n").expect("blank lines are skipped");
        assert_eq!(results.len(), 1);
    }

    #[test]
    fn parse_results_reads_a_negative_count_as_an_error_result() {
        let results = parse_results("0 -1\n").expect("a negative count parses");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].count, -1);
    }

    #[test]
    fn parse_results_rejects_a_bad_index() {
        assert!(parse_results("x 1 e0123400").is_err());
    }

    #[test]
    fn parse_results_rejects_an_out_of_order_index() {
        assert!(parse_results("1 1 e0123400").is_err());
    }

    #[test]
    fn parse_results_rejects_a_bad_count() {
        assert!(parse_results("0 x e0123400").is_err());
    }

    #[test]
    fn parse_results_rejects_a_count_that_does_not_match_the_words() {
        assert!(parse_results("0 2 e0123400").is_err());
    }

    #[test]
    fn parse_results_rejects_a_bad_word() {
        assert!(parse_results("0 1 zz").is_err());
    }

    #[test]
    fn compare_rejects_a_driver_result_count_mismatch() {
        let cases = vec![encoding_case()];
        let empty: Vec<CResult> = Vec::new();
        assert!(compare(&cases, &empty, Path::new("unused")).is_err());
    }
}
