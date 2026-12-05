//! The `LG1xx` hardware family encoder functions.
//!
//! One function per C family, each mirroring the body of its `lg1xx_enc_*`
//! counterpart in `lg1xx_encoder.c` line for line so the emitted words are
//! byte-identical. The operand and register resolution lives in
//! [`super::operand`]. The opcode fields and modifier constants live in
//! [`super::opcode`]. Every function returns the encoded [`Inst`] or the
//! [`EncError`] that mirrors the C `-1` return, and writes nothing on error,
//! just like the C early returns.

use crate::encoder::opcode::{
    DsOp, MimgOp, MtbufOp, MubufAddrMode, MubufOp, OpcodeField, SmemOp, Sop1Op, Sop2Op, SopcOp,
    SopkOp, SoppOp, VOP3_MOD_SRC0_ABS, VOP3_MOD_SRC0_NEG, VOP3_MOD_SRC1_ABS, VOP3_MOD_SRC1_NEG,
    VOP3_MOD_SRC2_ABS, VOP3_MOD_SRC2_NEG, Vop1Op, Vop2Op, Vop3Op, VopcCond, VopcDomain,
};
use crate::encoder::operand::{
    EncError, Inst, Operand, Reg, Resolved, operand_is_vgpr, reg_field, resolve_operand,
};

/// Append the trailing literal words of `sources`, in source order, starting at
/// the current `count`. Mirrors the C `emit_src_literals`, which emits every
/// literal and asserts at most one (the GOV-0053 (6) invariant, proven
/// statically from the closed encoder). This port emits all of them, matching
/// release C, and the invariant means at most one occurs in practice. The
/// callers keep `count` inside the buffer: the widest family is two sources,
/// so `count` reaches at most three of the four slots.
fn append_literals(buf: &mut [u32; 4], count: &mut usize, sources: &[Resolved]) {
    for source in sources {
        if let Some(literal) = source.literal {
            buf[*count] = literal;
            *count += 1;
        }
    }
}

/// SOPP: the scalar permanent and opaque family. One word, `[31:24]=0xE0`,
/// `[23:8]=imm16`, `[7:0]=op`. Mirrors `lg1xx_enc_sopp`.
///
/// # Errors
///
/// Never returns an error. The `Result` is kept so every family encoder has the
/// same shape for the differential harness.
pub fn enc_sopp(op: SoppOp, imm16: u16) -> Result<Inst, EncError> {
    let mut buf = [0u32; 4];
    buf[0] = (0xE0 << 24) | (u32::from(imm16) << 8) | op.opcode_field();
    Ok(Inst { buf, count: 1 })
}

/// SMEM: the scalar memory family. Two words, `[31:24]=0xC9`, `[23:16]=sdst`,
/// `[15:8]=sbase`, `[7:0]=op`, then the immediate word. Mirrors `lg1xx_enc_smem`.
///
/// # Errors
///
/// [`EncError::BadRegister`] when `sdst` or `sbase` is a register number at or
/// above 0x67.
pub fn enc_smem(op: SmemOp, sdst: Reg, sbase: Reg, imm: u32) -> Result<Inst, EncError> {
    let sd = reg_field(sdst).ok_or(EncError::BadRegister)?;
    let sb = reg_field(sbase).ok_or(EncError::BadRegister)?;
    let mut buf = [0u32; 4];
    buf[0] = (0xC9 << 24) | (u32::from(sd) << 16) | (u32::from(sb) << 8) | op.opcode_field();
    buf[1] = imm;
    Ok(Inst { buf, count: 2 })
}

/// SOP1: the scalar single-source family. `[31:24]=0xD4`, `[23:16]=op`,
/// `[15:8]=src0`, `[7:0]=sdst`, plus a literal word when `src0` is a non-inline
/// constant. Mirrors `lg1xx_enc_sop1`.
///
/// # Errors
///
/// [`EncError::BadRegister`] when `src0` is an unencodable register or `sdst` is
/// a register number at or above 0x67.
pub fn enc_sop1(op: Sop1Op, src0: Operand, sdst: Reg) -> Result<Inst, EncError> {
    let r0 = resolve_operand(src0).ok_or(EncError::BadRegister)?;
    let sd = reg_field(sdst).ok_or(EncError::BadRegister)?;
    let mut buf = [0u32; 4];
    buf[0] = (0xD4 << 24) | (op.opcode_field() << 16) | (u32::from(r0.field) << 8) | u32::from(sd);
    let mut count = 1;
    append_literals(&mut buf, &mut count, &[r0]);
    Ok(Inst { buf, count })
}

/// SOP2: the scalar two-source family. The 9-bit opcode is `(prefix << 1) |
/// variant`, the variant lives in bit 7 of sdst. `[31:24]=prefix`, `[23:16]=src1`,
/// `[15:8]=src0`, `[7:0]=sdst | (variant << 7)`, then up to two literal words.
/// Mirrors `lg1xx_enc_sop2`.
///
/// # Errors
///
/// [`EncError::BadRegister`] when a source is an unencodable register or `sdst`
/// is a register number at or above 0x67.
pub fn enc_sop2(op: Sop2Op, src0: Operand, src1: Operand, sdst: Reg) -> Result<Inst, EncError> {
    let prefix = op.opcode_field() >> 1;
    let variant = op.opcode_field() & 1;
    let r0 = resolve_operand(src0).ok_or(EncError::BadRegister)?;
    let r1 = resolve_operand(src1).ok_or(EncError::BadRegister)?;
    let sd = reg_field(sdst).ok_or(EncError::BadRegister)?;
    let mut buf = [0u32; 4];
    buf[0] = (prefix << 24)
        | (u32::from(r1.field) << 16)
        | (u32::from(r0.field) << 8)
        | u32::from(sd)
        | (variant << 7);
    let mut count = 1;
    append_literals(&mut buf, &mut count, &[r0, r1]);
    Ok(Inst { buf, count })
}

/// SOPC: the scalar compare family. `[31:24]=0xC0`, `[23:16]=src1`, `[15:8]=src0`,
/// `[7:0]=op`, then up to two literal words. Mirrors `lg1xx_enc_sopc`.
///
/// # Errors
///
/// [`EncError::BadRegister`] when a source is an unencodable register.
pub fn enc_sopc(op: SopcOp, src0: Operand, src1: Operand) -> Result<Inst, EncError> {
    let r0 = resolve_operand(src0).ok_or(EncError::BadRegister)?;
    let r1 = resolve_operand(src1).ok_or(EncError::BadRegister)?;
    let mut buf = [0u32; 4];
    buf[0] =
        (0xC0 << 24) | (u32::from(r1.field) << 16) | (u32::from(r0.field) << 8) | op.opcode_field();
    let mut count = 1;
    append_literals(&mut buf, &mut count, &[r0, r1]);
    Ok(Inst { buf, count })
}

/// SOPK: the scalar immediate family. One word, `0x80000000 | (op << 24) |
/// (imm16 << 8) | sdst`. Mirrors `lg1xx_enc_sopk`. Purely additive, no in-tree
/// caller yet.
///
/// # Errors
///
/// [`EncError::BadRegister`] when `sdst` is a register number at or above 0x67.
pub fn enc_sopk(op: SopkOp, imm16: u16, sdst: Reg) -> Result<Inst, EncError> {
    let sd = reg_field(sdst).ok_or(EncError::BadRegister)?;
    let mut buf = [0u32; 4];
    buf[0] = 0x8000_0000
        | ((op.opcode_field() & 0x1F) << 24)
        | (u32::from(imm16) << 8)
        | (u32::from(sd) & 0x7F);
    Ok(Inst { buf, count: 1 })
}

/// VOP1: the vector single-source family. `[31:24]=0xD8 | src0_is_VGPR`,
/// `[23:16]=op`, `[15:8]=src0`, `[7:0]=vdst`, plus a literal word when `src0` is
/// a non-inline constant. Mirrors `lg1xx_enc_vop1`.
///
/// # Errors
///
/// [`EncError::BadRegister`] when `src0` is an unencodable register or `vdst` is
/// a register number at or above 0x67.
pub fn enc_vop1(op: Vop1Op, src0: Operand, vdst: Reg) -> Result<Inst, EncError> {
    let r0 = resolve_operand(src0).ok_or(EncError::BadRegister)?;
    let vd = reg_field(vdst).ok_or(EncError::BadRegister)?;
    let vgpr = u32::from(operand_is_vgpr(src0));
    let mut buf = [0u32; 4];
    buf[0] = ((0xD8 | vgpr) << 24)
        | (op.opcode_field() << 16)
        | (u32::from(r0.field) << 8)
        | u32::from(vd);
    let mut count = 1;
    append_literals(&mut buf, &mut count, &[r0]);
    Ok(Inst { buf, count })
}

/// VOP2: the vector two-source e32 family. `[31:24]=prefix` where the prefix LSB
/// is `src0_is_VGPR`, `[23:16]=src1`, `[15:8]=src0`, `[7:0]=vdst`, then up to two
/// literal words. Mirrors `lg1xx_enc_vop2`.
///
/// # Errors
///
/// [`EncError::BadRegister`] when a source is an unencodable register or `vdst`
/// is a register number at or above 0x67.
pub fn enc_vop2(op: Vop2Op, src0: Operand, src1: Operand, vdst: Reg) -> Result<Inst, EncError> {
    let prefix = op.opcode_field() | u32::from(operand_is_vgpr(src0));
    let r0 = resolve_operand(src0).ok_or(EncError::BadRegister)?;
    let r1 = resolve_operand(src1).ok_or(EncError::BadRegister)?;
    let vd = reg_field(vdst).ok_or(EncError::BadRegister)?;
    let mut buf = [0u32; 4];
    buf[0] =
        (prefix << 24) | (u32::from(r1.field) << 16) | (u32::from(r0.field) << 8) | u32::from(vd);
    let mut count = 1;
    append_literals(&mut buf, &mut count, &[r0, r1]);
    Ok(Inst { buf, count })
}

/// VOP3 with source modifiers: the vector three-source family. word0 is
/// `[31:24]=0xE8`, `[23:8]=op & 0xFFF8`, `[7:0]=flags`, and word1 is
/// `[31:24]=vdst`, `[23:16]=src2`, `[15:8]=src1`, `[7:0]=src0`. The flags hold the
/// three `(VGPR, ABS, NEG)` triples. Mirrors `lg1xx_enc_vop3_mod`.
///
/// # Errors
///
/// [`EncError::BadRegister`] when a source is an unencodable register or `vdst`
/// is a register number at or above 0x67. [`EncError::LiteralNotAllowed`] when a
/// source would need a 32-bit literal, which VOP3 forbids.
pub fn enc_vop3_mod(
    op: Vop3Op,
    src0: Operand,
    src1: Operand,
    src2: Operand,
    vdst: Reg,
    mods: u32,
) -> Result<Inst, EncError> {
    let mut flags = 0u32;
    if operand_is_vgpr(src0) {
        flags |= 1;
    }
    if operand_is_vgpr(src1) {
        flags |= 8;
    }
    if operand_is_vgpr(src2) {
        flags |= 0x40;
    }
    if mods & VOP3_MOD_SRC0_ABS != 0 {
        flags |= 0x002;
    }
    if mods & VOP3_MOD_SRC0_NEG != 0 {
        flags |= 0x004;
    }
    if mods & VOP3_MOD_SRC1_ABS != 0 {
        flags |= 0x010;
    }
    if mods & VOP3_MOD_SRC1_NEG != 0 {
        flags |= 0x020;
    }
    if mods & VOP3_MOD_SRC2_ABS != 0 {
        flags |= 0x080;
    }
    if mods & VOP3_MOD_SRC2_NEG != 0 {
        flags |= 0x100;
    }

    let r0 = resolve_operand(src0).ok_or(EncError::BadRegister)?;
    let r1 = resolve_operand(src1).ok_or(EncError::BadRegister)?;
    let r2 = resolve_operand(src2).ok_or(EncError::BadRegister)?;
    let vd = reg_field(vdst).ok_or(EncError::BadRegister)?;
    if r0.literal.is_some() || r1.literal.is_some() || r2.literal.is_some() {
        return Err(EncError::LiteralNotAllowed);
    }

    let mut buf = [0u32; 4];
    buf[0] = (0xE8 << 24) | ((op.opcode_field() & 0xFFF8) << 8) | (flags & 0x1FF);
    buf[1] = (u32::from(vd) << 24)
        | (u32::from(r2.field) << 16)
        | (u32::from(r1.field) << 8)
        | u32::from(r0.field);
    Ok(Inst { buf, count: 2 })
}

/// VOP3 without source modifiers, byte-identical to `enc_vop3_mod` with `mods`
/// zero. Mirrors `lg1xx_enc_vop3`.
///
/// # Errors
///
/// Same as [`enc_vop3_mod`].
pub fn enc_vop3(
    op: Vop3Op,
    src0: Operand,
    src1: Operand,
    src2: Operand,
    vdst: Reg,
) -> Result<Inst, EncError> {
    enc_vop3_mod(op, src0, src1, src2, vdst, 0)
}

/// VOPC: the vector compare family. word0 is `[31:24]=0xE8`, `[23:16]=domain`,
/// `[15:8]=CC<<4`, `[7:0]=flags`, and word1 is `[31:24]=sdst`, `[23:16]=0`,
/// `[15:8]=src1`, `[7:0]=src0`. Mirrors `lg1xx_enc_vopc`.
///
/// # Errors
///
/// [`EncError::BadRegister`] when a source is an unencodable register or `sdst`
/// is a register number at or above 0x67. [`EncError::LiteralNotAllowed`] when a
/// source would need a 32-bit literal, which VOPC forbids.
pub fn enc_vopc(
    domain: VopcDomain,
    cond: VopcCond,
    is_unsigned: bool,
    src0: Operand,
    src1: Operand,
    sdst: Reg,
) -> Result<Inst, EncError> {
    let cc = cond.opcode_field() | if is_unsigned { 8 } else { 0 };
    let mut flags = 0u32;
    if operand_is_vgpr(src0) {
        flags |= 1;
    }
    if operand_is_vgpr(src1) {
        flags |= 8;
    }

    let r0 = resolve_operand(src0).ok_or(EncError::BadRegister)?;
    let r1 = resolve_operand(src1).ok_or(EncError::BadRegister)?;
    let sd = reg_field(sdst).ok_or(EncError::BadRegister)?;
    if r0.literal.is_some() || r1.literal.is_some() {
        return Err(EncError::LiteralNotAllowed);
    }

    let mut buf = [0u32; 4];
    buf[0] = (0xE8 << 24) | (domain.opcode_field() << 16) | ((cc << 4) << 8) | flags;
    buf[1] = (u32::from(sd) << 24) | (u32::from(r1.field) << 8) | u32::from(r0.field);
    Ok(Inst { buf, count: 2 })
}

/// EXP: the export family. word0 is `0xF0000000 | (tgt << 4) | (done << 11) |
/// (vm << 12) | en`, and word1 packs the four source registers. Mirrors
/// `lg1xx_enc_exp`.
///
/// # Errors
///
/// [`EncError::BadRegister`] when any of the four sources is a register number
/// at or above 0x67.
#[expect(
    clippy::too_many_arguments,
    reason = "the C lg1xx_enc_exp signature has eight parameters, mirrored here"
)]
pub fn enc_exp(
    tgt: u8,
    en: u8,
    done: u8,
    vm: u8,
    s0: Reg,
    s1: Reg,
    s2: Reg,
    s3: Reg,
) -> Result<Inst, EncError> {
    let f0 = reg_field(s0).ok_or(EncError::BadRegister)?;
    let f1 = reg_field(s1).ok_or(EncError::BadRegister)?;
    let f2 = reg_field(s2).ok_or(EncError::BadRegister)?;
    let f3 = reg_field(s3).ok_or(EncError::BadRegister)?;
    let mut buf = [0u32; 4];
    buf[0] = 0xF000_0000
        | ((u32::from(tgt) & 0x3F) << 4)
        | ((u32::from(done) & 1) << 11)
        | ((u32::from(vm) & 1) << 12)
        | (u32::from(en) & 0xF);
    buf[1] = (u32::from(f3) << 24) | (u32::from(f2) << 16) | (u32::from(f1) << 8) | u32::from(f0);
    Ok(Inst { buf, count: 2 })
}

/// MUBUF extended: the buffer memory family with explicit addressing. word0 is
/// `0xF8000000 | idxen<<21 | offen<<20 | (offset & 0xFFF)<<8 | op`, and word1 is
/// `(soffset<<24) | (srsrc<<16) | (vdata<<8) | vaddr`, where a missing `soffset`
/// keeps the inline-constant-zero field 0x80. Mirrors `lg1xx_enc_mubuf_ex`.
///
/// # Errors
///
/// [`EncError::BadRegister`] when `vdata`, `srsrc`, a present `soffset`, or the
/// `vaddr` register is a number at or above 0x67. [`EncError::VaddrNotRegister`]
/// when `vaddr` is not a register, which MUBUF requires.
pub fn enc_mubuf_ex(
    op: MubufOp,
    vdata: Reg,
    srsrc: Reg,
    soffset: Option<Reg>,
    offset: u16,
    addr_mode: MubufAddrMode,
    vaddr: Operand,
) -> Result<Inst, EncError> {
    let vd = reg_field(vdata).ok_or(EncError::BadRegister)?;
    let sr = reg_field(srsrc).ok_or(EncError::BadRegister)?;
    let so = match soffset {
        None => 0x80,
        Some(r) => reg_field(r).ok_or(EncError::BadRegister)?,
    };
    let va = match vaddr {
        Operand::Reg(r) => reg_field(r).ok_or(EncError::BadRegister)?,
        _ => return Err(EncError::VaddrNotRegister),
    };
    let mut buf = [0u32; 4];
    buf[0] = 0xF800_0000
        | if addr_mode.idxen() { 1 << 21 } else { 0 }
        | if addr_mode.offen() { 1 << 20 } else { 0 }
        | ((u32::from(offset) & 0xFFF) << 8)
        | op.opcode_field();
    buf[1] = (u32::from(so) << 24) | (u32::from(sr) << 16) | (u32::from(vd) << 8) | u32::from(va);
    Ok(Inst { buf, count: 2 })
}

/// MUBUF: the buffer memory family, the historical entry point. Format loads and
/// stores (op 0x00 to 0x07) use IDXEN, the rest use plain OFFSET, `soffset` is
/// the inline-constant zero, and only an 8-bit offset is accepted. Mirrors
/// `lg1xx_enc_mubuf`.
///
/// # Errors
///
/// Same as [`enc_mubuf_ex`].
pub fn enc_mubuf(
    op: MubufOp,
    vdata: Reg,
    srsrc: Reg,
    offset: u8,
    vaddr: Operand,
) -> Result<Inst, EncError> {
    let addr_mode = if op.opcode_field() <= MubufOp::StoreFormatXyzw.opcode_field() {
        MubufAddrMode::Idxen
    } else {
        MubufAddrMode::Offset
    };
    enc_mubuf_ex(op, vdata, srsrc, None, u16::from(offset), addr_mode, vaddr)
}

/// MTBUF: the typed buffer family, two words, a literal port of the closed
/// `LoongGPUComp_decode_MTBUF`. The C encoder is gated on the `LG1XX_MTBUF`
/// environment variable, which a `no_std` crate cannot read, so this takes an
/// explicit `enabled` flag and the harness drives both sides from one value.
/// Mirrors `lg1xx_enc_mtbuf`.
///
/// # Errors
///
/// [`EncError::MtbufDisabled`] when `enabled` is false. [`EncError::BadRegister`]
/// when `vdata`, `srsrc`, a present `soffset`, or the `vaddr` register is a number
/// at or above 0x67. [`EncError::VaddrNotRegister`] when `vaddr` is not a
/// register.
#[expect(
    clippy::too_many_arguments,
    reason = "the C lg1xx_enc_mtbuf signature has ten parameters, mirrored here"
)]
pub fn enc_mtbuf(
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
) -> Result<Inst, EncError> {
    if !enabled {
        return Err(EncError::MtbufDisabled);
    }
    let vd = reg_field(vdata).ok_or(EncError::BadRegister)?;
    let sr = reg_field(srsrc).ok_or(EncError::BadRegister)?;
    let so = match soffset {
        None => 0x80,
        Some(r) => reg_field(r).ok_or(EncError::BadRegister)?,
    };
    let va = match vaddr {
        Operand::Reg(r) => reg_field(r).ok_or(EncError::BadRegister)?,
        _ => return Err(EncError::VaddrNotRegister),
    };

    // The internal operand words the closed emitter builds, then the verbatim
    // decode_MTBUF arithmetic. Every shift and mask is carried 1:1 from the
    // closed instruction sequence, nothing merged or re-associated.
    let w = (op.opcode_field() & 0x7) << 15
        | (u32::from(dfmt) & 0xF) << 19
        | (u32::from(nfmt) & 0x7) << 23
        | if addr_mode.offen() { 1 << 12 } else { 0 }
        | if addr_mode.idxen() { 1 << 13 } else { 0 }
        | (u32::from(offset) & 0xFFF);
    let mut w1 = (u32::from(so) << 24)
        | ((u32::from(sr) >> 2) & 0x1F) << 16
        | (u32::from(vd) << 8)
        | u32::from(va);

    let mut t1 = w;
    let t8 = 0xFFF00u32;
    let mut t0 = t1 << 8;
    let mut t3 = t1 << 9;
    let mut t7 = t1 >> 0x13;
    let mut t4 = t1 << 0xd;
    t0 &= t8;
    t3 >>= 0x1c;
    t7 &= 0x70;
    t0 |= t3;
    t4 >>= 0x1c;
    t3 = t1 << 0x12;
    t4 <<= 0x16;
    t0 |= t7;
    t1 <<= 0x13;
    t3 >>= 0x1f;
    let mut t2 = w1;
    t0 |= t4;
    t3 <<= 0x15;
    let mut t5 = 15u32 << 12;
    t1 >>= 0x1f;
    w1 <<= 0xb;
    t1 <<= 0x14;
    t0 |= t3;
    t5 |= 0xf00;
    w1 >>= 0x1b;
    t5 &= t2;
    let t6 = 0xFC00_0000u32;
    t0 |= t1;
    w1 <<= 0x12;
    w1 |= t5;
    t2 &= !0x00FF_FF00u32;
    t0 |= t6;
    w1 |= t2;

    let mut buf = [0u32; 4];
    buf[0] = t0;
    buf[1] = w1;
    Ok(Inst { buf, count: 2 })
}

/// The shared VINTRP encoder. word0 is `[31:26]=110111`, `[25:24]=subop`,
/// `[23:18]=attr`, `[17:16]=chan`, `[15:8]=slot`, `[7:0]=vdst`. Mirrors
/// `lg1xx_enc_vintrp`.
///
/// # Errors
///
/// [`EncError::BadRegister`] when `vdst` is a register number at or above 0x67.
fn enc_vintrp(subop: u8, attr: u8, chan: u8, slot: u8, vdst: Reg) -> Result<Inst, EncError> {
    let vd = reg_field(vdst).ok_or(EncError::BadRegister)?;
    let mut buf = [0u32; 4];
    buf[0] = (0xDC << 24)
        | ((u32::from(subop) & 0x3) << 24)
        | ((u32::from(attr) & 0x3F) << 18)
        | ((u32::from(chan) & 0x3) << 16)
        | ((u32::from(slot) & 0xFF) << 8)
        | u32::from(vd);
    Ok(Inst { buf, count: 1 })
}

/// VINTRP p1: subop 0, prefix 0xDC. Mirrors `lg1xx_enc_interp_p1`.
///
/// # Errors
///
/// [`EncError::BadRegister`] when `vdst` is a register number at or above 0x67.
pub fn enc_interp_p1(attr: u8, chan: u8, vdst: Reg, slot: u8) -> Result<Inst, EncError> {
    enc_vintrp(0, attr, chan, slot, vdst)
}

/// VINTRP p2: subop 1, prefix 0xDD. Mirrors `lg1xx_enc_interp_p2`.
///
/// # Errors
///
/// [`EncError::BadRegister`] when `vdst` is a register number at or above 0x67.
pub fn enc_interp_p2(attr: u8, chan: u8, vdst: Reg, slot: u8) -> Result<Inst, EncError> {
    enc_vintrp(1, attr, chan, slot, vdst)
}

/// VINTRP mov: subop 2, prefix 0xDE. Mirrors `lg1xx_enc_interp_mov`.
///
/// # Errors
///
/// [`EncError::BadRegister`] when `vdst` is a register number at or above 0x67.
pub fn enc_interp_mov(attr: u8, chan: u8, vdst: Reg, slot: u8) -> Result<Inst, EncError> {
    enc_vintrp(2, attr, chan, slot, vdst)
}

/// MIMG: the texture and image family, two words. word0 is `0xF4000000 |
/// (opcode << 18) | (r128 << 5) | (unorm << 3) | (dmask << 8)`, and word1 packs the
/// four address registers. The C `d16` parameter is ignored (this fork has no
/// separate d16 bit), so this port drops it. Mirrors `lg1xx_enc_mimg`.
///
/// # Errors
///
/// [`EncError::BadRegister`] when any of the four address registers is a number
/// at or above 0x67.
#[expect(
    clippy::too_many_arguments,
    reason = "the C lg1xx_enc_mimg signature has eight parameters, minus the ignored d16"
)]
pub fn enc_mimg(
    opcode: MimgOp,
    dmask: u8,
    unorm: u8,
    r128: u8,
    vaddr: Reg,
    vdata: Reg,
    srsrc: Reg,
    ssamp: Reg,
) -> Result<Inst, EncError> {
    let va = reg_field(vaddr).ok_or(EncError::BadRegister)?;
    let vd = reg_field(vdata).ok_or(EncError::BadRegister)?;
    let sr = reg_field(srsrc).ok_or(EncError::BadRegister)?;
    let ss = reg_field(ssamp).ok_or(EncError::BadRegister)?;
    let mut buf = [0u32; 4];
    buf[0] = 0xF400_0000
        | ((opcode.opcode_field() & 0x7F) << 18)
        | ((u32::from(r128) & 1) << 5)
        | ((u32::from(unorm) & 1) << 3)
        | ((u32::from(dmask) & 0xF) << 8);
    buf[1] = (u32::from(va) & 0xFF)
        | ((u32::from(vd) & 0xFF) << 8)
        | (((u32::from(sr) >> 2) & 0x1F) << 18)
        | (((u32::from(ss) >> 2) & 0x1F) << 26);
    Ok(Inst { buf, count: 2 })
}

/// DS: the LDS family. word0 is `0xE4000000 | op`, and word1 depends on the shape:
/// write (`vdst` absent) is `data<<8 | addr`, read (`data` absent) is
/// `vdst<<24 | addr`, atomic rtn (both present) is `vdst<<24 | data<<8 | addr`.
/// Mirrors `lg1xx_enc_ds`. C checks the both-NULL guard before parsing `addr`,
/// but this resolves `addr` first. C returns a single `-1` for every failure,
/// so the order is not observable.
///
/// # Errors
///
/// [`EncError::DsOperandMissing`] when both `vdst` and `data` are absent, the C
/// both-NULL guard. [`EncError::BadRegister`] when `addr`, a present `vdst`, or a
/// present `data` is a register number at or above 0x67.
pub fn enc_ds(op: DsOp, addr: Reg, vdst: Option<Reg>, data: Option<Reg>) -> Result<Inst, EncError> {
    let af = reg_field(addr).ok_or(EncError::BadRegister)?;
    let mut buf = [0u32; 4];
    buf[0] = (0xE4 << 24) | op.opcode_field();
    let word1 = match (vdst, data) {
        (None, Some(d)) => {
            (u32::from(reg_field(d).ok_or(EncError::BadRegister)?) << 8) | u32::from(af)
        }
        (Some(v), None) => {
            (u32::from(reg_field(v).ok_or(EncError::BadRegister)?) << 24) | u32::from(af)
        }
        (Some(v), Some(d)) => {
            (u32::from(reg_field(v).ok_or(EncError::BadRegister)?) << 24)
                | (u32::from(reg_field(d).ok_or(EncError::BadRegister)?) << 8)
                | u32::from(af)
        }
        (None, None) => return Err(EncError::DsOperandMissing),
    };
    buf[1] = word1;
    Ok(Inst { buf, count: 2 })
}

#[cfg(test)]
mod tests {
    use crate::encoder::opcode::{
        DsOp, EXP_TGT_PARAM1, MimgOp, MtbufOp, MubufAddrMode, MubufOp, SmemOp, Sop1Op, Sop2Op,
        SopcOp, SopkOp, SoppOp, VOP3_MOD_SRC0_ABS, VOP3_MOD_SRC0_NEG, VOP3_MOD_SRC1_ABS,
        VOP3_MOD_SRC1_NEG, VOP3_MOD_SRC2_ABS, VOP3_MOD_SRC2_NEG, Vop1Op, Vop2Op, Vop3Op, VopcCond,
        VopcDomain,
    };
    use crate::encoder::operand::{EncError, Inst, Operand, Reg};

    use super::{
        enc_ds, enc_exp, enc_interp_mov, enc_interp_p1, enc_interp_p2, enc_mimg, enc_mtbuf,
        enc_mubuf, enc_mubuf_ex, enc_smem, enc_sop1, enc_sop2, enc_sopc, enc_sopk, enc_sopp,
        enc_vop1, enc_vop2, enc_vop3, enc_vop3_mod, enc_vopc,
    };

    /// Assert the encode succeeded and produced exactly `expected` words.
    fn assert_ok(res: Result<Inst, EncError>, expected: &[u32]) {
        assert_eq!(res.unwrap().words(), expected);
    }

    /// Assert the encode failed with `expected`.
    fn assert_err(res: Result<Inst, EncError>, expected: EncError) {
        assert_eq!(res, Err(expected));
    }

    #[test]
    fn sopp_encodes_op_and_imm16() {
        assert_ok(enc_sopp(SoppOp::Nop, 0x1234), &[0xE012_3400]);
    }

    #[test]
    fn smem_encodes_two_words() {
        assert_ok(
            enc_smem(SmemOp::LoadDword, Reg::Sgpr(3), Reg::Sgpr(4), 0xDEAD_BEEF),
            &[0xC903_0400, 0xDEAD_BEEF],
        );
    }

    #[test]
    fn sop1_encodes_a_register_source() {
        assert_ok(
            enc_sop1(Sop1Op::MovB32, Operand::Reg(Reg::Sgpr(7)), Reg::Sgpr(9)),
            &[0xD400_0709],
        );
    }

    #[test]
    fn sop1_appends_a_literal_word_for_a_non_inline_immediate() {
        assert_ok(
            enc_sop1(Sop1Op::MovB32, Operand::Imm(65), Reg::Sgpr(9)),
            &[0xD400_FF09, 65],
        );
    }

    #[test]
    fn sop1_keeps_inline_int_and_float_immediates_in_the_field() {
        // 5 is inline, field 0x80 + 5 = 0x85, no literal word.
        assert_ok(
            enc_sop1(Sop1Op::MovB32, Operand::Imm(5), Reg::Sgpr(9)),
            &[0xD400_8509],
        );
        // 0.5 is a special, field 0xF0, no literal word.
        assert_ok(
            enc_sop1(Sop1Op::MovB32, Operand::FImm(0.5), Reg::Sgpr(9)),
            &[0xD400_F009],
        );
    }

    #[test]
    fn sop2_encodes_prefix_variant_and_sources() {
        // AddU32 = 0x140, prefix 0xA0, variant 0.
        assert_ok(
            enc_sop2(
                Sop2Op::AddU32,
                Operand::Reg(Reg::Sgpr(1)),
                Operand::Reg(Reg::Sgpr(2)),
                Reg::Sgpr(3),
            ),
            &[0xA002_0103],
        );
        // SubU32 = 0x141, prefix 0xA0, variant 1, so sdst 3 carries the 0x80 bit.
        assert_ok(
            enc_sop2(
                Sop2Op::SubU32,
                Operand::Reg(Reg::Sgpr(1)),
                Operand::Reg(Reg::Sgpr(2)),
                Reg::Sgpr(3),
            ),
            &[0xA002_0183],
        );
    }

    #[test]
    fn sopc_encodes_the_compare_family() {
        assert_ok(
            enc_sopc(
                SopcOp::CmpEqI32,
                Operand::Reg(Reg::Sgpr(1)),
                Operand::Reg(Reg::Sgpr(2)),
            ),
            &[0xC002_0100],
        );
    }

    #[test]
    fn sopk_encodes_op_imm16_and_sdst() {
        // AddkI32 = 0x0E, so byte3 = 0x80 | 0x0E = 0x8E.
        assert_ok(
            enc_sopk(SopkOp::AddkI32, 0x1234, Reg::Sgpr(5)),
            &[0x8E12_3405],
        );
    }

    #[test]
    fn vop1_sets_the_src0_vgpr_prefix_bit() {
        // src0 is a VGPR, so the prefix is 0xD8 | 1 = 0xD9.
        assert_ok(
            enc_vop1(Vop1Op::MovB32, Operand::Reg(Reg::Vgpr(3)), Reg::Vgpr(4)),
            &[0xD901_0304],
        );
    }

    #[test]
    fn vop1_literal_source_keeps_the_d8_prefix() {
        // A literal is not a VGPR, so the prefix stays 0xD8 and the value
        // becomes a 0xFF field with a trailing literal word.
        assert_ok(
            enc_vop1(Vop1Op::MovB32, Operand::Imm(100), Reg::Vgpr(4)),
            &[0xD801_FF04, 0x0000_0064],
        );
    }

    #[test]
    fn vop2_merges_the_vgpr_bit_into_the_prefix() {
        // AddU32 = 0x32, src0 is a VGPR, prefix 0x32 | 1 = 0x33.
        assert_ok(
            enc_vop2(
                Vop2Op::AddU32,
                Operand::Reg(Reg::Vgpr(1)),
                Operand::Reg(Reg::Vgpr(2)),
                Reg::Vgpr(3),
            ),
            &[0x3302_0103],
        );
    }

    #[test]
    fn vop3_encodes_fma_f32() {
        // FmaF32 = 0x1CB0, flags = src0 VGPR (1) | src1 VGPR (8) = 0x09.
        assert_ok(
            enc_vop3(
                Vop3Op::FmaF32,
                Operand::Reg(Reg::Vgpr(0)),
                Operand::Reg(Reg::Vgpr(1)),
                Operand::Reg(Reg::Sgpr(2)),
                Reg::Vgpr(0),
            ),
            &[0xE81C_B009, 0x0002_0100],
        );
    }

    #[test]
    fn vop3_mod_remaps_each_modifier_to_its_own_flag_bit() {
        // src0 and src1 are VGPRs, so the base flags are 0x009. Each modifier
        // sets exactly one more flag bit, so a wrong or swapped remap changes
        // word0.
        let cases: [(u32, u32); 6] = [
            (VOP3_MOD_SRC0_ABS, 0xE81C_B00B),
            (VOP3_MOD_SRC0_NEG, 0xE81C_B00D),
            (VOP3_MOD_SRC1_ABS, 0xE81C_B019),
            (VOP3_MOD_SRC1_NEG, 0xE81C_B029),
            (VOP3_MOD_SRC2_ABS, 0xE81C_B089),
            (VOP3_MOD_SRC2_NEG, 0xE81C_B109),
        ];
        for (mods, word0) in cases {
            assert_ok(
                enc_vop3_mod(
                    Vop3Op::FmaF32,
                    Operand::Reg(Reg::Vgpr(0)),
                    Operand::Reg(Reg::Vgpr(1)),
                    Operand::Reg(Reg::Sgpr(2)),
                    Reg::Vgpr(0),
                    mods,
                ),
                &[word0, 0x0002_0100],
            );
        }
        // A VGPR src2 adds the 0x40 flag bit on top of the 0x09 base. word1
        // is unchanged, since reg_field returns the number itself for a VGPR
        // and an SGPR alike.
        assert_ok(
            enc_vop3_mod(
                Vop3Op::FmaF32,
                Operand::Reg(Reg::Vgpr(0)),
                Operand::Reg(Reg::Vgpr(1)),
                Operand::Reg(Reg::Vgpr(2)),
                Reg::Vgpr(0),
                0,
            ),
            &[0xE81C_B049, 0x0002_0100],
        );
    }

    #[test]
    fn vop3_mbcnt_lo_encodes_two_words() {
        // src1 is a VGPR so flag bit 8 is set, src2 is the unused None slot.
        assert_ok(
            enc_vop3_mod(
                Vop3Op::MbcntLoU32B32,
                Operand::Reg(Reg::Sgpr(2)),
                Operand::Reg(Reg::Vgpr(0)),
                Operand::None,
                Reg::Vgpr(0),
                0,
            ),
            &[0xE828_C008, 0x0000_0002],
        );
    }

    #[test]
    fn vopc_encodes_domain_cc_and_flags() {
        // Domain F32 = 0x04, cond Eq = 2, CC = 2 << 4 = 0x20, flags = 0x09.
        assert_ok(
            enc_vopc(
                VopcDomain::F32,
                VopcCond::Eq,
                false,
                Operand::Reg(Reg::Vgpr(1)),
                Operand::Reg(Reg::Vgpr(2)),
                Reg::Sgpr(3),
            ),
            &[0xE804_2009, 0x0300_0201],
        );
    }

    #[test]
    fn vopc_unsigned_adds_the_cc_bit() {
        // is_unsigned adds 8 to the cond, so CC = (2 | 8) << 4 = 0xA0.
        assert_ok(
            enc_vopc(
                VopcDomain::I32,
                VopcCond::Eq,
                true,
                Operand::Reg(Reg::Vgpr(1)),
                Operand::Reg(Reg::Vgpr(2)),
                Reg::Sgpr(3),
            ),
            &[0xE80C_A009, 0x0300_0201],
        );
    }

    #[test]
    fn exp_encodes_tgt_and_four_sources() {
        // tgt 33 << 4 = 0x210, vm 1 << 12, en 1.
        assert_ok(
            enc_exp(
                EXP_TGT_PARAM1,
                1,
                0,
                1,
                Reg::Sgpr(1),
                Reg::Sgpr(2),
                Reg::Sgpr(3),
                Reg::Sgpr(4),
            ),
            &[0xF000_1211, 0x0403_0201],
        );
        // done 1 << 11 = 0x800, so word0 gains that bit.
        assert_ok(
            enc_exp(
                EXP_TGT_PARAM1,
                1,
                1,
                1,
                Reg::Sgpr(1),
                Reg::Sgpr(2),
                Reg::Sgpr(3),
                Reg::Sgpr(4),
            ),
            &[0xF000_1A11, 0x0403_0201],
        );
    }

    #[test]
    fn mubuf_uses_idxen_for_format_ops() {
        // LoadFormatX is a format op, so IDXEN (bit 21) is set and soffset is 0x80.
        assert_ok(
            enc_mubuf(
                MubufOp::LoadFormatX,
                Reg::Vgpr(1),
                Reg::Sgpr(2),
                0x10,
                Operand::Reg(Reg::Vgpr(3)),
            ),
            &[0xF820_1000, 0x8002_0103],
        );
    }

    #[test]
    fn mubuf_uses_offset_for_non_format_ops() {
        // LoadDword is not a format op, so plain OFFSET, no IDXEN or OFFEN bit.
        assert_ok(
            enc_mubuf(
                MubufOp::LoadDword,
                Reg::Vgpr(1),
                Reg::Sgpr(2),
                0x20,
                Operand::Reg(Reg::Vgpr(3)),
            ),
            &[0xF800_2014, 0x8002_0103],
        );
    }

    #[test]
    fn mubuf_ex_encodes_addressing_and_sources() {
        // Bothen sets bits 21 and 20, soffset 5, offset 0x30.
        assert_ok(
            enc_mubuf_ex(
                MubufOp::LoadDword,
                Reg::Vgpr(1),
                Reg::Sgpr(2),
                Some(Reg::Sgpr(5)),
                0x30,
                MubufAddrMode::Bothen,
                Operand::Reg(Reg::Vgpr(3)),
            ),
            &[0xF830_3014, 0x0502_0103],
        );
    }

    #[test]
    fn mtbuf_load_format_x_encodes_two_words() {
        assert_ok(
            enc_mtbuf(
                true,
                MtbufOp::LoadFormatX,
                0,
                0,
                Reg::Vgpr(0),
                Reg::Sgpr(0),
                None,
                0,
                MubufAddrMode::Offset,
                Operand::Reg(Reg::Vgpr(0)),
            ),
            &[0xFC00_0000, 0x8000_0000],
        );
    }

    #[test]
    fn mtbuf_load_format_xy_scatters_the_op_into_word0() {
        // The op bits land in word0 bit 22 through the decode_MTBUF shifts.
        assert_ok(
            enc_mtbuf(
                true,
                MtbufOp::LoadFormatXy,
                0,
                0,
                Reg::Vgpr(0),
                Reg::Sgpr(0),
                None,
                0,
                MubufAddrMode::Offset,
                Operand::Reg(Reg::Vgpr(0)),
            ),
            &[0xFC40_0000, 0x8000_0000],
        );
    }

    #[test]
    fn mtbuf_packs_nfmt_and_dfmt_into_the_low_word0_bits() {
        // dfmt 5 and nfmt 3 land at word0[3:0] and word0[6:4] through the
        // decode_MTBUF shifts, so the packed word0 is 0xFC000035.
        assert_ok(
            enc_mtbuf(
                true,
                MtbufOp::LoadFormatX,
                5,
                3,
                Reg::Vgpr(0),
                Reg::Sgpr(0),
                None,
                0,
                MubufAddrMode::Offset,
                Operand::Reg(Reg::Vgpr(0)),
            ),
            &[0xFC00_0035, 0x8000_0000],
        );
    }

    #[test]
    fn mimg_encodes_opcode_dmask_and_four_addresses() {
        // ImageSample = 0x20 << 18, unorm 1, dmask 0xF, sampler fields >> 2.
        assert_ok(
            enc_mimg(
                MimgOp::ImageSample,
                0xF,
                1,
                0,
                Reg::Vgpr(1),
                Reg::Vgpr(2),
                Reg::Sgpr(4),
                Reg::Sgpr(8),
            ),
            &[0xF480_0F08, 0x0804_0201],
        );
    }

    #[test]
    fn ds_encodes_the_three_operand_shapes() {
        // Atomic rtn, both vdst and data present.
        assert_ok(
            enc_ds(
                DsOp::WriteB32,
                Reg::Vgpr(0),
                Some(Reg::Vgpr(5)),
                Some(Reg::Vgpr(6)),
            ),
            &[0xE400_000D, 0x0500_0600],
        );
        // Read, vdst present and data absent.
        assert_ok(
            enc_ds(DsOp::WriteB32, Reg::Vgpr(0), Some(Reg::Vgpr(5)), None),
            &[0xE400_000D, 0x0500_0000],
        );
        // Write, data present and vdst absent.
        assert_ok(
            enc_ds(DsOp::WriteB32, Reg::Vgpr(0), None, Some(Reg::Vgpr(6))),
            &[0xE400_000D, 0x0000_0600],
        );
    }

    #[test]
    fn interp_p1_p2_and_mov_use_their_subop_prefixes() {
        // subop 0, 1, 2 add to the 0xDC prefix byte, giving 0xDC, 0xDD, 0xDE.
        assert_ok(enc_interp_p1(0x2A, 1, Reg::Vgpr(7), 0x10), &[0xDCA9_1007]);
        assert_ok(enc_interp_p2(0x2A, 1, Reg::Vgpr(7), 0x10), &[0xDDA9_1007]);
        assert_ok(enc_interp_mov(0x2A, 1, Reg::Vgpr(7), 0x10), &[0xDEA9_1007]);
    }

    #[test]
    fn a_register_number_at_or_above_0x67_is_rejected() {
        assert_err(
            enc_sopk(SopkOp::MovkI32, 0, Reg::Sgpr(0x67)),
            EncError::BadRegister,
        );
        assert_err(
            enc_smem(SmemOp::LoadDword, Reg::Vgpr(0x67), Reg::Sgpr(0), 0),
            EncError::BadRegister,
        );
    }

    #[test]
    fn vop3_and_vopc_forbid_32_bit_literals() {
        // 65 is past the inline range, so it needs a literal, which they forbid.
        assert_err(
            enc_vop3(
                Vop3Op::FmaF32,
                Operand::Imm(65),
                Operand::None,
                Operand::None,
                Reg::Vgpr(0),
            ),
            EncError::LiteralNotAllowed,
        );
        assert_err(
            enc_vopc(
                VopcDomain::F32,
                VopcCond::Eq,
                false,
                Operand::Imm(65),
                Operand::None,
                Reg::Sgpr(0),
            ),
            EncError::LiteralNotAllowed,
        );
    }

    #[test]
    fn ds_requires_at_least_one_of_vdst_and_data() {
        assert_err(
            enc_ds(DsOp::WriteB32, Reg::Vgpr(0), None, None),
            EncError::DsOperandMissing,
        );
    }

    #[test]
    fn mubuf_and_mtbuf_require_a_register_vaddr() {
        assert_err(
            enc_mubuf_ex(
                MubufOp::LoadDword,
                Reg::Vgpr(0),
                Reg::Sgpr(0),
                None,
                0,
                MubufAddrMode::Offset,
                Operand::Imm(0),
            ),
            EncError::VaddrNotRegister,
        );
        assert_err(
            enc_mtbuf(
                true,
                MtbufOp::LoadFormatX,
                0,
                0,
                Reg::Vgpr(0),
                Reg::Sgpr(0),
                None,
                0,
                MubufAddrMode::Offset,
                Operand::Imm(0),
            ),
            EncError::VaddrNotRegister,
        );
    }

    #[test]
    fn mtbuf_reports_disabled() {
        assert_err(
            enc_mtbuf(
                false,
                MtbufOp::LoadFormatX,
                0,
                0,
                Reg::Vgpr(0),
                Reg::Sgpr(0),
                None,
                0,
                MubufAddrMode::Offset,
                Operand::Reg(Reg::Vgpr(0)),
            ),
            EncError::MtbufDisabled,
        );
    }
}
