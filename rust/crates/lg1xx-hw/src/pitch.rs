//! The pitch family: the width-to-pitch computations the SRD encoders use here.
//! The C makes the SRD pitch the single source the tiling detile must share (C
//! `lg1xx_state_map.c:165`), so the SRD and the detile cannot disagree on the
//! row pitch. The detile lands with 14c and the CB surface with 14d.
//!
//! Each function ports a C helper from `lg1xx_state_map.c`, cited by source
//! line, and mirrors its arithmetic exactly. The C reads its environment gates
//! with `getenv`, which a `no_std` crate cannot do, so every gate is an explicit
//! parameter and the differential harness drives both sides from one value.
//!
//! The three gate parses are distinct and each is mirrored exactly:
//! `lg1xx_pitch_unify_enabled` is on unless the value starts with `0` (default
//! on), the `LG1XX_PITCH_MIN64`, `LG1XX_SRD_PITCH_ALIGN` and `LG1XX_PAD_256`
//! arms use the `lg1xx_env_truthy` rule (non-empty and not starting with `0`),
//! and `lg1xx_srd_pitch_pow2` is on only when the value starts with `1`
//! (default off).

/// The environment gates that control the image SRD pitch, bundled as owned
/// values because a `no_std` crate cannot read the environment. The C reads
/// each gate separately at the point of use. The bundle keeps the same
/// independent values. [`image_srd_pitch`] reads the four pitch gates, and the
/// image SRD encoder additionally reads [`SrdPitchGates::srd_pitch_pow2`].
///
/// `Default` mirrors the C shipped default: `LG1XX_PITCH_UNIFY` unset means
/// unify on and the rest unset means off, so `SrdPitchGates::default()`
/// reproduces a C binary with no environment set. A caller testing a gate sets
/// that gate explicitly.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the five bools mirror five independent C env gates, each read with its own getenv call, so they cannot collapse into one enum without losing the independent gating"
)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SrdPitchGates {
    /// `LG1XX_SRD_PITCH_POW2`, on only when the value starts with `1`, default
    /// off. C: `lg1xx_state_map.c:367` `lg1xx_srd_pitch_pow2`.
    pub srd_pitch_pow2: bool,
    /// `LG1XX_PITCH_UNIFY`, on unless the value starts with `0`, default on.
    /// C: `lg1xx_state_map.c:186` `lg1xx_pitch_unify_enabled`.
    pub pitch_unify: bool,
    /// `LG1XX_PITCH_MIN64`, the `lg1xx_env_truthy` rule, default off. C:
    /// `lg1xx_state_map.c:204`.
    pub pitch_min64: bool,
    /// `LG1XX_SRD_PITCH_ALIGN`, the `lg1xx_env_truthy` rule, default off. C:
    /// `lg1xx_state_map.c:176`.
    pub srd_pitch_align: bool,
    /// `LG1XX_PAD_256`, the `lg1xx_env_truthy` rule, default off. C:
    /// `lg1xx_state_map.c:177`.
    pub pad_256: bool,
}

impl Default for SrdPitchGates {
    /// The C shipped default: unify on, the rest off, matching a C binary with
    /// no environment set. C: `lg1xx_state_map.c:186` `lg1xx_pitch_unify_enabled`
    /// returns true when `LG1XX_PITCH_UNIFY` is unset, and the other gates are
    /// off when unset.
    fn default() -> Self {
        Self {
            srd_pitch_pow2: false,
            pitch_unify: true,
            pitch_min64: false,
            srd_pitch_align: false,
            pad_256: false,
        }
    }
}

/// The next power of two at least `v`, capped at 0x8000, masked to 16 bits.
/// C: `lg1xx_state_map.c:2099` `lg1xx_next_pow2_16`. T-SIZE-DERIVE: the single
/// owner of the width-to-pow2 expression, `next_pow2(max(w,h))` refuted by the
/// portrait 256x640 case (C `lg1xx_state_map.c:2096-2097`). The closed anchors are
/// 256 to 256, 512 to 512, 210 to 256, 640 to 1024, 800 to 1024 and 1920 to
/// 2048 (C `lg1xx_state_map.c:172` and `:193`).
#[must_use]
pub(crate) fn next_pow2_16(v: u32) -> u32 {
    let mut p: u32 = 1;
    while p < v && p < 0x8000 {
        p <<= 1;
    }
    p & 0xffff
}

/// The unified pitch in elements, `next_pow2_16(width)` floored at 16 elements,
/// or 64 when `min64` is set, then masked to 14 bits. C:
/// `lg1xx_state_map.c:197` `lg1xx_pitch_pow2_el`. T-PITCH-POW2: the default-on
/// unify arm shares this expression with the BO stride. DIVERGE-3: the closed
/// pitch floor is 64 elements (1x1, 2x2 and 64x64 measured pitch 64, and
/// `ALIGN(W,256)=256` refuted by 64x64), gated by `LG1XX_PITCH_MIN64`, which
/// uses the `lg1xx_env_truthy` rule.
#[must_use]
pub(crate) fn pitch_pow2_el(width: u32, min64: bool) -> u32 {
    let mut pe = next_pow2_16(width);
    let pitch_min = if min64 { 64 } else { 16 };
    if pe < pitch_min {
        pe = pitch_min;
    }
    pe & 0x3fff
}

/// The image SRD pitch in elements, the single source of the image SRD word4
/// pitch. C: `lg1xx_state_map.c:168` `lg1xx_image_srd_pitch`. The C requires the
/// tiling detile to share it (`lg1xx_state_map.c:165`), so the SRD and the
/// detile cannot disagree on the row pitch.
/// T-TILED-read-pitchfix: with `gates.pitch_unify` (the default) the result is
/// `pitch_pow2_el(width)`, the same expression as the BO stride. T-PAD-256:
/// with `gates.srd_pitch_align` or `gates.pad_256` the width-derived value is
/// rounded up to 256. The two align gates use the `lg1xx_env_truthy` rule.
/// Without unify and without align the result is the masked width, which is the
/// old un-padded behaviour. `gates.srd_pitch_pow2` is read by the encoder, not
/// here.
#[must_use]
pub fn image_srd_pitch(width: u32, gates: SrdPitchGates) -> u32 {
    let mut pe = width & 0x3fff;
    if gates.pitch_unify {
        return pitch_pow2_el(width, gates.pitch_min64);
    }
    if gates.srd_pitch_align || gates.pad_256 {
        pe = (pe + 255) & !0x00ff;
    }
    pe
}

/// The unified pitch in elements, preferring the real stride. C:
/// `lg1xx_state_map.c:215` `lg1xx_pitch_uni_el`. T-PITCH-UNIFY: with a non-zero
/// `stride_bytes` the result is `stride_bytes / 4` masked to 14 bits, the real
/// BO or resource stride in elements, so the GPU, CPU and BO strides cannot
/// decouple. With a zero stride it falls back to `pitch_pow2_el`, the
/// width-derived pitch, taking the resolved `min64` gate because the C reads
/// `LG1XX_PITCH_MIN64` inside `lg1xx_pitch_pow2_el` rather than taking it as a
/// parameter.
#[must_use]
pub fn pitch_uni_el(width: u32, stride_bytes: u32, min64: bool) -> u32 {
    if stride_bytes != 0 {
        return (stride_bytes / 4) & 0x3fff;
    }
    pitch_pow2_el(width, min64)
}

/// The closed-anchor pitch in elements, `max(64, next_pow2(width))` masked to
/// 14 bits. C: `lg1xx_state_map.c:374` `lg1xx_closed_pitch_el_arg`. This is the
/// P-SRD-FIELDS P2 anchor behind the `LG1XX_SRD_PITCH_POW2` gate (default off):
/// `pitch_el = max(64, next_pow2(width))`, GOV-0357 section 2, with the closed
/// anchors 1 to 64, 210 to 256, 640 to 1024, 800 to 1024 and 1920 to 2048. It
/// differs from [`pitch_pow2_el`] in the floor (64, not 16) and in masking to
/// 14 bits without the 16-bit intermediate, so it is its own function.
#[must_use]
pub(crate) fn closed_pitch_el_arg(width: u32) -> u32 {
    let mut pe: u32 = 1;
    while pe < width && pe < 0x8000 {
        pe <<= 1;
    }
    if pe < 64 {
        pe = 64;
    }
    pe & 0x3fff
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `next_pow2_16` returns the next power of two, capped at 0x8000.
    #[test]
    fn next_pow2_16_returns_the_capped_power_of_two() {
        assert_eq!(next_pow2_16(1), 1);
        assert_eq!(next_pow2_16(210), 256);
        assert_eq!(next_pow2_16(256), 256);
        assert_eq!(next_pow2_16(640), 1024);
        assert_eq!(next_pow2_16(1920), 2048);
        assert_eq!(next_pow2_16(0x8001), 0x8000);
    }

    /// `pitch_pow2_el` floors at 16 elements by default and 64 with `min64`.
    #[test]
    fn pitch_pow2_el_floors_at_sixteen_or_sixty_four() {
        // width 4 -> next_pow2_16 is 4, floored up to 16.
        assert_eq!(pitch_pow2_el(4, false), 16);
        // width 4 with min64 floors up to 64.
        assert_eq!(pitch_pow2_el(4, true), 64);
        // width 210 -> 256, above both floors.
        assert_eq!(pitch_pow2_el(210, false), 256);
        assert_eq!(pitch_pow2_el(210, true), 256);
    }

    /// `image_srd_pitch` returns the unified pow2 by default and the masked
    /// width without unify, and rounds up to 256 with align or pad256.
    #[test]
    fn image_srd_pitch_follows_the_unify_and_align_gates() {
        let gates = |unify: bool, min64: bool, align: bool, pad256: bool| SrdPitchGates {
            pitch_unify: unify,
            pitch_min64: min64,
            srd_pitch_align: align,
            pad_256: pad256,
            ..SrdPitchGates::default()
        };
        // Default (unify on): 210 -> 256.
        assert_eq!(image_srd_pitch(210, gates(true, false, false, false)), 256);
        // Unify off, no align: the masked width, 210.
        assert_eq!(image_srd_pitch(210, gates(false, false, false, false)), 210);
        // Unify off, align on: round 210 up to 256.
        assert_eq!(image_srd_pitch(210, gates(false, false, true, false)), 256);
        // Unify off, pad256 on: round 210 up to 256.
        assert_eq!(image_srd_pitch(210, gates(false, false, false, true)), 256);
        // Unify off, min64 has no effect because pitch_pow2_el is not reached.
        assert_eq!(image_srd_pitch(210, gates(false, true, false, false)), 210);
    }

    /// `closed_pitch_el_arg` floors at 64 and masks to 14 bits.
    #[test]
    fn closed_pitch_el_arg_floors_at_sixty_four() {
        // width 1 -> next_pow2 is 1, floored up to 64.
        assert_eq!(closed_pitch_el_arg(1), 64);
        // width 210 -> 256.
        assert_eq!(closed_pitch_el_arg(210), 256);
        // width 640 -> 1024.
        assert_eq!(closed_pitch_el_arg(640), 1024);
    }

    /// `pitch_uni_el` prefers the real stride and falls back to the width-derived
    /// pitch when the stride is zero. C: `lg1xx_state_map.c:215`.
    #[test]
    fn pitch_uni_el_prefers_the_stride_and_falls_back() {
        // Non-zero stride: stride_bytes / 4 masked to 14 bits. stride 512 -> 128,
        // which differs from the width-210 fallback 256, so the stride arm is pinned.
        assert_eq!(pitch_uni_el(210, 512, false), 128);
        // A stride that is not a multiple of 4 truncates, matching the C division.
        // stride 1026 -> 1026 / 4 = 256 truncated, masked 256.
        assert_eq!(pitch_uni_el(210, 1026, false), 256);
        // The stride mask is 14 bits. stride 0x10000 -> pitch 0x4000, bit 14,
        // masked to 0 by 0x3fff but not by 0x7fff, so the mask width is pinned.
        assert_eq!(pitch_uni_el(210, 0x10000, false), 0);
        // A stride above bit 16 also masks to 0. stride 0x40000 -> 0x10000, masked 0.
        assert_eq!(pitch_uni_el(210, 0x40000, false), 0);
        // Zero stride: fall back to pitch_pow2_el. width 210 -> 256 with min64 off.
        assert_eq!(pitch_uni_el(210, 0, false), 256);
        // The fallback mask is 14 bits. width 0x4000 -> pitch 0x4000, bit 14,
        // masked to 0 by 0x3fff but not by 0x7fff, so the fallback mask is pinned.
        assert_eq!(pitch_uni_el(0x4000, 0, false), 0);
        // Zero stride with min64 floors width 4 up to 64.
        assert_eq!(pitch_uni_el(4, 0, true), 64);
        // Zero stride with min64 off floors width 4 up to 16.
        assert_eq!(pitch_uni_el(4, 0, false), 16);
    }

    /// `Default` mirrors the C shipped default: unify on, the rest off, so a
    /// caller reproducing the production behaviour gets the C default. C:
    /// `lg1xx_state_map.c:186` `lg1xx_pitch_unify_enabled` returns true when
    /// `LG1XX_PITCH_UNIFY` is unset, the other gates are off when unset.
    #[test]
    fn default_matches_the_c_shipped_default() {
        let d = SrdPitchGates::default();
        assert!(d.pitch_unify);
        assert!(!d.srd_pitch_pow2);
        assert!(!d.pitch_min64);
        assert!(!d.srd_pitch_align);
        assert!(!d.pad_256);
    }
}
