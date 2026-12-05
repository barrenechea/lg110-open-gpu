//! The per-family opcode enums and the modifier and addressing constants.
//!
//! Each enum's discriminants are the LG1xx-encoded opcode field values, taken
//! verbatim from the C header's enums so the encoding arithmetic is unchanged.
//! The comments record the empirical provenance the C header carries (closed
//! compiler samples, real-hardware probes). They are facts the code cannot show.

/// The encoded opcode field value of a family opcode enum. Every opcode enum
/// implements this so the family encoders read the discriminant through one
/// documented conversion instead of scattering `as` casts through the word
/// arithmetic. The differential harness in `xtask` reads it too, to emit the
/// numeric opcode the C encoder takes, so it is part of the public surface.
pub trait OpcodeField {
    /// The discriminant as a `u32`, wide enough for every family's opcode field.
    fn opcode_field(self) -> u32;
}

/// Generate the [`OpcodeField`] impl for one opcode enum. The `as` cast reads the
/// discriminant of a fieldless `repr` enum, which is the whole point of the enum.
macro_rules! impl_opcode_field {
    ($($ty:ty),* $(,)?) => {
        $(
            impl OpcodeField for $ty {
                #[expect(
                    clippy::as_conversions,
                    reason = "a fieldless repr enum, the cast reads its discriminant"
                )]
                fn opcode_field(self) -> u32 {
                    self as u32
                }
            }
        )*
    };
}

impl_opcode_field!(
    SoppOp, SmemOp, Sop1Op, Sop2Op, SopcOp, SopkOp, Vop1Op, Vop2Op, Vop3Op, VopcCond, VopcDomain,
    MubufOp, MtbufOp, DsOp, MimgOp,
);

/// SOPP: the scalar permanent/opaque family, byte0 is the opcode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SoppOp {
    /// `s_nop`, 0x00.
    Nop = 0x00,
    /// `s_endpgm`, 0x01.
    Endpgm = 0x01,
    /// `s_branch`, 0x02.
    Branch = 0x02,
    /// `s_cbranch_scc0`, 0x04.
    CbranchScc0 = 0x04,
    /// `s_cbranch_scc1`, 0x05.
    CbranchScc1 = 0x05,
    /// `s_cbranch_vccz`, 0x06.
    CbranchVccz = 0x06,
    /// `s_cbranch_vccnz`, 0x07.
    CbranchVccnz = 0x07,
    /// `s_cbranch_execz`, 0x08.
    CbranchExecz = 0x08,
    /// `s_cbranch_execnz`, 0x09.
    CbranchExecnz = 0x09,
    /// `s_barrier`, 0x0A.
    Barrier = 0x0A,
    /// `s_setkill`, 0x0B.
    Setkill = 0x0B,
    /// `s_waitcnt`, 0x0C.
    Waitcnt = 0x0C,
    /// `s_sethalt`, 0x0D.
    Sethalt = 0x0D,
    /// `s_sleep`, 0x0E.
    Sleep = 0x0E,
    /// `s_setprio`, 0x0F.
    Setprio = 0x0F,
    /// `s_sendmsg`, 0x10.
    Sendmsg = 0x10,
    /// `s_sendmsg_halt`, 0x11.
    SendmsgHalt = 0x11,
    /// `s_trap`, 0x12.
    Trap = 0x12,
    /// `s_icache_inv`, 0x13.
    IcacheInv = 0x13,
    /// `s_incperflevel`, 0x14.
    Incperflevel = 0x14,
    /// `s_decperflevel`, 0x15.
    Decperflevel = 0x15,
}

/// SMEM: the scalar memory family, prefix 0xC9.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SmemOp {
    /// `s_load_dword`, 0x00.
    LoadDword = 0x00,
    /// `s_load_dwordx2`, 0x01.
    LoadDwordx2 = 0x01,
    /// `s_load_dwordx4`, 0x02.
    LoadDwordx4 = 0x02,
    /// `s_load_dwordx8`, 0x03.
    LoadDwordx8 = 0x03,
    /// `s_load_dwordx16`, 0x04.
    LoadDwordx16 = 0x04,
    /// `s_buffer_load_dword`, 0x08.
    BufferLoadDword = 0x08,
    /// `s_buffer_load_dwordx2`, 0x09.
    BufferLoadDwordx2 = 0x09,
    /// `s_buffer_load_dwordx4`, 0x0A.
    BufferLoadDwordx4 = 0x0A,
    /// `s_buffer_load_dwordx8`, 0x0B.
    BufferLoadDwordx8 = 0x0B,
    /// `s_buffer_load_dwordx16`, 0x0C.
    BufferLoadDwordx16 = 0x0C,
}

/// SOP1: the scalar single-source family, prefix 0xD4.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Sop1Op {
    /// `s_mov_b32`, 0x00.
    MovB32 = 0x00,
    /// `s_mov_b64`, 0x01.
    MovB64 = 0x01,
    /// `s_cmov_b32`, 0x02.
    CmovB32 = 0x02,
    /// `s_cmov_b64`, 0x03.
    CmovB64 = 0x03,
    /// `s_not_b32`, 0x04.
    NotB32 = 0x04,
    /// `s_not_b64`, 0x05.
    NotB64 = 0x05,
    /// `s_wqm_b32`, 0x06.
    WqmB32 = 0x06,
    /// `s_wqm_b64`, 0x07.
    WqmB64 = 0x07,
    /// `s_brev_b32`, 0x08.
    BrevB32 = 0x08,
    /// `s_brev_b64`, 0x09.
    BrevB64 = 0x09,
    /// `s_bcnt0_i32_b32`, 0x0A.
    Bcnt0I32B32 = 0x0A,
    /// `s_bcnt0_i32_b64`, 0x0B.
    Bcnt0I32B64 = 0x0B,
    /// `s_bcnt1_i32_b32`, 0x0C.
    Bcnt1I32B32 = 0x0C,
    /// `s_bcnt1_i32_b64`, 0x0D.
    Bcnt1I32B64 = 0x0D,
    /// `s_ff0_i32_b32`, 0x0E.
    Ff0I32B32 = 0x0E,
    /// `s_ff0_i32_b64`, 0x0F.
    Ff0I32B64 = 0x0F,
    /// `s_ff1_i32_b32`, 0x10.
    Ff1I32B32 = 0x10,
    /// `s_ff1_i32_b64`, 0x11.
    Ff1I32B64 = 0x11,
    /// `s_flbit_i32_b32`, 0x12.
    FlbitI32B32 = 0x12,
    /// `s_flbit_i32_b64`, 0x13.
    FlbitI32B64 = 0x13,
    /// `s_flbit_i32`, 0x14.
    FlbitI32 = 0x14,
    /// `s_flbit_i32_i64`, 0x15.
    FlbitI32I64 = 0x15,
    /// `s_sext_i32_i8`, 0x16.
    SextI32I8 = 0x16,
    /// `s_sext_i32_i16`, 0x17.
    SextI32I16 = 0x17,
    /// `s_bitset0_b32`, 0x18.
    Bitset0B32 = 0x18,
    /// `s_bitset0_b64`, 0x19.
    Bitset0B64 = 0x19,
    /// `s_bitset1_b32`, 0x1A.
    Bitset1B32 = 0x1A,
    /// `s_bitset1_b64`, 0x1B.
    Bitset1B64 = 0x1B,
    /// `s_getpc_b64`, 0x1C.
    GetpcB64 = 0x1C,
    /// `s_setpc_b64`, 0x1D.
    SetpcB64 = 0x1D,
    /// `s_swappc_b64`, 0x1E.
    SwapppcB64 = 0x1E,
    /// `s_rfe_b64`, 0x1F.
    RfeB64 = 0x1F,
    /// `s_and_saveexec_b64`, 0x21.
    AndSaveexecB64 = 0x21,
    /// `s_or_saveexec_b64`, 0x22.
    OrSaveexecB64 = 0x22,
    /// `s_xor_saveexec_b64`, 0x23.
    XorSaveexecB64 = 0x23,
    /// `s_andn2_saveexec_b64`, 0x24.
    Andn2SaveexecB64 = 0x24,
    /// `s_orn2_saveexec_b64`, 0x25.
    Orn2SaveexecB64 = 0x25,
    /// `s_nand_saveexec_b64`, 0x26.
    NandSaveexecB64 = 0x26,
    /// `s_nor_saveexec_b64`, 0x27.
    NorSaveexecB64 = 0x27,
    /// `s_xnor_saveexec_b64`, 0x28.
    XnorSaveexecB64 = 0x28,
    /// `s_quadmask_b32`, 0x29.
    QuadmaskB32 = 0x29,
    /// `s_quadmask_b64`, 0x2A.
    QuadmaskB64 = 0x2A,
    /// `s_movrels_b32`, 0x2B.
    MovrelsB32 = 0x2B,
    /// `s_movrels_b64`, 0x2C.
    MovrelsB64 = 0x2C,
    /// `s_movreld_b32`, 0x2D.
    MovreldB32 = 0x2D,
    /// `s_movreld_b64`, 0x2E.
    MovreldB64 = 0x2E,
    /// `s_cbranch_join`, 0x2F.
    CbranchJoin = 0x2F,
    /// `s_abs_i32`, 0x31.
    AbsI32 = 0x31,
}

/// SOP2: the scalar two-source family. The 9-bit opcode is `(prefix << 1) |
/// variant`, where the variant lives in bit 7 of sdst. The discriminant is that
/// combined value, so `prefix = op >> 1` and `variant = op & 1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum Sop2Op {
    /// `s_add_u32`, 0xA0 variant 0.
    AddU32 = 0x140,
    /// `s_sub_u32`, 0xA0 variant 1.
    SubU32 = 0x141,
    /// `s_add_i32`, 0xA1 variant 0.
    AddI32 = 0x142,
    /// `s_sub_i32`, 0xA1 variant 1.
    SubI32 = 0x143,
    /// `s_addc_u32`, 0xA2 variant 0.
    AddcU32 = 0x144,
    /// `s_subb_u32`, 0xA2 variant 1.
    SubbU32 = 0x145,
    /// `s_min_i32`, 0xA3 variant 0.
    MinI32 = 0x146,
    /// `s_min_u32`, 0xA3 variant 1.
    MinU32 = 0x147,
    /// `s_max_i32`, 0xA4 variant 0.
    MaxI32 = 0x148,
    /// `s_max_u32`, 0xA4 variant 1.
    MaxU32 = 0x149,
    /// `s_cselect_b32`, 0xA5 variant 0.
    CselectB32 = 0x14A,
    /// `s_cselect_b64`, 0xA5 variant 1.
    CselectB64 = 0x14B,
    /// `s_and_b32`, 0xA6 variant 0.
    AndB32 = 0x14C,
    /// `s_and_b64`, 0xA6 variant 1.
    AndB64 = 0x14D,
    /// `s_or_b32`, 0xA7 variant 0.
    OrB32 = 0x14E,
    /// `s_or_b64`, 0xA7 variant 1.
    OrB64 = 0x14F,
    /// `s_xor_b32`, 0xA8 variant 0.
    XorB32 = 0x150,
    /// `s_xor_b64`, 0xA8 variant 1.
    XorB64 = 0x151,
    /// `s_andn2_b32`, 0xA9 variant 0.
    Andn2B32 = 0x152,
    /// `s_andn2_b64`, 0xA9 variant 1.
    Andn2B64 = 0x153,
    /// `s_orn2_b32`, 0xAA variant 0.
    Orn2B32 = 0x154,
    /// `s_orn2_b64`, 0xAA variant 1.
    Orn2B64 = 0x155,
    /// `s_nand_b32`, 0xAB variant 0.
    NandB32 = 0x156,
    /// `s_nand_b64`, 0xAB variant 1.
    NandB64 = 0x157,
    /// `s_nor_b32`, 0xAC variant 0.
    NorB32 = 0x158,
    /// `s_nor_b64`, 0xAC variant 1.
    NorB64 = 0x159,
    /// `s_xnor_b32`, 0xAD variant 0.
    XnorB32 = 0x15A,
    /// `s_xnor_b64`, 0xAD variant 1.
    XnorB64 = 0x15B,
    /// `s_lshl_b32`, 0xAE variant 0.
    LshlB32 = 0x15C,
    /// `s_lshl_b64`, 0xAE variant 1.
    LshlB64 = 0x15D,
    /// `s_lshr_b32`, 0xAF variant 0.
    LshrB32 = 0x15E,
    /// `s_lshr_b64`, 0xAF variant 1.
    LshrB64 = 0x15F,
    /// `s_ashr_i32`, 0xB0 variant 0.
    AshrI32 = 0x160,
    /// `s_ashr_i64`, 0xB0 variant 1.
    AshrI64 = 0x161,
    /// `s_bfm_b32`, 0xB1 variant 0.
    BfmB32 = 0x162,
    /// `s_bfm_b64`, 0xB1 variant 1.
    BfmB64 = 0x163,
    /// `s_mul_i32`, 0xB2 variant 0.
    MulI32 = 0x164,
    /// `s_bfe_u32`, 0xB2 variant 1.
    BfeU32 = 0x165,
    /// `s_bfe_i32`, 0xB3 variant 0.
    BfeI32 = 0x166,
    /// `s_bfe_u64`, 0xB3 variant 1.
    BfeU64 = 0x167,
    /// `s_bfe_i64`, 0xB4 variant 0.
    BfeI64 = 0x168,
    /// `s_cbranch_g_fork`, 0xB4 variant 1.
    CbranchGFork = 0x169,
    /// `s_absdiff_i32`, 0xB5 variant 0.
    AbsdiffI32 = 0x16A,
}

/// SOPC: the scalar compare family, prefix 0xC0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SopcOp {
    /// `s_cmp_eq_i32`, 0x00.
    CmpEqI32 = 0x00,
    /// `s_cmp_lg_i32`, 0x01.
    CmpLgI32 = 0x01,
    /// `s_cmp_gt_i32`, 0x02.
    CmpGtI32 = 0x02,
    /// `s_cmp_ge_i32`, 0x03.
    CmpGeI32 = 0x03,
    /// `s_cmp_lt_i32`, 0x04.
    CmpLtI32 = 0x04,
    /// `s_cmp_le_i32`, 0x05.
    CmpLeI32 = 0x05,
    /// `s_cmp_eq_u32`, 0x06.
    CmpEqU32 = 0x06,
    /// `s_cmp_lg_u32`, 0x07.
    CmpLgU32 = 0x07,
    /// `s_cmp_gt_u32`, 0x08.
    CmpGtU32 = 0x08,
    /// `s_cmp_ge_u32`, 0x09.
    CmpGeU32 = 0x09,
    /// `s_cmp_lt_u32`, 0x0A.
    CmpLtU32 = 0x0A,
    /// `s_cmp_le_u32`, 0x0B.
    CmpLeU32 = 0x0B,
    /// `s_bitcmp0_b32`, 0x0C.
    Bitcmp0B32 = 0x0C,
    /// `s_bitcmp1_b32`, 0x0D.
    Bitcmp1B32 = 0x0D,
    /// `s_bitcmp0_b64`, 0x0E.
    Bitcmp0B64 = 0x0E,
    /// `s_bitcmp1_b64`, 0x0F.
    Bitcmp1B64 = 0x0F,
    /// `s_setvskip`, 0x10.
    Setvskip = 0x10,
}

/// SOPK: the scalar immediate family. The 5-bit opcode lands in the final word0
/// byte3 as `0x80 | op`, and sdst lands in byte0. The values come from the closed
/// `InstBits` `*_vi` templates. Purely additive, with no in-tree caller yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SopkOp {
    /// `s_movk_i32`, template 0xb0000000.
    MovkI32 = 0x00,
    /// `s_cmovk_i32`, template 0xb0800000.
    CmovkI32 = 0x01,
    /// `s_cmpk_eq_i32`, template 0xb1000000.
    CmpkEqI32 = 0x02,
    /// `s_cmpk_lg_i32`, template 0xb1800000.
    CmpkLgI32 = 0x03,
    /// `s_cmpk_gt_i32`, template 0xb2000000.
    CmpkGtI32 = 0x04,
    /// `s_cmpk_ge_i32`, template 0xb2800000.
    CmpkGeI32 = 0x05,
    /// `s_cmpk_lt_i32`, template 0xb3000000.
    CmpkLtI32 = 0x06,
    /// `s_cmpk_le_i32`, template 0xb3800000.
    CmpkLeI32 = 0x07,
    /// `s_cmpk_eq_u32`, template 0xb4000000.
    CmpkEqU32 = 0x08,
    /// `s_cmpk_lg_u32`, template 0xb4800000.
    CmpkLgU32 = 0x09,
    /// `s_cmpk_gt_u32`, template 0xb5000000.
    CmpkGtU32 = 0x0A,
    /// `s_cmpk_ge_u32`, template 0xb5800000.
    CmpkGeU32 = 0x0B,
    /// `s_cmpk_lt_u32`, template 0xb6000000.
    CmpkLtU32 = 0x0C,
    /// `s_cmpk_le_u32`, template 0xb6800000.
    CmpkLeU32 = 0x0D,
    /// `s_addk_i32`, template 0xb7000000.
    AddkI32 = 0x0E,
    /// `s_mulk_i32`, template 0xb7800000.
    MulkI32 = 0x0F,
}

/// VOP1: the vector single-source family. Byte3 is `0xD8 | src0_is_VGPR`, so a
/// VGPR src0 uses 0xD9, while a literal source is not a VGPR and keeps 0xD8.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Vop1Op {
    /// `v_mov_b32`, 0x01.
    MovB32 = 0x01,
    /// `v_readfirstlane_b32`, GCN VOP1 0x02 verbatim. Proven by the gpucomp
    /// `MCCodeEmitter` byte samples `d9020000`/`d9020101` and ISA映射表补全.md §6.1.
    ReadfirstlaneB32 = 0x02,
    /// `v_not_b32`, 0x2B.
    NotB32 = 0x2B,
    /// `v_bfrev_b32`, 0x2C.
    BfrevB32 = 0x2C,
    /// `v_ffbh_u32`, 0x2D.
    FfbhU32 = 0x2D,
    /// `v_ffbl_b32`, 0x2E.
    FfblB32 = 0x2E,
    /// `v_ffbh_i32`, 0x2F.
    FfbhI32 = 0x2F,
}

/// VOP2: the vector two-source e32 family. The prefix is `op | src0_is_VGPR`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Vop2Op {
    /// `v_xor_b32`, prefix 0x2A. The closed compiler uses the e32 form for fneg,
    /// kept here for closed-form review, not wired into the emission path.
    XorB32 = 0x2A,
    /// `v_add_u32`, prefix 0x32.
    AddU32 = 0x32,
    /// `v_sub_u32`, prefix 0x34.
    SubU32 = 0x34,
    /// `v_subrev_u32`, prefix 0x36.
    SubrevU32 = 0x36,
    /// `v_addc_u32`, prefix 0x38.
    AddcU32 = 0x38,
    /// `v_subb_u32`, prefix 0x3A.
    SubbU32 = 0x3A,
    /// `v_subbrev_u32`, prefix 0x3C.
    SubbrevU32 = 0x3C,
}

/// VOP3: the vector three-source family. The 16-bit opcode is byte2<<8|byte1 of
/// word0. All values proven from the closed compiler's `InstBits` and emitted bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum Vop3Op {
    /// `v_cndmask_b32`, 0x1000.
    CndmaskB32 = 0x1000,
    /// `v_add_f32`, 0x1010.
    AddF32 = 0x1010,
    /// `v_sub_f32`, 0x1020.
    SubF32 = 0x1020,
    /// `v_subrev_f32`, 0x1030.
    SubrevF32 = 0x1030,
    /// `v_mul_legacy_f32`, 0x1040.
    MulLegacyF32 = 0x1040,
    /// `v_mul_f32`, 0x1050.
    MulF32 = 0x1050,
    /// `v_mul_i32_i24`, 0x1060.
    MulI32I24 = 0x1060,
    /// `v_mul_hi_i32_i24`, 0x1070.
    MulHiI32I24 = 0x1070,
    /// `v_mul_u32_u24`, 0x1080.
    MulU32U24 = 0x1080,
    /// `v_mul_hi_u32_u24`, 0x1090.
    MulHiU32U24 = 0x1090,
    /// `v_min_f32`, 0x10A0. Real-hardware regression gate disproved it as med3.
    MinF32 = 0x10A0,
    /// `v_max_f32`, 0x10B0. Its src2 slot must be a VGPR (flags bit6=1), settled
    /// by the 2026-09-09 real-hardware regression gate (`attr3_cube_nouniform`).
    MaxF32 = 0x10B0,
    /// `v_max_f32` with clamp/saturate, 0x10B0 | 0x8. The clamp bit really
    /// takes effect, proven by the `phase8_d4_med3_ccc04783` real-hardware probe.
    MaxF32Clamp = 0x10B8,
    /// `v_min_i32`, 0x10C0.
    MinI32 = 0x10C0,
    /// `v_max_i32`, 0x10D0.
    MaxI32 = 0x10D0,
    /// `v_min_u32`, 0x10E0.
    MinU32 = 0x10E0,
    /// `v_max_u32`, 0x10F0.
    MaxU32 = 0x10F0,
    /// `v_lshrrev_b32`, 0x1100.
    LshrrevB32 = 0x1100,
    /// `v_ashrrev_i32`, 0x1110.
    AshrrevI32 = 0x1110,
    /// `v_lshlrev_b32`, 0x1120.
    LshlrevB32 = 0x1120,
    /// `v_and_b32`, 0x1130.
    AndB32 = 0x1130,
    /// `v_or_b32`, 0x1140.
    OrB32 = 0x1140,
    /// `v_xor_b32`, 0x1150.
    XorB32 = 0x1150,
    /// `v_mac_f32`, 0x1160.
    MacF32 = 0x1160,
    /// `v_madmk_f32`, 0x1170.
    MadmkF32 = 0x1170,
    /// `v_madak_f32`, 0x1180.
    MadakF32 = 0x1180,
    /// `v_add_u32`, 0x1190.
    AddU32 = 0x1190,
    /// `v_sub_u32`, 0x11A0.
    SubU32 = 0x11A0,
    /// `v_subrev_u32`, 0x11B0.
    SubrevU32 = 0x11B0,
    /// `v_addc_u32`, 0x11C0.
    AddcU32 = 0x11C0,
    /// `v_subb_u32`, 0x11D0.
    SubbU32 = 0x11D0,
    /// `v_subbrev_u32`, 0x11E0.
    SubbrevU32 = 0x11E0,
    /// `v_ldexp_f32`, 0x2880. Corrected from 0x11F0 by the R4 gpucomp proof
    /// (VI 0x288).
    LdexpF32 = 0x2880,
    /// `v_cvt_f32_i32`, 0x1450.
    CvtF32I32 = 0x1450,
    /// `v_cvt_f32_u32`, 0x1460.
    CvtF32U32 = 0x1460,
    /// `v_cvt_u32_f32`, 0x1470.
    CvtU32F32 = 0x1470,
    /// `v_cvt_i32_f32`, 0x1480.
    CvtI32F32 = 0x1480,
    /// `v_cvt_f32_ubyte0`, 0x1510, GCN VOP1 0x11.
    CvtF32Ubyte0 = 0x1510,
    /// `v_fract_f32`, 0x15B0.
    FractF32 = 0x15B0,
    /// `v_trunc_f32`, 0x15C0.
    TruncF32 = 0x15C0,
    /// `v_ceil_f32`, 0x15D0.
    CeilF32 = 0x15D0,
    /// `v_rndne_f32`, 0x15E0.
    RndneF32 = 0x15E0,
    /// `v_floor_f32`, 0x15F0.
    FloorF32 = 0x15F0,
    /// `v_exp_f32`, 0x1600.
    ExpF32 = 0x1600,
    /// `v_log_f32`, 0x1610.
    LogF32 = 0x1610,
    /// `v_rcp_f32`, 0x1620.
    RcpF32 = 0x1620,
    /// `v_rcp_iflag_f32`, 0x1630.
    RcpIflagF32 = 0x1630,
    /// `v_rsq_f32`, 0x1640.
    RsqF32 = 0x1640,
    /// `v_sqrt_f32`, 0x1670.
    SqrtF32 = 0x1670,
    /// `v_sin_f32`, 0x1690, GCN VOP1 0x35.
    SinF32 = 0x1690,
    /// `v_cos_f32`, 0x16A0, GCN VOP1 0x36.
    CosF32 = 0x16A0,
    /// `v_frexp_exp_i32_f32`, 0x1730.
    FrexpExpI32F32 = 0x1730,
    /// `v_frexp_mant_f32`, 0x1740.
    FrexpMantF32 = 0x1740,
    /// `v_fma_f32`, 0x1CB0.
    FmaF32 = 0x1CB0,
    /// `v_med3_f32`, 0x1D60, the three-source median. The `phase8_d4_med3_ccc04783`
    /// real-hardware probe settled that 3-source med3 works (B channel med3
    /// (0.5,4.0,2.0) = 2.0). fmin(a,b) is emitted as med3(a,b,-inf).
    Med3F32 = 0x1D60,
    /// `v_mad_f32`, 0x1C10, the M2i-proven a*b+c (non-fused) form.
    MadF32 = 0x1C10,
    /// `v_mul_lo_u32`, 0x2850. R4 correction: the original 0x2840 was wrong,
    /// `lo_u32` and `lo_i32` share 0x285.
    MulLoU32 = 0x2850,
    /// `v_mul_hi_u32`, 0x2860.
    MulHiU32 = 0x2860,
    /// `v_mul_hi_i32`, 0x2870.
    MulHiI32 = 0x2870,
    /// `v_bcnt_u32_b32`, 0x28B0, R4 gpucomp proven.
    BcntU32B32 = 0x28B0,
    /// `v_bfe_u32`, 0x1C80, `h_extract` gpucomp proven.
    BfeU32 = 0x1C80,
    /// `v_bfe_i32`, 0x1C90, `h_extract` gpucomp proven.
    BfeI32 = 0x1C90,
    /// `v_alignbit_b32`, 0x1CE0, R4 gpucomp proven.
    AlignbitB32 = 0x1CE0,
    /// `v_mbcnt_lo_u32_b32`, 0x28C0. Proven from the closed `InstBits`
    /// (`V_MBCNT_LO_U32_B32_e64_vi` 0xd28c0000, op11 0x518) plus two independent
    /// real closed emitted samples.
    MbcntLoU32B32 = 0x28C0,
    /// `v_mbcnt_hi_u32_b32`, 0x28D0. Proven from `InstBits` plus the `decode_VOP3`
    /// oracle only (no real sample yet), encoded identically to `mbcnt_lo`.
    MbcntHiU32B32 = 0x28D0,
    /// `v_cvt_pkaccum_u8_f32`, 0x1F00, proven via `InstBits` and `decode_VOP3`.
    CvtPkaccumU8F32 = 0x1F00,
    /// `v_cvt_pkrtz_f16_f32`, 0x2960, proven via `InstBits` and `decode_VOP3`.
    CvtPkrtzF16F32 = 0x2960,
    /// `v_cvt_pknorm_i16_f32`, 0x2940, proven via `InstBits` and `decode_VOP3`.
    CvtPknormI16F32 = 0x2940,
    /// `v_cvt_pknorm_u16_f32`, 0x2950, proven via `InstBits` and `decode_VOP3`.
    CvtPknormU16F32 = 0x2950,
    /// `v_cvt_pk_i16_i32`, 0x2980, proven via `InstBits` and `decode_VOP3`.
    CvtPkI16I32 = 0x2980,
    /// `v_cvt_pk_u16_u32`, 0x2970, proven via `InstBits` and `decode_VOP3`.
    CvtPkU16U32 = 0x2970,
    /// `v_cvt_pk_u8_f32`, 0x1DD0, proven via `InstBits` and `decode_VOP3`.
    CvtPkU8F32 = 0x1DD0,
}

impl Vop3Op {
    /// `v_mul_lo_i32`, 0x2850, shares the lo opcode with [`Vop3Op::MulLoU32`].
    /// The R4 correction fixed the original wrong 0x2840. C names both, so this
    /// keeps the second name as an alias of the same discriminant.
    pub const MUL_LO_I32: Vop3Op = Vop3Op::MulLoU32;
}

/// The VOP3 source modifier bits, passed to `enc_vop3_mod` as a `u32` bitmask and
/// OR'd into `word0[8:0]` after a per-bit remap. The values are the C `#define`s
/// (bits 0 through 5). Each modifier is proven from the closed compiler's own
/// emitted bytes (the .s paired with its ELF .bin .text). The encoder remaps them
/// to the hardware flag bits, which is why the bit positions differ from the
/// flags they set.
pub const VOP3_MOD_SRC0_ABS: u32 = 1 << 0;
/// `-src0`, C `LG1XX_VOP3_MOD_SRC0_NEG`.
pub const VOP3_MOD_SRC0_NEG: u32 = 1 << 1;
/// `|src1`, C `LG1XX_VOP3_MOD_SRC1_ABS`.
pub const VOP3_MOD_SRC1_ABS: u32 = 1 << 2;
/// `-src1`, C `LG1XX_VOP3_MOD_SRC1_NEG`.
pub const VOP3_MOD_SRC1_NEG: u32 = 1 << 3;
/// `|src2`, C `LG1XX_VOP3_MOD_SRC2_ABS`.
pub const VOP3_MOD_SRC2_ABS: u32 = 1 << 4;
/// `-src2`, C `LG1XX_VOP3_MOD_SRC2_NEG`.
pub const VOP3_MOD_SRC2_NEG: u32 = 1 << 5;

/// VOPC condition codes, GCN verbatim. Unsigned is signed plus 8.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum VopcCond {
    /// `v_cmp_o`, 7.
    O = 7,
    /// `v_cmp_lt`, 1.
    Lt = 1,
    /// `v_cmp_eq`, 2.
    Eq = 2,
    /// `v_cmp_le`, 3.
    Le = 3,
    /// `v_cmp_gt`, 4.
    Gt = 4,
    /// `v_cmp_ne`, 5.
    Ne = 5,
    /// `v_cmp_ge`, 6.
    Ge = 6,
    /// `v_cmp_u`, 8.
    U = 8,
    /// `v_cmp_nge`, 9.
    Nge = 9,
    /// `v_cmp_nlg`, 10.
    Nlg = 10,
    /// `v_cmp_ngt`, 11.
    Ngt = 11,
    /// `v_cmp_nle`, 12.
    Nle = 12,
    /// `v_cmp_neq`, 13.
    Neq = 13,
    /// `v_cmp_nlt`, 14.
    Nlt = 14,
}

/// The VOPC comparison domain, which is word0 byte2. u32 keeps the +8 CC via
/// `is_unsigned`, so `LG1xx` does not use GCN's distinct u32 group 0x0D for the
/// `V_CMP_*` forms. The `CMPX` (EXEC-masking) e64 forms use group plus one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum VopcDomain {
    /// Float compares, group 0x04.
    F32 = 0x04,
    /// Signed integer compares, group 0x0C.
    I32 = 0x0C,
    /// Float EXEC-masking compares, group 0x05.
    F32Cmpx = 0x05,
    /// Signed integer EXEC-masking compares, group 0x0D.
    I32Cmpx = 0x0D,
}

impl VopcDomain {
    /// Unsigned integer compares, group 0x0C, an alias of [`VopcDomain::I32`].
    /// u32 keeps the +8 CC via `is_unsigned`, so `LG1xx` does not use GCN's
    /// distinct u32 group 0x0D for the `V_CMP_*` forms. C names both, so this
    /// keeps the second name as an alias of the same discriminant.
    pub const U32: VopcDomain = VopcDomain::I32;
    /// Unsigned integer EXEC-masking compares, group 0x0D, an alias of
    /// [`VopcDomain::I32Cmpx`]. C names both, so this keeps the second name as an
    /// alias of the same discriminant.
    pub const U32_CMPX: VopcDomain = VopcDomain::I32Cmpx;
}

/// MUBUF: the buffer memory family. The opcode is the GCN VI/GFX8 numbering (not
/// SI). Format, ubyte, sshort and atomic forms, full table in the C header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MubufOp {
    /// `buffer_load_format_x`, 0x00.
    LoadFormatX = 0x00,
    /// `buffer_load_format_xy`, 0x01.
    LoadFormatXy = 0x01,
    /// `buffer_load_format_xyz`, 0x02.
    LoadFormatXyz = 0x02,
    /// `buffer_load_format_xyzw`, 0x03.
    LoadFormatXyzw = 0x03,
    /// `buffer_store_format_x`, 0x04.
    StoreFormatX = 0x04,
    /// `buffer_store_format_xy`, 0x05.
    StoreFormatXy = 0x05,
    /// `buffer_store_format_xyz`, 0x06.
    StoreFormatXyz = 0x06,
    /// `buffer_store_format_xyzw`, 0x07.
    StoreFormatXyzw = 0x07,
    /// `buffer_load_ubyte`, 0x10.
    LoadUbyte = 0x10,
    /// `buffer_load_sbyte`, 0x11.
    LoadSbyte = 0x11,
    /// `buffer_load_ushort`, 0x12.
    LoadUshort = 0x12,
    /// `buffer_load_sshort`, 0x13.
    LoadSshort = 0x13,
    /// `buffer_load_dword`, 0x14.
    LoadDword = 0x14,
    /// `buffer_load_dwordx2`, 0x15.
    LoadDwordx2 = 0x15,
    /// `buffer_load_dwordx3`, 0x16.
    LoadDwordx3 = 0x16,
    /// `buffer_load_dwordx4`, 0x17.
    LoadDwordx4 = 0x17,
    /// `buffer_store_byte`, 0x18.
    StoreByte = 0x18,
    /// `buffer_store_short`, 0x1A.
    StoreShort = 0x1A,
    /// `buffer_store_dword`, 0x1C.
    StoreDword = 0x1C,
    /// `buffer_store_dwordx2`, 0x1D.
    StoreDwordx2 = 0x1D,
    /// `buffer_store_dwordx3`, 0x1E.
    StoreDwordx3 = 0x1E,
    /// `buffer_store_dwordx4`, 0x1F.
    StoreDwordx4 = 0x1F,
    /// `buffer_atomic_swap`, 0x40.
    AtomicSwap = 0x40,
    /// `buffer_atomic_cmpswap`, 0x41.
    AtomicCmpswap = 0x41,
    /// `buffer_atomic_add`, 0x42.
    AtomicAdd = 0x42,
    /// `buffer_atomic_sub`, 0x43.
    AtomicSub = 0x43,
    /// `buffer_atomic_smin`, 0x44.
    AtomicSmin = 0x44,
    /// `buffer_atomic_umin`, 0x45.
    AtomicUmin = 0x45,
    /// `buffer_atomic_smax`, 0x46.
    AtomicSmax = 0x46,
    /// `buffer_atomic_umax`, 0x47.
    AtomicUmax = 0x47,
    /// `buffer_atomic_and`, 0x48.
    AtomicAnd = 0x48,
    /// `buffer_atomic_or`, 0x49.
    AtomicOr = 0x49,
    /// `buffer_atomic_xor`, 0x4A.
    AtomicXor = 0x4A,
    /// `buffer_atomic_inc`, 0x4B.
    AtomicInc = 0x4B,
    /// `buffer_atomic_dec`, 0x4C.
    AtomicDec = 0x4C,
}

/// MTBUF: the typed buffer family, two words. The opcode is the same 3-bit FORMAT
/// opcode as MUBUF's 0x00-0x07 format group, closing to hardware `word0[24:22]`
/// (the internal operand word carries it at `w[17:15]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MtbufOp {
    /// `tbuffer_load_format_x`, 0.
    LoadFormatX = 0,
    /// `tbuffer_load_format_xy`, 1.
    LoadFormatXy = 1,
    /// `tbuffer_load_format_xyz`, 2.
    LoadFormatXyz = 2,
    /// `tbuffer_load_format_xyzw`, 3.
    LoadFormatXyzw = 3,
    /// `tbuffer_store_format_x`, 4.
    StoreFormatX = 4,
    /// `tbuffer_store_format_xy`, 5.
    StoreFormatXy = 5,
    /// `tbuffer_store_format_xyz`, 6.
    StoreFormatXyz = 6,
    /// `tbuffer_store_format_xyzw`, 7.
    StoreFormatXyzw = 7,
}

/// DS: the LDS family. The opcode is the GCN SI numbering verbatim (word0 =
/// 0xE4 | op in byte0). A 64-bit pair destination does not set 0x80 in word1,
/// unlike the SALU pair flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum DsOp {
    /// `ds_read_b32`, 0x36.
    ReadB32 = 0x36,
    /// `ds_read_b64`, 0x76.
    ReadB64 = 0x76,
    /// `ds_read_i8`, 0x39.
    ReadI8 = 0x39,
    /// `ds_read_u8`, 0x3A.
    ReadU8 = 0x3A,
    /// `ds_read_i16`, 0x3B.
    ReadI16 = 0x3B,
    /// `ds_read_u16`, 0x3C.
    ReadU16 = 0x3C,
    /// `ds_write_b32`, 0x0D.
    WriteB32 = 0x0D,
    /// `ds_write_b64`, 0x4D.
    WriteB64 = 0x4D,
    /// `ds_add_rtn_u32`, 0x20.
    AddRtnU32 = 0x20,
    /// `ds_min_rtn_u32`, 0x27.
    MinRtnU32 = 0x27,
    /// `ds_max_rtn_i32`, 0x26.
    MaxRtnI32 = 0x26,
    /// `ds_xor_rtn_b32`, 0x2B.
    XorRtnB32 = 0x2B,
}

/// MIMG: the texture and image family, at least two words. The 7-bit opcode lives
/// at `word0[24:18]` (bit24 is opcode bit6), compressed from GCN's 8-bit field
/// because GCN's bit25 is always zero. The numeric values are the GCN SI column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MimgOp {
    /// `image_load`, 0x00.
    ImageLoad = 0x00,
    /// `image_load_mip`, 0x01.
    ImageLoadMip = 0x01,
    /// `image_store`, 0x08.
    ImageStore = 0x08,
    /// `image_store_mip`, 0x09.
    ImageStoreMip = 0x09,
    /// `image_get_resinfo`, 0x0E.
    ImageGetResinfo = 0x0E,
    /// `image_sample`, 0x20. The high-confidence gfx700-to-SI answer. VI=0x1b
    /// awaits a real-hardware A/B.
    ImageSample = 0x20,
    /// `image_sample_c`, 0x28.
    ImageSampleC = 0x28,
    /// `image_gather4`, 0x40, corrected to the SI table (the old H value 0x30
    /// was wrong).
    ImageGather4 = 0x40,
    /// `image_get_lod`, 0x60, corrected to the SI table (the old H value 0x43
    /// was wrong).
    ImageGetLod = 0x60,
}

/// MUBUF `word0[23:16]` addressing mode bits. Both can be set at once, which is
/// BOTHEN. Zero is plain OFFSET.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MubufAddrMode {
    /// Plain OFFSET, no index or offset enable.
    Offset = 0,
    /// IDXEN only, word0 bit21.
    Idxen = 1,
    /// OFFEN only, word0 bit20.
    Offen = 2,
    /// BOTHEN, both bits.
    Bothen = 3,
}

impl MubufAddrMode {
    /// Whether the IDXEN bit is set.
    #[must_use]
    pub const fn idxen(self) -> bool {
        matches!(self, Self::Idxen | Self::Bothen)
    }

    /// Whether the OFFEN bit is set.
    #[must_use]
    pub const fn offen(self) -> bool {
        matches!(self, Self::Offen | Self::Bothen)
    }
}

/// The EXP (export) target number for PARAM1, `word0[9:4]`. `lg1xx_compiler.h`
/// defines MRT0=0, POS0=12 and PARAM0=32. PARAM1=33 was the missing one. The
/// `enc_exp` entry takes `tgt` raw, so this only names the target.
pub const EXP_TGT_PARAM1: u8 = 33;
