//! Hardware config fill: encodes the shader's `.LoongGPU.config` state words
//! from the register-allocation peaks.
//!
//! This is the port of the C `lg1xx_enc_rsrc1`, `lg1xx_enc_rsrc2` and
//! `lg1xx_config_fill` (`lg1xx_compiler.c`). The C wrapper fills a
//! `uint32_t config[10]` from the register-allocation peaks the compile ABI
//! returns. This module returns the same ten words instead of writing into a
//! caller buffer. The C source records that the array is byte-identical to the
//! closed-source `.txt` samples and is parsed by AMD's
//! `ac_parse_llvm_binary_config` (in the Mesa tree, `src/amd/common/ac_binary.c`).
//!
//! The NIR preparation that feeds a draw, the C `lg1xx_nir_prepare`, runs Mesa
//! NIR lowering passes. The standalone crate cannot link Mesa's compiler, so
//! the pipeline consumes an already-lowered shader and the preparation stays
//! on the C side (`RUST_PORT.md` 6.2).

/// The `RSRC1` resource register offset.
const RSRC1_REGOFF: u32 = 0xb848;
/// The `RSRC2` resource register offset.
const RSRC2_REGOFF: u32 = 0xb84c;
/// The `TMPRING` ring-size register offset.
const TMPRING_REGOFF: u32 = 0xb860;
/// The spilled-SGPR count offset.
const SPILLED_SGPRS_OFF: u32 = 0x4;
/// The spilled-VGPR count offset.
const SPILLED_VGPRS_OFF: u32 = 0x8;

/// Encode the `RSRC1` state word from the VGPR and SGPR peaks.
///
/// The hardware layout is `COMPUTE_PGM_RSRC1`: the VGPR granularity
/// `(num_vgprs - 1) / 4` in bits `[5:0]`, the SGPR granularity `(num_sgprs - 1) / 8`
/// in bits `[9:6]`, `FLOAT_MODE` `0xC0` in bits `[19:12]` (16/64-bit denormals on,
/// 32-bit off), and `DX10_CLAMP` in bit `[21]` and `IEEE_MODE` in bit `[23]` at the
/// closed-source baseline.
#[must_use]
#[expect(
    clippy::similar_names,
    reason = "SGPR and VGPR are parallel register files, the paired num_ parameters and gran_ locals mirror the two hardware granularities"
)]
pub fn enc_rsrc1(num_vgprs: u32, num_sgprs: u32) -> u32 {
    let gran_vgprs = if num_vgprs != 0 {
        (num_vgprs - 1) / 4
    } else {
        0
    };
    let gran_sgprs = if num_sgprs != 0 {
        (num_sgprs - 1) / 8
    } else {
        0
    };
    (gran_vgprs & 0x3f) | ((gran_sgprs & 0xf) << 6) | (0xc0 << 12) | (1 << 21) | (1 << 23)
}

/// Encode the `RSRC2` state word from the user-SGPR count and the scratch size.
///
/// The hardware layout: `SCRATCH_EN` in bit `[0]`, the user-SGPR count
/// `num_user_sgprs & 0x1f` in bits `[5:1]`, and the closed-source baseline bit
/// `[7]`.
#[must_use]
pub fn enc_rsrc2(num_user_sgprs: u32, scratch_size: u32) -> u32 {
    u32::from(scratch_size != 0) | ((num_user_sgprs & 0x1f) << 1) | (1 << 7)
}

/// Fill the ten-word `.LoongGPU.config` array from the register-allocation
/// peaks and the scratch size, the port of the C `lg1xx_config_fill`.
///
/// The array is five (offset, value) pairs: `RSRC1`, `RSRC2`, `TMPRING`, then the
/// spilled-SGPR and spilled-VGPR registers, in the closed `.LoongGPU.config` tag
/// order. `scratch_size` is zero today because spill is unsupported, but the fields
/// are wired so a future milestone can light them up. The `TMPRING` word stays zero
/// while spill is unsupported. A milestone that lights scratch up must carry
/// `WAVESIZE = scratch_bytes_per_wave / 1024` in bits `[24:12]`
/// (`lg1xx_compiler.c:807`).
#[must_use]
#[expect(
    clippy::similar_names,
    reason = "SGPR and VGPR are parallel register files, the paired num_ parameters mirror the C signature"
)]
pub fn config_fill(num_sgprs: u32, num_vgprs: u32, scratch_size: u32) -> [u32; 10] {
    [
        RSRC1_REGOFF,
        enc_rsrc1(num_vgprs, num_sgprs),
        RSRC2_REGOFF,
        enc_rsrc2(0, scratch_size),
        TMPRING_REGOFF,
        0,
        SPILLED_SGPRS_OFF,
        0,
        SPILLED_VGPRS_OFF,
        0,
    ]
}

#[cfg(test)]
mod tests {
    use super::{config_fill, enc_rsrc1, enc_rsrc2};

    #[test]
    fn enc_rsrc1_encodes_granularity_and_baseline() {
        let w = enc_rsrc1(8, 16);
        assert_eq!(w & 0x3f, 1);
        assert_eq!((w >> 6) & 0xf, 1);
        assert_eq!((w >> 12) & 0xff, 0xc0);
        assert_eq!((w >> 21) & 1, 1);
        assert_eq!((w >> 23) & 1, 1);
    }

    #[test]
    fn enc_rsrc1_zero_peaks_have_zero_granularity() {
        let w = enc_rsrc1(0, 0);
        // Zero peaks give zero granularity in both register files, and the
        // baseline bits are set regardless of the peaks.
        assert_eq!(w & 0x3f, 0);
        assert_eq!((w >> 6) & 0xf, 0);
        assert_eq!((w >> 12) & 0xff, 0xc0);
        assert_eq!((w >> 21) & 1, 1);
        assert_eq!((w >> 23) & 1, 1);
        assert_eq!(w >> 24, 0);
    }

    #[test]
    fn enc_rsrc1_granularity_divides_by_four_and_eight() {
        // num_vgprs = 9 gives (9 - 1) / 4 = 2, num_sgprs = 24 gives (24 - 1) / 8 = 2.
        let w = enc_rsrc1(9, 24);
        assert_eq!(w & 0x3f, 2);
        assert_eq!((w >> 6) & 0xf, 2);
    }

    #[test]
    fn enc_rsrc1_large_peaks_truncate_to_the_baseline() {
        // Both granulation fields overflow at these peaks, so the 0x3f and 0xf
        // masks must truncate them. Without the VGPR mask, granulation 64 sets
        // bit 6 on the SGPR field, and without the SGPR mask, granulation 16
        // sets bit 10, past the SGPR field and below FLOAT_MODE. Only the
        // baseline survives.
        assert_eq!(enc_rsrc1(260, 136), 0x00ac_0000);
    }

    #[test]
    fn enc_rsrc2_encodes_scratch_and_user_sgprs() {
        let w = enc_rsrc2(5, 1024);
        assert_eq!(w & 1, 1);
        assert_eq!((w >> 1) & 0x1f, 5);
        assert_eq!((w >> 7) & 1, 1);
    }

    #[test]
    fn enc_rsrc2_zero_scratch_and_user_sgprs() {
        assert_eq!(enc_rsrc2(0, 0), 0x80);
    }

    #[test]
    fn enc_rsrc2_user_sgpr_field_drops_overflow() {
        // The 5-bit user-SGPR field masks the count, so 0x20 contributes nothing
        // and the word stays at the baseline 0x80. Without the mask, 0x20 << 1
        // would set bit 6.
        assert_eq!(enc_rsrc2(0x20, 0), 0x80);
    }

    #[test]
    fn config_fill_lays_out_the_offset_value_pairs() {
        let c = config_fill(16, 8, 0);
        assert_eq!(
            c,
            [
                0xb848,
                enc_rsrc1(8, 16),
                0xb84c,
                enc_rsrc2(0, 0),
                0xb860,
                0,
                0x4,
                0,
                0x8,
                0,
            ]
        );
    }

    #[test]
    fn config_fill_passes_scratch_size_through_to_rsrc2() {
        // A non-zero scratch size must reach RSRC2 as SCRATCH_EN, the wiring the
        // module docs promise for a future scratch milestone. Dropping
        // scratch_size would leave this word at the 0x80 baseline. The other
        // config_fill tests pass scratch size 0, so only this one pins it.
        let c = config_fill(8, 16, 1024);
        assert_eq!(c[3], 0x81);
    }

    #[test]
    fn config_fill_zero_peaks_match_the_closed_baseline() {
        // The zero-peak config is the M0b fallback, the driver's own static config
        // bytes (lg1xx_shader.h:106-109, duplicated at lg1xx_compiler.c:61-64),
        // which match the closed compiler's .LoongGPU.config tag stream: RSRC1
        // 0x00ac0000 (FLOAT_MODE 0xC0, DX10_CLAMP, IEEE_MODE) and RSRC2 0x80. This
        // pins the Rust offsets and baseline words to the closed bytes, so a
        // spurious bit in any register or baseline field fails here.
        assert_eq!(
            config_fill(0, 0, 0),
            [0xb848, 0x00ac_0000, 0xb84c, 0x80, 0xb860, 0, 4, 0, 8, 0],
        );
    }
}
