//! The tiling family: the tile permutation and tile address the readback detile
//! and the present path share. The C makes the tile addressing a single source
//! (C `lg1xx_state_map.c:304`), so the detile and the present path cannot
//! disagree on the tile layout.
//!
//! Each function ports a C helper from `lg1xx_state_map.c`, cited by source
//! line, and mirrors its arithmetic exactly. The C reads its environment gates
//! with `getenv`, which a `no_std` crate cannot do, so every gate is an explicit
//! parameter and the differential harness drives both sides from one value.
//!
//! The two swap knobs `lg1xx_tile_xy_swap` and `lg1xx_tile_macro_swap` use the
//! `lg1xx_env_truthy` rule (non-empty and not starting with `0`, default off),
//! and `lg1xx_tile_unify` is a string gate whose unset and unknown values mean
//! present. The trace helper `lg1xx_tile_perm_trace` has no `no_std` stderr
//! sink, so it is deferred, the `lg1xx-compiler-core` precedent for a diagnostic
//! without a sink. It does not affect the return values ported here.
//!
//! The readback detile buffer functions [`detile_rgba8`] and [`detile_rgba8_pitch`]
//! are the consumers of this tile addressing, so they live here.

use crate::pitch::{SrdPitchGates, image_srd_pitch};

/// The tile-permutation unification gate, the resolved value of
/// `LG1XX_TILE_PERM_UNIFY`. C: `lg1xx_state_map.c:243` `lg1xx_tile_unify`. The
/// C maps the string `present` to 1, `readback` to 2 and `off` to 3, and any
/// other or unset value to 1 (present, the 2x2 sub-block order). T-TILE-PERM-
/// RDB2X2: the default is present, so the readback side ships in the same order
/// as the present side. The Rust side takes the resolved value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TileUnify {
    /// Present: both detile paths use the 2x2 sub-block (lsx) order. C value 1,
    /// the default. C: `lg1xx_state_map.c:255` and `:258`.
    Present,
    /// Readback: both paths use the row-major order. C value 2. C:
    /// `lg1xx_state_map.c:251`.
    Readback,
    /// Off: the old un-unified semantics, the readback detile in row-major while
    /// the present path stays in the 2x2 sub-block order. C value 3. C:
    /// `lg1xx_state_map.c:253`.
    Off,
}

impl TileUnify {
    /// The C environment string for this gate value, so the differential harness
    /// can drive `LG1XX_TILE_PERM_UNIFY` from the same value the Rust side takes.
    /// It mirrors the C `strcmp` mapping. C: `lg1xx_state_map.c:250-256`.
    #[must_use]
    pub fn c_value(self) -> &'static str {
        match self {
            TileUnify::Present => "present",
            TileUnify::Readback => "readback",
            TileUnify::Off => "off",
        }
    }
}

/// The environment gates that control the tile addressing, bundled as owned
/// values because a `no_std` crate cannot read the environment. The C reads each
/// gate separately at the point of use. The bundle keeps the same independent
/// values. [`tile_perm`] and [`tile_perm_linear`] read [`TileGates::unify`] and
/// [`TileGates::xy_swap`], and [`tile_addr`] additionally reads
/// [`TileGates::macro_swap`].
///
/// `Default` mirrors the C shipped default: both swap knobs unset mean off, and
/// `LG1XX_TILE_PERM_UNIFY` unset means present, so `TileGates::default()`
/// reproduces a C binary with no environment set. A caller testing a gate sets
/// that gate explicitly.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TileGates {
    /// `LG1XX_TILE_XY_SWAP`, the `lg1xx_env_truthy` rule, default off. It swaps
    /// the x and y bit roles inside the 4x4 tile permutation. C:
    /// `lg1xx_state_map.c:225` `lg1xx_tile_xy_swap`.
    pub xy_swap: bool,
    /// `LG1XX_TILE_MACRO_SWAP`, the `lg1xx_env_truthy` rule, default off. It
    /// swaps the roles of the tile band and the tile column. C:
    /// `lg1xx_state_map.c:231` `lg1xx_tile_macro_swap`.
    pub macro_swap: bool,
    /// `LG1XX_TILE_PERM_UNIFY`, a string gate, default present. C:
    /// `lg1xx_state_map.c:243` `lg1xx_tile_unify`.
    pub unify: TileUnify,
}

impl Default for TileGates {
    /// The C shipped default: both swap knobs off and the unification present,
    /// matching a C binary with no environment set. C: `lg1xx_state_map.c:225`,
    /// `:231` and `:243`. The two knobs are off when unset through
    /// `lg1xx_env_truthy`, and `lg1xx_tile_unify` returns 1 (present) when
    /// unset.
    fn default() -> Self {
        Self {
            xy_swap: false,
            macro_swap: false,
            unify: TileUnify::Present,
        }
    }
}

/// The present (2x2 sub-block) tile-in order, the index 0 to 15. C:
/// `lg1xx_state_map.c:263` `lg1xx_tile_perm_present_idx`. T-TILE-PERM-UNIFY:
/// with `xy_swap` the x and y bit roles are exchanged, otherwise the y bits lead.
/// The result interleaves the two low bits of y and of x into a 4-bit index.
#[must_use]
pub(crate) fn tile_perm_present_idx(x: u32, y: u32, xy_swap: bool) -> u32 {
    if xy_swap {
        ((x & 2) << 2) | ((y & 2) << 1) | ((x & 1) << 1) | (y & 1)
    } else {
        ((y & 2) << 2) | ((x & 2) << 1) | ((y & 1) << 1) | (x & 1)
    }
}

/// The readback (row-major) tile-in order, the index 0 to 15. C:
/// `lg1xx_state_map.c:272` `lg1xx_tile_perm_readback_idx`. T-TILE-PERM-UNIFY:
/// with `xy_swap` the x and y roles are exchanged, otherwise the row-major
/// `(y & 3) * 4 + (x & 3)`.
#[must_use]
pub(crate) fn tile_perm_readback_idx(x: u32, y: u32, xy_swap: bool) -> u32 {
    if xy_swap {
        (x & 3) * 4 + (y & 3)
    } else {
        (y & 3) * 4 + (x & 3)
    }
}

/// The present-path tile-in index, the unified permutation. C:
/// `lg1xx_state_map.c:280` `lg1xx_tile_perm`. T-TILE-PERM-UNIFY: with
/// `gates.unify` readback the row-major order, and with present or off the
/// 2x2 sub-block order, so only readback selects the readback index here. The
/// `off` arm keeps the old un-unified semantics, which already returned present.
#[must_use]
pub fn tile_perm(x: u32, y: u32, gates: TileGates) -> u32 {
    match gates.unify {
        TileUnify::Readback => tile_perm_readback_idx(x, y, gates.xy_swap),
        TileUnify::Present | TileUnify::Off => tile_perm_present_idx(x, y, gates.xy_swap),
    }
}

/// The linear tile-in index, the readback-detile permutation. C:
/// `lg1xx_state_map.c:293` `lg1xx_tile_perm_linear`. T-TILE-PERM-RDB2X2: with
/// `gates.unify` readback or off the row-major order, and with present the 2x2
/// sub-block order. At `off` this function returns the readback order while
/// [`tile_perm`] returns the present order, so the two differ at that gate.
#[must_use]
pub fn tile_perm_linear(x: u32, y: u32, gates: TileGates) -> u32 {
    match gates.unify {
        TileUnify::Readback | TileUnify::Off => tile_perm_readback_idx(x, y, gates.xy_swap),
        TileUnify::Present => tile_perm_present_idx(x, y, gates.xy_swap),
    }
}

/// The unified tile address in bytes. C: `lg1xx_state_map.c:306`
/// `lg1xx_tile_addr`. T-TILE-PERM-SWAP: `linear_order` selects the tile-in order
/// (`true` uses [`tile_perm_linear`], `false` uses [`tile_perm`]), and
/// `gates.macro_swap` exchanges the tile band and the tile column. The result is
/// `by * band_pitch + bx * 64 + p * 4`, where `bx = x >> 2` and `by = y >> 2`,
/// computed in 64-bit so the band offset cannot overflow a `u32`.
#[must_use]
pub fn tile_addr(x: u32, y: u32, band_pitch: u32, linear_order: bool, gates: TileGates) -> u64 {
    let mut bx = x >> 2;
    let mut by = y >> 2;
    let p = if linear_order {
        tile_perm_linear(x, y, gates)
    } else {
        tile_perm(x, y, gates)
    };
    if gates.macro_swap {
        core::mem::swap(&mut bx, &mut by);
    }
    u64::from(by) * u64::from(band_pitch) + u64::from(bx) * 64 + u64::from(p) * 4
}

/// Detile a tiled RGBA8 readback buffer into a linear buffer with an explicit
/// pitch. C: `lg1xx_state_map.c:337` `lg1xx_detile_rgba8_pitch`.
/// T-TILED-read-pitchfix: the band pitch is `16 * pitch_el` and every pixel reads
/// through [`tile_addr`] in the linear order, so the readback shares the tile
/// layout of the present path. The C rejects a null src or dst, a zero width or
/// height, a width that is not a multiple of four and a zero pitch. A slice is
/// never null, so the two null arms are carried by the slice type, and an empty
/// src is caught by the read-bounds check. The C takes `src_bytes` as a separate
/// argument, which the src slice length carries here. The guard only requires
/// `P * bands` bytes, but a band pitch smaller than the width lets a tile address
/// inside the last band pass that bound, so the C reads past `src_bytes` there
/// while the slice read panics. The caller must supply a src that holds the
/// largest tile address. The guard bounds it when `pitch_el >= w` and the macro
/// swap is off. With the swap on, [`tile_addr`] takes the band index from the
/// width, so a wide geometry runs past the bound even when `pitch_el >= w`. The
/// production derived path takes its pitch from `image_srd_pitch`, which is at
/// least the width under the unify default for widths up to `0x2000` and masks to
/// zero above that, where this function rejects the zero pitch, so the production
/// path is safe either way. The C also trusts the caller to supply `w * h * 4` bytes of
/// dst and never checks its size, so a smaller dst slice panics where the C writes
/// past it. The C `unsigned` band
/// pitch and band count wrap like the `u32` arithmetic here. The one-time trace
/// helper `lg1xx_tile_perm_trace` is deferred, the `lg1xx-compiler-core`
/// precedent for a diagnostic without a `no_std` stderr sink, and it does not
/// change the result.
#[must_use]
pub fn detile_rgba8_pitch(
    src: &[u8],
    w: u32,
    h: u32,
    pitch_el: u32,
    dst: &mut [u8],
    tile: TileGates,
) -> bool {
    if w == 0 || h == 0 || (w & 3) != 0 || pitch_el == 0 {
        return false;
    }
    let p: u32 = pitch_el.wrapping_mul(16);
    let bands: u32 = (h.wrapping_add(3)) >> 2;
    // INFALLIBLE: a usize is at most 64 bits wide, so the src length fits a u64.
    let src_bytes = u64::try_from(src.len()).unwrap_or(u64::MAX);
    if u64::from(p) * u64::from(bands) > src_bytes {
        return false;
    }
    for y in 0..h {
        for x in 0..w {
            let a = tile_addr(x, y, p, true, tile);
            // The C computes the offset in uint64_t, which wraps, so the port wraps.
            let off = u64::from(y)
                .wrapping_mul(u64::from(w))
                .wrapping_add(u64::from(x))
                .wrapping_mul(4);
            // INFALLIBLE: every target this crate builds for has a 64-bit usize,
            // so a u64 tile address and dst offset always convert.
            let src_at = usize::try_from(a).unwrap_or(usize::MAX);
            let dst_at = usize::try_from(off).unwrap_or(usize::MAX);
            dst[dst_at..dst_at + 4].copy_from_slice(&src[src_at..src_at + 4]);
        }
    }
    true
}

/// Detile a tiled RGBA8 readback buffer into a linear buffer, deriving the pitch
/// from the width. C: `lg1xx_state_map.c:330` `lg1xx_detile_rgba8`. It forwards to
/// [`detile_rgba8_pitch`] with `pitch_el = image_srd_pitch(w)`, the same pitch the
/// image SRD uses, so the SRD and the detile cannot disagree on the row pitch.
/// The gates are the pitch gates for the derived pitch and the tile gates for the
/// addressing.
#[must_use]
pub fn detile_rgba8(
    src: &[u8],
    w: u32,
    h: u32,
    dst: &mut [u8],
    srd: SrdPitchGates,
    tile: TileGates,
) -> bool {
    detile_rgba8_pitch(src, w, h, image_srd_pitch(w, srd), dst, tile)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `tile_perm_present_idx` interleaves the low bits and exchanges them with
    /// `xy_swap`. C: `lg1xx_state_map.c:263`.
    #[test]
    fn tile_perm_present_idx_interleaves_and_swaps() {
        // x=0, y=0 is the identity for both.
        assert_eq!(tile_perm_present_idx(0, 0, false), 0);
        assert_eq!(tile_perm_present_idx(0, 0, true), 0);
        // x=1, y=0: normal puts the x bit at index 1, xy_swap at index 2.
        assert_eq!(tile_perm_present_idx(1, 0, false), 1);
        assert_eq!(tile_perm_present_idx(1, 0, true), 2);
        // x=0, y=1: the mirror of the pair above.
        assert_eq!(tile_perm_present_idx(0, 1, false), 2);
        assert_eq!(tile_perm_present_idx(0, 1, true), 1);
        // x=2, y=0: the second bit, normal at index 4, xy_swap at index 8.
        assert_eq!(tile_perm_present_idx(2, 0, false), 4);
        assert_eq!(tile_perm_present_idx(2, 0, true), 8);
        // x=3, y=3 fills all four bits, so both orders give 15.
        assert_eq!(tile_perm_present_idx(3, 3, false), 15);
        assert_eq!(tile_perm_present_idx(3, 3, true), 15);
    }

    /// `tile_perm_readback_idx` is row-major and transposes with `xy_swap`. C:
    /// `lg1xx_state_map.c:272`.
    #[test]
    fn tile_perm_readback_idx_is_row_major_and_transposes() {
        assert_eq!(tile_perm_readback_idx(0, 0, false), 0);
        assert_eq!(tile_perm_readback_idx(0, 0, true), 0);
        // x=1, y=2: normal (2)*4+1 = 9, xy_swap (1)*4+2 = 6.
        assert_eq!(tile_perm_readback_idx(1, 2, false), 9);
        assert_eq!(tile_perm_readback_idx(1, 2, true), 6);
        // x=1, y=0: normal 1, xy_swap 4.
        assert_eq!(tile_perm_readback_idx(1, 0, false), 1);
        assert_eq!(tile_perm_readback_idx(1, 0, true), 4);
        // x=3, y=3 fills the tile, so both give 15.
        assert_eq!(tile_perm_readback_idx(3, 3, false), 15);
        assert_eq!(tile_perm_readback_idx(3, 3, true), 15);
    }

    /// `tile_perm` selects the readback index only for the readback unification.
    /// C: `lg1xx_state_map.c:280`. The present and off arms both return present.
    #[test]
    fn tile_perm_selects_readback_only_for_readback() {
        let gates = |unify: TileUnify| TileGates {
            unify,
            ..TileGates::default()
        };
        // x=0, y=1: present gives 2, readback gives 4.
        assert_eq!(tile_perm(0, 1, gates(TileUnify::Present)), 2);
        assert_eq!(tile_perm(0, 1, gates(TileUnify::Readback)), 4);
        // Off keeps the old un-unified semantics, which returns present, 2.
        assert_eq!(tile_perm(0, 1, gates(TileUnify::Off)), 2);
    }

    /// `tile_perm_linear` selects the readback index for readback and off, and
    /// differs from `tile_perm` at off. C: `lg1xx_state_map.c:293`.
    #[test]
    fn tile_perm_linear_differs_from_tile_perm_at_off() {
        let gates = |unify: TileUnify| TileGates {
            unify,
            ..TileGates::default()
        };
        // x=0, y=1: present gives 2 for both functions.
        assert_eq!(tile_perm_linear(0, 1, gates(TileUnify::Present)), 2);
        assert_eq!(tile_perm(0, 1, gates(TileUnify::Present)), 2);
        // Readback gives 4 for both.
        assert_eq!(tile_perm_linear(0, 1, gates(TileUnify::Readback)), 4);
        assert_eq!(tile_perm(0, 1, gates(TileUnify::Readback)), 4);
        // Off is the difference: tile_perm_linear gives readback 4, while
        // tile_perm gives present 2. This is the arm the C keeps distinct.
        assert_eq!(tile_perm_linear(0, 1, gates(TileUnify::Off)), 4);
        assert_eq!(tile_perm(0, 1, gates(TileUnify::Off)), 2);
    }

    /// `tile_addr` applies the band and column offsets, the macro swap and the
    /// linear-order choice. C: `lg1xx_state_map.c:306`.
    #[test]
    fn tile_addr_applies_the_macro_swap_and_linear_order() {
        let normal = TileGates::default();
        // x=1, y=5: bx=0, by=1, present index 3. band_pitch 256 gives
        // 1*256 + 0*64 + 3*4 = 268 with the macro swap off.
        assert_eq!(tile_addr(1, 5, 256, false, normal), 268);
        // With the macro swap the band and column exchange: 0*256 + 1*64 + 3*4
        // = 76.
        let macro_swap = TileGates {
            macro_swap: true,
            ..TileGates::default()
        };
        assert_eq!(tile_addr(1, 5, 256, false, macro_swap), 76);
        // At off the linear order takes the readback index (5) while the normal
        // order takes the present index (3): 256 + 0 + 5*4 = 276 versus 268.
        let off = TileGates {
            unify: TileUnify::Off,
            ..TileGates::default()
        };
        assert_eq!(tile_addr(1, 5, 256, false, off), 268);
        assert_eq!(tile_addr(1, 5, 256, true, off), 276);
    }

    /// `Default` mirrors the C shipped default: both swap knobs off and the
    /// unification present. C: `lg1xx_state_map.c:225`, `:231` and `:243`.
    #[test]
    fn default_matches_the_c_shipped_default() {
        let d = TileGates::default();
        assert!(!d.xy_swap);
        assert!(!d.macro_swap);
        assert_eq!(d.unify, TileUnify::Present);
    }

    /// `TileUnify::c_value` mirrors the C `strcmp` mapping. C:
    /// `lg1xx_state_map.c:250-256`.
    #[test]
    fn tile_unify_c_value_matches_the_c_strings() {
        assert_eq!(TileUnify::Present.c_value(), "present");
        assert_eq!(TileUnify::Readback.c_value(), "readback");
        assert_eq!(TileUnify::Off.c_value(), "off");
    }

    /// `detile_rgba8_pitch` rejects the C invalid inputs: a zero width, a zero
    /// height, a width that is not a multiple of four and a zero pitch. C:
    /// `lg1xx_state_map.c:344`.
    #[test]
    fn detile_rgba8_pitch_rejects_invalid_inputs() {
        let src = [0u8; 256];
        let mut dst = [0u8; 64];
        let gates = TileGates::default();
        assert!(!detile_rgba8_pitch(&src, 0, 4, 16, &mut dst, gates));
        assert!(!detile_rgba8_pitch(&src, 4, 0, 16, &mut dst, gates));
        assert!(!detile_rgba8_pitch(&src, 5, 4, 16, &mut dst, gates));
        assert!(!detile_rgba8_pitch(&src, 4, 4, 0, &mut dst, gates));
    }

    /// `detile_rgba8_pitch` rejects a src that cannot hold the tiled read, the C
    /// read-bounds check `P * ceil(h/4) > src_bytes`. C: `lg1xx_state_map.c:348`.
    /// P is 256 and one band needs 256 bytes, so a 64-byte src is too short.
    #[test]
    fn detile_rgba8_pitch_rejects_a_short_src() {
        let src = [0u8; 64];
        let mut dst = [0u8; 64];
        assert!(!detile_rgba8_pitch(
            &src,
            4,
            4,
            16,
            &mut dst,
            TileGates::default()
        ));
    }

    /// On a full 4x4 tile the readback detile is the identity, because the
    /// readback index `(y&3)*4 + (x&3)` equals the linear dst index. C:
    /// `lg1xx_state_map.c:272` and `:352`.
    #[test]
    fn detile_rgba8_pitch_readback_detile_is_the_identity_on_a_full_tile() {
        let mut src = [0u8; 256];
        for (i, byte) in src.iter_mut().enumerate() {
            // INFALLIBLE: the loop index is at most 255, so it fits a u8.
            *byte = u8::try_from(i).unwrap_or(0);
        }
        let mut dst = [0u8; 64];
        let readback = TileGates {
            unify: TileUnify::Readback,
            ..TileGates::default()
        };
        assert!(detile_rgba8_pitch(&src, 4, 4, 16, &mut dst, readback));
        assert_eq!(dst, src[..64]);
    }

    /// The present (default) gate applies the 2x2 sub-block order, not the
    /// identity. C: `lg1xx_state_map.c:263` and `:352`. Pixel x 2, y 0 has the
    /// present index 4, so its output reads src[16..20], while the identity would
    /// read src[8..12].
    #[test]
    fn detile_rgba8_pitch_present_gate_applies_the_sub_block_order() {
        let mut src = [0u8; 256];
        for (i, byte) in src.iter_mut().enumerate() {
            // INFALLIBLE: the loop index is at most 255, so it fits a u8.
            *byte = u8::try_from(i).unwrap_or(0);
        }
        let mut dst = [0u8; 64];
        assert!(detile_rgba8_pitch(
            &src,
            4,
            4,
            16,
            &mut dst,
            TileGates::default()
        ));
        assert_eq!(dst[8..12], src[16..20]);
        assert_ne!(dst[8..12], src[8..12]);
    }

    /// `detile_rgba8` forwards with `pitch_el = image_srd_pitch(w)`, so for w 4
    /// the default pitch gates derive 16 and the result matches the explicit
    /// pitch. A two-band image makes the pitch load-bearing, so a wrong pitch
    /// would change the band offset and the output. C: `lg1xx_state_map.c:333`.
    #[test]
    fn detile_rgba8_forwards_with_the_derived_pitch() {
        let mut src = [0u8; 512];
        for (i, byte) in src.iter_mut().enumerate() {
            // INFALLIBLE: i % 256 is at most 255, so it fits a u8.
            *byte = u8::try_from(i % 256).unwrap_or(0);
        }
        let tile = TileGates {
            unify: TileUnify::Readback,
            ..TileGates::default()
        };
        let mut derived = [0u8; 128];
        let mut explicit = [0u8; 128];
        assert!(detile_rgba8(
            &src,
            4,
            8,
            &mut derived,
            SrdPitchGates::default(),
            tile
        ));
        assert!(detile_rgba8_pitch(&src, 4, 8, 16, &mut explicit, tile));
        assert_eq!(derived, explicit);
        let mut other = [0u8; 128];
        assert!(detile_rgba8_pitch(&src, 4, 8, 8, &mut other, tile));
        assert_ne!(derived, other);
    }
}
