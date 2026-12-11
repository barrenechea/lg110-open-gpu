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
}
