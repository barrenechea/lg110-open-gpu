//! Fuzz target for the unified tile address, `tile_addr`. It feeds arbitrary x, y,
//! band pitch, linear order and gates, and checks the address against an
//! independent recomputation of the C formula, so a change to the port that the
//! differential harness misses still fails here.

#![no_main]

use arbitrary::Arbitrary;
use lg1xx_hw::tile::{TileGates, TileUnify, tile_addr};
use libfuzzer_sys::fuzz_target;

/// One fuzz input: the pixel, the band pitch, the linear order and the three gates.
#[derive(Debug, Arbitrary)]
struct TileAddrInput {
    x: u32,
    y: u32,
    band_pitch: u32,
    linear_order: bool,
    xy_swap: bool,
    macro_swap: bool,
    unify: u8,
}

/// The present (2x2 sub-block) index, an independent copy of the C helper.
fn present_idx(x: u32, y: u32, xy_swap: bool) -> u32 {
    if xy_swap {
        ((x & 2) << 2) | ((y & 2) << 1) | ((x & 1) << 1) | (y & 1)
    } else {
        ((y & 2) << 2) | ((x & 2) << 1) | ((y & 1) << 1) | (x & 1)
    }
}

/// The readback (row-major) index, an independent copy of the C helper.
fn readback_idx(x: u32, y: u32, xy_swap: bool) -> u32 {
    if xy_swap {
        (x & 3) * 4 + (y & 3)
    } else {
        (y & 3) * 4 + (x & 3)
    }
}

fuzz_target!(|data: &[u8]| {
    let Ok(input) = TileAddrInput::arbitrary(&mut arbitrary::Unstructured::new(data)) else {
        return;
    };
    let gates = TileGates {
        xy_swap: input.xy_swap,
        macro_swap: input.macro_swap,
        unify: match input.unify % 3 {
            0 => TileUnify::Present,
            1 => TileUnify::Readback,
            _ => TileUnify::Off,
        },
    };
    let addr = tile_addr(
        input.x,
        input.y,
        input.band_pitch,
        input.linear_order,
        gates,
    );

    // The independent recomputation of the C formula, `by * P + bx * 64 + p * 4`,
    // with the linear-order choice and the macro swap applied the same way.
    let mut bx = input.x >> 2;
    let mut by = input.y >> 2;
    let p = if input.linear_order {
        match gates.unify {
            TileUnify::Readback | TileUnify::Off => readback_idx(input.x, input.y, gates.xy_swap),
            TileUnify::Present => present_idx(input.x, input.y, gates.xy_swap),
        }
    } else {
        match gates.unify {
            TileUnify::Readback => readback_idx(input.x, input.y, gates.xy_swap),
            TileUnify::Present | TileUnify::Off => present_idx(input.x, input.y, gates.xy_swap),
        }
    };
    if gates.macro_swap {
        core::mem::swap(&mut bx, &mut by);
    }
    let expected =
        u64::from(by) * u64::from(input.band_pitch) + u64::from(bx) * 64 + u64::from(p) * 4;
    assert_eq!(addr, expected);
});
