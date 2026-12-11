//! Fuzz target for the readback detile buffer functions, `detile_rgba8_pitch` and
//! `detile_rgba8`. It feeds arbitrary width, height, pitch and gates, sizes the src
//! buffer generously so every tile address the copy loop reads lands inside it under
//! any gate combination, and checks the return value against the validation and
//! read-bounds contract the C mirrors. The src is filled with a fixed pattern so the
//! dst bytes are reproducible.
//!
//! The C read-bounds check only requires `P * bands` bytes counted from the height.
//! Two cases let a tile address past that bound: the macro_swap gate takes the band
//! index from the width, and a band pitch smaller than the width lets a tile address
//! inside the last band pass it. The target gives the src slack to cover the largest
//! address. The differential harness covers the short-src rejection arm. This target
//! explores the validity arm and the gate combinations widely.

#![no_main]

use arbitrary::Arbitrary;
use lg1xx_hw::pitch::{SrdPitchGates, image_srd_pitch};
use lg1xx_hw::tile::{TileGates, TileUnify, detile_rgba8, detile_rgba8_pitch};
use libfuzzer_sys::fuzz_target;

/// The src buffer length the target allocates. Every tile address the copy loop
/// reads stays inside it under any gate combination, so the target exercises the
/// permutation and gate logic without the src running short. The read-bounds check
/// only requires `P * bands` bytes counted from the height, but the macro_swap gate
/// takes the band index from the width, so a wide geometry can pass the check while
/// its band address runs past a src sized to `P * bands`. SRC_LEN covers the
/// largest address any gate reaches. The derived align pitch of 256 drives it.
const SRC_LEN: usize = 1 << 17;

/// One fuzz input: the geometry, the explicit pitch and the eight environment
/// gates the C detile path reads.
#[derive(Debug, Arbitrary)]
struct DetileInput {
    w: u32,
    h: u32,
    pitch_el: u32,
    xy_swap: bool,
    macro_swap: bool,
    unify: u8,
    srd_pow2: bool,
    srd_unify: bool,
    srd_min64: bool,
    srd_align: bool,
    pad256: bool,
}

impl DetileInput {
    /// The tile gates, the unification drawn from the raw byte modulo three.
    fn tile(&self) -> TileGates {
        TileGates {
            xy_swap: self.xy_swap,
            macro_swap: self.macro_swap,
            unify: match self.unify % 3 {
                0 => TileUnify::Present,
                1 => TileUnify::Readback,
                _ => TileUnify::Off,
            },
        }
    }

    /// The pitch gates the width-derived detile reads through `image_srd_pitch`.
    fn srd(&self) -> SrdPitchGates {
        SrdPitchGates {
            srd_pitch_pow2: self.srd_pow2,
            pitch_unify: self.srd_unify,
            pitch_min64: self.srd_min64,
            srd_pitch_align: self.srd_align,
            pad_256: self.pad256,
        }
    }
}

/// The src buffer filled with a fixed deterministic pattern, so the dst bytes are
/// reproducible across fuzz runs.
fn fill_src(len: usize) -> Vec<u8> {
    let mut src = vec![0u8; len];
    for (i, byte) in src.iter_mut().enumerate() {
        // INFALLIBLE: the index is below the length, which is below u32::MAX, so
        // it fits a u32 and the truncated value fits a u8.
        let idx = u32::try_from(i).unwrap_or(u32::MAX);
        *byte = u8::try_from(idx.wrapping_mul(131).wrapping_add(57) & 0xff).unwrap_or(0);
    }
    src
}

fuzz_target!(|data: &[u8]| {
    let Ok(input) = DetileInput::arbitrary(&mut arbitrary::Unstructured::new(data)) else {
        return;
    };
    // Mask the geometry below 128 so the src stays in bounds and the dst stays
    // small. A width, height or pitch of zero takes the rejection arm.
    let w = input.w & 0x7f;
    let h = input.h & 0x7f;
    let pitch_el = input.pitch_el & 0x7f;
    let src = fill_src(SRC_LEN);
    let tile = input.tile();

    let dst_len = usize::try_from(w)
        .unwrap_or(usize::MAX)
        .saturating_mul(usize::try_from(h).unwrap_or(usize::MAX))
        .saturating_mul(4);
    let mut dst = vec![0u8; dst_len];
    let ok = detile_rgba8_pitch(&src, w, h, pitch_el, &mut dst, tile);

    // The return value must match the C contract: false for a zero width or
    // height, a width that is not a multiple of four or a zero pitch, and false
    // when the src cannot hold `P * bands` bytes. With the generous src the bounds
    // arm does not fire, so this pins the validity arm.
    let p = pitch_el.wrapping_mul(16);
    let bands = (h.wrapping_add(3)) >> 2;
    let need = u64::from(p) * u64::from(bands);
    let expected = w != 0
        && h != 0
        && (w & 3) == 0
        && pitch_el != 0
        && need <= u64::try_from(SRC_LEN).unwrap_or(u64::MAX);
    assert_eq!(ok, expected, "w {w} h {h} pitch_el {pitch_el}");

    // The width-derived function must agree with the explicit-pitch function fed
    // the pitch it derives, so the SRD and the detile cannot disagree. For a plain
    // forward this agreement is a tautology, so the next block pins the derived
    // return value against the C contract on its own.
    let derived = image_srd_pitch(w, input.srd());
    let mut derived_dst = vec![0u8; dst_len];
    let derived_ok = detile_rgba8(&src, w, h, &mut derived_dst, input.srd(), tile);
    let mut explicit_dst = vec![0u8; dst_len];
    let explicit_ok = detile_rgba8_pitch(&src, w, h, derived, &mut explicit_dst, tile);
    assert_eq!(derived_ok, explicit_ok);
    assert_eq!(derived_dst, explicit_dst);

    // The derived return value must match the C contract with the derived pitch in
    // place of the explicit one. The src is sized to the largest address the derived
    // align pitch reaches, so the read-bounds arm does not fire here. The
    // differential harness covers that rejection. This pins the validity arm.
    let derived_p = derived.wrapping_mul(16);
    let derived_bands = (h.wrapping_add(3)) >> 2;
    let derived_need = u64::from(derived_p) * u64::from(derived_bands);
    let derived_expected = w != 0
        && h != 0
        && (w & 3) == 0
        && derived != 0
        && derived_need <= u64::try_from(SRC_LEN).unwrap_or(u64::MAX);
    assert_eq!(derived_ok, derived_expected, "derived w {w} h {h}");
});
