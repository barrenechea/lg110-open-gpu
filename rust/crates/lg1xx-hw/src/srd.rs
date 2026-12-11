//! The SRD encoders: pure functions that turn buffer, surface and sampler
//! state into the GCN resource descriptor dwords the LG110 packets carry.
//!
//! Each function ports a C encoder from `lg1xx_state_map.c`, cited by source
//! line, and mirrors its bit layout exactly. The C reads its environment gates
//! with `getenv`, which a `no_std` crate cannot do, so every gate is an
//! explicit parameter and the differential harness drives both sides from one
//! value. The u64 to u32 truncations follow the C `(uint32_t)` casts through
//! infallible `try_from` helpers, because the workspace denies `as` casts.
//!
//! The image SRD encoders and the pitch helpers they share land with the next
//! slice, and the closed SRD constructors land with the helpers they use
//! (`RUST_PORT.md` 6.3).

use crate::types::{PipeFbCbuf, PipeFbZbuf, PipeVbo};

/// The offscreen CB format code, the channel order switched for an FBO
/// attachment. C: `lg1xx_state_map.h:164` `LG1XX_CB_SRD_FORMAT_OFFSCREEN
/// 0x00e40000u`.
pub const CB_SRD_FORMAT_OFFSCREEN: u32 = 0x00e4_0000;

/// The CB SRD `base_hi` mask, the low 16 bits of the high VA word. C:
/// `lg1xx_state_map.h:171` `LG1XX_CB_SRD_BASEHI_MASK 0x0000ffffu`.
pub const CB_SRD_BASEHI_MASK: u32 = 0x0000_ffff;

/// The Z SRD `base_hi` mask, the low 16 bits of the high VA word. C:
/// `lg1xx_state.h:251` `LG1XX_ZBUF_SRD_BASEHI_MASK 0x0000ffffu`.
pub const ZBUF_SRD_BASEHI_MASK: u32 = 0x0000_ffff;

/// The low 32 bits of a GPU VA, the C `(uint32_t)(va & 0xffffffff)` truncation.
#[inline]
fn va_lo(va: u64) -> u32 {
    // INFALLIBLE: the masked value is below 2^32, so try_from never fails.
    u32::try_from(va & 0xffff_ffff).unwrap_or(u32::MAX)
}

/// The bits of a GPU VA above bit 32, the C `(uint32_t)(va >> 32)` truncation.
#[inline]
fn va_hi(va: u64) -> u32 {
    // INFALLIBLE: a u64 shifted right by 32 is below 2^32, so try_from never
    // fails.
    u32::try_from(va >> 32).unwrap_or(u32::MAX)
}

/// The SRD `base_hi` field, the high VA bits above bit 32. C:
/// `lg1xx_state_map.c:104` `lg1xx_srd_base_hi`. T-SRD-BASE-MASK: with `mask`
/// the field is masked to 8 bits, because the closed SRD keeps `base_hi` in
/// `word1[7:0]` and a dirty high bit would otherwise pollute `stride[31:16]`
/// and `base_hi[7:0]` together. Without the mask the raw high bits pass
/// through. The C warns once on a dirty high bit, which a `no_std` crate cannot
/// print, so the warning is dropped and only the returned field is mirrored.
#[must_use]
pub fn srd_base_hi(base_va: u64, mask: bool) -> u32 {
    let hi = va_hi(base_va);
    if mask { hi & 0x00ff } else { hi }
}

/// Encode the 4-dword GCN buffer SRD for a vertex buffer. C:
/// `lg1xx_state_map.c:123` `lg1xx_state_map_vbo_srd`. Byte-verified against a
/// capture: base 0x1020d0000, stride 8, `num_records` 24, format 0x0005f22c
/// gives {0x020d0000, 0x00080001, 0x18, 0x0005f22c} (`lg1xx_state_map.h:630`).
/// `mask` drives T-SRD-BASE-MASK, see [`srd_base_hi`].
#[must_use]
pub fn vbo_srd(vbo: &PipeVbo, mask: bool) -> [u32; 4] {
    [
        va_lo(vbo.base_va),
        srd_base_hi(vbo.base_va, mask) | (vbo.stride << 16),
        vbo.num_records,
        vbo.srd_format,
    ]
}

/// Encode the 2-dword CB render-surface SRD, slots 50 and 51. C:
/// `lg1xx_state_map.c:137` `lg1xx_state_map_cb_srd`. GOV-0200 and GOV-0467:
/// `rb_swap_fix` is the resolved `lg1xx_rb_swap_fix` value
/// (`LG1XX_RB_SWAP_FIX`, default 1), and the channel order follows the target
/// `pipe_format` when it is nonzero, otherwise an offscreen attachment takes
/// the 0x00e4 code. The C resolves the env inside `lg1xx_rb_swap_fix`, which a
/// `no_std` crate cannot read, so the value is a parameter.
#[must_use]
pub fn cb_srd(cb: &PipeFbCbuf, rb_swap_fix: u32) -> [u32; 2] {
    let fmt = if rb_swap_fix != 0 {
        cb.srd_format
    } else if cb.is_offscreen != 0 {
        CB_SRD_FORMAT_OFFSCREEN
    } else {
        cb.srd_format
    };
    [
        va_lo(cb.base_va),
        (va_hi(cb.base_va) & CB_SRD_BASEHI_MASK) | fmt,
    ]
}

/// Encode the 2-dword depth-surface inline SRD, slots 66 and 67, the same
/// layout as the CB SRD. C: `lg1xx_state_map.c:1472` `lg1xx_state_map_zbuf_srd`.
/// D24 carries `surface_info` 0x2500 in `srd_format`. The Z16 and Z32F codes
/// are pending capture.
#[must_use]
pub fn zbuf_srd(zb: &PipeFbZbuf) -> [u32; 2] {
    [
        va_lo(zb.base_va),
        (va_hi(zb.base_va) & ZBUF_SRD_BASEHI_MASK) | zb.srd_format,
    ]
}

/// Encode the 4-dword buffer SRD for a texture buffer, reusing the
/// byte-verified VBO layout. C: `lg1xx_state_map.c:748`
/// `lg1xx_state_map_texbuf_srd`. `mask` drives T-SRD-BASE-MASK, see
/// [`srd_base_hi`].
#[must_use]
pub fn texbuf_srd(
    base_va: u64,
    stride: u32,
    num_records: u32,
    srd_format: u32,
    mask: bool,
) -> [u32; 4] {
    [
        va_lo(base_va),
        srd_base_hi(base_va, mask) | (stride << 16),
        num_records,
        srd_format,
    ]
}

/// Encode the 4-dword sampler SRD. C: `lg1xx_state_map.c:500`
/// `lg1xx_state_map_sampler_srd`. The closed capture (point, `clamp_to_edge`)
/// is {0x00000012, 0x00f00000, 0x20000000, 0x00000000}
/// (`lg1xx_state_map.c:506`). `min_lod` and `max_lod` are carried for
/// signature fidelity, but the C ignores them and hardcodes `MAX_LOD` 15 and
/// `MIN_LOD` 0, so they are unused.
#[must_use]
pub fn sampler_srd(
    wrap_s: u32,
    wrap_t: u32,
    wrap_r: u32,
    filter: u32,
    _min_lod: f32,
    _max_lod: f32,
    mip_filter_bits: u32,
) -> [u32; 4] {
    let flt = filter & 0x3;
    [
        (wrap_s & 0x7) | ((wrap_t & 0x7) << 3) | ((wrap_r & 0x7) << 6) | (flt << 29),
        0x00f0_0000,
        0x2000_0000 | (mip_filter_bits & 0x0c00_0000),
        0,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The VBO SRD reproduces the byte-verified capture.
    #[test]
    fn vbo_srd_matches_the_capture() {
        let vbo = PipeVbo {
            base_va: 0x0001_020d_0000,
            stride: 8,
            num_records: 24,
            srd_format: 0x0005_f22c,
            ..PipeVbo::default()
        };
        assert_eq!(
            vbo_srd(&vbo, false),
            [0x020d_0000, 0x0008_0001, 0x0000_0018, 0x0005_f22c]
        );
    }

    /// The CB SRD reproduces the byte-verified capture, `base_hi` 1 with BGRA8.
    #[test]
    fn cb_srd_matches_the_capture() {
        let cb = PipeFbCbuf {
            base_va: 0x0001_020d_0000,
            srd_format: 0x00c6_0000,
            ..PipeFbCbuf::default()
        };
        assert_eq!(cb_srd(&cb, 1), [0x020d_0000, 0x00c6_0001]);
    }

    /// The Z SRD reproduces the depth capture, D24 with `base_hi` 1.
    #[test]
    fn zbuf_srd_matches_the_capture() {
        let zb = PipeFbZbuf {
            base_va: 0x0001_0211_0000,
            srd_format: 0x2500_0000,
            ..PipeFbZbuf::default()
        };
        assert_eq!(zbuf_srd(&zb), [0x0211_0000, 0x2500_0001]);
    }

    /// The sampler SRD reproduces the closed point `clamp_to_edge` capture.
    #[test]
    fn sampler_srd_matches_the_capture() {
        assert_eq!(
            sampler_srd(2, 2, 0, 0, 0.0, 0.0, 0),
            [0x0000_0012, 0x00f0_0000, 0x2000_0000, 0x0000_0000]
        );
    }

    /// T-SRD-BASE-MASK: with the mask on a dirty high bit is masked to 8 bits,
    /// with it off the raw high bits pass through.
    #[test]
    fn srd_base_hi_masks_the_high_bits_when_on() {
        let va = 0x0000_0101_0000_0000u64;
        assert_eq!(srd_base_hi(va, true), 0x01);
        assert_eq!(srd_base_hi(va, false), 0x0101);
    }

    /// The SRD constants reproduce the C macro values.
    #[test]
    fn srd_constants_match_the_c_macros() {
        assert_eq!(CB_SRD_FORMAT_OFFSCREEN, 0x00e4_0000);
        assert_eq!(CB_SRD_BASEHI_MASK, 0x0000_ffff);
        assert_eq!(ZBUF_SRD_BASEHI_MASK, 0x0000_ffff);
    }

    /// The CB SRD offscreen arm switches the format code when `rb_swap_fix` is 0.
    #[test]
    fn cb_srd_offscreen_uses_the_offscreen_format() {
        let cb = PipeFbCbuf {
            base_va: 0x0001_0211_0000,
            srd_format: 0x00c6_0000,
            is_offscreen: 1,
            ..PipeFbCbuf::default()
        };
        assert_eq!(cb_srd(&cb, 0), [0x0211_0000, 0x00e4_0001]);
    }

    /// The sampler SRD pins the filter shift and the mip mask bits.
    #[test]
    fn sampler_srd_pins_the_filter_and_mip_bits() {
        assert_eq!(
            sampler_srd(0, 0, 0, 3, 0.0, 0.0, 0x0c00_0000),
            [0x6000_0000, 0x00f0_0000, 0x2c00_0000, 0x0000_0000]
        );
    }

    /// The VBO SRD forwards the mask to `srd_base_hi` with a dirty high bit.
    #[test]
    fn vbo_srd_forwards_the_mask_with_a_dirty_high_bit() {
        let vbo = PipeVbo {
            base_va: 0x0000_0101_020d_0000,
            stride: 8,
            num_records: 24,
            srd_format: 0x0005_f22c,
            ..PipeVbo::default()
        };
        assert_eq!(
            vbo_srd(&vbo, true),
            [0x020d_0000, 0x0008_0001, 0x0000_0018, 0x0005_f22c]
        );
    }

    /// The texture-buffer SRD reproduces the VBO capture layout.
    #[test]
    fn texbuf_srd_matches_the_vbo_capture() {
        assert_eq!(
            texbuf_srd(0x0001_020d_0000, 8, 24, 0x0005_f22c, false),
            [0x020d_0000, 0x0008_0001, 0x0000_0018, 0x0005_f22c]
        );
    }
}
