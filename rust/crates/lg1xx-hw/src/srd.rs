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
//! The image SRD encoders and the pitch helpers they share land here, and the
//! closed SRD constructors land with the helpers they use (`RUST_PORT.md` 6.3).

use crate::pitch::{SrdPitchGates, closed_pitch_el_arg, image_srd_pitch};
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

/// The 2D image resource type, the image SRD word3 type field. C:
/// `lg1xx_state_map.h:693` `LG1XX_IMG_TYPE_2D 0x09`, the
/// `V_008F1C_SQ_RSRC_IMG_2D` value.
pub const IMG_TYPE_2D: u32 = 0x09;

/// The identity RGBA `dst_sel` swizzle for a colour texture, the image SRD
/// word3 swizzle field. C: `lg1xx_state_map.h:694`
/// `LG1XX_IMG_DST_SEL_XYZW 0xFAC`.
pub const IMG_DST_SEL_XYZW: u32 = 0x0fac;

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

/// Encode the 8-dword image resource descriptor, the explicit-pitch and
/// explicit-layout version. C: `lg1xx_state_map.c:385`
/// `lg1xx_state_map_image_srd_ex`. The byte-verified 256x256 RGBA8 capture
/// (base 0x1020d0000) is {0x020d0000, 0x80a00001, 0x40400100, 0x92080fac,
/// 0x00200001, 0, 0, 0} (`lg1xx_state_map.c:395`). SRD-ALIGN: `pitch_el` is the
/// BO real row pitch in elements, 0 falls back to the width-derived
/// [`image_srd_pitch`]. `gates.srd_pitch_pow2` selects the closed
/// `max(64, next_pow2(width))` anchor instead (P-SRD-FIELDS P2, default off).
/// `tiled` sets word1 bit31. QST-0304/QST-0307: the old encoders discarded the
/// caller pitch and derived it from the width, so an imported short-pitch BO
/// declared a pitch it did not have. This version takes the real pitch.
/// UNVERIFIED: word1 bit31 (`tiled`) is pending multi-size comparison (C
/// `lg1xx_state_map.c:400`), and the word2 width and height layout is a
/// single-size 256x256 hypothesis pending multi-size capture (C
/// `lg1xx_state_map.c:409`).
#[must_use]
#[expect(
    clippy::too_many_arguments,
    reason = "mirrors the C encoder argument list plus the gate bundle"
)]
pub fn image_srd_ex(
    base_va: u64,
    width: u32,
    height: u32,
    _depth: u32,
    pitch_el: u32,
    data_format: u32,
    num_format: u32,
    last_level: u32,
    dst_sel: u32,
    tiled: u32,
    gates: SrdPitchGates,
) -> [u32; 8] {
    let pitch = if gates.srd_pitch_pow2 {
        closed_pitch_el_arg(width) & 0x3fff
    } else if pitch_el != 0 {
        pitch_el & 0x3fff
    } else {
        image_srd_pitch(width, gates)
    };
    [
        va_lo(base_va),
        (if tiled != 0 { 0x8000_0000 } else { 0 })
            | (va_hi(base_va) & 0x00ff)
            | ((data_format & 0x3f) << 20)
            | ((num_format & 0xf) << 26),
        0x4000_0000 | (width & 0x3fff) | ((height & 0x3fff) << 14),
        (IMG_TYPE_2D << 28) | 0x0200_0000 | ((last_level & 0xf) << 16) | (dst_sel & 0x0fff),
        (pitch << 13) | 1,
        0,
        0,
        0,
    ]
}

/// Encode the image SRD with an explicit `dst_sel` swizzle, the old semantics
/// where the pitch argument is discarded and word1 bit31 is always set. C:
/// `lg1xx_state_map.c:446` `lg1xx_state_map_image_srd_swz`. T-FMT: the swizzle
/// is `LG1XX_IMG_DST_SEL_XYZW` (colour) or `LG1XX_IMG_DST_SEL_DEPTH` (the
/// closed depth texture), so a unit test can compare the closed depth SRD
/// dword for dword. It forwards to [`image_srd_ex`] with `pitch_el` 0 and
/// `tiled` 1.
#[must_use]
#[expect(
    clippy::too_many_arguments,
    reason = "mirrors the C encoder argument list plus the gate bundle"
)]
pub fn image_srd_swz(
    base_va: u64,
    width: u32,
    height: u32,
    depth: u32,
    _pitch: u32,
    data_format: u32,
    num_format: u32,
    last_level: u32,
    dst_sel: u32,
    gates: SrdPitchGates,
) -> [u32; 8] {
    image_srd_ex(
        base_va,
        width,
        height,
        depth,
        0,
        data_format,
        num_format,
        last_level,
        dst_sel,
        1,
        gates,
    )
}

/// Encode the image SRD for a colour texture with the identity swizzle. C:
/// `lg1xx_state_map.c:459` `lg1xx_state_map_image_srd`. The `pitch` argument is
/// discarded and the pitch is derived from the width through
/// [`image_srd_pitch`], the QST-0304/QST-0307 behaviour. It forwards to
/// [`image_srd_swz`] with [`IMG_DST_SEL_XYZW`].
#[must_use]
#[expect(
    clippy::too_many_arguments,
    reason = "mirrors the C encoder argument list plus the gate bundle"
)]
pub fn image_srd(
    base_va: u64,
    width: u32,
    height: u32,
    depth: u32,
    _pitch: u32,
    data_format: u32,
    num_format: u32,
    last_level: u32,
    gates: SrdPitchGates,
) -> [u32; 8] {
    image_srd_swz(
        base_va,
        width,
        height,
        depth,
        0,
        data_format,
        num_format,
        last_level,
        IMG_DST_SEL_XYZW,
        gates,
    )
}

/// Set the image SRD word3 bit25 `POW2_PAD` flag, which marks a resource with a
/// mip chain. C: `lg1xx_state_map.c:470` `lg1xx_state_map_image_srd_pow2pad`.
/// T-MIP: the closed samples with a full mip chain carry the bit (word3
/// 0x92080fac) and the single-level samples do not. `lg1xx_state_map_image_srd`
/// sets the bit itself through [`image_srd_ex`]. This rewrites it from a
/// caller-supplied flag.
pub fn image_srd_pow2pad(srd: &mut [u32; 8], pad: u32) {
    srd[3] = (srd[3] & !0x0200_0000) | if pad != 0 { 0x0200_0000 } else { 0 };
}

/// Set the image SRD word3 `BASE_LEVEL` and `LAST_LEVEL` to absolute values. C:
/// `lg1xx_state_map.c:486` `lg1xx_state_map_image_srd_level`. P-SRD-LEVEL
/// (env gate `LG1XX_SRD_BASE_LEVEL`, default off, on only when the value starts
/// with `1`): with the gate off the SRD is untouched, byte-identical. With it
/// on, `LAST_LEVEL[19:16]` becomes the absolute value and `BASE_LEVEL[15:12]`
/// becomes `first_level`. The closed corpus keeps `BASE_LEVEL` 0, so this is a
/// self-consistency fix modelled on radeonsi, not a claimed closed alignment.
pub fn image_srd_level(
    srd: &mut [u32; 8],
    first_level: u32,
    last_level_abs: u32,
    base_level: bool,
) {
    if !base_level {
        return;
    }
    srd[3] = (srd[3] & !0x000f_f000) | ((last_level_abs & 0xf) << 16) | ((first_level & 0xf) << 12);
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
        assert_eq!(IMG_TYPE_2D, 0x09);
        assert_eq!(IMG_DST_SEL_XYZW, 0x0fac);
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

    /// The image SRD reproduces the byte-verified 256x256 RGBA8 capture.
    #[test]
    fn image_srd_matches_the_capture() {
        let gates = SrdPitchGates {
            pitch_unify: true,
            ..SrdPitchGates::default()
        };
        assert_eq!(
            image_srd(0x0001_020d_0000, 256, 256, 1, 0, 0x0a, 0, 8, gates),
            [
                0x020d_0000,
                0x80a0_0001,
                0x4040_0100,
                0x9208_0fac,
                0x0020_0001,
                0,
                0,
                0,
            ]
        );
    }

    /// The explicit-pitch arm of the image SRD uses `pitch_el`, not the width.
    #[test]
    fn image_srd_ex_uses_the_explicit_pitch_el() {
        let gates = SrdPitchGates {
            pitch_unify: true,
            ..SrdPitchGates::default()
        };
        let srd = image_srd_ex(
            0x0001_020d_0000,
            256,
            256,
            1,
            0x400,
            0x0a,
            0,
            8,
            0x0fac,
            1,
            gates,
        );
        assert_eq!(srd[4], 0x0080_0001);
    }

    /// The `srd_pitch_pow2` gate selects the closed `max(64, next_pow2)` anchor.
    #[test]
    fn image_srd_ex_pow2_gate_uses_the_closed_anchor() {
        let gates = SrdPitchGates {
            srd_pitch_pow2: true,
            ..SrdPitchGates::default()
        };
        // width 4: the closed anchor floors at 64, so word4 = 64 << 13 | 1.
        let srd = image_srd_ex(0x0001_020d_0000, 4, 4, 1, 0, 0x0a, 0, 0, 0x0fac, 0, gates);
        assert_eq!(srd[4], 0x0008_0001);
    }

    /// The `POW2_PAD` helper sets and clears word3 bit25.
    #[test]
    fn image_srd_pow2pad_sets_and_clears_the_bit() {
        let mut srd = [0, 0, 0, 0x9208_0fac, 0, 0, 0, 0];
        image_srd_pow2pad(&mut srd, 0);
        assert_eq!(srd[3], 0x9008_0fac);
        image_srd_pow2pad(&mut srd, 1);
        assert_eq!(srd[3], 0x9208_0fac);
    }

    /// The level gate leaves the SRD untouched when off and writes absolute
    /// levels when on. The on-write uses `last_level_abs` 2 against a stored
    /// `LAST_LEVEL[19:16]` of 8, so the clear mask must drop the old 8.
    #[test]
    fn image_srd_level_gate_writes_absolute_levels() {
        let mut srd = [0, 0, 0, 0x9208_0fac, 0, 0, 0, 0];
        image_srd_level(&mut srd, 3, 8, false);
        assert_eq!(srd[3], 0x9208_0fac);
        image_srd_level(&mut srd, 3, 2, true);
        assert_eq!(srd[3], 0x9202_3fac);
    }
}
