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
use std::path::PathBuf;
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
#[derive(Debug, Clone, PartialEq)]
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

    /// Simpler variants of this case for mismatch reduction: the operands toward
    /// `None`, the registers toward `s0`, the scalars toward zero and the optional
    /// registers toward absent, in group combinations from most to least simplified.
    /// The opcode is kept, since reduction simplifies the inputs, not the family.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per Case family, each yielding its simpler variants"
    )]
    fn shrink(&self) -> Vec<Case> {
        let zero = Reg::Sgpr(0);
        match self {
            // SOPP, SMEM and EXP carry no source operand, so their simplest case is
            // the only reduction. The families with source operands get a second
            // candidate that keeps the operands and simplifies the rest.
            Case::Sopp { op, .. } => vec![Case::Sopp { op: *op, imm16: 0 }],
            Case::Smem { op, .. } => vec![Case::Smem {
                op: *op,
                sdst: zero,
                sbase: zero,
                imm: 0,
            }],
            Case::Exp { .. } => vec![Case::Exp {
                tgt: 0,
                en: 0,
                done: 0,
                vm: 0,
                s0: zero,
                s1: zero,
                s2: zero,
                s3: zero,
            }],
            Case::InterpP1 { .. } => vec![Case::InterpP1 {
                attr: 0,
                chan: 0,
                vdst: zero,
                slot: 0,
            }],
            Case::InterpP2 { .. } => vec![Case::InterpP2 {
                attr: 0,
                chan: 0,
                vdst: zero,
                slot: 0,
            }],
            Case::InterpMov { .. } => vec![Case::InterpMov {
                attr: 0,
                chan: 0,
                vdst: zero,
                slot: 0,
            }],
            Case::Mimg { op, .. } => vec![Case::Mimg {
                op: *op,
                dmask: 0,
                unorm: 0,
                r128: 0,
                vaddr: zero,
                vdata: zero,
                srsrc: zero,
                ssamp: zero,
            }],
            Case::Sop1 { op, src0, .. } => vec![
                Case::Sop1 {
                    op: *op,
                    src0: Operand::None,
                    sdst: zero,
                },
                Case::Sop1 {
                    op: *op,
                    src0: *src0,
                    sdst: zero,
                },
            ],
            Case::Sop2 { op, src0, src1, .. } => vec![
                Case::Sop2 {
                    op: *op,
                    src0: Operand::None,
                    src1: Operand::None,
                    sdst: zero,
                },
                Case::Sop2 {
                    op: *op,
                    src0: *src0,
                    src1: *src1,
                    sdst: zero,
                },
            ],
            Case::Sopc { op, src0, src1 } => vec![
                Case::Sopc {
                    op: *op,
                    src0: Operand::None,
                    src1: Operand::None,
                },
                Case::Sopc {
                    op: *op,
                    src0: *src0,
                    src1: *src1,
                },
            ],
            Case::Sopk { op, imm16, .. } => vec![
                Case::Sopk {
                    op: *op,
                    imm16: 0,
                    sdst: zero,
                },
                Case::Sopk {
                    op: *op,
                    imm16: *imm16,
                    sdst: zero,
                },
            ],
            Case::Vop1 { op, src0, .. } => vec![
                Case::Vop1 {
                    op: *op,
                    src0: Operand::None,
                    vdst: zero,
                },
                Case::Vop1 {
                    op: *op,
                    src0: *src0,
                    vdst: zero,
                },
            ],
            Case::Vop2 { op, src0, src1, .. } => vec![
                Case::Vop2 {
                    op: *op,
                    src0: Operand::None,
                    src1: Operand::None,
                    vdst: zero,
                },
                Case::Vop2 {
                    op: *op,
                    src0: *src0,
                    src1: *src1,
                    vdst: zero,
                },
            ],
            Case::Vop3 {
                op,
                src0,
                src1,
                src2,
                ..
            } => vec![
                Case::Vop3 {
                    op: *op,
                    src0: Operand::None,
                    src1: Operand::None,
                    src2: Operand::None,
                    vdst: zero,
                },
                Case::Vop3 {
                    op: *op,
                    src0: *src0,
                    src1: *src1,
                    src2: *src2,
                    vdst: zero,
                },
            ],
            Case::Vop3Mod {
                op,
                src0,
                src1,
                src2,
                ..
            } => vec![
                Case::Vop3Mod {
                    op: *op,
                    src0: Operand::None,
                    src1: Operand::None,
                    src2: Operand::None,
                    vdst: zero,
                    mods: 0,
                },
                Case::Vop3Mod {
                    op: *op,
                    src0: *src0,
                    src1: *src1,
                    src2: *src2,
                    vdst: zero,
                    mods: 0,
                },
            ],
            Case::Vopc {
                domain,
                cond,
                is_unsigned,
                src0,
                src1,
                ..
            } => vec![
                Case::Vopc {
                    domain: *domain,
                    cond: *cond,
                    is_unsigned: *is_unsigned,
                    src0: Operand::None,
                    src1: Operand::None,
                    sdst: zero,
                },
                Case::Vopc {
                    domain: *domain,
                    cond: *cond,
                    is_unsigned: *is_unsigned,
                    src0: *src0,
                    src1: *src1,
                    sdst: zero,
                },
            ],
            Case::Mubuf { op, vaddr, .. } => vec![
                Case::Mubuf {
                    op: *op,
                    vdata: zero,
                    srsrc: zero,
                    offset: 0,
                    vaddr: Operand::None,
                },
                Case::Mubuf {
                    op: *op,
                    vdata: zero,
                    srsrc: zero,
                    offset: 0,
                    vaddr: *vaddr,
                },
            ],
            Case::MubufEx { op, vaddr, .. } => vec![
                Case::MubufEx {
                    op: *op,
                    vdata: zero,
                    srsrc: zero,
                    soffset: None,
                    offset: 0,
                    addr_mode: MubufAddrMode::Offset,
                    vaddr: Operand::None,
                },
                Case::MubufEx {
                    op: *op,
                    vdata: zero,
                    srsrc: zero,
                    soffset: None,
                    offset: 0,
                    addr_mode: MubufAddrMode::Offset,
                    vaddr: *vaddr,
                },
            ],
            Case::Mtbuf {
                enabled, op, vaddr, ..
            } => vec![
                Case::Mtbuf {
                    enabled: *enabled,
                    op: *op,
                    dfmt: 0,
                    nfmt: 0,
                    vdata: zero,
                    srsrc: zero,
                    soffset: None,
                    offset: 0,
                    addr_mode: MubufAddrMode::Offset,
                    vaddr: Operand::None,
                },
                Case::Mtbuf {
                    enabled: *enabled,
                    op: *op,
                    dfmt: 0,
                    nfmt: 0,
                    vdata: zero,
                    srsrc: zero,
                    soffset: None,
                    offset: 0,
                    addr_mode: MubufAddrMode::Offset,
                    vaddr: *vaddr,
                },
            ],
            Case::Ds { op, vdst, data, .. } => vec![
                Case::Ds {
                    op: *op,
                    addr: zero,
                    vdst: None,
                    data: None,
                },
                Case::Ds {
                    op: *op,
                    addr: zero,
                    vdst: *vdst,
                    data: *data,
                },
            ],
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

/// The base case set: a representative operand shape and the error paths per
/// family, the hand-picked core that `exhaustive_cases` and `random_cases`
/// extend.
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
    let big = Reg::Sgpr(REG_MAX_VALID + 1);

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

/// The number of random cases the harness draws. Enough to cover the operand and
/// scalar cross product the exhaustive grid leaves sparse, while keeping the
/// generated C main small enough for `cc` to compile in seconds.
const RANDOM_CASE_COUNT: usize = 1_500;

/// The random seed, fixed so every machine and every run draws the same cases,
/// which is what a CI gate needs.
const RANDOM_SEED: u64 = 0x4c_47_31_30_58_58;

/// A deterministic pseudorandom generator, xorshift64* (Vigna 2016). Small,
/// dependency-free and reproducible from a fixed seed, so the random case set
/// is identical everywhere.
#[derive(Debug, Clone)]
struct Rng(u64);

impl Rng {
    /// A nonzero seed, since xorshift is a fixed point at zero.
    fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    /// The next 64 bits, the xorshift64* step then a multiplicative scramble.
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A value in `0..bound`. `bound` must be nonzero.
    #[must_use]
    fn below(&mut self, bound: u64) -> u64 {
        self.next_u64() % bound
    }

    /// Whether this draw is one of every `one_in`, for error and edge injection.
    #[must_use]
    fn chance(&mut self, one_in: u64) -> bool {
        self.below(one_in) == 0
    }

    /// An index into a slice of length `len`, uniform over `0..len`. `len` must
    /// be nonzero.
    #[must_use]
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        reason = "len is a small nonzero array length and the draw is below it, so \
                  both conversions are infallible: usize and u64 are the same width \
                  on the 64-bit host, and the draw fits usize by construction"
    )]
    fn index(&mut self, len: usize) -> usize {
        self.below(len as u64) as usize
    }
}

/// The largest value an integer target holds as a `u64`, so a const assertion can
/// check that a draw bound fits before the narrowing in [`draw`].
trait DrawTarget: TryFrom<u64> + Default {
    const MAX_AS_U64: u64;
}

impl DrawTarget for u8 {
    const MAX_AS_U64: u64 = 0xff;
}

impl DrawTarget for u16 {
    const MAX_AS_U64: u64 = 0xffff;
}

impl DrawTarget for u32 {
    const MAX_AS_U64: u64 = 0xffff_ffff;
}

/// A uniform draw in `0..BOUND`, narrowed to `T`. `BOUND` is a const generic, so
/// the assertion below is a compile-time check: `below` yields at most `BOUND - 1`,
/// so a future bound whose largest draw exceeds the target fails the build instead
/// of silently yielding the default, which keeps a coverage regression from hiding
/// behind the narrowing.
#[must_use]
fn draw<const BOUND: u64, T: DrawTarget>(rng: &mut Rng) -> T {
    // A bound of 0 would divide by zero in `below`, so the pin rejects it too.
    const { assert!(BOUND >= 1 && BOUND <= T::MAX_AS_U64 + 1) };
    T::try_from(rng.below(BOUND)).unwrap_or_default()
}

/// The integer immediate boundary probes: the inline-range edges, the near-edge
/// probes 1 and 63, and the just-outside values 65 and -17 that bracket both sides
/// of the inline range. They mirror the C `resolve_operand` inline range (`0..=64`
/// and `-16..=-1` stay inline, everything else becomes a literal). This is the
/// single owner, and `operand_samples` and `random_imm` both draw from it.
const IMM_BOUNDARIES: [i32; 8] = [0, 1, 63, 64, 65, -1, -16, -17];

/// The highest register number the encoder accepts. The C reference `parse_reg`
/// (`lg1xx_encoder.c:67`) rejects anything at or above `REG_MAX_VALID + 1`, which
/// is where the `BadRegister` probes start. This is the single owner of the
/// register-number bound, drawn on by the operand and register samples, the error
/// registers and `random_reg`.
const REG_MAX_VALID: u8 = 0x66;

/// The exclusive upper bound for drawing a valid register number: `REG_MAX_VALID`
/// widened to `u64` and incremented, the bound [`draw`] takes to produce a number
/// in `0..=REG_MAX_VALID`.
#[expect(
    clippy::as_conversions,
    reason = "widening the small register bound to u64 for the draw helpers is infallible"
)]
const REG_VALID_EXCLUSIVE: u64 = REG_MAX_VALID as u64 + 1;

/// Operand shapes the generators draw from: the four C operand kinds, in-range and
/// boundary registers and specials, immediates on both sides of the inline range,
/// and float immediates including the non-finite ones. A register number above
/// `REG_MAX_VALID` is the `BadRegister` error path, injected separately.
#[must_use]
fn operand_samples() -> Vec<Operand> {
    let mut samples: Vec<Operand> = vec![
        Operand::None,
        Operand::Reg(Reg::Sgpr(0)),
        Operand::Reg(Reg::Sgpr(REG_MAX_VALID)),
        Operand::Reg(Reg::Vgpr(0)),
        Operand::Reg(Reg::Vgpr(REG_MAX_VALID)),
        Operand::Reg(Reg::Special(SpecialReg::M0)),
        Operand::Reg(Reg::Special(SpecialReg::Vcc)),
        Operand::Reg(Reg::Special(SpecialReg::Exec)),
        Operand::Reg(Reg::Special(SpecialReg::Scc)),
    ];
    samples.extend(IMM_BOUNDARIES.iter().map(|v| Operand::Imm(*v)));
    samples.push(Operand::Imm(i32::MAX));
    samples.push(Operand::Imm(i32::MIN));
    samples.extend([
        Operand::FImm(0.0),
        Operand::FImm(1.0),
        Operand::FImm(-0.5),
        Operand::FImm(f32::from_bits(0x7f80_0000)),
        Operand::FImm(f32::NAN),
    ]);
    samples
}

/// Register shapes for a destination slot: in-range numbers in both namespaces,
/// the boundary, and the four specials.
#[must_use]
fn reg_samples() -> Vec<Reg> {
    vec![
        Reg::Sgpr(0),
        Reg::Sgpr(5),
        Reg::Sgpr(REG_MAX_VALID),
        Reg::Vgpr(0),
        Reg::Vgpr(3),
        Reg::Vgpr(REG_MAX_VALID),
        Reg::Special(SpecialReg::M0),
        Reg::Special(SpecialReg::Vcc),
        Reg::Special(SpecialReg::Exec),
        Reg::Special(SpecialReg::Scc),
    ]
}

/// The `BadRegister` error registers: one number just past `REG_MAX_VALID` and
/// the u8 maximum, both of which the C `parse_reg` rejects.
#[must_use]
fn error_regs() -> [Reg; 2] {
    [Reg::Sgpr(REG_MAX_VALID + 1), Reg::Vgpr(u8::MAX)]
}

/// Pick one item from a const array, uniformly.
fn pick<T, const N: usize>(items: &[T; N], rng: &mut Rng) -> T
where
    T: Copy,
{
    items[rng.index(N)]
}

const SOPP_OPS: [SoppOp; 8] = [
    SoppOp::Nop,
    SoppOp::Endpgm,
    SoppOp::Branch,
    SoppOp::CbranchScc0,
    SoppOp::Barrier,
    SoppOp::Waitcnt,
    SoppOp::Setprio,
    SoppOp::Sendmsg,
];

const SMEM_OPS: [SmemOp; 10] = [
    SmemOp::LoadDword,
    SmemOp::LoadDwordx2,
    SmemOp::LoadDwordx4,
    SmemOp::LoadDwordx8,
    SmemOp::LoadDwordx16,
    SmemOp::BufferLoadDword,
    SmemOp::BufferLoadDwordx2,
    SmemOp::BufferLoadDwordx4,
    SmemOp::BufferLoadDwordx8,
    SmemOp::BufferLoadDwordx16,
];

const SOP1_OPS: [Sop1Op; 8] = [
    Sop1Op::MovB32,
    Sop1Op::MovB64,
    Sop1Op::NotB32,
    Sop1Op::BrevB32,
    Sop1Op::Bcnt0I32B32,
    Sop1Op::Ff0I32B32,
    Sop1Op::SextI32I8,
    Sop1Op::AbsI32,
];

const SOP2_OPS: [Sop2Op; 8] = [
    Sop2Op::AddU32,
    Sop2Op::SubU32,
    Sop2Op::AndB32,
    Sop2Op::OrB32,
    Sop2Op::XorB32,
    Sop2Op::LshlB32,
    Sop2Op::MulI32,
    Sop2Op::BfmB32,
];

const SOPC_OPS: [SopcOp; 8] = [
    SopcOp::CmpEqI32,
    SopcOp::CmpGtI32,
    SopcOp::CmpLtU32,
    SopcOp::CmpEqU32,
    SopcOp::Bitcmp0B32,
    SopcOp::Bitcmp1B32,
    SopcOp::Bitcmp1B64,
    SopcOp::Setvskip,
];

const SOPK_OPS: [SopkOp; 8] = [
    SopkOp::MovkI32,
    SopkOp::CmovkI32,
    SopkOp::CmpkEqI32,
    SopkOp::CmpkLtU32,
    SopkOp::AddkI32,
    SopkOp::MulkI32,
    SopkOp::CmpkGtU32,
    SopkOp::CmpkLeU32,
];

const VOP1_OPS: [Vop1Op; 7] = [
    Vop1Op::MovB32,
    Vop1Op::ReadfirstlaneB32,
    Vop1Op::NotB32,
    Vop1Op::BfrevB32,
    Vop1Op::FfbhU32,
    Vop1Op::FfblB32,
    Vop1Op::FfbhI32,
];

const VOP2_OPS: [Vop2Op; 6] = [
    Vop2Op::XorB32,
    Vop2Op::AddU32,
    Vop2Op::SubU32,
    Vop2Op::SubrevU32,
    Vop2Op::AddcU32,
    Vop2Op::SubbU32,
];

const VOP3_OPS: [Vop3Op; 10] = [
    Vop3Op::CndmaskB32,
    Vop3Op::AddF32,
    Vop3Op::MulF32,
    Vop3Op::FmaF32,
    Vop3Op::MadF32,
    Vop3Op::CvtF32I32,
    Vop3Op::MinI32,
    Vop3Op::XorB32,
    Vop3Op::MbcntLoU32B32,
    Vop3Op::BfeU32,
];

const VOPC_DOMAINS: [VopcDomain; 4] = [
    VopcDomain::F32,
    VopcDomain::I32,
    VopcDomain::F32Cmpx,
    VopcDomain::I32Cmpx,
];

const VOPC_CONDS: [VopcCond; 8] = [
    VopcCond::O,
    VopcCond::Lt,
    VopcCond::Eq,
    VopcCond::Gt,
    VopcCond::Ne,
    VopcCond::Nge,
    VopcCond::Nlt,
    VopcCond::Neq,
];

const MUBUF_OPS: [MubufOp; 8] = [
    MubufOp::LoadFormatX,
    MubufOp::LoadDword,
    MubufOp::LoadDwordx4,
    MubufOp::StoreFormatXyzw,
    MubufOp::StoreDword,
    MubufOp::AtomicSwap,
    MubufOp::AtomicAdd,
    MubufOp::AtomicInc,
];

const MTBUF_OPS: [MtbufOp; 8] = [
    MtbufOp::LoadFormatX,
    MtbufOp::LoadFormatXy,
    MtbufOp::LoadFormatXyz,
    MtbufOp::LoadFormatXyzw,
    MtbufOp::StoreFormatX,
    MtbufOp::StoreFormatXy,
    MtbufOp::StoreFormatXyz,
    MtbufOp::StoreFormatXyzw,
];

const DS_OPS: [DsOp; 8] = [
    DsOp::ReadB32,
    DsOp::ReadB64,
    DsOp::ReadI8,
    DsOp::WriteB32,
    DsOp::WriteB64,
    DsOp::AddRtnU32,
    DsOp::MinRtnU32,
    DsOp::XorRtnB32,
];

const MIMG_OPS: [MimgOp; 6] = [
    MimgOp::ImageLoad,
    MimgOp::ImageLoadMip,
    MimgOp::ImageStore,
    MimgOp::ImageSample,
    MimgOp::ImageGather4,
    MimgOp::ImageGetLod,
];

const ADDR_MODES: [MubufAddrMode; 4] = [
    MubufAddrMode::Offset,
    MubufAddrMode::Idxen,
    MubufAddrMode::Offen,
    MubufAddrMode::Bothen,
];

/// A random register: a special, an in-range number in either namespace, or
/// about one draw in four an out-of-range number that takes the `BadRegister`
/// path.
fn random_reg(rng: &mut Rng) -> Reg {
    match rng.below(8) {
        0 => Reg::Special(SpecialReg::M0),
        1 => Reg::Special(SpecialReg::Vcc),
        2 => Reg::Special(SpecialReg::Exec),
        3 => Reg::Special(SpecialReg::Scc),
        4 => Reg::Sgpr(REG_MAX_VALID + 1),
        5 => Reg::Vgpr(u8::MAX),
        _ => {
            let num = draw::<REG_VALID_EXCLUSIVE, u8>(rng);
            if rng.chance(2) {
                Reg::Vgpr(num)
            } else {
                Reg::Sgpr(num)
            }
        }
    }
}

/// A random integer immediate: the shared boundary probes plus 100 and the
/// extremes.
fn random_imm(rng: &mut Rng) -> i32 {
    const EXTRA: [i32; 3] = [100, i32::MAX, i32::MIN];
    let draw = rng.index(IMM_BOUNDARIES.len() + EXTRA.len());
    if draw < IMM_BOUNDARIES.len() {
        IMM_BOUNDARIES[draw]
    } else {
        EXTRA[draw - IMM_BOUNDARIES.len()]
    }
}

/// A random float immediate including the non-finite and signed-zero shapes the
/// C `resolve_operand` float path distinguishes.
fn random_fimm(rng: &mut Rng) -> f32 {
    const FLOATS: [f32; 8] = [0.0, -0.0, 1.0, -1.0, 0.5, 123.456, f32::INFINITY, f32::NAN];
    FLOATS[rng.index(FLOATS.len())]
}

/// A random source operand over the four kinds.
fn random_operand(rng: &mut Rng) -> Operand {
    match rng.below(10) {
        0 => Operand::None,
        1..=5 => Operand::Reg(random_reg(rng)),
        6..=8 => Operand::Imm(random_imm(rng)),
        _ => Operand::FImm(random_fimm(rng)),
    }
}

/// The exhaustive small-field coverage: for each family, sweep its scalar fields
/// over boundary values, vary the operand kind on a fixed scalar, and take the
/// error paths the fixed shapes exercise. Bounded by construction, since the
/// random set covers the remaining operand and register positions. Register
/// numbers stay at the in-range values plus the out-of-range error case.
#[expect(
    clippy::too_many_lines,
    reason = "one block per family, a flat table of exhaustive small-field cases"
)]
fn exhaustive_cases() -> Vec<Case> {
    let mut cases = Vec::new();
    let ops = operand_samples();
    let regs = reg_samples();
    let errors = error_regs();
    // The operand shapes the two-source families cross. Chosen by kind, not by
    // position in the sample order, so reordering the samples cannot silently
    // move the pairs: a scalar and a vector register, no operand, an inline and
    // a literal immediate, and a float immediate.
    let two_src: [Operand; 6] = [
        Operand::Reg(Reg::Sgpr(0)),
        Operand::Reg(Reg::Vgpr(REG_MAX_VALID)),
        Operand::None,
        Operand::Imm(1),
        Operand::Imm(100),
        Operand::FImm(0.5),
    ];

    for op in [SoppOp::Nop, SoppOp::Barrier] {
        for imm16 in [0u16, 1, 0x7fff, 0x8000, 0xffff] {
            cases.push(Case::Sopp { op, imm16 });
        }
    }
    for imm in [0u32, 1, 0x7fff_ffff, 0x8000_0000, 0xffff_ffff] {
        cases.push(Case::Smem {
            op: SmemOp::LoadDword,
            sdst: Reg::Sgpr(5),
            sbase: Reg::Sgpr(9),
            imm,
        });
    }
    for dst in &regs {
        cases.push(Case::Smem {
            op: SmemOp::BufferLoadDwordx4,
            sdst: *dst,
            sbase: Reg::Sgpr(9),
            imm: 0,
        });
    }
    for err in &errors {
        cases.push(Case::Smem {
            op: SmemOp::LoadDword,
            sdst: *err,
            sbase: Reg::Sgpr(9),
            imm: 0,
        });
    }
    for op in [Sop1Op::MovB32, Sop1Op::NotB32] {
        for src0 in &ops {
            cases.push(Case::Sop1 {
                op,
                src0: *src0,
                sdst: Reg::Sgpr(5),
            });
        }
    }
    for err in &errors {
        cases.push(Case::Sop1 {
            op: Sop1Op::MovB32,
            src0: Operand::Reg(*err),
            sdst: Reg::Sgpr(5),
        });
        cases.push(Case::Sop1 {
            op: Sop1Op::MovB32,
            src0: Operand::Reg(Reg::Sgpr(5)),
            sdst: *err,
        });
    }
    for src0 in two_src {
        for src1 in two_src {
            cases.push(Case::Sop2 {
                op: Sop2Op::AddU32,
                src0,
                src1,
                sdst: Reg::Sgpr(9),
            });
        }
    }
    for err in &errors {
        cases.push(Case::Sop2 {
            op: Sop2Op::AndB32,
            src0: Operand::Reg(*err),
            src1: Operand::Reg(Reg::Sgpr(9)),
            sdst: Reg::Sgpr(9),
        });
    }
    for src0 in &ops {
        cases.push(Case::Sopc {
            op: SopcOp::CmpEqI32,
            src0: *src0,
            src1: Operand::Reg(Reg::Sgpr(9)),
        });
    }
    for err in &errors {
        cases.push(Case::Sopc {
            op: SopcOp::Bitcmp1B32,
            src0: Operand::Reg(*err),
            src1: Operand::Reg(Reg::Sgpr(9)),
        });
    }
    for imm16 in [0u16, 0x7fff, 0x8000, 0xffff] {
        cases.push(Case::Sopk {
            op: SopkOp::AddkI32,
            imm16,
            sdst: Reg::Sgpr(5),
        });
    }
    for dst in &regs {
        cases.push(Case::Sopk {
            op: SopkOp::MovkI32,
            imm16: 0,
            sdst: *dst,
        });
    }
    for src0 in &ops {
        cases.push(Case::Vop1 {
            op: Vop1Op::MovB32,
            src0: *src0,
            vdst: Reg::Vgpr(4),
        });
    }
    for err in &errors {
        cases.push(Case::Vop1 {
            op: Vop1Op::NotB32,
            src0: Operand::Reg(*err),
            vdst: Reg::Vgpr(4),
        });
    }
    for src0 in two_src {
        for src1 in two_src {
            cases.push(Case::Vop2 {
                op: Vop2Op::AddU32,
                src0,
                src1,
                vdst: Reg::Vgpr(4),
            });
        }
    }
    for err in &errors {
        cases.push(Case::Vop2 {
            op: Vop2Op::XorB32,
            src0: Operand::Reg(*err),
            src1: Operand::Reg(Reg::Vgpr(4)),
            vdst: Reg::Vgpr(4),
        });
    }
    for src0 in two_src {
        for src1 in two_src {
            cases.push(Case::Vop3 {
                op: Vop3Op::AddF32,
                src0,
                src1,
                src2: Operand::None,
                vdst: Reg::Vgpr(3),
            });
        }
    }
    for err in &errors {
        cases.push(Case::Vop3 {
            op: Vop3Op::FmaF32,
            src0: Operand::Reg(*err),
            src1: Operand::Reg(Reg::Vgpr(3)),
            src2: Operand::Reg(Reg::Vgpr(4)),
            vdst: Reg::Vgpr(3),
        });
    }
    // VOP3_MOD: every modifier combination on a fixed opcode, plus the inline-max,
    // literal and special-float src0 shapes. Only the literal reaches
    // LiteralNotAllowed.
    for mods in 0..=0x3fu32 {
        cases.push(Case::Vop3Mod {
            op: Vop3Op::FmaF32,
            src0: Operand::Reg(Reg::Vgpr(3)),
            src1: Operand::Reg(Reg::Vgpr(4)),
            src2: Operand::Reg(Reg::Sgpr(9)),
            vdst: Reg::Vgpr(3),
            mods,
        });
    }
    for big in [Operand::Imm(64), Operand::Imm(-17), Operand::FImm(1.0)] {
        cases.push(Case::Vop3Mod {
            op: Vop3Op::FmaF32,
            src0: big,
            src1: Operand::Reg(Reg::Vgpr(4)),
            src2: Operand::Reg(Reg::Sgpr(9)),
            vdst: Reg::Vgpr(3),
            mods: 0,
        });
    }
    for domain in &VOPC_DOMAINS {
        for cond in &VOPC_CONDS {
            cases.push(Case::Vopc {
                domain: *domain,
                cond: *cond,
                is_unsigned: false,
                src0: Operand::Reg(Reg::Vgpr(3)),
                src1: Operand::Reg(Reg::Vgpr(4)),
                sdst: Reg::Sgpr(9),
            });
        }
    }
    // VOPC forbids literal sources, so the LiteralNotAllowed cases use an
    // immediate past the inline range and a float that is not one of the eight
    // specials, both of which resolve to a trailing literal.
    for literal in [Operand::Imm(100), Operand::FImm(0.25)] {
        cases.push(Case::Vopc {
            domain: VopcDomain::I32,
            cond: VopcCond::Eq,
            is_unsigned: true,
            src0: literal,
            src1: Operand::Reg(Reg::Vgpr(4)),
            sdst: Reg::Sgpr(9),
        });
    }
    for tgt in [0u8, 12, 32, 33, 0xff] {
        cases.push(Case::Exp {
            tgt,
            en: 0xf,
            done: 1,
            vm: 0,
            s0: Reg::Sgpr(5),
            s1: Reg::Sgpr(9),
            s2: Reg::Special(SpecialReg::M0),
            s3: Reg::Special(SpecialReg::Vcc),
        });
    }
    for err in &errors {
        cases.push(Case::Exp {
            tgt: 33,
            en: 1,
            done: 0,
            vm: 1,
            s0: *err,
            s1: Reg::Sgpr(9),
            s2: Reg::Sgpr(9),
            s3: Reg::Sgpr(9),
        });
    }
    for op in &MUBUF_OPS {
        cases.push(Case::Mubuf {
            op: *op,
            vdata: Reg::Vgpr(3),
            srsrc: Reg::Sgpr(9),
            offset: 0,
            vaddr: Operand::Reg(Reg::Vgpr(4)),
        });
    }
    for offset in [0x01u8, 0x80, 0xff] {
        cases.push(Case::Mubuf {
            op: MubufOp::LoadDword,
            vdata: Reg::Vgpr(3),
            srsrc: Reg::Sgpr(9),
            offset,
            vaddr: Operand::Reg(Reg::Vgpr(4)),
        });
    }
    for bad_vaddr in [Operand::Imm(0), Operand::None, Operand::FImm(1.0)] {
        cases.push(Case::Mubuf {
            op: MubufOp::LoadDword,
            vdata: Reg::Vgpr(3),
            srsrc: Reg::Sgpr(9),
            offset: 0,
            vaddr: bad_vaddr,
        });
    }
    for mode in &ADDR_MODES {
        for soffset in [None, Some(Reg::Sgpr(5))] {
            cases.push(Case::MubufEx {
                op: MubufOp::LoadDword,
                vdata: Reg::Vgpr(3),
                srsrc: Reg::Sgpr(9),
                soffset,
                offset: 0xfff,
                addr_mode: *mode,
                vaddr: Operand::Reg(Reg::Vgpr(4)),
            });
        }
    }
    cases.push(Case::MubufEx {
        op: MubufOp::AtomicAdd,
        vdata: Reg::Vgpr(3),
        srsrc: Reg::Sgpr(9),
        soffset: None,
        offset: 0,
        addr_mode: MubufAddrMode::Offset,
        vaddr: Operand::Imm(0),
    });
    for enabled in [true, false] {
        for op in &MTBUF_OPS {
            cases.push(Case::Mtbuf {
                enabled,
                op: *op,
                dfmt: 0,
                nfmt: 0,
                vdata: Reg::Vgpr(3),
                srsrc: Reg::Sgpr(9),
                soffset: None,
                offset: 0,
                addr_mode: MubufAddrMode::Offset,
                vaddr: Operand::Reg(Reg::Vgpr(4)),
            });
        }
    }
    for dfmt in [0u8, 5, 0xf] {
        for nfmt in [0u8, 3, 0xf] {
            cases.push(Case::Mtbuf {
                enabled: true,
                op: MtbufOp::LoadFormatXyzw,
                dfmt,
                nfmt,
                vdata: Reg::Vgpr(3),
                srsrc: Reg::Sgpr(9),
                soffset: Some(Reg::Sgpr(5)),
                offset: 0x123,
                addr_mode: MubufAddrMode::Bothen,
                vaddr: Operand::Reg(Reg::Vgpr(4)),
            });
        }
    }
    for attr in [0u8, 0x0c, 0x2a, 0xff] {
        for chan in [0u8, 1, 3, 0xf] {
            for slot in [0u8, 2, 0x10, 0xff] {
                cases.push(Case::InterpP1 {
                    attr,
                    chan,
                    vdst: Reg::Vgpr(4),
                    slot,
                });
                cases.push(Case::InterpP2 {
                    attr,
                    chan,
                    vdst: Reg::Vgpr(4),
                    slot,
                });
                cases.push(Case::InterpMov {
                    attr,
                    chan,
                    vdst: Reg::Vgpr(3),
                    slot,
                });
            }
        }
    }
    // MIMG: dmask sweep, unorm and r128, plus the BadRegister path. A MIMG vaddr
    // is typed as a Reg, so the VaddrNotRegister path is unreachable here.
    for dmask in 0..=0xfu8 {
        cases.push(Case::Mimg {
            op: MimgOp::ImageSample,
            dmask,
            unorm: dmask % 2,
            r128: dmask % 2,
            vaddr: Reg::Vgpr(3),
            vdata: Reg::Vgpr(4),
            srsrc: Reg::Sgpr(9),
            ssamp: Reg::Sgpr(5),
        });
    }
    for op in &MIMG_OPS {
        cases.push(Case::Mimg {
            op: *op,
            dmask: 0x5,
            unorm: 1,
            r128: 0,
            vaddr: Reg::Vgpr(3),
            vdata: Reg::Vgpr(4),
            srsrc: Reg::Sgpr(9),
            ssamp: Reg::Sgpr(5),
        });
    }
    for err in &errors {
        cases.push(Case::Mimg {
            op: MimgOp::ImageLoad,
            dmask: 0xf,
            unorm: 1,
            r128: 0,
            vaddr: *err,
            vdata: Reg::Vgpr(4),
            srsrc: Reg::Sgpr(9),
            ssamp: Reg::Sgpr(5),
        });
    }
    for op in &DS_OPS {
        for vdst in [None, Some(Reg::Vgpr(4))] {
            for data in [None, Some(Reg::Sgpr(9))] {
                cases.push(Case::Ds {
                    op: *op,
                    addr: Reg::Vgpr(3),
                    vdst,
                    data,
                });
            }
        }
    }
    for err in &errors {
        cases.push(Case::Ds {
            op: DsOp::WriteB32,
            addr: *err,
            vdst: Some(Reg::Vgpr(4)),
            data: Some(Reg::Sgpr(9)),
        });
    }

    cases
}

/// Draw one random case: pick a family, then fill its fields from the random
/// helpers so the operand kinds, register specials, immediate boundaries and
/// error paths all appear without enumerating the cross product.
#[expect(
    clippy::too_many_lines,
    reason = "one arm per family, drawing each family's fields from the random helpers"
)]
fn random_case(rng: &mut Rng) -> Case {
    match rng.below(20) {
        0 => Case::Sopp {
            op: pick(&SOPP_OPS, rng),
            imm16: draw::<0x1_0000, u16>(rng),
        },
        1 => Case::Smem {
            op: pick(&SMEM_OPS, rng),
            sdst: random_reg(rng),
            sbase: random_reg(rng),
            imm: draw::<0x1_0000_0000, u32>(rng),
        },
        2 => Case::Sop1 {
            op: pick(&SOP1_OPS, rng),
            src0: random_operand(rng),
            sdst: random_reg(rng),
        },
        3 => Case::Sop2 {
            op: pick(&SOP2_OPS, rng),
            src0: random_operand(rng),
            src1: random_operand(rng),
            sdst: random_reg(rng),
        },
        4 => Case::Sopc {
            op: pick(&SOPC_OPS, rng),
            src0: random_operand(rng),
            src1: random_operand(rng),
        },
        5 => Case::Sopk {
            op: pick(&SOPK_OPS, rng),
            imm16: draw::<0x1_0000, u16>(rng),
            sdst: random_reg(rng),
        },
        6 => Case::Vop1 {
            op: pick(&VOP1_OPS, rng),
            src0: random_operand(rng),
            vdst: random_reg(rng),
        },
        7 => Case::Vop2 {
            op: pick(&VOP2_OPS, rng),
            src0: random_operand(rng),
            src1: random_operand(rng),
            vdst: random_reg(rng),
        },
        8 => Case::Vop3 {
            op: pick(&VOP3_OPS, rng),
            src0: random_operand(rng),
            src1: random_operand(rng),
            src2: random_operand(rng),
            vdst: random_reg(rng),
        },
        9 => Case::Vop3Mod {
            op: pick(&VOP3_OPS, rng),
            src0: random_operand(rng),
            src1: random_operand(rng),
            src2: random_operand(rng),
            vdst: random_reg(rng),
            mods: draw::<0x40, u32>(rng),
        },
        10 => Case::Vopc {
            domain: pick(&VOPC_DOMAINS, rng),
            cond: pick(&VOPC_CONDS, rng),
            is_unsigned: rng.chance(2),
            src0: random_operand(rng),
            src1: random_operand(rng),
            sdst: random_reg(rng),
        },
        11 => Case::Exp {
            tgt: draw::<0x100, u8>(rng),
            en: draw::<0x10, u8>(rng),
            done: draw::<2, u8>(rng),
            vm: draw::<2, u8>(rng),
            s0: random_reg(rng),
            s1: random_reg(rng),
            s2: random_reg(rng),
            s3: random_reg(rng),
        },
        12 => Case::Mubuf {
            op: pick(&MUBUF_OPS, rng),
            vdata: random_reg(rng),
            srsrc: random_reg(rng),
            offset: draw::<0x100, u8>(rng),
            vaddr: random_operand(rng),
        },
        13 => Case::MubufEx {
            op: pick(&MUBUF_OPS, rng),
            vdata: random_reg(rng),
            srsrc: random_reg(rng),
            soffset: if rng.chance(2) {
                Some(random_reg(rng))
            } else {
                None
            },
            offset: draw::<0x1_0000, u16>(rng),
            addr_mode: pick(&ADDR_MODES, rng),
            vaddr: random_operand(rng),
        },
        14 => Case::Mtbuf {
            enabled: rng.chance(8),
            op: pick(&MTBUF_OPS, rng),
            dfmt: draw::<0x10, u8>(rng),
            nfmt: draw::<0x10, u8>(rng),
            vdata: random_reg(rng),
            srsrc: random_reg(rng),
            soffset: if rng.chance(2) {
                Some(random_reg(rng))
            } else {
                None
            },
            offset: draw::<0x1_0000, u16>(rng),
            addr_mode: pick(&ADDR_MODES, rng),
            vaddr: random_operand(rng),
        },
        15 => Case::InterpP1 {
            attr: draw::<0x100, u8>(rng),
            chan: draw::<0x10, u8>(rng),
            vdst: random_reg(rng),
            slot: draw::<0x100, u8>(rng),
        },
        16 => Case::InterpP2 {
            attr: draw::<0x100, u8>(rng),
            chan: draw::<0x10, u8>(rng),
            vdst: random_reg(rng),
            slot: draw::<0x100, u8>(rng),
        },
        17 => Case::InterpMov {
            attr: draw::<0x100, u8>(rng),
            chan: draw::<0x10, u8>(rng),
            vdst: random_reg(rng),
            slot: draw::<0x100, u8>(rng),
        },
        18 => Case::Mimg {
            op: pick(&MIMG_OPS, rng),
            dmask: draw::<0x10, u8>(rng),
            unorm: draw::<2, u8>(rng),
            r128: draw::<2, u8>(rng),
            vaddr: random_reg(rng),
            vdata: random_reg(rng),
            srsrc: random_reg(rng),
            ssamp: random_reg(rng),
        },
        _ => Case::Ds {
            op: pick(&DS_OPS, rng),
            addr: random_reg(rng),
            vdst: if rng.chance(4) {
                None
            } else {
                Some(random_reg(rng))
            },
            data: if rng.chance(4) {
                None
            } else {
                Some(random_reg(rng))
            },
        },
    }
}

/// The deterministic random coverage: [`RANDOM_CASE_COUNT`] cases from a fixed
/// seed, so the set is reproducible on every machine and every run.
fn random_cases() -> Vec<Case> {
    let mut rng = Rng::new(RANDOM_SEED);
    (0..RANDOM_CASE_COUNT)
        .map(|_| random_case(&mut rng))
        .collect()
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

/// The outcome of one comparison: which cases mismatched and the per-family pass
/// counts, so the caller can report them and write a machine-readable summary.
struct Comparison {
    /// Indices into the `cases` slice, in case order, one entry per mismatching case.
    mismatches: Vec<usize>,
    /// Family name to its (passed, total) case count.
    per_family: BTreeMap<&'static str, (usize, usize)>,
}

/// Compares the Rust and C results case by case and reports per-family parity.
fn compare(cases: &[Case], c_results: &[CResult]) -> Result<Comparison, Box<dyn Error>> {
    if c_results.len() != cases.len() {
        return Err(format!(
            "the driver produced {} results for {} cases",
            c_results.len(),
            cases.len()
        )
        .into());
    }
    let mut per_family: BTreeMap<&'static str, (usize, usize)> = BTreeMap::new();
    let mut mismatches = Vec::new();
    for (idx, case) in cases.iter().enumerate() {
        let c = &c_results[idx];
        let entry = per_family.entry(case.family()).or_default();
        entry.1 += 1;
        match compare_one(case, c) {
            Ok(()) => entry.0 += 1,
            Err(detail) => mismatches.push((idx, format!("{detail}, case {case:?}"))),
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
    for (idx, detail) in &mismatches {
        eprintln!("  MISMATCH case {idx}: {detail}");
    }

    Ok(Comparison {
        mismatches: mismatches.iter().map(|(idx, _)| *idx).collect(),
        per_family,
    })
}

/// Renders the per-family parity as a TSV summary, so a tool can query parity status
/// instead of scraping the harness log.
fn parity_summary_tsv(per_family: &BTreeMap<&'static str, (usize, usize)>) -> String {
    use std::fmt::Write as _;
    let mut out = String::from("family\tpassed\ttotal\n");
    for (family, (pass, total)) in per_family {
        // INFALLIBLE: the String formatter never returns an error.
        let _ = writeln!(out, "{family}\t{pass}\t{total}");
    }
    out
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

/// Builds the C driver for `cases`, runs it and parses its output into one
/// [`CResult`] per case. `label` keeps the temp directory unique when the harness
/// and a reduction mini-driver run in the same process. The caller owns the
/// returned directory: the harness keeps it on a mismatch so the generated C can
/// be inspected, and reduction deletes each directory it builds because it prints
/// the minimal case to stderr.
fn build_and_run(
    cases: &[Case],
    paths: &crate::Paths,
    label: &str,
) -> Result<(Vec<CResult>, PathBuf), Box<dyn Error>> {
    let main_src = generate_main(cases);
    let dir = paths
        .workspace
        .join("target/encoder-difftest")
        .join(format!("{label}-{}", std::process::id()));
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
        return Err(format!(
            "the differential driver exited with {}. The generated C is at {}",
            ran.status,
            dir.display()
        )
        .into());
    }
    let c_results = parse_results(&String::from_utf8_lossy(&ran.stdout))?;
    Ok((c_results, dir))
}

/// The bound on greedy reduction rounds, so a pathological case cannot loop.
const MAX_REDUCE_ROUNDS: usize = 24;

/// Whether two cases are the same case, compared by Debug rendering. The reduce
/// filter uses this instead of == because an f32 NaN immediate is not equal to
/// itself, so == would let a structurally identical candidate through and stall
/// the reduction. Debug renders NaN stably, so identical cases drop out.
fn same_case(a: &Case, b: &Case) -> bool {
    format!("{a:?}") == format!("{b:?}")
}

/// Reduces the first mismatching case to a smaller one that still mismatches,
/// shrinking its operands and scalars toward the simple and boundary values while
/// the mismatch persists, then reports the minimal case with its C and Rust words.
fn reduce(base: &Case, paths: &crate::Paths) -> Result<(), Box<dyn Error>> {
    let mut current: Case = base.clone();
    for _ in 0..MAX_REDUCE_ROUNDS {
        // Drop candidates that are the same case as the current one, so the loop
        // descends instead of stalling.
        let candidates: Vec<Case> = current
            .shrink()
            .into_iter()
            .filter(|candidate| !same_case(candidate, &current))
            .collect();
        if candidates.is_empty() {
            break;
        }
        let (results, dir) = build_and_run(&candidates, paths, "reduce")?;
        let mut next: Option<Case> = None;
        for (candidate, result) in candidates.iter().zip(results.iter()) {
            if compare_one(candidate, result).is_err() {
                next = Some(candidate.clone());
                break;
            }
        }
        drop(std::fs::remove_dir_all(&dir));
        match next {
            Some(case) => current = case,
            None => break,
        }
    }

    let (results, dir) = build_and_run(std::slice::from_ref(&current), paths, "reduce-min")?;
    drop(std::fs::remove_dir_all(&dir));
    let c = results
        .iter()
        .map(CResult::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    eprintln!(
        "  minimal mismatching case: {current:?}, C {c}, rust {:?}",
        current.rust_call()
    );
    Ok(())
}

/// Builds, runs and compares the differential harness. Wired into `cargo xtask ci`.
pub(crate) fn run(paths: &crate::Paths) -> Result<(), Box<dyn Error>> {
    let mut cases = base_cases();
    cases.extend(exhaustive_cases());
    cases.extend(random_cases());
    let (c_results, dir) = build_and_run(&cases, paths, "all")?;
    let comparison = compare(&cases, &c_results)
        .map_err(|err| format!("{err}. The generated C is at {}", dir.display()))?;
    let summary = paths.workspace.join("target/encoder-parity-summary.tsv");
    if let Err(err) = std::fs::write(&summary, parity_summary_tsv(&comparison.per_family)) {
        eprintln!("  summary write failed: {err}");
    }
    if !comparison.mismatches.is_empty() {
        if let Err(reduce_err) = reduce(&cases[comparison.mismatches[0]], paths) {
            eprintln!("  reduction failed: {reduce_err}");
        }
        return Err(format!(
            "{} of {} cases mismatch. The generated C is at {}",
            comparison.mismatches.len(),
            cases.len(),
            dir.display()
        )
        .into());
    }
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
        assert!(compare(&cases, &empty).is_err());
    }

    #[test]
    fn compare_reports_the_mismatching_case_index() {
        let case = encoding_case();
        let inst = case.rust_call().expect("the Sopp case always encodes");
        let words = inst.words().to_vec();
        let mut wrong = words.clone();
        wrong[0] ^= 1;
        let count = i32::try_from(words.len()).expect("a Sopp word count fits an i32");
        let cases = vec![case.clone(), case];
        let c_results = vec![
            CResult { count, words },
            CResult {
                count,
                words: wrong,
            },
        ];
        let comparison = compare(&cases, &c_results).expect("the result counts match");
        assert_eq!(comparison.mismatches, vec![1]);
        assert_eq!(comparison.per_family, BTreeMap::from([("sopp", (1, 2))]));
    }

    #[test]
    fn parity_summary_tsv_renders_one_row_per_family() {
        let mut per_family: BTreeMap<&'static str, (usize, usize)> = BTreeMap::new();
        per_family.insert("sopp", (2, 2));
        per_family.insert("ds", (1, 3));
        let tsv = parity_summary_tsv(&per_family);
        assert_eq!(tsv, "family\tpassed\ttotal\nds\t1\t3\nsopp\t2\t2\n");
    }

    #[test]
    fn rng_is_deterministic_for_a_fixed_seed() {
        let mut a = Rng::new(12_345);
        let mut b = Rng::new(12_345);
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
    }

    #[test]
    fn rng_below_stays_under_the_bound() {
        let mut rng = Rng::new(7);
        for bound in [1u64, 2, 10, 256] {
            for _ in 0..50 {
                assert!(rng.below(bound) < bound);
            }
        }
    }

    #[test]
    fn rng_index_stays_under_the_length() {
        let mut rng = Rng::new(99);
        for _ in 0..50 {
            assert!(rng.index(5) < 5);
        }
    }

    #[test]
    fn random_cases_are_deterministic() {
        // Compare via Debug, not equality: a NaN immediate is not equal to itself
        // under f32 equality, so two identical draws would compare unequal.
        assert_eq!(
            format!("{:?}", random_cases()),
            format!("{:?}", random_cases())
        );
    }

    #[test]
    fn each_case_set_covers_every_family() {
        // base_cases alone reaches all 20 families, so a union test would pass
        // even if exhaustive_cases or random_cases regressed to nothing. Assert
        // each set on its own so every one is load-bearing.
        for cases in [base_cases(), exhaustive_cases(), random_cases()] {
            let mut families: Vec<&str> = cases.iter().map(Case::family).collect();
            families.sort_unstable();
            families.dedup();
            assert_eq!(families.len(), 20, "a case set does not reach all families");
        }
    }

    #[test]
    fn shrink_of_a_simple_case_returns_only_that_case() {
        // reduce stops once every shrink candidate is Debug-equal to the current
        // case, so a case already at its simplest must shrink only to itself. Pin
        // that for an operand family and a scalar-only family.
        let operand_case = Case::Sop1 {
            op: Sop1Op::MovB32,
            src0: Operand::None,
            sdst: Reg::Sgpr(0),
        };
        let candidates = operand_case.shrink();
        assert!(
            !candidates.is_empty(),
            "a simple case must still shrink to itself"
        );
        for candidate in candidates {
            assert_eq!(candidate, operand_case);
        }
        let scalar_case = Case::Sopp {
            op: SoppOp::Nop,
            imm16: 0,
        };
        for candidate in scalar_case.shrink() {
            assert_eq!(candidate, scalar_case);
        }
    }

    #[test]
    fn shrink_simplifies_operands_and_keeps_the_opcode() {
        let case = Case::Sop1 {
            op: Sop1Op::MovB32,
            src0: Operand::Imm(100),
            sdst: Reg::Sgpr(5),
        };
        let shrunk = case.shrink();
        assert_eq!(shrunk.len(), 2);
        assert_eq!(shrunk[0].family(), "sop1");
        assert!(matches!(
            shrunk[0],
            Case::Sop1 {
                src0: Operand::None,
                sdst: Reg::Sgpr(0),
                ..
            }
        ));
        assert!(matches!(
            shrunk[1],
            Case::Sop1 {
                src0: Operand::Imm(100),
                ..
            }
        ));
    }

    #[test]
    fn same_case_treats_nan_immediates_as_identical() {
        // reduce filters shrink candidates with same_case, which compares by
        // Debug rendering. An f32 NaN immediate is not equal to itself, so
        // comparing with == would keep an identical candidate and stall the
        // reduction. Two structurally identical NaN cases must compare the same.
        let a = Case::Sop1 {
            op: Sop1Op::MovB32,
            src0: Operand::FImm(f32::NAN),
            sdst: Reg::Sgpr(0),
        };
        let b = Case::Sop1 {
            op: Sop1Op::MovB32,
            src0: Operand::FImm(f32::NAN),
            sdst: Reg::Sgpr(0),
        };
        assert!(same_case(&a, &b));
        assert_ne!(a, b);
    }
}
