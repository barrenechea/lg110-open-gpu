//! The state map apply layer: the pure translation from the map input to the
//! 128-slot DRAW state block, plus its slot writers and the float helpers they
//! share.
//!
//! Each function ports a C function from `lg1xx_state_map.c`, cited by source
//! line. The C reads its environment gates with `getenv`, which a `no_std`
//! crate cannot do, so every gate is an explicit parameter and the differential
//! harness drives both sides from one value. The C `unsigned` arithmetic wraps
//! like the `u32` here, and the u64 to u32 truncations follow the C
//! `(uint32_t)` casts through infallible `try_from` helpers, because the
//! workspace denies `as` casts.
//!
//! `cb_surface` lands here first. `state_map_apply` and the remaining fans land
//! with it (`RUST_PORT.md` 6.3). The `LG1XX_TRACE` fprintf arm of `cb_surface`
//! (C `lg1xx_state_map.c:2179`) is deferred: the crate has no stderr sink, so
//! the trace line has nowhere to go until a sink lands.

use crate::pitch::{next_pow2_16, pitch_uni_el};
use crate::slots::{
    SLOT_CB_BASE_HI, SLOT_CB_BLEND_ALT32, SLOT_CB_SIZE, SLOT_CB_SLICE, SLOT_CB_SRD_HI,
    SLOT_CB_SRD_LO, SLOT_GUARDBAND, SLOT_MISC24, SLOT_MISC25, SLOT_MISC31, SLOT_MISC38,
    SLOT_MISC49, SLOT_VIEWPORT, SLOT_VIEWPORT_0,
};
use crate::srd::cb_srd;
use crate::types::{DrawState, PipeFbCbuf};

/// float bits to u32, bit-preserving, for the viewport and guardband floats.
/// C: `lg1xx_state_map.c:62` `f32_bits`.
#[must_use]
pub(crate) fn f32_bits(f: f32) -> u32 {
    f.to_bits()
}

/// The f64 bit pattern of `2.0 / d`, the single source of the 2/W and 2/H
/// values so slots 32, 122 and 123 cannot drift apart. C:
/// `lg1xx_state_map.c:72` `lg1xx_recip2_bits`. T-SLOT-PARITY.
#[must_use]
pub(crate) fn recip2_bits(d: u32) -> u64 {
    (2.0 / f64::from(d)).to_bits()
}

/// `round16` of the `2/d` bits, the low 16 bits rounded to nearest. C:
/// `lg1xx_state_map.c:81` `lg1xx_recip2_round16`. T-SLOT-PARITY.
#[must_use]
pub(crate) fn recip2_round16(d: u32) -> u32 {
    let b = recip2_bits(d);
    let round = if b & 0x8000 != 0 { 0x1_0000_u64 } else { 0 };
    let sum = (b & !0xffff_u64) + round;
    // INFALLIBLE: the C casts to uint32_t, and the mask keeps the low 32 bits.
    u32::try_from(sum & 0xffff_ffff_u64).unwrap_or(u32::MAX)
}

/// The slot32 viewport precision pack of 2/W and 2/H. C:
/// `lg1xx_state_map.c:90` `lg1xx_recip2_slot32`. T-SLOT-PARITY.
#[must_use]
pub(crate) fn recip2_slot32(w: u32, h: u32) -> u32 {
    ((recip2_round16(h) >> 3) & 0x03ff_e000) | ((recip2_round16(w) >> 16) & 0x1fff)
}

/// `2/d` as the largest f32 not above the true value, stepping down one bit
/// pattern when the nearest f32 rounds up. C: `lg1xx_state_map.c:2068`
/// `lg1xx_trunc_div2`. T-SLOT123-TRUNC.
#[must_use]
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "f64 to f32 has no From or TryFrom impl, the as cast is the C (float)q rounding, and the step-down below truncates by design"
)]
pub(crate) fn trunc_div2(d: u32) -> f32 {
    let q = 2.0 / f64::from(d);
    let f = q as f32;
    if f64::from(f) > q {
        let b = f.to_bits().wrapping_sub(1);
        return f32::from_bits(b);
    }
    f
}

/// The packed 16:16 CB surface size for slot 49 and slot 81. C:
/// `lg1xx_state_map.c:2048` `lg1xx_state_map_pack_wh`. T-PACK-HW-WH: the
/// default is `(height << 16) | width`, `LG1XX_PACK_WH_LEGACY` swaps it to
/// `(width << 16) | height`, and `LG1XX_CB_GEOM_HW49` forces
/// `(height << 16) | width` after the legacy swap, so it wins over legacy.
#[must_use]
pub fn pack_wh(width: u32, height: u32, pack_wh_legacy: bool, cb_geom_hw49: bool) -> u32 {
    let mut hw = ((height & 0xffff) << 16) | (width & 0xffff);
    if pack_wh_legacy {
        hw = ((width & 0xffff) << 16) | (height & 0xffff);
    }
    if cb_geom_hw49 {
        hw = ((height & 0xffff) << 16) | (width & 0xffff);
    }
    hw
}

/// The environment gates `cb_surface` reads. C: the `lg1xx_test_env` and
/// `lg1xx_*_enabled` calls in `lg1xx_state_map.c:2109`. The truthy gates are
/// off unless set to a non-empty value not starting with `0`. The
/// `pitch_unify` and `size_derive` gates are on unless the value starts with
/// `0`. `rb_swap_fix` is the resolved `lg1xx_rb_swap_fix` value.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the eleven bools mirror eleven independent C env gates, each read with its own getenv call, so they cannot collapse into one enum without losing the independent gating"
)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CbSurfaceGates {
    /// C: `lg1xx_state_map.c:186` `lg1xx_pitch_unify_enabled`, on unless the
    /// value starts with `0`.
    pub pitch_unify: bool,
    /// C: `lg1xx_state_map.c:204` `LG1XX_PITCH_MIN64`, truthy, default off.
    pub pitch_min64: bool,
    /// C: `lg1xx_state_map.c:2088` `lg1xx_size_derive_enabled`, on unless the
    /// value starts with `0`.
    pub size_derive: bool,
    /// C: `lg1xx_state_map.c:2135` `LG1XX_S23_CONST`, truthy, default off.
    pub s23_const: bool,
    /// C: `lg1xx_state_map.c:2152` `LG1XX_SLOT_PARITY`, truthy, default off.
    pub slot_parity: bool,
    /// C: `lg1xx_state_map.c:2172` `LG1XX_STRIDE_TRUTH`, truthy, default off.
    pub stride_truth: bool,
    /// C: `lg1xx_state_map.c:2056` and `:2174` `LG1XX_PACK_WH_LEGACY`, truthy,
    /// default off.
    pub pack_wh_legacy: bool,
    /// C: `lg1xx_state_map.c:2058` `LG1XX_CB_GEOM_HW49`, truthy, default off.
    pub cb_geom_hw49: bool,
    /// C: `lg1xx_state_map.c:2189` `LG1XX_PAD_256`, truthy, default off.
    pub pad_256: bool,
    /// C: `lg1xx_state_map.c:2210` `LG1XX_CB_GEOM_DERIVE`, truthy, default off.
    pub cb_geom_derive: bool,
    /// C: `lg1xx_state_map.c:2220` `LG1XX_VIEWPORT_DERIVE`, truthy, default off.
    pub viewport_derive: bool,
    /// C: `lg1xx_context.c:1325` `lg1xx_rb_swap_fix`, default 1.
    pub rb_swap_fix: u32,
}

impl Default for CbSurfaceGates {
    /// The C shipped default: `pitch_unify` and `size_derive` on,
    /// `rb_swap_fix` 1, the rest off, matching a C binary with no environment
    /// set. C: `lg1xx_state_map.c:186` and `:2088` read `!(v && v[0] == '0')`.
    fn default() -> Self {
        Self {
            pitch_unify: true,
            pitch_min64: false,
            size_derive: true,
            s23_const: false,
            slot_parity: false,
            stride_truth: false,
            pack_wh_legacy: false,
            cb_geom_hw49: false,
            pad_256: false,
            cb_geom_derive: false,
            viewport_derive: false,
            rb_swap_fix: 1,
        }
    }
}

/// Overwrite the CB render-surface SRD, the inline CB surface geometry and the
/// fullscreen viewport from the target surface. C: `lg1xx_state_map.c:2109`
/// `lg1xx_state_map_cb_surface`. A5: the render-surface SRD (slots 50/51) is
/// re-encoded format-aware over the hardcoded BGRA8, the inline surface
/// geometry (slots 23 and 39) must match the surface to avoid RB out-of-bounds
/// writes (§69), and the fullscreen viewport (slots 116..119) is
/// `{W, H, W/2, H/2}` (RE-D §2.6). The C trusts the caller to initialise the
/// draw state first, so this writes the slots it owns and leaves the rest.
#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "f32 has no From<u32> impl, the as casts are the C (float)width and (float)height conversions, which round to nearest like the C and may lose precision past 23 mantissa bits"
)]
pub fn cb_surface(s: &mut DrawState, cb: &PipeFbCbuf, gates: CbSurfaceGates) {
    let pitch = if cb.pitch != 0 { cb.pitch } else { 0x400 };
    let size = if cb.size != 0 { cb.size } else { 0x40000 };
    let width = if cb.width != 0 { cb.width } else { 256 };
    let height = if cb.height != 0 { cb.height } else { 256 };
    let w = width as f32;
    let h = height as f32;

    let srd = cb_srd(cb, gates.rb_swap_fix);
    s.slots[SLOT_CB_SRD_LO] = srd[0];
    s.slots[SLOT_CB_SRD_HI] = srd[1];

    // Slot 23, the inline surface pitch word. T-S23-CONST emits the closed
    // constant 0x0400ffff instead of the derived pitch<<16 | 0xffff.
    s.slots[SLOT_VIEWPORT] = if gates.s23_const {
        0x0400_ffff
    } else {
        (pitch << 16) | 0xffff
    };

    s.slots[SLOT_CB_SIZE] = size;

    // T-SLOT-PARITY: byte-align the remaining slots with the closed
    // set_pipe_state. slot21/22 clamp the surface to 0x4000, slot32 packs the
    // viewport precision, slot39 takes the closed constant.
    if gates.slot_parity {
        let sx = if width > 0x4000 { 0x4000 } else { width };
        let sy = if height > 0x4000 { 0x4000 } else { height };
        s.slots[SLOT_CB_BASE_HI] = sx << 16;
        s.slots[SLOT_CB_SLICE] = sy << 16;
        s.slots[SLOT_CB_BLEND_ALT32] = recip2_slot32(width, height);
        s.slots[SLOT_CB_SIZE] = 0x0004_0000;
    }

    // T-STRIDE-TRUTH / T-PACK-HW-WH: slot 38 stride in elements, or the legacy height.
    if gates.stride_truth || !gates.pack_wh_legacy {
        s.slots[SLOT_MISC38] = ((pitch >> 2) & 0xffff) << 16;
    } else {
        s.slots[SLOT_MISC38] = (height & 0xffff) << 16;
    }

    s.slots[SLOT_MISC49] = pack_wh(width, height, gates.pack_wh_legacy, gates.cb_geom_hw49);

    // T-CB-GEOM-ALIGN: with LG1XX_PAD_256 the BO stride is padded, so slot38
    // takes the aligned width and slot49 the closed {height:width} order.
    if gates.pad_256 {
        s.slots[SLOT_MISC38] = if gates.stride_truth {
            ((pitch >> 2) & 0xffff) << 16
        } else {
            ((width.wrapping_add(255) & !255) & 0xffff) << 16
        };
        s.slots[SLOT_MISC49] = ((height & 0xffff) << 16) | (width & 0xffff);
    }

    // T-PITCH-UNIFY and T-SIZE-DERIVE: slot38 takes the unified pitch element
    // count, or the derived power of two width. These run last and override
    // the slot38 writes above.
    if gates.pitch_unify {
        s.slots[SLOT_MISC38] = pitch_uni_el(width, cb.pitch, gates.pitch_min64) << 16;
    } else if gates.size_derive {
        s.slots[SLOT_MISC38] = next_pow2_16(width) << 16;
    }

    // T-FBO: the bound surface geometry in slots 24/25.
    if gates.cb_geom_derive || gates.size_derive {
        s.slots[SLOT_MISC24] = (width & 0xffff) << 16;
        s.slots[SLOT_MISC25] = (height & 0xffff) << 16;
    }

    // T-VIEWPORT-DERIVE: the viewport and guardband size derivation. slot31 is
    // -H/2, slots 120/121 are the closed -1.0, slots 122/123 are 2/W and 2/H.
    if gates.viewport_derive || gates.size_derive {
        s.slots[SLOT_MISC24] = (width & 0xffff) << 16;
        s.slots[SLOT_MISC25] = (height & 0xffff) << 16;
        s.slots[SLOT_MISC31] = f32_bits(-0.5_f32 * h);
        s.slots[SLOT_GUARDBAND] = 0xbf80_0000;
        s.slots[SLOT_GUARDBAND + 1] = 0xbf80_0000;
        s.slots[SLOT_GUARDBAND + 2] = f32_bits(trunc_div2(width));
        s.slots[SLOT_GUARDBAND + 3] = f32_bits(trunc_div2(height));
    }

    s.slots[SLOT_VIEWPORT_0] = f32_bits(w);
    s.slots[SLOT_VIEWPORT_0 + 1] = f32_bits(h);
    s.slots[SLOT_VIEWPORT_0 + 2] = f32_bits(w * 0.5_f32);
    s.slots[SLOT_VIEWPORT_0 + 3] = f32_bits(h * 0.5_f32);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The capture 256x256 BGRA8 cbuf, base 0x1020d0000, on-screen. The CB
    /// capture anchor is `{0x020d0000, 0x00c60001}` with `base_hi` 1.
    fn capture_cbuf() -> PipeFbCbuf {
        PipeFbCbuf {
            base_va: 0x0001_020d_0000,
            width: 256,
            height: 256,
            pitch: 0x400,
            srd_format: 0x00c6_0000,
            size: 0x40000,
            is_offscreen: 0,
        }
    }

    /// The slot array `cb_surface` writes with the C shipped default gates on
    /// the capture cbuf. Every other slot stays zero, which the full comparison
    /// also checks.
    fn default_expectation() -> DrawState {
        let mut want = DrawState::default();
        want.slots[SLOT_CB_SRD_LO] = 0x020d_0000;
        want.slots[SLOT_CB_SRD_HI] = 0x00c6_0001;
        want.slots[SLOT_VIEWPORT] = 0x0400_ffff;
        want.slots[SLOT_CB_SIZE] = 0x0004_0000;
        want.slots[SLOT_MISC38] = 0x0100_0000;
        want.slots[SLOT_MISC49] = 0x0100_0100;
        want.slots[SLOT_MISC24] = 0x0100_0000;
        want.slots[SLOT_MISC25] = 0x0100_0000;
        want.slots[SLOT_MISC31] = 0xc300_0000;
        want.slots[SLOT_GUARDBAND] = 0xbf80_0000;
        want.slots[SLOT_GUARDBAND + 1] = 0xbf80_0000;
        want.slots[SLOT_GUARDBAND + 2] = 0x3c00_0000;
        want.slots[SLOT_GUARDBAND + 3] = 0x3c00_0000;
        want.slots[SLOT_VIEWPORT_0] = 0x4380_0000;
        want.slots[SLOT_VIEWPORT_0 + 1] = 0x4380_0000;
        want.slots[SLOT_VIEWPORT_0 + 2] = 0x4300_0000;
        want.slots[SLOT_VIEWPORT_0 + 3] = 0x4300_0000;
        want
    }

    /// `pack_wh` follows the C gate chain: the default is `{H:W}`, the legacy
    /// knob swaps it to `{W:H}`, and `LG1XX_CB_GEOM_HW49` forces `{H:W}` after
    /// the legacy swap. C anchors: 800x600 default 0x02580320, legacy
    /// 0x03200258.
    #[test]
    fn pack_wh_follows_the_gate_chain() {
        assert_eq!(pack_wh(800, 600, false, false), 0x0258_0320);
        assert_eq!(pack_wh(800, 600, true, false), 0x0320_0258);
        assert_eq!(pack_wh(800, 600, true, true), 0x0258_0320);
    }

    /// `trunc_div2` steps one bit pattern down when the nearest f32 rounds up,
    /// the closed truncate-to-zero behaviour. C anchors: 600 nearest
    /// 0x3b5a740e, closed 0x3b5a740d; 210 nearest 0x3c1c09c1, truncated
    /// 0x3c1c09c0.
    #[test]
    fn trunc_div2_steps_down_when_the_nearest_f32_rounds_up() {
        assert_eq!(trunc_div2(600).to_bits(), 0x3b5a_740d);
        assert_eq!(trunc_div2(210).to_bits(), 0x3c1c_09c0);
    }

    /// `trunc_div2` is the nearest f32 when that f32 is exact, so the step-down
    /// arm does not fire. C anchors: 256 gives 0x3c000000, 800 gives
    /// 0x3b23d70a.
    #[test]
    fn trunc_div2_is_exact_when_the_f32_is_exact() {
        assert_eq!(trunc_div2(256).to_bits(), 0x3c00_0000);
        assert_eq!(trunc_div2(800).to_bits(), 0x3b23_d70a);
    }

    /// `cb_surface` with the C shipped default gates writes exactly the expected
    /// slots on the capture cbuf, and leaves every other slot zero.
    #[test]
    fn cb_surface_default_gates_match_the_c_defaults() {
        let mut got = DrawState::default();
        cb_surface(&mut got, &capture_cbuf(), CbSurfaceGates::default());
        assert_eq!(got, default_expectation());
    }

    /// Zero `width`, `height`, `pitch` and `size` take the C defaults 256, 256,
    /// 0x400 and 0x40000, so the derived slots equal the capture expectation
    /// with the SRD format taken verbatim from the zero `srd_format`.
    #[test]
    fn cb_surface_zero_fields_take_the_c_defaults() {
        let cb = PipeFbCbuf {
            base_va: 0x0001_020d_0000,
            ..PipeFbCbuf::default()
        };
        let mut got = DrawState::default();
        cb_surface(&mut got, &cb, CbSurfaceGates::default());
        let mut want = default_expectation();
        want.slots[SLOT_CB_SRD_HI] = 0x0000_0001;
        assert_eq!(got, want);
    }

    /// `is_offscreen` with the default gates: `rb_swap_fix` defaults to 1, so the
    /// CB SRD keeps the verbatim `srd_format` even for an offscreen attachment.
    /// An `is_offscreen: 0` cbuf cannot tell `rb_swap_fix` 0 from 1, so this
    /// pins the default of 1.
    #[test]
    fn cb_surface_offscreen_with_default_gates_keeps_the_srd_format() {
        let cb = PipeFbCbuf {
            base_va: 0x0001_020d_0000,
            width: 256,
            height: 256,
            pitch: 0x400,
            srd_format: 0x00c6_0000,
            size: 0x40000,
            is_offscreen: 1,
        };
        let mut got = DrawState::default();
        cb_surface(&mut got, &cb, CbSurfaceGates::default());
        assert_eq!(got.slots[SLOT_CB_SRD_HI], 0x00c6_0001);
    }

    /// T-S23-CONST: slot 23 takes the closed constant 0x0400ffff instead of the
    /// derived `pitch<<16 | 0xffff`, so a 512-wide surface still emits the
    /// constant, not 0x0800ffff.
    #[test]
    fn cb_surface_s23_const_emits_the_closed_constant() {
        let cb = PipeFbCbuf {
            base_va: 0x0001_020d_0000,
            width: 512,
            height: 256,
            pitch: 0x800,
            srd_format: 0x00c6_0000,
            size: 0x80000,
            ..PipeFbCbuf::default()
        };
        let mut got = DrawState::default();
        cb_surface(
            &mut got,
            &cb,
            CbSurfaceGates {
                s23_const: true,
                ..CbSurfaceGates::default()
            },
        );
        assert_eq!(got.slots[SLOT_VIEWPORT], 0x0400_ffff);
    }

    /// T-SLOT-PARITY: slots 21/22 clamp the surface to 0x4000, slot 32 takes the
    /// viewport precision pack, and slot 39 takes the closed constant.
    #[test]
    fn cb_surface_slot_parity_clamps_and_rewrites() {
        let cb = PipeFbCbuf {
            base_va: 0x0001_020d_0000,
            width: 0x5000,
            height: 0x4000,
            pitch: 0x400,
            srd_format: 0x00c6_0000,
            size: 0x80000,
            ..PipeFbCbuf::default()
        };
        let mut got = DrawState::default();
        cb_surface(
            &mut got,
            &cb,
            CbSurfaceGates {
                slot_parity: true,
                ..CbSurfaceGates::default()
            },
        );
        assert_eq!(got.slots[SLOT_CB_BASE_HI], 0x4000_0000);
        assert_eq!(got.slots[SLOT_CB_SLICE], 0x4000_0000);
        assert_eq!(got.slots[SLOT_CB_BLEND_ALT32], 0x0000_199a);
        assert_eq!(got.slots[SLOT_CB_SIZE], 0x0004_0000);
    }

    /// T-PACK-HW-WH legacy with the stride truth off: slot 38 takes the legacy
    /// `height<<16` and slot 49 the legacy `{W:H}` order. The unify and derive
    /// gates are off so the slot 38 legacy arm stays visible.
    #[test]
    fn cb_surface_legacy_pack_writes_height_to_slot38() {
        let cb = PipeFbCbuf {
            base_va: 0x0001_020d_0000,
            width: 800,
            height: 600,
            pitch: 0xc80,
            srd_format: 0x00c6_0000,
            size: 0x40000,
            ..PipeFbCbuf::default()
        };
        let mut got = DrawState::default();
        cb_surface(
            &mut got,
            &cb,
            CbSurfaceGates {
                pitch_unify: false,
                size_derive: false,
                pack_wh_legacy: true,
                ..CbSurfaceGates::default()
            },
        );
        assert_eq!(got.slots[SLOT_MISC38], 0x0258_0000);
        assert_eq!(got.slots[SLOT_MISC49], 0x0320_0258);
    }

    /// T-STRIDE-TRUTH with the legacy pack on: slot 38 takes the real stride in
    /// elements, `(pitch>>2) & 0xffff`, over the reachable legacy height, so the
    /// stride truth gate is isolated.
    #[test]
    fn cb_surface_stride_truth_uses_the_pitch_elements() {
        let cb = PipeFbCbuf {
            base_va: 0x0001_020d_0000,
            width: 256,
            height: 256,
            pitch: 0x800,
            srd_format: 0x00c6_0000,
            size: 0x40000,
            ..PipeFbCbuf::default()
        };
        let mut got = DrawState::default();
        cb_surface(
            &mut got,
            &cb,
            CbSurfaceGates {
                pitch_unify: false,
                size_derive: false,
                pack_wh_legacy: true,
                stride_truth: true,
                ..CbSurfaceGates::default()
            },
        );
        assert_eq!(got.slots[SLOT_MISC38], 0x0200_0000);
    }

    /// T-CB-GEOM-ALIGN: with `LG1XX_PAD_256` and the stride truth off, slot 38
    /// takes the 256-aligned width and slot 49 the closed `{H:W}` order.
    #[test]
    fn cb_surface_pad_256_aligns_the_width() {
        let cb = PipeFbCbuf {
            base_va: 0x0001_020d_0000,
            width: 300,
            height: 200,
            pitch: 0x400,
            srd_format: 0x00c6_0000,
            size: 0x40000,
            ..PipeFbCbuf::default()
        };
        let mut got = DrawState::default();
        cb_surface(
            &mut got,
            &cb,
            CbSurfaceGates {
                pitch_unify: false,
                size_derive: false,
                pad_256: true,
                ..CbSurfaceGates::default()
            },
        );
        assert_eq!(got.slots[SLOT_MISC38], 0x0200_0000);
        assert_eq!(got.slots[SLOT_MISC49], 0x00c8_012c);
    }

    /// T-SIZE-DERIVE with the unify off: slot 38 takes `next_pow2(width)<<16`,
    /// 800 to 1024 and 210 to 256, the closed anchors.
    #[test]
    fn cb_surface_size_derive_falls_back_to_next_pow2() {
        let cb800 = PipeFbCbuf {
            base_va: 0x0001_020d_0000,
            width: 800,
            height: 600,
            pitch: 0xc80,
            srd_format: 0x00c6_0000,
            size: 0x40000,
            ..PipeFbCbuf::default()
        };
        let mut got = DrawState::default();
        cb_surface(
            &mut got,
            &cb800,
            CbSurfaceGates {
                pitch_unify: false,
                ..CbSurfaceGates::default()
            },
        );
        assert_eq!(got.slots[SLOT_MISC38], 0x0400_0000);

        let cb210 = PipeFbCbuf {
            base_va: 0x0001_020d_0000,
            width: 210,
            height: 210,
            pitch: 0x400,
            srd_format: 0x00c6_0000,
            size: 0x40000,
            ..PipeFbCbuf::default()
        };
        let mut got = DrawState::default();
        cb_surface(
            &mut got,
            &cb210,
            CbSurfaceGates {
                pitch_unify: false,
                ..CbSurfaceGates::default()
            },
        );
        assert_eq!(got.slots[SLOT_MISC38], 0x0100_0000);
    }

    /// T-PITCH-UNIFY reads the raw `cb->pitch`, not the defaulted local pitch:
    /// with a zero stride the unified pitch is the width-derived `next_pow2`,
    /// so a 512-wide surface with a zero stride gives 512<<16, while slot 23
    /// still takes the defaulted pitch 0x400.
    #[test]
    fn cb_surface_unify_reads_the_raw_cb_pitch() {
        let cb = PipeFbCbuf {
            base_va: 0x0001_020d_0000,
            width: 512,
            height: 256,
            ..PipeFbCbuf::default()
        };
        let mut got = DrawState::default();
        cb_surface(&mut got, &cb, CbSurfaceGates::default());
        assert_eq!(got.slots[SLOT_MISC38], 0x0200_0000);
        assert_eq!(got.slots[SLOT_VIEWPORT], 0x0400_ffff);
    }

    /// T-PITCH-POW2 min64: the unified pitch floors at 64 elements when
    /// `LG1XX_PITCH_MIN64` is on, so a 4-wide surface with a zero stride gives
    /// 64<<16.
    #[test]
    fn cb_surface_min64_floors_the_unified_pitch() {
        let cb = PipeFbCbuf {
            base_va: 0x0001_020d_0000,
            width: 4,
            height: 4,
            ..PipeFbCbuf::default()
        };
        let mut got = DrawState::default();
        cb_surface(
            &mut got,
            &cb,
            CbSurfaceGates {
                pitch_min64: true,
                ..CbSurfaceGates::default()
            },
        );
        assert_eq!(got.slots[SLOT_MISC38], 0x0040_0000);
    }

    /// The geometry and viewport derive gates are independent: `cb_geom_derive`
    /// alone writes only slots 24/25, `viewport_derive` alone writes 24/25 plus
    /// 31 and 120..123, and all off leaves them zero.
    #[test]
    fn cb_surface_geometry_and_viewport_gates_are_independent() {
        let cb = PipeFbCbuf {
            base_va: 0x0001_020d_0000,
            width: 800,
            height: 600,
            pitch: 0xc80,
            srd_format: 0x00c6_0000,
            size: 0x40000,
            ..PipeFbCbuf::default()
        };

        let mut geom_only = DrawState::default();
        cb_surface(
            &mut geom_only,
            &cb,
            CbSurfaceGates {
                size_derive: false,
                cb_geom_derive: true,
                ..CbSurfaceGates::default()
            },
        );
        assert_eq!(geom_only.slots[SLOT_MISC24], 0x0320_0000);
        assert_eq!(geom_only.slots[SLOT_MISC25], 0x0258_0000);
        assert_eq!(geom_only.slots[SLOT_MISC31], 0);
        assert_eq!(geom_only.slots[SLOT_GUARDBAND], 0);

        let mut vp_only = DrawState::default();
        cb_surface(
            &mut vp_only,
            &cb,
            CbSurfaceGates {
                size_derive: false,
                viewport_derive: true,
                ..CbSurfaceGates::default()
            },
        );
        assert_eq!(vp_only.slots[SLOT_MISC24], 0x0320_0000);
        assert_eq!(vp_only.slots[SLOT_MISC25], 0x0258_0000);
        assert_eq!(vp_only.slots[SLOT_MISC31], 0xc396_0000);
        assert_eq!(vp_only.slots[SLOT_GUARDBAND], 0xbf80_0000);
        assert_eq!(vp_only.slots[SLOT_GUARDBAND + 1], 0xbf80_0000);
        assert_eq!(vp_only.slots[SLOT_GUARDBAND + 2], 0x3b23_d70a);
        assert_eq!(vp_only.slots[SLOT_GUARDBAND + 3], 0x3b5a_740d);

        let mut none = DrawState::default();
        cb_surface(
            &mut none,
            &cb,
            CbSurfaceGates {
                size_derive: false,
                ..CbSurfaceGates::default()
            },
        );
        assert_eq!(none.slots[SLOT_MISC24], 0);
        assert_eq!(none.slots[SLOT_MISC25], 0);
        assert_eq!(none.slots[SLOT_MISC31], 0);
        assert_eq!(none.slots[SLOT_GUARDBAND + 2], 0);
    }
}
