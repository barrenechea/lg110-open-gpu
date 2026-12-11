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
