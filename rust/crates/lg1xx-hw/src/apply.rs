//! The state map apply layer: the pure translation from the map input to the
//! 128-slot DRAW state block, plus its slot writers and the float helpers they
//! share.
//!
//! Each function ports a C function from `lg1xx_state.c` or
//! `lg1xx_state_map.c`, cited by source line. The C reads its environment
//! gates with `getenv`, which a `no_std`
//! crate cannot do, so every gate is an explicit parameter and the differential
//! harness drives both sides from one value. The C `unsigned` arithmetic wraps
//! like the `u32` here, and the `u64` arena addition wraps like the C
//! `uint64_t` addition through `wrapping_add`. The u64 to u32 truncations
//! follow the C `(uint32_t)` casts through infallible `try_from` helpers,
//! because the workspace denies `as` casts.
//!
//! `cb_surface` lands here first. `state_map_apply` and the remaining fans land
//! with it (`RUST_PORT.md` 6.3). The `LG1XX_TRACE` fprintf arm of `cb_surface`
//! (C `lg1xx_state_map.c:2179`) is deferred: the crate has no stderr sink, so
//! the trace line has nowhere to go until a sink lands.

use crate::pitch::{next_pow2_16, pitch_uni_el};
use crate::slots::{
    ARENA_DESC_OFF_A, ARENA_DESC_OFF_B_HL, ARENA_DESC_OFF_B_X11, ARENA_DESC_OFF_BASE,
    ARENA_DESC_OFF_C_HL, ARENA_DESC_OFF_C_X11, ARENA_DESC_OFF_D, ARENA_DESC_OFF_E,
    ARENA_DESC_OFF_F_HL, ARENA_DESC_OFF_F_X11, CB_BASE_VA, CB_PITCH_FORMAT, CB_SIZE,
    INITIATOR_1ATTR_VARYING, INITIATOR_2ATTR, INITIATOR_BIT30, INITIATOR_IA_BIT22,
    INITIATOR_PRIM_SHIFT, SLOT_CB_BASE_HI, SLOT_CB_BASE_LO, SLOT_CB_BLEND_ALT32,
    SLOT_CB_BLEND_CTRL, SLOT_CB_SIZE, SLOT_CB_SLICE, SLOT_CB_SRD_HI, SLOT_CB_SRD_LO, SLOT_CLEAR_A,
    SLOT_CLEAR_B, SLOT_CLEAR_G, SLOT_CLEAR_R, SLOT_DESC_A_LO, SLOT_DESC_B_LO, SLOT_DESC_BASE_LO,
    SLOT_DESC_C_LO, SLOT_DESC_D_LO, SLOT_DESC_E_LO, SLOT_DESC_F_LO, SLOT_EVENT1_HEAD,
    SLOT_EVENT1_PARAM, SLOT_EVENT1_VA_LO, SLOT_EVENT1_VALUE, SLOT_EVENT2_EXTRA, SLOT_EVENT2_HEAD,
    SLOT_EVENT2_PARAM, SLOT_EVENT2_VA_LO, SLOT_EVENT2_VALUE, SLOT_GUARDBAND, SLOT_INITIATOR,
    SLOT_MISC24, SLOT_MISC25, SLOT_MISC31, SLOT_MISC38, SLOT_MISC49, SLOT_VERTEX_COUNT,
    SLOT_VIEWPORT, SLOT_VIEWPORT_0, STATE_SLOTS,
};
use crate::srd::cb_srd;
use crate::types::{DrawState, MAX_FS_INPUTS, MapInput, PipeClear, PipeFbCbuf, PipeViewport};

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

/// Zero the slot array and write the captured fixed draw-control, CB surface,
/// event and guard-band defaults. C: `lg1xx_state.c:43`
/// `lg1xx_draw_state_init`. The C memsets the slots then writes the captured
/// values. This re-zeros and writes the same fixed set, so the result does not
/// depend on the prior slot content.
pub fn draw_state_init(s: &mut DrawState) {
    s.slots = [0u32; STATE_SLOTS];
    s.slots[SLOT_INITIATOR] = INITIATOR_BIT30 | (4u32 << INITIATOR_PRIM_SHIFT);
    s.slots[SLOT_VERTEX_COUNT] = 3;
    s.slots[4] = 0x0000_0001;
    s.slots[5] = 0x0000_0003;
    s.slots[8] = 0x0000_0002;
    s.slots[SLOT_CB_BASE_LO] = CB_BASE_VA;
    s.slots[SLOT_CB_BASE_HI] = 0;
    s.slots[SLOT_CB_SLICE] = 0;
    s.slots[SLOT_VIEWPORT] = CB_PITCH_FORMAT;
    s.slots[SLOT_CB_SIZE] = CB_SIZE;
    s.slots[27] = 0x3f80_0000;
    s.slots[30] = 0x3f80_0000;
    s.slots[31] = 0x8000_0000;
    s.slots[SLOT_EVENT1_HEAD] = 0x0000_0410;
    s.slots[SLOT_EVENT1_PARAM] = 0x0048_0401;
    s.slots[SLOT_EVENT1_VALUE] = 0x5a5a_5000;
    s.slots[SLOT_EVENT2_HEAD] = 0x0000_1810;
    s.slots[SLOT_EVENT2_PARAM] = 0x003c_0202;
    s.slots[SLOT_EVENT2_EXTRA] = 0x0001_0001;
    s.slots[SLOT_EVENT2_VALUE] = 0x5a5a_5000;
    s.slots[SLOT_GUARDBAND] = 0xffc0_0000;
    s.slots[SLOT_GUARDBAND + 1] = 0xffc0_0000;
    s.slots[SLOT_GUARDBAND + 2] = 0x7f80_0000;
    s.slots[SLOT_GUARDBAND + 3] = 0x7f80_0000;
    s.slots[SLOT_GUARDBAND + 4] = 0x3f80_0000;
    s.slots[SLOT_GUARDBAND + 5] = 0x3f80_0000;
    s.slots[SLOT_GUARDBAND + 6] = 0x0000_0000;
    s.slots[SLOT_GUARDBAND + 7] = 0x3f80_0000;
}

/// Write the packet initiator word from the primitive, the attribute count and
/// the varying flag. C: `lg1xx_state.c:85` `lg1xx_draw_state_set_initiator`.
/// Two or more attributes set the `INITIATOR_2ATTR` field, and
/// `clear_ia_bit22` (the C `LG1XX_TEST_CLEAR_IA_BIT22` gate) clears its bit 22
/// implicit-fetch trigger. Fewer attributes with a varying flag set
/// `INITIATOR_1ATTR_VARYING`.
pub fn set_initiator(
    s: &mut DrawState,
    prim: u32,
    num_attrs: u32,
    varying: u32,
    clear_ia_bit22: bool,
) {
    let mut v = INITIATOR_BIT30 | (prim << INITIATOR_PRIM_SHIFT);
    if num_attrs >= 2 {
        let mut attr = INITIATOR_2ATTR;
        if clear_ia_bit22 {
            attr &= !INITIATOR_IA_BIT22;
        }
        v |= attr;
    } else if varying != 0 {
        v |= INITIATOR_1ATTR_VARYING;
    }
    s.slots[SLOT_INITIATOR] = v;
}

/// Write the vertex count to slot 2. C: `lg1xx_state.c:106`
/// `lg1xx_draw_state_set_vertex_count`.
pub fn set_vertex_count(s: &mut DrawState, n: u32) {
    s.slots[SLOT_VERTEX_COUNT] = n;
}

/// Convert a u32 slot index to the usize the slot array is indexed by. The C
/// indexes its 128-slot array with `unsigned`, so every computed index reaching
/// here is a u32 before this conversion.
fn slot_idx(x: u32) -> usize {
    // INFALLIBLE: every target this crate builds for has a 64-bit usize, so a
    // u32 slot index always converts.
    usize::try_from(x).unwrap_or(usize::MAX)
}

/// Write a 64-bit VA as a low and high dword pair at `lo_slot` and
/// `lo_slot + 1`. C: `lg1xx_state.c:124` `lg1xx_draw_state_set_va`.
pub fn set_va(s: &mut DrawState, lo_slot: usize, va: u64) {
    // INFALLIBLE: both halves of a u64 fit in a u32.
    s.slots[lo_slot] = u32::try_from(va & 0xffff_ffff).unwrap_or(u32::MAX);
    s.slots[lo_slot + 1] = u32::try_from(va >> 32).unwrap_or(u32::MAX);
}

/// Write the VS and FS event VAs when each is non-zero. C: `lg1xx_state.c:149`
/// `lg1xx_draw_state_set_event_va`. A zero VA leaves the slot at its captured
/// default.
pub fn set_event_va(s: &mut DrawState, va1: u64, va2: u64) {
    if va1 != 0 {
        set_va(s, SLOT_EVENT1_VA_LO, va1);
    }
    if va2 != 0 {
        set_va(s, SLOT_EVENT2_VA_LO, va2);
    }
}

/// Apply the §20-validated X11 surface patches for a bound render surface. C:
/// `lg1xx_state.c:159` `lg1xx_draw_state_set_x11_patches`. It writes the CB
/// SRD base and the fixed format, the slot 20 CB base 0x30800000, the
/// misc 24/25/31 and the blend control base 0x78000000, the 256/128 viewport
/// and the -1.0 / 0.0078125 guard band. It does not write slot 38 or 49, the
/// caller re-derives those from the bound surface through `cb_surface`.
pub fn set_x11_patches(s: &mut DrawState, cb_va: u64) {
    set_va(s, SLOT_CB_SRD_LO, cb_va);
    s.slots[SLOT_CB_SRD_HI] = 0x00c6_0001;
    s.slots[SLOT_CB_BASE_LO] = 0x3080_0000;
    s.slots[SLOT_MISC24] = 0x0100_0000;
    s.slots[SLOT_MISC25] = 0x0100_0000;
    s.slots[SLOT_MISC31] = 0xc300_0000;
    s.slots[SLOT_CB_BLEND_CTRL] = 0x7800_0000;
    s.slots[SLOT_VIEWPORT_0] = 0x4380_0000;
    s.slots[SLOT_VIEWPORT_0 + 1] = 0x4380_0000;
    s.slots[SLOT_VIEWPORT_0 + 2] = 0x4300_0000;
    s.slots[SLOT_VIEWPORT_0 + 3] = 0x4300_0000;
    s.slots[SLOT_GUARDBAND] = 0xbf80_0000;
    s.slots[SLOT_GUARDBAND + 1] = 0xbf80_0000;
    s.slots[SLOT_GUARDBAND + 2] = 0x3c00_0000;
    s.slots[SLOT_GUARDBAND + 3] = 0x3c00_0000;
}

/// Write the seven descriptor-table VA pairs from the arena base. C:
/// `lg1xx_state_map.c:838` `apply_desc_table`. The B, C and F offsets differ
/// between the headless capture and the X11 layout (§70), so `x11` selects
/// them. The C apply passes `x11 || in->textured`, so a textured draw uses the
/// X11 B/C/F offsets even without the X11 flag.
pub fn apply_desc_table(s: &mut DrawState, arena_va: u64, x11: bool) {
    let off_b = if x11 {
        ARENA_DESC_OFF_B_X11
    } else {
        ARENA_DESC_OFF_B_HL
    };
    let off_c = if x11 {
        ARENA_DESC_OFF_C_X11
    } else {
        ARENA_DESC_OFF_C_HL
    };
    let off_f = if x11 {
        ARENA_DESC_OFF_F_X11
    } else {
        ARENA_DESC_OFF_F_HL
    };
    set_va(
        s,
        SLOT_DESC_BASE_LO,
        arena_va.wrapping_add(u64::from(ARENA_DESC_OFF_BASE)),
    );
    set_va(
        s,
        SLOT_DESC_A_LO,
        arena_va.wrapping_add(u64::from(ARENA_DESC_OFF_A)),
    );
    set_va(s, SLOT_DESC_B_LO, arena_va.wrapping_add(u64::from(off_b)));
    set_va(s, SLOT_DESC_C_LO, arena_va.wrapping_add(u64::from(off_c)));
    set_va(
        s,
        SLOT_DESC_D_LO,
        arena_va.wrapping_add(u64::from(ARENA_DESC_OFF_D)),
    );
    set_va(
        s,
        SLOT_DESC_E_LO,
        arena_va.wrapping_add(u64::from(ARENA_DESC_OFF_E)),
    );
    set_va(s, SLOT_DESC_F_LO, arena_va.wrapping_add(u64::from(off_f)));
}

/// Write the attribute location table to slots 10/11 and 14..19, one byte per
/// attribute, `attr[i] = i`. C: `lg1xx_state_map.c:903`
/// `lg1xx_state_map_attr_table`. The C casts the slot array to bytes and writes
/// each byte at the address the loop selects, so this writes the little-endian
/// byte at the slot and byte position that address falls in.
/// `attr_table_retired` (the C `LG1XX_ATTR_TABLE_RETIRED` gate) skips the whole
/// writer, and `attr_table_on` (the C `LG1XX_ATTR_TABLE` gate) must be on.
/// The `attr[i] = i` model is refuted by the closed evidence (T-ATTR-TABLE-
/// RETIRED, C `lg1xx_state_map.c:860`): the closed producer walks the FS input
/// list, and these eight slots carry the FS SPI PS-input control map shared
/// with `spi_inputs`.
pub fn attr_table(
    out: &mut DrawState,
    input: &MapInput,
    attr_table_on: bool,
    attr_table_retired: bool,
) {
    if attr_table_retired {
        return;
    }
    if !attr_table_on {
        return;
    }
    let mut n = input.num_attrs;
    if n > 32 {
        n = 32;
    }
    for i in 0..n {
        let byte_addr = if i < 8 { 0x28 + i } else { 0x38 + (i - 8) };
        let dword = slot_idx(byte_addr / 4);
        let shift = (byte_addr % 4) * 8;
        let mask = 0xff << shift;
        out.slots[dword] = (out.slots[dword] & !mask) | (i << shift);
    }
}

/// Pack the per-FS-input SPI map into slots 10/11 and 14..19, one byte per
/// input. C: `lg1xx_state_map.c:942` `lg1xx_state_map_spi_inputs`. It clears
/// the eight target slots then packs each control word from the offset, default
/// and flag fields. The caller gates this on `LG1XX_SPI_INPUT_MAP`. A None or
/// zero-count `fs_inputs` writes nothing and keeps the legacy wire bytes.
pub fn spi_inputs(out: &mut DrawState, input: &MapInput) {
    let Some(fs_inputs) = input.fs_inputs else {
        return;
    };
    if input.num_fs_inputs == 0 {
        return;
    }
    let n = slot_idx(input.num_fs_inputs).min(MAX_FS_INPUTS);
    out.slots[10] = 0;
    out.slots[11] = 0;
    out.slots[14] = 0;
    out.slots[15] = 0;
    out.slots[16] = 0;
    out.slots[17] = 0;
    out.slots[18] = 0;
    out.slots[19] = 0;
    for (i, fi) in fs_inputs.iter().take(n).enumerate() {
        let cntl = (u32::from(fi.param_offset) & 0x3f)
            | ((u32::from(fi.default_val) & 0x3) << 8)
            | (if (fi.flags & 0x1) != 0 { 0x400 } else { 0 })
            | (if (fi.flags & 0x2) != 0 { 0x20000 } else { 0 });
        let byte = (cntl & 0x3f) | ((cntl >> 8) & 0x3) | ((cntl >> 11) & 0xff);
        let slot = if i < 8 { 10 + i / 4 } else { 14 + (i - 8) / 4 };
        let shift = (i % 4) * 8;
        out.slots[slot] |= byte << shift;
    }
}

/// The four viewport transform floats for slots 116..119. C:
/// `lg1xx_state_map.c:760` `lg1xx_state_map_viewport_floats`. UNVERIFIED: the
/// layout is an inference pending a targeted capture, so the formula is not
/// confirmed. The two validated outputs are 256x256 X11 `{256, 256, 128, 128}`
/// and headless `{0, 0, 0, 0}`.
#[must_use]
pub fn viewport_floats(vp: &PipeViewport) -> [u32; 4] {
    [
        f32_bits(vp.scale[0] * 2.0_f32),
        f32_bits(vp.scale[1] * 2.0_f32),
        f32_bits(vp.translate[0]),
        f32_bits(vp.translate[1]),
    ]
}

/// Write a constant-buffer VA to the user-data SGPR slot. C:
/// `lg1xx_state_map.c:779` `lg1xx_state_map_set_user_data`. Shader 0 is the VS
/// at slot 76+i and shader 1 the FS at slot 100+i. The C `start_slot` is the
/// user-data SGPR index in 0..15 (C `lg1xx_state_map.h:387`), which keeps both
/// shader bases inside the 128-slot block.
pub fn set_user_data(s: &mut DrawState, shader: u32, i: u32, va: u64) {
    let lo = if shader == 0 {
        SLOT_DESC_BASE_LO
    } else {
        SLOT_DESC_D_LO
    };
    set_va(s, lo + slot_idx(i), va);
}

/// Write the clear colour to the FS user-data slots 100..103. C:
/// `lg1xx_state_map.c:2034` `lg1xx_state_map_set_clear_color`.
pub fn set_clear_color(s: &mut DrawState, c: &PipeClear) {
    s.slots[SLOT_CLEAR_R] = f32_bits(c.r);
    s.slots[SLOT_CLEAR_G] = f32_bits(c.g);
    s.slots[SLOT_CLEAR_B] = f32_bits(c.b);
    s.slots[SLOT_CLEAR_A] = f32_bits(c.a);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::FsInput;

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
    /// 0x3b5a740e, closed 0x3b5a740d. 210 nearest 0x3c1c09c1, truncated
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

    /// The slot array `draw_state_init` writes: the captured draw-control, CB
    /// surface, event and guard-band defaults over a zeroed block. Built from a
    /// pre-filled garbage state so the zeroing is observable.
    fn init_expectation() -> DrawState {
        let mut want = DrawState::default();
        want.slots[SLOT_INITIATOR] = 0x4000_0400;
        want.slots[SLOT_VERTEX_COUNT] = 3;
        want.slots[4] = 0x0000_0001;
        want.slots[5] = 0x0000_0003;
        want.slots[8] = 0x0000_0002;
        want.slots[SLOT_CB_BASE_LO] = 0x2080_0000;
        want.slots[SLOT_CB_BASE_HI] = 0;
        want.slots[SLOT_CB_SLICE] = 0;
        want.slots[SLOT_VIEWPORT] = 0x0400_ffff;
        want.slots[SLOT_CB_SIZE] = 0x0004_0000;
        want.slots[27] = 0x3f80_0000;
        want.slots[30] = 0x3f80_0000;
        want.slots[31] = 0x8000_0000;
        want.slots[SLOT_EVENT1_HEAD] = 0x0000_0410;
        want.slots[SLOT_EVENT1_PARAM] = 0x0048_0401;
        want.slots[SLOT_EVENT1_VALUE] = 0x5a5a_5000;
        want.slots[SLOT_EVENT2_HEAD] = 0x0000_1810;
        want.slots[SLOT_EVENT2_PARAM] = 0x003c_0202;
        want.slots[SLOT_EVENT2_EXTRA] = 0x0001_0001;
        want.slots[SLOT_EVENT2_VALUE] = 0x5a5a_5000;
        want.slots[SLOT_GUARDBAND] = 0xffc0_0000;
        want.slots[SLOT_GUARDBAND + 1] = 0xffc0_0000;
        want.slots[SLOT_GUARDBAND + 2] = 0x7f80_0000;
        want.slots[SLOT_GUARDBAND + 3] = 0x7f80_0000;
        want.slots[SLOT_GUARDBAND + 4] = 0x3f80_0000;
        want.slots[SLOT_GUARDBAND + 5] = 0x3f80_0000;
        want.slots[SLOT_GUARDBAND + 6] = 0x0000_0000;
        want.slots[SLOT_GUARDBAND + 7] = 0x3f80_0000;
        want
    }

    /// `draw_state_init` zeroes the block and writes the captured defaults.
    #[test]
    fn draw_state_init_writes_the_captured_defaults() {
        let mut got = DrawState::default();
        got.slots.fill(0xdead_beef);
        draw_state_init(&mut got);
        assert_eq!(got, init_expectation());
    }

    /// `set_initiator` packs bit30 and the prim, adds the two-attribute field for
    /// `num_attrs >= 2`, and the one-attribute varying field otherwise. C anchors:
    /// 1 attr 0 varying 0x40000400, 1 attr 1 varying and 2 attr both 0x41010400.
    /// The 2 attr with 0 varying case separates the two-attribute branch from the
    /// varying branch, which the shipped `LG1XX_INITIATOR_2ATTR` and
    /// `LG1XX_INITIATOR_1ATTR_VARYING` (both 0x01010000) otherwise share. The
    /// `LG1XX_TEST_CLEAR_IA_BIT22` arm clears bit22 from the two-attribute field,
    /// which 0x01010000 (bits 24 and 16) does not set, so the arm is a no-op.
    #[test]
    fn set_initiator_packs_the_prim_and_attribute_bits() {
        let mut s = DrawState::default();
        set_initiator(&mut s, 4, 1, 0, false);
        assert_eq!(s.slots[SLOT_INITIATOR], 0x4000_0400);
        set_initiator(&mut s, 4, 1, 1, false);
        assert_eq!(s.slots[SLOT_INITIATOR], 0x4101_0400);
        set_initiator(&mut s, 4, 2, 0, false);
        assert_eq!(s.slots[SLOT_INITIATOR], 0x4101_0400);
        set_initiator(&mut s, 4, 2, 1, false);
        assert_eq!(s.slots[SLOT_INITIATOR], 0x4101_0400);
        set_initiator(&mut s, 4, 2, 1, true);
        assert_eq!(s.slots[SLOT_INITIATOR], 0x4101_0400);
    }

    /// `set_vertex_count` writes the count to slot 2.
    #[test]
    fn set_vertex_count_writes_slot_two() {
        let mut s = DrawState::default();
        set_vertex_count(&mut s, 6);
        assert_eq!(s.slots[SLOT_VERTEX_COUNT], 6);
    }

    /// `set_va` writes the low dword first then the high dword. C anchor:
    /// `0x0000_0001_020d_0000` splits to 0x020d0000 then 0x00000001.
    #[test]
    fn set_va_writes_lo_then_hi() {
        let mut s = DrawState::default();
        set_va(&mut s, SLOT_EVENT1_VA_LO, 0x0001_020d_0000);
        assert_eq!(s.slots[SLOT_EVENT1_VA_LO], 0x020d_0000);
        assert_eq!(s.slots[SLOT_EVENT1_VA_LO + 1], 0x0000_0001);
    }

    /// `set_event_va` writes each event VA only when it is non-zero, leaving the
    /// captured default otherwise. Sentinels on both VA low slots make the zero
    /// arm observable: a zero VA must leave its sentinel untouched.
    #[test]
    fn set_event_va_writes_only_nonzero() {
        // va1 zero leaves its sentinel, va2 non-zero writes.
        let mut s = DrawState::default();
        s.slots[SLOT_EVENT1_VA_LO] = 0x1111_1111;
        s.slots[SLOT_EVENT2_VA_LO] = 0x2222_2222;
        set_event_va(&mut s, 0, 0x0001_020d_0000);
        assert_eq!(s.slots[SLOT_EVENT1_VA_LO], 0x1111_1111);
        assert_eq!(s.slots[SLOT_EVENT2_VA_LO], 0x020d_0000);
        assert_eq!(s.slots[SLOT_EVENT2_VA_LO + 1], 0x0000_0001);

        // va1 non-zero writes, va2 zero leaves its sentinel.
        let mut t = DrawState::default();
        t.slots[SLOT_EVENT1_VA_LO] = 0x3333_3333;
        t.slots[SLOT_EVENT2_VA_LO] = 0x4444_4444;
        set_event_va(&mut t, 0x0000_0001_020d_0000, 0);
        assert_eq!(t.slots[SLOT_EVENT1_VA_LO], 0x020d_0000);
        assert_eq!(t.slots[SLOT_EVENT1_VA_LO + 1], 0x0000_0001);
        assert_eq!(t.slots[SLOT_EVENT2_VA_LO], 0x4444_4444);
    }

    /// `set_x11_patches` writes the §20-validated surface patches: the CB SRD
    /// base and format, slot 20 CB base, misc 24/25/31, blend control base,
    /// the 256/128 viewport and the -1.0 / 0.0078125 guard band.
    #[test]
    fn set_x11_patches_writes_the_validated_surface() {
        let mut s = DrawState::default();
        set_x11_patches(&mut s, 0x0001_020d_0000);
        assert_eq!(s.slots[SLOT_CB_SRD_LO], 0x020d_0000);
        assert_eq!(s.slots[SLOT_CB_SRD_HI], 0x00c6_0001);
        assert_eq!(s.slots[SLOT_CB_BASE_LO], 0x3080_0000);
        assert_eq!(s.slots[SLOT_MISC24], 0x0100_0000);
        assert_eq!(s.slots[SLOT_MISC25], 0x0100_0000);
        assert_eq!(s.slots[SLOT_MISC31], 0xc300_0000);
        assert_eq!(s.slots[SLOT_CB_BLEND_CTRL], 0x7800_0000);
        assert_eq!(s.slots[SLOT_VIEWPORT_0], 0x4380_0000);
        assert_eq!(s.slots[SLOT_VIEWPORT_0 + 1], 0x4380_0000);
        assert_eq!(s.slots[SLOT_VIEWPORT_0 + 2], 0x4300_0000);
        assert_eq!(s.slots[SLOT_VIEWPORT_0 + 3], 0x4300_0000);
        assert_eq!(s.slots[SLOT_GUARDBAND], 0xbf80_0000);
        assert_eq!(s.slots[SLOT_GUARDBAND + 2], 0x3c00_0000);
    }

    /// `apply_desc_table` writes the seven descriptor VAs from the arena base. The
    /// headless B/C/F offsets are 0x1800/0x1700/0x2000 and the X11 offsets
    /// 0x2c00/0x2b00/0x3400. C anchor: arena 0x10000000 headless slot 82
    /// 0x10001800, X11 slot 82 0x10002c00.
    #[test]
    fn apply_desc_table_selects_the_x11_offsets() {
        let mut s = DrawState::default();
        apply_desc_table(&mut s, 0x1000_0000, false);
        assert_eq!(s.slots[SLOT_DESC_BASE_LO], 0x1000_0000);
        assert_eq!(s.slots[SLOT_DESC_A_LO], 0x1000_0100);
        assert_eq!(s.slots[SLOT_DESC_B_LO], 0x1000_1800);
        assert_eq!(s.slots[SLOT_DESC_C_LO], 0x1000_1700);
        assert_eq!(s.slots[SLOT_DESC_D_LO], 0x1000_0080);
        assert_eq!(s.slots[SLOT_DESC_E_LO], 0x1000_0200);
        assert_eq!(s.slots[SLOT_DESC_F_LO], 0x1000_2000);

        let mut x = DrawState::default();
        apply_desc_table(&mut x, 0x1000_0000, true);
        assert_eq!(x.slots[SLOT_DESC_B_LO], 0x1000_2c00);
        assert_eq!(x.slots[SLOT_DESC_C_LO], 0x1000_2b00);
        assert_eq!(x.slots[SLOT_DESC_F_LO], 0x1000_3400);
    }

    /// `apply_desc_table` wraps the arena VA like the C `uint64_t` addition, so
    /// an arena VA near `u64::MAX` wraps instead of panicking in a debug build.
    /// C anchor: `u64::MAX` with the headless B offset 0x1800 wraps to slot 82
    /// 0x000017FF and slot 83 0x00000000.
    #[test]
    fn apply_desc_table_wraps_the_arena_va() {
        let mut s = DrawState::default();
        apply_desc_table(&mut s, u64::MAX, false);
        assert_eq!(s.slots[SLOT_DESC_B_LO], 0x0000_17ff);
        assert_eq!(s.slots[SLOT_DESC_B_LO + 1], 0x0000_0000);
    }

    /// `attr_table` writes `attr[i] = i` as bytes at 0x28+i and 0x38+(i-8). C
    /// anchor: 10 attributes give slot 10 0x03020100, slot 11 0x07060504 and
    /// slot 14 0x0908.
    #[test]
    fn attr_table_writes_identity_bytes_when_on() {
        let input = MapInput {
            num_attrs: 10,
            ..MapInput::default()
        };
        let mut s = DrawState::default();
        attr_table(&mut s, &input, true, false);
        assert_eq!(s.slots[10], 0x0302_0100);
        assert_eq!(s.slots[11], 0x0706_0504);
        assert_eq!(s.slots[14], 0x0000_0908);
    }

    /// `attr_table` writes nothing when the retired gate is on or the table gate
    /// is off, keeping the legacy zero bytes.
    #[test]
    fn attr_table_respects_the_retired_and_off_gates() {
        let input = MapInput {
            num_attrs: 10,
            ..MapInput::default()
        };
        let mut retired = DrawState::default();
        attr_table(&mut retired, &input, true, true);
        assert_eq!(retired.slots[10], 0);
        assert_eq!(retired.slots[11], 0);
        assert_eq!(retired.slots[14], 0);

        let mut off = DrawState::default();
        attr_table(&mut off, &input, false, false);
        assert_eq!(off.slots[10], 0);
        assert_eq!(off.slots[11], 0);
        assert_eq!(off.slots[14], 0);
    }

    /// `spi_inputs` packs one byte per FS input from the offset, default and flag
    /// fields. C anchor: offsets 1,2,4,8,16 pack to slot 10 0x08040201 and slot
    /// 11 0x00000010.
    #[test]
    fn spi_inputs_packs_one_byte_per_input() {
        let mut arr = [FsInput::default(); MAX_FS_INPUTS];
        arr[0].param_offset = 1;
        arr[1].param_offset = 2;
        arr[2].param_offset = 4;
        arr[3].param_offset = 8;
        arr[4].param_offset = 16;
        let input = MapInput {
            fs_inputs: Some(arr),
            num_fs_inputs: 5,
            ..MapInput::default()
        };
        let mut s = DrawState::default();
        spi_inputs(&mut s, &input);
        assert_eq!(s.slots[10], 0x0804_0201);
        assert_eq!(s.slots[11], 0x0000_0010);
    }

    /// `spi_inputs` packs the default-value and pt-sprite-texture fields into the
    /// byte. C anchor: `default_val` 1 packs to byte bit 0, `pt_sprite_tex` packs
    /// to byte bit 6.
    #[test]
    fn spi_inputs_packs_the_default_and_flag_fields() {
        let mut arr = [FsInput::default(); MAX_FS_INPUTS];
        arr[0].default_val = 1;
        arr[1].flags = 0x2;
        let input = MapInput {
            fs_inputs: Some(arr),
            num_fs_inputs: 2,
            ..MapInput::default()
        };
        let mut s = DrawState::default();
        spi_inputs(&mut s, &input);
        assert_eq!(s.slots[10], 0x4001);
    }

    /// `spi_inputs` packs the inputs at index 8 and above into the second group
    /// of slots 14..19. C anchor: inputs 8 to 13 with offsets 8 to 13 pack to
    /// slot 14 0x0B0A0908 and slot 15 0x0D0C, so a `14 + i / 4` error, which
    /// would put them in slots 16 and 17, fails here.
    #[test]
    fn spi_inputs_packs_the_second_slot_group() {
        let mut arr = [FsInput::default(); MAX_FS_INPUTS];
        arr[8].param_offset = 8;
        arr[9].param_offset = 9;
        arr[10].param_offset = 10;
        arr[11].param_offset = 11;
        arr[12].param_offset = 12;
        arr[13].param_offset = 13;
        let input = MapInput {
            fs_inputs: Some(arr),
            num_fs_inputs: 14,
            ..MapInput::default()
        };
        let mut s = DrawState::default();
        spi_inputs(&mut s, &input);
        assert_eq!(s.slots[14], 0x0B0A_0908);
        assert_eq!(s.slots[15], 0x0D0C);
    }

    /// `spi_inputs` writes nothing for a NULL array or a zero count, keeping the
    /// legacy wire bytes.
    #[test]
    fn spi_inputs_writes_nothing_for_null_or_zero_count() {
        let null = MapInput {
            fs_inputs: None,
            num_fs_inputs: 4,
            ..MapInput::default()
        };
        let mut s = DrawState::default();
        s.slots[10] = 0xaaaa_aaaa;
        spi_inputs(&mut s, &null);
        assert_eq!(s.slots[10], 0xaaaa_aaaa);

        let mut arr = [FsInput::default(); MAX_FS_INPUTS];
        arr[0].param_offset = 1;
        let zero = MapInput {
            fs_inputs: Some(arr),
            num_fs_inputs: 0,
            ..MapInput::default()
        };
        let mut s2 = DrawState::default();
        s2.slots[10] = 0xaaaa_aaaa;
        spi_inputs(&mut s2, &zero);
        assert_eq!(s2.slots[10], 0xaaaa_aaaa);
    }

    /// `viewport_floats` returns the four viewport transform floats. The validated
    /// 256x256 X11 anchor (scale 128/128, translate 128/128) gives {256,256,128,
    /// 128}, and the headless zero viewport gives {0,0,0,0}.
    #[test]
    fn viewport_floats_matches_the_validated_anchor() {
        let vp = PipeViewport {
            translate: [128.0, 128.0, 0.0],
            scale: [128.0, 128.0, 1.0],
        };
        assert_eq!(
            viewport_floats(&vp),
            [0x4380_0000, 0x4380_0000, 0x4300_0000, 0x4300_0000]
        );
        let headless = PipeViewport::default();
        assert_eq!(viewport_floats(&headless), [0, 0, 0, 0]);
    }

    /// `set_user_data` writes the constant-buffer VA to the VS slot 76+i or the
    /// FS slot 100+i. C anchor: VS i0 0x00000001020d0000 splits to slot 76
    /// 0x020d0000 and slot 77 0x00000001. FS i2 0xaa writes slot 102 0xaa.
    #[test]
    fn set_user_data_writes_vs_and_fs_slots() {
        let mut s = DrawState::default();
        set_user_data(&mut s, 0, 0, 0x0001_020d_0000);
        assert_eq!(s.slots[SLOT_DESC_BASE_LO], 0x020d_0000);
        assert_eq!(s.slots[SLOT_DESC_BASE_LO + 1], 0x0000_0001);
        set_user_data(&mut s, 1, 2, 0xaa);
        assert_eq!(s.slots[SLOT_DESC_D_LO + 2], 0xaa);
        assert_eq!(s.slots[SLOT_DESC_D_LO + 3], 0);
    }

    /// `set_clear_color` writes the clear colour floats to slots 100..103 in
    /// R,G,B,A order.
    #[test]
    fn set_clear_color_writes_the_rgba_floats() {
        let mut s = DrawState::default();
        set_clear_color(
            &mut s,
            &PipeClear {
                r: 1.0,
                g: 0.5,
                b: 0.25,
                a: 0.0,
            },
        );
        assert_eq!(s.slots[SLOT_CLEAR_R], 0x3f80_0000);
        assert_eq!(s.slots[SLOT_CLEAR_G], 0x3f00_0000);
        assert_eq!(s.slots[SLOT_CLEAR_B], 0x3e80_0000);
        assert_eq!(s.slots[SLOT_CLEAR_A], 0x0000_0000);
    }
}
