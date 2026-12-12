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
//! `cb_surface` and `state_map_apply` land here. The remaining fans land with
//! 14e and 14f (`RUST_PORT.md` 6.3). The `LG1XX_TRACE` fprintf arm of `cb_surface`
//! (C `lg1xx_state_map.c:2179`) is deferred: the crate has no stderr sink, so
//! the trace line has nowhere to go until a sink lands.

use crate::pitch::{next_pow2_16, pitch_uni_el};
use crate::slots::{
    ARENA_DESC_OFF_A, ARENA_DESC_OFF_B_HL, ARENA_DESC_OFF_B_X11, ARENA_DESC_OFF_BASE,
    ARENA_DESC_OFF_C_HL, ARENA_DESC_OFF_C_X11, ARENA_DESC_OFF_D, ARENA_DESC_OFF_E,
    ARENA_DESC_OFF_F_HL, ARENA_DESC_OFF_F_X11, ARENA_DESC_OFF_S45, BLEND_ADD,
    BLENDFACTOR_INV_SRC_ALPHA, BLENDFACTOR_ONE, BLENDFACTOR_SRC_ALPHA, BLENDFACTOR_ZERO,
    CB_BASE_VA, CB_PITCH_FORMAT, CB_SIZE, COLORMASK_A, COLORMASK_B, COLORMASK_G, COLORMASK_R,
    DB_CTRL_Z_ENABLE, DB_CTRL_Z_WRITE, FACE_BACK, FACE_FRONT, FACE_NONE, INITIATOR_1ATTR_VARYING,
    INITIATOR_2ATTR, INITIATOR_BIT30, INITIATOR_IA_BIT22, INITIATOR_PRIM_SHIFT, MAP_X11,
    PRIM_TRIANGLES, SLOT_CB_BASE_HI, SLOT_CB_BASE_LO, SLOT_CB_BLEND_ALT32, SLOT_CB_BLEND_CTRL,
    SLOT_CB_SIZE, SLOT_CB_SLICE, SLOT_CB_SRD_HI, SLOT_CB_SRD_LO, SLOT_CLEAR_A, SLOT_CLEAR_B,
    SLOT_CLEAR_G, SLOT_CLEAR_R, SLOT_DB_CONTROL, SLOT_DB_DEPTH_VA_HI, SLOT_DB_DEPTH_VA_LO,
    SLOT_DESC_A_LO, SLOT_DESC_B_LO, SLOT_DESC_BASE_LO, SLOT_DESC_C_LO, SLOT_DESC_D_LO,
    SLOT_DESC_E_LO, SLOT_DESC_F_LO, SLOT_DESC_S45_LO, SLOT_DRAW1_CLEAR_A, SLOT_EVENT1_HEAD,
    SLOT_EVENT1_PARAM, SLOT_EVENT1_VA_LO, SLOT_EVENT1_VALUE, SLOT_EVENT2_EXTRA, SLOT_EVENT2_HEAD,
    SLOT_EVENT2_PARAM, SLOT_EVENT2_VA_LO, SLOT_EVENT2_VALUE, SLOT_GUARDBAND, SLOT_INITIATOR,
    SLOT_MISC24, SLOT_MISC25, SLOT_MISC31, SLOT_MISC38, SLOT_MISC49, SLOT_RAST_CULL_BITS,
    SLOT_VERTEX_COUNT, SLOT_VIEWPORT, SLOT_VIEWPORT_0, SLOT20_CULL_BACK, SLOT20_CULL_FRONT,
    SLOT40_BLEND_ALL, SLOT40_BLEND_ENABLE, SLOT40_COMB_ADD, SLOT40_COMB_MASK, SLOT40_FACTOR_MASK,
    SLOT40_FACTOR_ONE, SLOT40_FACTOR_ONE_MINUS_BIT, SLOT40_FACTOR_SRC_ALPHA, SLOT40_FACTOR_ZERO,
    SLOT40_MASK_A, SLOT40_MASK_ALL, SLOT40_MASK_B, SLOT40_MASK_G, SLOT40_MASK_R, STATE_SLOTS,
};
use crate::srd::{cb_srd, zbuf_srd};
use crate::types::{
    DrawState, MAX_FS_INPUTS, MAX_RT, MapInput, PipeBlend, PipeClear, PipeDepthStencil, PipeFbCbuf,
    PipeFbZbuf, PipeRasterizer, PipeRtBlend, PipeViewport,
};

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
        CB_PITCH_FORMAT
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
        s.slots[SLOT_CB_SIZE] = CB_SIZE;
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

// ---------------------------------------------------------------------------
// Blend encoders, the blend predicates, and the dsa, rast, blend and per-RT
// writers. C: `lg1xx_state_map.c:1483` to `:1778`.
// ---------------------------------------------------------------------------

/// Shift a blend comb function into the slot 40 comb field, bits 1 to 3. C:
/// `lg1xx_state.h:206` `LG1XX_SLOT40_COMB`.
#[must_use]
fn slot40_comb(f: u32) -> u32 {
    (f & SLOT40_COMB_MASK) << 1
}

/// Shift an rgb blend source factor into the slot 40 csrc field, bits 4 to 8.
/// C: `lg1xx_state.h:207` `LG1XX_SLOT40_CSRC`.
#[must_use]
fn slot40_csrc(f: u32) -> u32 {
    (f & SLOT40_FACTOR_MASK) << 4
}

/// Shift an rgb blend destination factor into the slot 40 cdst field, bits 9 to
/// 13. C: `lg1xx_state.h:208` `LG1XX_SLOT40_CDST`.
#[must_use]
fn slot40_cdst(f: u32) -> u32 {
    (f & SLOT40_FACTOR_MASK) << 9
}

/// Shift an alpha blend comb function into the slot 40 acomb field, bits 14 to
/// 16. C: `lg1xx_state.h:209` `LG1XX_SLOT40_ACOMB`.
#[must_use]
fn slot40_acomb(f: u32) -> u32 {
    (f & SLOT40_COMB_MASK) << 14
}

/// Shift an alpha blend source factor into the slot 40 asrc field, bits 17 to
/// 21. C: `lg1xx_state.h:210` `LG1XX_SLOT40_ASRC`.
#[must_use]
fn slot40_asrc(f: u32) -> u32 {
    (f & SLOT40_FACTOR_MASK) << 17
}

/// Shift an alpha blend destination factor into the slot 40 adst field, bits 22
/// to 26. C: `lg1xx_state.h:211` `LG1XX_SLOT40_ADST`.
#[must_use]
fn slot40_adst(f: u32) -> u32 {
    (f & SLOT40_FACTOR_MASK) << 22
}

/// Build the slot 40 colour write mask bits from a gallium `PIPE_MASK_*`
/// colormask. The rgb order inside bits 27 to 29 is pending capture. C:
/// `lg1xx_state_map.c:1630` and `:1706`.
#[must_use]
fn colormask_bits(colormask: u32) -> u32 {
    (if colormask & COLORMASK_A != 0 {
        SLOT40_MASK_A
    } else {
        0
    }) | (if colormask & COLORMASK_R != 0 {
        SLOT40_MASK_R
    } else {
        0
    }) | (if colormask & COLORMASK_G != 0 {
        SLOT40_MASK_G
    } else {
        0
    }) | (if colormask & COLORMASK_B != 0 {
        SLOT40_MASK_B
    } else {
        0
    })
}

/// The blend is a logical identity when the hardware result equals a direct src
/// write: rgb and alpha both (ADD, ONE, ZERO) and the logicop is off. C:
/// `lg1xx_state_map.c:1549` `lg1xx_blend_is_identity`. The C NULL pointer arm
/// returns true. The only caller `apply_blend` holds a `&PipeBlend`, gated by
/// the C `apply` caller's `if (in->blend)` check, so a reference is always
/// present here.
#[must_use]
pub fn blend_is_identity(blend: &PipeBlend) -> bool {
    if blend.logicop_enable != 0 {
        return false;
    }
    blend.rgb_func == BLEND_ADD
        && blend.rgb_src_factor == BLENDFACTOR_ONE
        && blend.rgb_dst_factor == BLENDFACTOR_ZERO
        && blend.alpha_func == BLEND_ADD
        && blend.alpha_src_factor == BLENDFACTOR_ONE
        && blend.alpha_dst_factor == BLENDFACTOR_ZERO
}

/// The per-RT blend is a logical identity when rgb and alpha both
/// (ADD, ONE, ZERO). `PipeRtBlend` carries no logicop, so there is no logicop
/// term. C: `lg1xx_state_map.c:1712` the inline identity check in
/// `lg1xx_state_map_apply_rt_blend`.
#[must_use]
fn rt_blend_is_identity(rt: &PipeRtBlend) -> bool {
    rt.rgb_func == BLEND_ADD
        && rt.rgb_src_factor == BLENDFACTOR_ONE
        && rt.rgb_dst_factor == BLENDFACTOR_ZERO
        && rt.alpha_func == BLEND_ADD
        && rt.alpha_src_factor == BLENDFACTOR_ONE
        && rt.alpha_dst_factor == BLENDFACTOR_ZERO
}

/// Encode a gallium blend factor to the slot 40 hardware factor code. Only
/// `ZERO`, `ONE`, `SRC_ALPHA` and `INV_SRC_ALPHA` are captured. The rest return
/// `None` and the caller falls the group back to the identity. C:
/// `lg1xx_state_map.c:1571` `lg1xx_blend_factor_encode`.
#[must_use]
fn blend_factor_encode(factor: u32) -> Option<u32> {
    match factor {
        BLENDFACTOR_ZERO => Some(SLOT40_FACTOR_ZERO),
        BLENDFACTOR_ONE => Some(SLOT40_FACTOR_ONE),
        BLENDFACTOR_SRC_ALPHA => Some(SLOT40_FACTOR_SRC_ALPHA),
        BLENDFACTOR_INV_SRC_ALPHA => Some(SLOT40_FACTOR_ONE_MINUS_BIT | SLOT40_FACTOR_SRC_ALPHA),
        _ => None,
    }
}

/// Encode a gallium blend function to the slot 40 comb code. Only ADD is
/// captured. The rest return `None` and the caller falls the group back to the
/// identity. C: `lg1xx_state_map.c:1595` `lg1xx_blend_comb_encode`.
#[must_use]
fn blend_comb_encode(func: u32) -> Option<u32> {
    if func == BLEND_ADD {
        Some(SLOT40_COMB_ADD)
    } else {
        None
    }
}

/// Encode one blend group (comb, src, dst). If any of the three is uncaptured,
/// the whole group falls back to the identity (ADD, ONE, ZERO), matching the C
/// all-or-nothing `&` of the three encode results. C: `lg1xx_state_map.c:1645`
/// and `:1722`.
#[must_use]
fn blend_group_fields(func: u32, src: u32, dst: u32) -> (u32, u32, u32) {
    match (
        blend_comb_encode(func),
        blend_factor_encode(src),
        blend_factor_encode(dst),
    ) {
        (Some(comb), Some(csrc), Some(cdst)) => (comb, csrc, cdst),
        _ => (SLOT40_COMB_ADD, SLOT40_FACTOR_ONE, SLOT40_FACTOR_ZERO),
    }
}

/// OR the blend fields of one group into `v`. C: `lg1xx_state_map.c:1664` and
/// `:1736`.
#[must_use]
fn slot40_group_fields(
    v: u32,
    comb: u32,
    csrc: u32,
    cdst: u32,
    acomb: u32,
    asrc: u32,
    adst: u32,
) -> u32 {
    v | SLOT40_BLEND_ENABLE
        | slot40_comb(comb)
        | slot40_csrc(csrc)
        | slot40_cdst(cdst)
        | slot40_acomb(acomb)
        | slot40_asrc(asrc)
        | slot40_adst(adst)
}

/// Write the depth-stencil control word (slot 34) and the depth-surface inline
/// SRD (slots 66/67). C: `lg1xx_state_map.c:1483`
/// `lg1xx_state_map_apply_dsa`. The two gates are independent: slot 34 is
/// written only when `depth_enabled`, and the Z SRD only when `zbuf` is present
/// with a non-zero `base_va`, regardless of `depth_enabled`. `zbuf` mirrors the
/// C NULL pointer as `None`. The caller gates `dsa` on `None`, so the reference
/// is always present.
pub fn apply_dsa(s: &mut DrawState, dsa: &PipeDepthStencil, zbuf: Option<&PipeFbZbuf>) {
    if dsa.depth_enabled != 0 {
        // LG1XX_DB_CTRL_ZFUNC, `lg1xx_state.h:246`, the 3-bit depth func field.
        s.slots[SLOT_DB_CONTROL] = DB_CTRL_Z_ENABLE
            | if dsa.depth_writemask != 0 {
                DB_CTRL_Z_WRITE
            } else {
                0
            }
            | (dsa.depth_func & 0x7) << 2;
    }

    if let Some(zb) = zbuf {
        if zb.base_va != 0 {
            let zsrd = zbuf_srd(zb);
            s.slots[SLOT_DB_DEPTH_VA_LO] = zsrd[0];
            s.slots[SLOT_DB_DEPTH_VA_HI] = zsrd[1];
        }
    }
}

/// OR the cull bits into slot 20. C: `lg1xx_state_map.c:1520`
/// `lg1xx_state_map_apply_rast`. Slot 20 also carries the CB base, set earlier,
/// so this ORs the cull bits and never overwrites. `cull_face` NONE writes
/// nothing. The C NULL arm returns. The caller checks for `None` first. The
/// `front_ccw` winding is not consumed, the face is encoded directly.
pub fn apply_rast(s: &mut DrawState, rast: &PipeRasterizer) {
    if rast.cull_face == FACE_NONE {
        return;
    }
    if rast.cull_face & FACE_BACK != 0 {
        s.slots[SLOT_RAST_CULL_BITS] |= SLOT20_CULL_BACK;
    }
    if rast.cull_face & FACE_FRONT != 0 {
        s.slots[SLOT_RAST_CULL_BITS] |= SLOT20_CULL_FRONT;
    }
}

/// Rebuild the slot 40 blend control word and colour write mask. C:
/// `lg1xx_state_map.c:1606` `lg1xx_state_map_apply_blend`. The mask bits are
/// always reconstructed. The enable, comb and factor fields are filled only
/// when `blend_enable` is set and the blend is not a logical identity. An
/// uncaptured factor or comb falls the group back to the identity (ADD, ONE,
/// ZERO). The slot 40 base is set earlier by `set_x11_patches`, so this is a
/// read-modify-write that clears only this function's fields. The C NULL arm
/// returns. The caller checks for `None` first. The C marks `logicop_func`,
/// `independent_blend_enable`, `max_rt`, `alpha_to_coverage` and
/// `alpha_to_one` known-unconsumed with `(void)` at `lg1xx_state_map.c:1675`
/// to `:1679`, so the port leaves them unread.
pub fn apply_blend(s: &mut DrawState, blend: &PipeBlend) {
    let enable = blend.blend_enable != 0 && !blend_is_identity(blend);

    let mut v = s.slots[SLOT_CB_BLEND_CTRL];
    v &= !(SLOT40_MASK_ALL | SLOT40_BLEND_ALL);
    v |= colormask_bits(blend.colormask);

    if enable {
        let (comb, csrc, cdst) =
            blend_group_fields(blend.rgb_func, blend.rgb_src_factor, blend.rgb_dst_factor);
        let (acomb, asrc, adst) = blend_group_fields(
            blend.alpha_func,
            blend.alpha_src_factor,
            blend.alpha_dst_factor,
        );
        v = slot40_group_fields(v, comb, csrc, cdst, acomb, asrc, adst);
    }

    s.slots[SLOT_CB_BLEND_CTRL] = v;
}

/// Write the per-RT blend control words into slots 41..47. C:
/// `lg1xx_state_map.c:1691` `lg1xx_state_map_apply_rt_blend`, GOV-0363. The
/// `rt_blend_slots` parameter mirrors the C `LG1XX_RT_BLEND_SLOTS` env gate,
/// off by default. RT0 (slot 40) is written by `apply_blend`, so this writes
/// indices 1..n-1 only. `n` clamps to `MAX_RT`. The caller gates on
/// `num_rts > 1` as well.
fn apply_rt_blend(s: &mut DrawState, blend: &PipeBlend, rt_blend_slots: bool) {
    if !rt_blend_slots {
        return;
    }
    let n = slot_idx(blend.num_rts).min(MAX_RT);
    for i in 1..n {
        let rt = &blend.rt[i];
        let mut v = colormask_bits(rt.colormask);
        if rt.blend_enable != 0 && !rt_blend_is_identity(rt) {
            let (comb, csrc, cdst) =
                blend_group_fields(rt.rgb_func, rt.rgb_src_factor, rt.rgb_dst_factor);
            let (acomb, asrc, adst) =
                blend_group_fields(rt.alpha_func, rt.alpha_src_factor, rt.alpha_dst_factor);
            v = slot40_group_fields(v, comb, csrc, cdst, acomb, asrc, adst);
        }
        s.slots[SLOT_CB_BLEND_CTRL + i] = v;
    }
}

/// Write the per-RT CB SRD pairs into slots 52..65. C:
/// `lg1xx_state_map.c:1758` `lg1xx_state_map_apply_rt_cb_srd`, GOV-0364. The
/// `rt_cb_srd_slots` parameter mirrors the C `LG1XX_RT_CB_SRD_SLOTS` env gate,
/// off by default. RT0 (slots 50/51) is written by `cb_surface`, so this writes
/// indices 1..n-1 only, skipping an unbound RT with a zero `base_va`.
/// `rb_swap_fix` is the resolved `lg1xx_rb_swap_fix` value passed to `cb_srd`.
/// The caller gates on `rt_num > 1` as well. The caller passes a slice of at
/// least `MAX_RT` entries, matching the C fixed `rt_cbuf[LG1XX_MAX_RT]` array
/// at `lg1xx_context.c:3581`, so the `n` clamp to `MAX_RT` keeps `rt[i]` in
/// bounds.
fn apply_rt_cb_srd(
    s: &mut DrawState,
    rt: &[PipeFbCbuf],
    n: u32,
    rt_cb_srd_slots: bool,
    rb_swap_fix: u32,
) {
    if !rt_cb_srd_slots {
        return;
    }
    debug_assert!(rt.len() >= MAX_RT);
    let n = slot_idx(n).min(MAX_RT);
    for i in 1..n {
        if rt[i].base_va == 0 {
            continue;
        }
        let srd = cb_srd(&rt[i], rb_swap_fix);
        s.slots[SLOT_CB_SRD_LO + 2 * i] = srd[0];
        s.slots[SLOT_CB_SRD_HI + 2 * i] = srd[1];
    }
}

// ---------------------------------------------------------------------------
// The draw-state map entry. C: `lg1xx_state_map.c:978`
// `lg1xx_state_map_apply`.
// ---------------------------------------------------------------------------

/// The environment gates `apply` reads and the gates it threads to its
/// callees. C: the `lg1xx_test_env`, `getenv` and `debug_get_bool_option`
/// calls across `lg1xx_state_map.c:978` to `:1469`. The `size_derive` and
/// `slot_parity` gates are not fields here: `apply` reads them from
/// `cb_gates: CbSurfaceGates`, the same C env reads `cb_surface` consumes, so
/// one owner holds each, and `rb_swap_fix` stays in `CbSurfaceGates` for
/// `apply_rt_cb_srd`. Four truthy semantics stay distinct: the eight
/// `lg1xx_env_truthy` gates (`slot86_reset`, `test_slot68_bit11`,
/// `spi_input_map`, `slot96_from_attrs`, `slot32_legacy`,
/// `present_linear_cb`, `slot21_22_legacy`, `test_ia_s45_arena`) and the
/// three inline `getenv` gates of the same predicate (`fs_head_legacy`,
/// `fs_head_raise_only`, `fs_head_from_carriers`) and the three threaded
/// truthy gates (`clear_ia_bit22`, `rt_blend_slots`,
/// `rt_cb_srd_slots`) and the two `attr_table` gates are non-empty and the
/// first char is not `0`; `cb_offscreen_surf` is on unless the value is
/// exactly `0` (C `:1331`); `cb_display_linear` carries whether the first
/// char is `2` (C `:1336`); and `rt_num_bits` is `debug_get_bool_option`
/// with the default on (C `:1465`). The value gates `test_s10` and
/// `test_slot96_val` carry the parsed `u32` the C `strtoull` and `strtoul`
/// return after the `(uint32_t)` cast (C `:1013` and `:1185`). The five
/// threaded gates mirror the C gates the callees read inside `apply`:
/// `clear_ia_bit22` in `set_initiator` (C `lg1xx_state.c:96`),
/// `rt_blend_slots` in `apply_rt_blend` (C `:1696`), `rt_cb_srd_slots` in
/// `apply_rt_cb_srd` (C `:1764`), and `attr_table_on` and
/// `attr_table_retired` in `attr_table` (C `:918` and `:915`).
#[expect(
    clippy::struct_excessive_bools,
    reason = "the eighteen bools mirror eighteen independent C env and threaded gates, each read in `apply` or in the callee it threads to, so they cannot collapse into one enum without losing the independent gating"
)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ApplyGates {
    /// T-SLOT86-RESET, the fixed contract write of slot 86. C:
    /// `lg1xx_state_map.c:1003`.
    pub slot86_reset: bool,
    /// T-TEST-S10, the diagnostic slot 86 value. C: `:1011`. None mirrors the
    /// C NULL or empty `s10v` that skips the write.
    pub test_s10: Option<u32>,
    /// The slot 68 bit 11 proxy gate. C: `:1029`.
    pub test_slot68_bit11: bool,
    /// GOV-0166/B, the SPI input map owns the eight slots. C: `:1062` and
    /// `:1068`.
    pub spi_input_map: bool,
    /// A/B rollback of the whole FS head block. C: `:1111`.
    pub fs_head_legacy: bool,
    /// CR-A-011 posture, slot 92 raise-only. C: `:1112`.
    pub fs_head_raise_only: bool,
    /// CONSUMER DRAFT, slot 96 low half from the ADDR carrier. C: `:1142`.
    pub fs_head_from_carriers: bool,
    /// CR-A-006-L, slot 96 from the element count. C: `:1172`.
    pub slot96_from_attrs: bool,
    /// CR-A-006-K, the slot 96 value knob. C: `:1183`. None mirrors the C
    /// NULL or empty `s96` that skips the write.
    pub test_slot96_val: Option<u32>,
    /// T-SLOT32-DERIVE legacy arm, slot 32 stays 0. C: `:1294`.
    pub slot32_legacy: bool,
    /// T-H10-S20, the offscreen slot 20 base. C: `:1329`. On unless the value
    /// is exactly `0`.
    pub cb_offscreen_surf: bool,
    /// The display linear sibling of T-PRESENT-LINEAR-CB. C: `:1334`.
    /// Some(true) is the first char `2` (0x20801000), Some(false) any other
    /// non-empty value (0x30801000), None unset or empty.
    pub cb_display_linear: Option<bool>,
    /// T-PRESENT-LINEAR-CB, the present surface linear base. C: `:1341`.
    pub present_linear_cb: bool,
    /// T-SLOT21-22-DERIVE legacy arm, slots 21 and 22 stay 0x01000000. C:
    /// `:1360`.
    pub slot21_22_legacy: bool,
    /// D2, the S45 arena pointer knob. C: `:1405`.
    pub test_ia_s45_arena: bool,
    /// T-RT-NUM-BITS, the slot 20 bits 18:16, default on. C: `:1465`.
    pub rt_num_bits: bool,
    /// D1, the clear-path initiator bit 22 knob threaded to `set_initiator`.
    /// C: `lg1xx_state.c:96`.
    pub clear_ia_bit22: bool,
    /// GOV-0363, the per-RT blend slots knob threaded to `apply_rt_blend`.
    /// C: `lg1xx_state_map.c:1696`.
    pub rt_blend_slots: bool,
    /// GOV-0364, the per-RT CB SRD slots knob threaded to `apply_rt_cb_srd`.
    /// C: `:1764`.
    pub rt_cb_srd_slots: bool,
    /// S5, the attribute table gate threaded to `attr_table`. C: `:918`.
    pub attr_table_on: bool,
    /// T-ATTR-TABLE-RETIRED, the refuted writer gate threaded to
    /// `attr_table`. C: `:915`.
    pub attr_table_retired: bool,
}

impl Default for ApplyGates {
    /// The C shipped default: every `lg1xx_test_env` gate off, the two value
    /// gates unset, `cb_offscreen_surf` on (off only when the value is exactly
    /// `0`), `cb_display_linear` unset and `rt_num_bits` on, matching a C
    /// binary with no environment set. C: `lg1xx_state_map.c:1003` to `:1465`.
    fn default() -> Self {
        Self {
            slot86_reset: false,
            test_s10: None,
            test_slot68_bit11: false,
            spi_input_map: false,
            fs_head_legacy: false,
            fs_head_raise_only: false,
            fs_head_from_carriers: false,
            slot96_from_attrs: false,
            test_slot96_val: None,
            slot32_legacy: false,
            cb_offscreen_surf: true,
            cb_display_linear: None,
            present_linear_cb: false,
            slot21_22_legacy: false,
            test_ia_s45_arena: false,
            rt_num_bits: true,
            clear_ia_bit22: false,
            rt_blend_slots: false,
            rt_cb_srd_slots: false,
            attr_table_on: false,
            attr_table_retired: false,
        }
    }
}

/// Fill the draw state for one geometry draw. C: `lg1xx_state_map.c:978`
/// `lg1xx_state_map_apply`. The C reads its gates with `getenv`, which a
/// `no_std` crate cannot do, so `gates` carries them and `cb_gates` carries
/// the two `cb_surface` gates `apply` also reads (`size_derive`,
/// `slot_parity`) plus the `rb_swap_fix` it threads to `apply_rt_cb_srd`. The
/// body mirrors the C block for block in the C order: the fixed init, the
/// slot 69 low half, the slot 86 reset and S10 diagnostics, the slot 68 VS
/// head, the initiator and vertex count, the attribute table and SPI map, the
/// textured quad block, the FS head derivation, the slot 96 gates, the
/// vertex index window, the slot 69 and 93 code-length derivations, the
/// descriptor table, the event VAs, the bound-surface block, the custom
/// viewport, the VBO SRD, the constant buffers, the S45 arena knob, the
/// dsa, rast, blend and per-RT writers and the `RT_NUM_BITS` slot 20 field. The
/// C passes the raw `in->prim`, `in->num_attrs` and `in->textured` to
/// `set_initiator` with no fallbacks, unlike `apply_clear`, and ORs
/// `in->textured` into the `apply_desc_table` x11 argument (C `:1254`).
#[expect(
    clippy::too_many_lines,
    reason = "faithful port of the 492-line C apply, which is one block-for-block state map; splitting would break the C order the citations follow"
)]
pub fn apply(s: &mut DrawState, input: &MapInput, cb_gates: CbSurfaceGates, gates: ApplyGates) {
    let x11 = (input.flags & MAP_X11) != 0;

    // Fixed defaults first (§11.4). C: `lg1xx_state_map.c:986`.
    draw_state_init(s);

    // slot69 low half, the closed VS block byte0 and byte1. C: `:997`.
    let vs_input_vgprs = if input.vs_input_vgprs != 0 {
        input.vs_input_vgprs
    } else {
        4
    };
    let e1_param_lo = ((vs_input_vgprs & 0xff) << 8) | 0x01;

    // T-SLOT86-RESET, the fixed contract write. C: `:1003`.
    if gates.slot86_reset {
        s.slots[SLOT_DRAW1_CLEAR_A] = 0;
    }

    // T-TEST-S10, the diagnostic slot 86 value, runs after the reset so it
    // wins. C: `:1011`.
    if let Some(v) = gates.test_s10 {
        s.slots[SLOT_DRAW1_CLEAR_A] = v;
    }

    // slot68 event1 VS head, the byte1 and byte0 declarations. C: `:1025` to
    // `:1044`.
    if input.vs_vgpr_decl != 0 {
        s.slots[SLOT_EVENT1_HEAD] =
            (s.slots[SLOT_EVENT1_HEAD] & !0x0000_ff00) | ((input.vs_vgpr_decl & 0xff) << 8);
    } else if input.num_attrs >= 2 || gates.test_slot68_bit11 {
        s.slots[SLOT_EVENT1_HEAD] |= 0x0000_0800;
    }
    if input.vs_sgpr_decl != 0 {
        s.slots[SLOT_EVENT1_HEAD] =
            (s.slots[SLOT_EVENT1_HEAD] & !0x0000_00ff) | (input.vs_sgpr_decl & 0xff);
    }

    // Draw control, the raw initiator and vertex count, no fallbacks. C:
    // `:1047` and `:1048`.
    set_initiator(
        s,
        input.prim,
        input.num_attrs,
        input.textured,
        gates.clear_ia_bit22,
    );
    set_vertex_count(s, input.vertex_count);

    // slot 5 vertices_per_patch, 0 keeps the init default 3. C: `:1052`.
    if input.vertices_per_patch != 0 {
        s.slots[5] = input.vertices_per_patch;
    }

    // S5 attribute table, then the SPI map when its gate is on so the SPI map
    // owns the eight slots. C: `:1062` to `:1069`.
    if !gates.spi_input_map {
        attr_table(s, input, gates.attr_table_on, gates.attr_table_retired);
    }
    if gates.spi_input_map {
        spi_inputs(s, input);
    }

    // Textured quad block, the five hardcoded slots. C: `:1084` to `:1091`.
    if input.textured != 0 {
        let vc = if input.vertex_count != 0 {
            input.vertex_count
        } else {
            6
        };
        s.slots[8] = vc - 1;
        s.slots[SLOT_EVENT1_PARAM] = (0x0064 << 16) | e1_param_lo;
        s.slots[SLOT_EVENT2_HEAD] = 0x0000_1820;
        s.slots[SLOT_EVENT2_PARAM] = 0x00a4_0202;
        s.slots[SLOT_EVENT2_EXTRA] = 0x0002_0002;
    }

    // FS head derivation, skipped wholesale under FS_HEAD_LEGACY. C: `:1110`
    // to `:1151`.
    if !gates.fs_head_legacy {
        let mut h = s.slots[SLOT_EVENT2_HEAD];
        if input.fs_vgpr_decl != 0 {
            let b1 = input.fs_vgpr_decl & 0xff;
            if !gates.fs_head_raise_only || b1 > ((h >> 8) & 0xff) {
                h = (h & !0x0000_ff00) | (b1 << 8);
            }
        } else if input.fs_vgpr_floor != 0 {
            h = (h & !0x0000_ff00) | ((input.fs_vgpr_floor & 0xff) << 8);
        }
        if input.fs_sgpr_decl != 0 {
            let b0 = input.fs_sgpr_decl & 0xff;
            if !gates.fs_head_raise_only || b0 > (h & 0xff) {
                h = (h & !0x0000_00ff) | b0;
            }
        }
        s.slots[SLOT_EVENT2_HEAD] = h;

        // slot96 from the ADDR and ENA carriers. C: `:1141` to `:1149`.
        let addr = if gates.fs_head_from_carriers && input.fs_input_addr != 0 {
            input.fs_input_addr & 0xffff
        } else {
            input.fs_input_ena & 0xffff
        };
        if input.fs_input_ena != 0 || addr != 0 {
            s.slots[SLOT_EVENT2_EXTRA] = addr | ((input.fs_input_ena & 0xffff) << 16);
        }
    }

    // CR-A-006-L, slot 96 from the element count. C: `:1172`.
    if gates.slot96_from_attrs {
        s.slots[SLOT_EVENT2_EXTRA] = if input.num_attrs >= 2 {
            0x0002_0002
        } else {
            0x0001_0001
        };
    }

    // CR-A-006-K, the slot 96 value knob, runs last so it wins. C: `:1182`.
    if let Some(v) = gates.test_slot96_val {
        s.slots[SLOT_EVENT2_EXTRA] = v;
    }

    // Vertex index window, slots 6, 7 and 8. C: `:1199` to `:1203`.
    if input.vertex_count != 0 {
        s.slots[6] = input.start;
        s.slots[7] = input.start;
        s.slots[8] = input.start.wrapping_add(input.vertex_count).wrapping_sub(1);
    }

    // slot69 code-length derivation. C: `:1211`.
    if input.vs_code_size != 0 {
        s.slots[SLOT_EVENT1_PARAM] = (input.vs_code_size.wrapping_add(20) << 16) | e1_param_lo;
    }

    // slot93 code-length derivation, the byte1 falls back to 0x02 under
    // FS_HEAD_LEGACY. C: `:1230` to `:1241`.
    {
        let fs_b1_src = if gates.fs_head_legacy {
            0
        } else {
            input.fs_input_vgprs
        };
        if input.fs_code_size != 0 || fs_b1_src != 0 {
            let fs_b1 = (if fs_b1_src != 0 { fs_b1_src } else { 0x02 }) & 0xff;
            let hi = if input.fs_code_size != 0 {
                input.fs_code_size.wrapping_add(20) << 16
            } else {
                s.slots[SLOT_EVENT2_PARAM] & 0xffff_0000
            };
            s.slots[SLOT_EVENT2_PARAM] = hi | (fs_b1 << 8) | 0x02;
        }
    }

    // Descriptor-table VAs, the textured draw forces the X11 offsets. C:
    // `:1253`.
    if input.arena_va != 0 {
        apply_desc_table(s, input.arena_va, x11 || input.textured != 0);
    }

    // Shader program VAs. C: `:1257`.
    set_event_va(s, input.vs_va, input.fs_va);

    // CB render surface block, the bound surface patches and derivations.
    // C: `:1273` to `:1372`.
    if let Some(cbuf) = input.cbuf.as_ref() {
        if cbuf.base_va != 0 {
            set_x11_patches(s, cbuf.base_va);
            cb_surface(s, cbuf, cb_gates);

            // T-SIZE-DERIVE, the closed geometry constants. C: `:1281`.
            if cb_gates.size_derive {
                s.slots[SLOT_VIEWPORT] = CB_PITCH_FORMAT;
                s.slots[SLOT_CB_SIZE] = CB_SIZE;
            }

            // T-SLOT32-DERIVE, the viewport precision pack. C: `:1292`.
            if !cb_gates.slot_parity {
                s.slots[SLOT_CB_BLEND_ALT32] = if gates.slot32_legacy {
                    0
                } else {
                    recip2_slot32(cbuf.width, cbuf.height)
                };
            }

            // T-FBP, the slot 20 surface base, keeping the cull bits. C:
            // `:1316` to `:1345`.
            {
                let keep = s.slots[SLOT_RAST_CULL_BITS] & (SLOT20_CULL_BACK | SLOT20_CULL_FRONT);
                let mut base = 0u32;
                if cbuf.is_offscreen != 0 && gates.cb_offscreen_surf {
                    base = 0x2080_1000;
                }
                if cbuf.is_offscreen == 0 {
                    if let Some(linear2) = gates.cb_display_linear {
                        base = if linear2 { 0x2080_1000 } else { 0x3080_1000 };
                    }
                    if gates.present_linear_cb {
                        base = 0x3080_1000;
                    }
                }
                if base != 0 {
                    s.slots[SLOT_RAST_CULL_BITS] = base | keep;
                }
            }

            // T-SLOT21-22-DERIVE, the scissor rectangle from the bound
            // surface. C: `:1359` to `:1371`.
            if input.textured != 0 && !cb_gates.slot_parity {
                if gates.slot21_22_legacy {
                    s.slots[SLOT_CB_BASE_HI] = 0x0100_0000;
                    s.slots[SLOT_CB_SLICE] = 0x0100_0000;
                } else {
                    let mut sx = if cbuf.width != 0 { cbuf.width } else { 0x100 };
                    let mut sy = if cbuf.height != 0 { cbuf.height } else { 0x100 };
                    if sx > 0x4000 {
                        sx = 0x4000;
                    }
                    if sy > 0x4000 {
                        sy = 0x4000;
                    }
                    s.slots[SLOT_CB_BASE_HI] = sx << 16;
                    s.slots[SLOT_CB_SLICE] = sy << 16;
                }
            }
        }
    }

    // Custom viewport override, X11 only. C: `:1375` to `:1380`.
    if let Some(vp) = input.viewport.as_ref() {
        if x11 {
            let floats = viewport_floats(vp);
            s.slots[SLOT_VIEWPORT_0..(4 + SLOT_VIEWPORT_0)].copy_from_slice(&floats);
        }
    }

    // VBO SRD pointer, slot 84. C: `:1385`.
    if input.vbo_srd_va != 0 {
        set_va(s, SLOT_DESC_C_LO, input.vbo_srd_va);
    }

    // Constant buffers to the user-data SGPR slots. C: `:1390` to `:1395`.
    for c in input.consts.iter().flatten() {
        if c.base_va != 0 {
            set_user_data(s, c.shader, c.start_slot, c.base_va);
        }
    }

    // D2, the S45 arena pointer, after consts so set_user_data cannot
    // overwrite it. C: `:1405`.
    if input.arena_va != 0 && input.num_attrs >= 2 && gates.test_ia_s45_arena {
        set_va(
            s,
            SLOT_DESC_S45_LO,
            input.arena_va.wrapping_add(u64::from(ARENA_DESC_OFF_S45)),
        );
    }

    // depth-stencil, rasterizer and blend wiring. C: `:1420` to `:1432`.
    if let Some(dsa) = input.dsa.as_ref() {
        apply_dsa(s, dsa, input.zbuf.as_ref());
    }
    if let Some(rast) = input.rast.as_ref() {
        apply_rast(s, rast);
    }
    if let Some(blend) = input.blend.as_ref() {
        apply_blend(s, blend);
        if blend.num_rts > 1 {
            apply_rt_blend(s, blend, gates.rt_blend_slots);
        }
    }
    if let Some(rt) = input.rt_cbufs.as_ref() {
        if input.rt_num > 1 {
            apply_rt_cb_srd(
                s,
                rt,
                input.rt_num,
                gates.rt_cb_srd_slots,
                cb_gates.rb_swap_fix,
            );
        }
    }

    // T-RT-NUM-BITS, slot 20[18:16], written on every draw. C: `:1465`.
    if gates.rt_num_bits && input.rt_num != 0 {
        s.slots[SLOT_RAST_CULL_BITS] |= ((input.rt_num - 1) & 7) << 16;
    }
}

// ---------------------------------------------------------------------------
// The clear path and the multidraw segmentation helpers. C:
// `lg1xx_state_map.c:2240` to `:2301`.
// ---------------------------------------------------------------------------

/// Fill the draw state for the fullscreen clear path. C:
/// `lg1xx_state_map.c:2240` `lg1xx_state_map_apply_clear`. The clear path
/// re-inits the state, writes the initiator and vertex count with the clear
/// fallbacks, then applies the descriptor table, the event VAs, the bound
/// surface patches and the clear colour. The `cb_gates` parameter feeds
/// `cb_surface`, and its `size_derive` field also drives the clear-path slot
/// 23/39 rewrite, mirroring the C reading the same `LG1XX_SIZE_DERIVE` env
/// value at both sites. The `clear_ia_bit22` parameter feeds `set_initiator`,
/// mirroring the C `LG1XX_TEST_CLEAR_IA_BIT22` env read inside it.
pub fn apply_clear(
    s: &mut DrawState,
    input: &MapInput,
    cb_gates: CbSurfaceGates,
    clear_ia_bit22: bool,
) {
    let x11 = (input.flags & MAP_X11) != 0;
    let prim = if input.prim != 0 {
        input.prim
    } else {
        PRIM_TRIANGLES
    };
    let num_attrs = if input.num_attrs != 0 {
        input.num_attrs
    } else {
        1
    };
    let vertex_count = if input.vertex_count != 0 {
        input.vertex_count
    } else {
        3
    };

    draw_state_init(s);
    set_initiator(s, prim, num_attrs, 0, clear_ia_bit22);
    set_vertex_count(s, vertex_count);

    if input.arena_va != 0 {
        apply_desc_table(s, input.arena_va, x11);
    }
    set_event_va(s, input.vs_va, input.fs_va);

    if x11 {
        if let Some(cbuf) = input.cbuf.as_ref() {
            if cbuf.base_va != 0 {
                set_x11_patches(s, cbuf.base_va);
                cb_surface(s, cbuf, cb_gates);
                if cb_gates.size_derive {
                    s.slots[SLOT_VIEWPORT] = 0x0000_0000;
                    s.slots[SLOT_CB_SIZE] = 0x0000_0001;
                }
            }
        }
    }

    if input.vbo_srd_va != 0 {
        set_va(s, SLOT_DESC_C_LO, input.vbo_srd_va);
    }
    if let Some(clear) = input.clear.as_ref() {
        set_clear_color(s, clear);
    }
}

/// Resolve the multidraw option to a bool. C: `lg1xx_state_map.c:2288`
/// `lg1xx_multidraw_enabled`, which runs the single-source `lg1xx_env_truthy`
/// parse (C `:47`): true when the option is non-empty and does not start with
/// `0`. `None` mirrors the C NULL that `os_get_option` returns when unset.
#[must_use]
pub fn multidraw_enabled(opt: Option<&str>) -> bool {
    opt.is_some_and(|v| !v.is_empty() && !v.starts_with('0'))
}

/// The number of draw segments. C: `lg1xx_state_map.c:2294`
/// `lg1xx_draw_segment_count`. With the gate off, a single draw, or an
/// invalid count the result is 1, so the caller takes the historical
/// single-segment path byte for byte.
#[must_use]
pub fn draw_segment_count(num_draws: u32, enabled: bool) -> u32 {
    if !enabled || num_draws <= 1 {
        1
    } else {
        num_draws
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slots::{BLENDFACTOR_DST_ALPHA, FACE_FRONT_AND_BACK};
    use crate::types::{FsInput, PipeConst};

    /// The capture 256x256 BGRA8 cbuf, base 0x1020d0000, on-screen. The CB
    /// capture anchor is `{0x020d0000, 0x00c60001}` with `base_hi` 1.
    fn capture_cbuf() -> PipeFbCbuf {
        bound_cbuf(256, 256, 0x400, 0x40000, 0)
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

    /// `apply_dsa` writes the depth control word only when `depth_enabled`, and
    /// the Z SRD only when the zbuf has a non-zero `base_va`, independently. The
    /// LEQUAL plus write case reproduces the closed capture slot34 0x0000000f.
    /// C: `lg1xx_state_map.c:1483`, capture `depth_AB`.
    #[test]
    fn apply_dsa_writes_the_depth_control_word_and_srd() {
        let mut s = DrawState::default();
        apply_dsa(
            &mut s,
            &PipeDepthStencil {
                depth_enabled: 1,
                depth_writemask: 1,
                depth_func: 3,
                ..PipeDepthStencil::default()
            },
            Some(&PipeFbZbuf {
                base_va: 0x0001_020d_0000,
                srd_format: 0x2500_0000,
                ..PipeFbZbuf::default()
            }),
        );
        // Z_ENABLE | Z_WRITE | ZFUNC(LEQUAL=3)<<2 = 0x1 | 0x2 | 0xc = 0x0f.
        assert_eq!(s.slots[SLOT_DB_CONTROL], 0x0000_000f);
        assert_eq!(s.slots[SLOT_DB_DEPTH_VA_LO], 0x020d_0000);
        assert_eq!(s.slots[SLOT_DB_DEPTH_VA_HI], 0x2500_0001);
    }

    /// `apply_dsa` with `depth_writemask` 0 drops `Z_WRITE`, giving the
    /// depthnowrite capture slot34 0x0000000d. C: `lg1xx_state_map.c:1507`.
    #[test]
    fn apply_dsa_depthnowrite_drops_z_write() {
        let mut s = DrawState::default();
        apply_dsa(
            &mut s,
            &PipeDepthStencil {
                depth_enabled: 1,
                depth_writemask: 0,
                depth_func: 3,
                ..PipeDepthStencil::default()
            },
            None,
        );
        // Z_ENABLE | ZFUNC(3)<<2 = 0x1 | 0xc = 0x0d.
        assert_eq!(s.slots[SLOT_DB_CONTROL], 0x0000_000d);
        assert_eq!(s.slots[SLOT_DB_DEPTH_VA_LO], 0);
        assert_eq!(s.slots[SLOT_DB_DEPTH_VA_HI], 0);
    }

    /// `apply_dsa` with `depth_enabled` 0 writes no control word, and a zbuf
    /// with a zero `base_va` writes no Z SRD, so the depth slots stay zero.
    /// C: `lg1xx_state_map.c:1504` and `:1511`.
    #[test]
    fn apply_dsa_disabled_and_zero_base_write_nothing() {
        let mut s = DrawState::default();
        apply_dsa(
            &mut s,
            &PipeDepthStencil {
                depth_enabled: 0,
                depth_writemask: 1,
                depth_func: 3,
                ..PipeDepthStencil::default()
            },
            Some(&PipeFbZbuf {
                base_va: 0,
                srd_format: 0x2500_0000,
                ..PipeFbZbuf::default()
            }),
        );
        assert_eq!(s.slots[SLOT_DB_CONTROL], 0);
        assert_eq!(s.slots[SLOT_DB_DEPTH_VA_LO], 0);
        assert_eq!(s.slots[SLOT_DB_DEPTH_VA_HI], 0);
    }

    /// `apply_dsa` gate independence: the Z SRD (slots 66/67) is written whenever
    /// the zbuf has a non-zero `base_va`, even when `depth_enabled` is 0, and the
    /// control word (slot 34) stays 0. The old wrong arm tied the SRD to
    /// `depth_enabled`. C: `lg1xx_state_map.c:1495` to `:1498`.
    #[test]
    fn apply_dsa_srd_gate_is_independent_of_depth_enabled() {
        let mut s = DrawState::default();
        apply_dsa(
            &mut s,
            &PipeDepthStencil {
                depth_enabled: 0,
                depth_writemask: 1,
                depth_func: 3,
                ..PipeDepthStencil::default()
            },
            Some(&PipeFbZbuf {
                base_va: 0x0001_020d_0000,
                srd_format: 0x2500_0000,
                ..PipeFbZbuf::default()
            }),
        );
        assert_eq!(s.slots[SLOT_DB_CONTROL], 0);
        assert_eq!(s.slots[SLOT_DB_DEPTH_VA_LO], 0x020d_0000);
        assert_eq!(s.slots[SLOT_DB_DEPTH_VA_HI], 0x2500_0001);
    }

    /// `apply_rast` ORs the cull bits into slot 20 without overwriting the CB
    /// base already there. C: `lg1xx_state_map.c:1520`, W2 three-tier capture.
    #[test]
    fn apply_rast_or_back_and_front_cull_bits() {
        let mut s = DrawState::default();
        s.slots[SLOT_RAST_CULL_BITS] = 0x3080_0000;
        apply_rast(
            &mut s,
            &PipeRasterizer {
                cull_face: FACE_BACK,
                ..PipeRasterizer::default()
            },
        );
        assert_eq!(s.slots[SLOT_RAST_CULL_BITS], 0x3080_0100);

        let mut s2 = DrawState::default();
        s2.slots[SLOT_RAST_CULL_BITS] = 0x3080_0000;
        apply_rast(
            &mut s2,
            &PipeRasterizer {
                cull_face: FACE_FRONT,
                ..PipeRasterizer::default()
            },
        );
        assert_eq!(s2.slots[SLOT_RAST_CULL_BITS], 0x3080_0080);
    }

    /// `apply_rast` with `cull_face` NONE writes nothing, so slot 20 keeps its
    /// base. The C NONE guard at `lg1xx_state_map.c:1537` is behaviorally
    /// redundant (`cull_face` 0 sets neither cull bit), so this test pins the
    /// output, not the guard, and mirrors the C.
    #[test]
    fn apply_rast_none_writes_nothing() {
        let mut s = DrawState::default();
        s.slots[SLOT_RAST_CULL_BITS] = 0x3080_0000;
        apply_rast(
            &mut s,
            &PipeRasterizer {
                cull_face: FACE_NONE,
                ..PipeRasterizer::default()
            },
        );
        assert_eq!(s.slots[SLOT_RAST_CULL_BITS], 0x3080_0000);
    }

    /// `apply_rast` with `cull_face` set to `FACE_FRONT_AND_BACK` sets both cull
    /// bits, the one input where both `&` tests fire. C: `lg1xx_state_map.c:1540`.
    #[test]
    fn apply_rast_front_and_back_sets_both_cull_bits() {
        let mut s = DrawState::default();
        s.slots[SLOT_RAST_CULL_BITS] = 0x3080_0000;
        apply_rast(
            &mut s,
            &PipeRasterizer {
                cull_face: FACE_FRONT_AND_BACK,
                ..PipeRasterizer::default()
            },
        );
        // Both cull bits OR into the CB base: 0x30800000 | 0x100 | 0x80 = 0x30800180.
        assert_eq!(s.slots[SLOT_RAST_CULL_BITS], 0x3080_0180);
    }

    /// `blend_is_identity` is true only for the (ADD, ONE, ZERO) pair on both
    /// channels with the logicop off. C: `lg1xx_state_map.c:1549`.
    #[test]
    fn blend_is_identity_detects_the_one_zero_pair() {
        let identity = PipeBlend {
            blend_enable: 1,
            rgb_func: BLEND_ADD,
            rgb_src_factor: BLENDFACTOR_ONE,
            rgb_dst_factor: BLENDFACTOR_ZERO,
            alpha_func: BLEND_ADD,
            alpha_src_factor: BLENDFACTOR_ONE,
            alpha_dst_factor: BLENDFACTOR_ZERO,
            ..PipeBlend::default()
        };
        assert!(blend_is_identity(&identity));

        let logicop = PipeBlend {
            logicop_enable: 1,
            ..identity
        };
        assert!(!blend_is_identity(&logicop));

        let src_alpha = PipeBlend {
            rgb_src_factor: BLENDFACTOR_SRC_ALPHA,
            ..identity
        };
        assert!(!blend_is_identity(&src_alpha));
    }

    /// `blend_is_identity` is false when any one of the six factor terms is off
    /// the identity, so a dropped term in the C six-term `&&` chain is caught.
    /// Each case sets one term to a non-identity value with the other five at
    /// identity and the logicop off. C: `lg1xx_state_map.c:1558` to `:1563`.
    #[test]
    fn blend_is_identity_is_false_for_each_non_identity_term() {
        let identity = PipeBlend {
            blend_enable: 1,
            rgb_func: BLEND_ADD,
            rgb_src_factor: BLENDFACTOR_ONE,
            rgb_dst_factor: BLENDFACTOR_ZERO,
            alpha_func: BLEND_ADD,
            alpha_src_factor: BLENDFACTOR_ONE,
            alpha_dst_factor: BLENDFACTOR_ZERO,
            ..PipeBlend::default()
        };
        // rgb_func off ADD (1 is SUBTRACT).
        assert!(!blend_is_identity(&PipeBlend {
            rgb_func: 1,
            ..identity
        }));
        // rgb_src_factor off ONE.
        assert!(!blend_is_identity(&PipeBlend {
            rgb_src_factor: BLENDFACTOR_SRC_ALPHA,
            ..identity
        }));
        // rgb_dst_factor off ZERO.
        assert!(!blend_is_identity(&PipeBlend {
            rgb_dst_factor: BLENDFACTOR_SRC_ALPHA,
            ..identity
        }));
        // alpha_func off ADD (1 is SUBTRACT).
        assert!(!blend_is_identity(&PipeBlend {
            alpha_func: 1,
            ..identity
        }));
        // alpha_src_factor off ONE.
        assert!(!blend_is_identity(&PipeBlend {
            alpha_src_factor: BLENDFACTOR_SRC_ALPHA,
            ..identity
        }));
        // alpha_dst_factor off ZERO.
        assert!(!blend_is_identity(&PipeBlend {
            alpha_dst_factor: BLENDFACTOR_SRC_ALPHA,
            ..identity
        }));
    }

    /// `blend_factor_encode` captures `ZERO`, `ONE`, `SRC_ALPHA` and
    /// `INV_SRC_ALPHA` and returns `None` for the rest. C: `lg1xx_state_map.c:1571`.
    #[test]
    fn blend_factor_encodes_the_captured_set() {
        assert_eq!(
            blend_factor_encode(BLENDFACTOR_ZERO),
            Some(SLOT40_FACTOR_ZERO)
        );
        assert_eq!(
            blend_factor_encode(BLENDFACTOR_ONE),
            Some(SLOT40_FACTOR_ONE)
        );
        assert_eq!(
            blend_factor_encode(BLENDFACTOR_SRC_ALPHA),
            Some(SLOT40_FACTOR_SRC_ALPHA)
        );
        assert_eq!(
            blend_factor_encode(BLENDFACTOR_INV_SRC_ALPHA),
            Some(SLOT40_FACTOR_ONE_MINUS_BIT | SLOT40_FACTOR_SRC_ALPHA)
        );
        // SRC_COLOR (2) is not captured.
        assert_eq!(blend_factor_encode(2), None);
    }

    /// `blend_comb_encode` captures only ADD. C: `lg1xx_state_map.c:1595`.
    #[test]
    fn blend_comb_encodes_only_add() {
        assert_eq!(blend_comb_encode(BLEND_ADD), Some(SLOT40_COMB_ADD));
        assert_eq!(blend_comb_encode(1), None);
    }

    /// `apply_blend` with blend off and the default colormask 0xf reconstructs
    /// the mask bits to the pre-set 0x78000000 base byte for byte. C:
    /// `lg1xx_state_map.c:1606`, capture noblend.
    #[test]
    fn apply_blend_default_colormask_reproduces_the_base() {
        let mut s = DrawState::default();
        s.slots[SLOT_CB_BLEND_CTRL] = 0x7800_0000;
        apply_blend(
            &mut s,
            &PipeBlend {
                blend_enable: 0,
                colormask: 0xf,
                ..PipeBlend::default()
            },
        );
        assert_eq!(s.slots[SLOT_CB_BLEND_CTRL], 0x7800_0000);
    }

    /// `apply_blend` with blend on and captured factors fills the enable, comb
    /// and factor fields over the reconstructed mask. C: `lg1xx_state_map.c:1641`.
    #[test]
    fn apply_blend_blend_on_encodes_the_fields() {
        let mut s = DrawState::default();
        s.slots[SLOT_CB_BLEND_CTRL] = 0x7800_0000;
        apply_blend(
            &mut s,
            &PipeBlend {
                blend_enable: 1,
                rgb_func: BLEND_ADD,
                rgb_src_factor: BLENDFACTOR_SRC_ALPHA,
                rgb_dst_factor: BLENDFACTOR_INV_SRC_ALPHA,
                alpha_func: BLEND_ADD,
                alpha_src_factor: BLENDFACTOR_SRC_ALPHA,
                alpha_dst_factor: BLENDFACTOR_INV_SRC_ALPHA,
                colormask: 0xf,
                ..PipeBlend::default()
            },
        );
        // mask 0x78000000 | enable | csrc(3)<<4 | cdst(0x13)<<9 |
        // asrc(3)<<17 | adst(0x13)<<22 = 0x7cc62631, the blendalpha capture.
        assert_eq!(s.slots[SLOT_CB_BLEND_CTRL], 0x7cc6_2631);
    }

    /// `apply_blend` with `blend_enable` 1 and an identity blend (ADD, ONE, ZERO
    /// on both channels) fills no enable, comb or factor bits, only the
    /// reconstructed mask. C: `lg1xx_state_map.c:1621` and `:1635`.
    #[test]
    fn apply_blend_identity_with_enable_writes_only_the_mask() {
        let mut s = DrawState::default();
        s.slots[SLOT_CB_BLEND_CTRL] = 0x7800_0000;
        apply_blend(
            &mut s,
            &PipeBlend {
                blend_enable: 1,
                rgb_func: BLEND_ADD,
                rgb_src_factor: BLENDFACTOR_ONE,
                rgb_dst_factor: BLENDFACTOR_ZERO,
                alpha_func: BLEND_ADD,
                alpha_src_factor: BLENDFACTOR_ONE,
                alpha_dst_factor: BLENDFACTOR_ZERO,
                colormask: 0xf,
                ..PipeBlend::default()
            },
        );
        // Identity, so enable is false: slot 40 keeps the reconstructed mask.
        assert_eq!(s.slots[SLOT_CB_BLEND_CTRL], 0x7800_0000);
    }

    /// `apply_blend` reconstructs the colour write mask from each single
    /// channel, pinning the name-matched `COLORMASK_X` to `SLOT40_MASK_X`
    /// mapping the C builds at `lg1xx_state_map.c:1630` to `:1633` against a G
    /// or B swap in either the condition or the output. The C RGB order inside
    /// bits 29 to 27 is pending capture, so this pins the mapping the C uses,
    /// not a proven order. C: `lg1xx_state.h:195` to `:196`.
    #[test]
    fn apply_blend_partial_colormask_pins_the_mask_order() {
        let mut s = DrawState::default();
        s.slots[SLOT_CB_BLEND_CTRL] = 0x7800_0000;
        // Each single channel with blend off. The clear step in apply_blend
        // drops the previous mask bit, so the four calls are independent.
        for (cm, mask) in [
            (COLORMASK_A, SLOT40_MASK_A),
            (COLORMASK_R, SLOT40_MASK_R),
            (COLORMASK_G, SLOT40_MASK_G),
            (COLORMASK_B, SLOT40_MASK_B),
        ] {
            apply_blend(
                &mut s,
                &PipeBlend {
                    blend_enable: 0,
                    colormask: cm,
                    ..PipeBlend::default()
                },
            );
            assert_eq!(s.slots[SLOT_CB_BLEND_CTRL], mask);
        }
    }

    /// `apply_blend` clears the old blend-control bits before rebuilding, so a
    /// repeated call with blend off does not keep a previous call's enable, comb
    /// or factor fields. The clear drops `SLOT40_BLEND_ALL` as well as
    /// `SLOT40_MASK_ALL`. C: `lg1xx_state_map.c:1638`.
    #[test]
    fn apply_blend_clear_drops_old_blend_bits() {
        let mut s = DrawState::default();
        // Pre-set every blend-control bit, then rebuild with blend off.
        s.slots[SLOT_CB_BLEND_CTRL] = SLOT40_BLEND_ALL;
        apply_blend(
            &mut s,
            &PipeBlend {
                blend_enable: 0,
                colormask: 0xf,
                ..PipeBlend::default()
            },
        );
        // The clear drops bits 0 to 26, the mask rebuilds to 0x78000000.
        assert_eq!(s.slots[SLOT_CB_BLEND_CTRL], 0x7800_0000);
    }

    /// `apply_blend` reproduces the blendone capture, an (ADD, ONE, ONE) blend
    /// on both channels with the full mask, exercising the `ONE` factor code end
    /// to end. C: `lg1xx_state.h:186`.
    #[test]
    fn apply_blend_reproduces_the_blendone_capture() {
        let mut s = DrawState::default();
        s.slots[SLOT_CB_BLEND_CTRL] = 0x7800_0000;
        apply_blend(
            &mut s,
            &PipeBlend {
                blend_enable: 1,
                rgb_func: BLEND_ADD,
                rgb_src_factor: BLENDFACTOR_ONE,
                rgb_dst_factor: BLENDFACTOR_ONE,
                alpha_func: BLEND_ADD,
                alpha_src_factor: BLENDFACTOR_ONE,
                alpha_dst_factor: BLENDFACTOR_ONE,
                colormask: 0xf,
                ..PipeBlend::default()
            },
        );
        // mask 0x78000000 | enable | csrc(1)<<4 | cdst(1)<<9 | asrc(1)<<17 |
        // adst(1)<<22 = 0x78420211, the blendone capture.
        assert_eq!(s.slots[SLOT_CB_BLEND_CTRL], 0x7842_0211);
    }

    /// `apply_blend` reproduces the blendmask capture, the blendalpha state with
    /// an A-only colormask, pinning a partial mask with blend on. C:
    /// `lg1xx_state.h:187`.
    #[test]
    fn apply_blend_reproduces_the_blendmask_capture() {
        let mut s = DrawState::default();
        s.slots[SLOT_CB_BLEND_CTRL] = 0x7800_0000;
        apply_blend(
            &mut s,
            &PipeBlend {
                blend_enable: 1,
                rgb_func: BLEND_ADD,
                rgb_src_factor: BLENDFACTOR_SRC_ALPHA,
                rgb_dst_factor: BLENDFACTOR_INV_SRC_ALPHA,
                alpha_func: BLEND_ADD,
                alpha_src_factor: BLENDFACTOR_SRC_ALPHA,
                alpha_dst_factor: BLENDFACTOR_INV_SRC_ALPHA,
                colormask: COLORMASK_A,
                ..PipeBlend::default()
            },
        );
        // mask A only 0x40000000 | enable | csrc(3)<<4 | cdst(0x13)<<9 |
        // asrc(3)<<17 | adst(0x13)<<22 = 0x44c62631, the blendmask capture.
        assert_eq!(s.slots[SLOT_CB_BLEND_CTRL], 0x44c6_2631);
    }

    /// `apply_blend` with an uncaptured rgb src factor `BLENDFACTOR_DST_ALPHA`
    /// falls the whole rgb group back to (ADD, ONE, ZERO), the C all-or-nothing
    /// arm, while the captured alpha group keeps its fields. C:
    /// `lg1xx_state_map.c:1648`.
    #[test]
    fn apply_blend_uncaptured_factor_falls_the_group_back() {
        let mut s = DrawState::default();
        s.slots[SLOT_CB_BLEND_CTRL] = 0x7800_0000;
        apply_blend(
            &mut s,
            &PipeBlend {
                blend_enable: 1,
                rgb_func: BLEND_ADD,
                rgb_src_factor: BLENDFACTOR_DST_ALPHA,
                rgb_dst_factor: BLENDFACTOR_SRC_ALPHA,
                alpha_func: BLEND_ADD,
                alpha_src_factor: BLENDFACTOR_SRC_ALPHA,
                alpha_dst_factor: BLENDFACTOR_INV_SRC_ALPHA,
                colormask: 0xf,
                ..PipeBlend::default()
            },
        );
        // rgb falls back to (ADD, ONE, ZERO): enable | csrc(0x1)<<4 |
        // cdst(0x11)<<9 = 0x2211. alpha keeps (SRC_ALPHA, INV_SRC_ALPHA):
        // asrc(3)<<17 | adst(0x13)<<22 = 0x4C60000. mask 0x78000000 |
        // 0x4C60000 | 0x2211 = 0x7CC62211. A partial fallback keeping cdst =
        // SRC_ALPHA would give 0x7CC60611, so this pins the all-or-nothing arm.
        assert_eq!(s.slots[SLOT_CB_BLEND_CTRL], 0x7CC6_2211);
    }

    /// `apply_rt_blend` writes nothing when the gate is off, so slots 41..47
    /// keep their zero init. C: `lg1xx_state_map.c:1696`.
    #[test]
    fn apply_rt_blend_gate_off_writes_nothing() {
        let mut s = DrawState::default();
        let mut blend = PipeBlend {
            num_rts: 2,
            ..PipeBlend::default()
        };
        blend.rt[1] = PipeRtBlend {
            blend_enable: 1,
            rgb_src_factor: BLENDFACTOR_SRC_ALPHA,
            colormask: 0xf,
            ..PipeRtBlend::default()
        };
        apply_rt_blend(&mut s, &blend, false);
        assert!((1..8).all(|i| s.slots[SLOT_CB_BLEND_CTRL + i] == 0));
    }

    /// `apply_rt_blend` with the gate on writes the per-RT control word to slot
    /// 41, reusing the slot 40 field macros. C: `lg1xx_state_map.c:1742`.
    #[test]
    fn apply_rt_blend_gate_on_writes_slot_41() {
        let mut s = DrawState::default();
        let mut blend = PipeBlend {
            num_rts: 2,
            ..PipeBlend::default()
        };
        blend.rt[1] = PipeRtBlend {
            blend_enable: 1,
            rgb_func: BLEND_ADD,
            rgb_src_factor: BLENDFACTOR_SRC_ALPHA,
            rgb_dst_factor: BLENDFACTOR_ZERO,
            alpha_func: BLEND_ADD,
            alpha_src_factor: BLENDFACTOR_SRC_ALPHA,
            alpha_dst_factor: BLENDFACTOR_ZERO,
            colormask: 0xf,
        };
        apply_rt_blend(&mut s, &blend, true);
        // mask 0x78000000 | enable | csrc(3)<<4 | cdst(0x11)<<9 |
        // asrc(3)<<17 | adst(0x11)<<22 = 0x7c462231.
        assert_eq!(s.slots[SLOT_CB_BLEND_CTRL + 1], 0x7c46_2231);
    }

    /// `apply_rt_blend` with an identity RT (`blend_enable` 1, `ADD`, `ONE`,
    /// `ZERO`) writes only the mask bits, no enable, comb or factor fields. C:
    /// `lg1xx_state_map.c:1711` to `:1717`.
    #[test]
    fn apply_rt_blend_identity_rt_writes_only_the_mask() {
        let mut s = DrawState::default();
        let mut blend = PipeBlend {
            num_rts: 2,
            ..PipeBlend::default()
        };
        blend.rt[1] = PipeRtBlend {
            blend_enable: 1,
            rgb_func: BLEND_ADD,
            rgb_src_factor: BLENDFACTOR_ONE,
            rgb_dst_factor: BLENDFACTOR_ZERO,
            alpha_func: BLEND_ADD,
            alpha_src_factor: BLENDFACTOR_ONE,
            alpha_dst_factor: BLENDFACTOR_ZERO,
            colormask: 0xf,
        };
        apply_rt_blend(&mut s, &blend, true);
        // Identity, so only the mask bits: colormask 0xf gives 0x78000000.
        assert_eq!(s.slots[SLOT_CB_BLEND_CTRL + 1], 0x7800_0000);
    }

    /// `apply_rt_blend` starts its loop at index 1, so slot 40 stays owned by
    /// `apply_blend`. The pre-set sentinel proves the loop start: with `0..n`
    /// the writer would overwrite slot 40 from `rt[0]`. C:
    /// `lg1xx_state_map.c:1702`.
    #[test]
    fn apply_rt_blend_leaves_slot_40_to_apply_blend() {
        let mut s = DrawState::default();
        let mut blend = PipeBlend {
            num_rts: 2,
            ..PipeBlend::default()
        };
        blend.rt[0] = PipeRtBlend {
            colormask: 0xf,
            ..PipeRtBlend::default()
        };
        blend.rt[1] = PipeRtBlend {
            blend_enable: 1,
            rgb_func: BLEND_ADD,
            rgb_src_factor: BLENDFACTOR_SRC_ALPHA,
            rgb_dst_factor: BLENDFACTOR_ZERO,
            alpha_func: BLEND_ADD,
            alpha_src_factor: BLENDFACTOR_SRC_ALPHA,
            alpha_dst_factor: BLENDFACTOR_ZERO,
            colormask: 0xf,
        };
        s.slots[SLOT_CB_BLEND_CTRL] = 0xdead_beef;
        apply_rt_blend(&mut s, &blend, true);
        // Slot 40 keeps the sentinel, slot 41 gets the rt[1] word 0x7c462231.
        assert_eq!(s.slots[SLOT_CB_BLEND_CTRL], 0xdead_beef);
        assert_eq!(s.slots[SLOT_CB_BLEND_CTRL + 1], 0x7c46_2231);
    }

    /// `apply_rt_cb_srd` writes nothing when the gate is off. C:
    /// `lg1xx_state_map.c:1764`.
    #[test]
    fn apply_rt_cb_srd_gate_off_writes_nothing() {
        let mut s = DrawState::default();
        let rt = [capture_cbuf(); MAX_RT];
        apply_rt_cb_srd(&mut s, &rt, 2, false, 1);
        assert!((1..8).all(|i| s.slots[SLOT_CB_SRD_LO + 2 * i] == 0));
    }

    /// `apply_rt_cb_srd` with the gate on writes the RT1 SRD to slots 52/53 and
    /// skips an unbound RT with a zero `base_va`. C: `lg1xx_state_map.c:1772`.
    #[test]
    fn apply_rt_cb_srd_gate_on_writes_and_skips_zero_base() {
        let mut s = DrawState::default();
        let mut rt = [PipeFbCbuf::default(); MAX_RT];
        rt[1] = capture_cbuf();
        apply_rt_cb_srd(&mut s, &rt, 2, true, 1);
        assert_eq!(s.slots[SLOT_CB_SRD_LO + 2], 0x020d_0000);
        assert_eq!(s.slots[SLOT_CB_SRD_HI + 2], 0x00c6_0001);

        // RT2 unbound (base_va 0) is skipped. A non-zero srd_format makes the
        // skip observable: without it cb_srd would write the format bits.
        let mut s2 = DrawState::default();
        let mut rt2 = [PipeFbCbuf::default(); MAX_RT];
        rt2[2].srd_format = 0x2500_0000;
        apply_rt_cb_srd(&mut s2, &rt2, 3, true, 1);
        assert_eq!(s2.slots[SLOT_CB_SRD_LO + 4], 0);
        assert_eq!(s2.slots[SLOT_CB_SRD_HI + 4], 0);
    }

    /// `apply_rt_cb_srd` starts its loop at index 1, so slots 50 and 51 stay
    /// owned by the earlier `cb_surface` writer. The pre-set sentinels prove the
    /// loop start: with `0..n` the writer would overwrite them from `rt[0]`. C:
    /// `lg1xx_state_map.c:1769`.
    #[test]
    fn apply_rt_cb_srd_leaves_slots_50_51_to_cb_surface() {
        let mut s = DrawState::default();
        let mut rt = [PipeFbCbuf::default(); MAX_RT];
        rt[0].base_va = 0x0001_2340_0000;
        rt[1] = capture_cbuf();
        s.slots[SLOT_CB_SRD_LO] = 0xdead_beef;
        s.slots[SLOT_CB_SRD_HI] = 0xcafe_babe;
        apply_rt_cb_srd(&mut s, &rt, 2, true, 1);
        // Slots 50 and 51 keep the sentinels, slots 52 and 53 get the rt[1]
        // SRD {0x020d0000, 0x00c60001}.
        assert_eq!(s.slots[SLOT_CB_SRD_LO], 0xdead_beef);
        assert_eq!(s.slots[SLOT_CB_SRD_HI], 0xcafe_babe);
        assert_eq!(s.slots[SLOT_CB_SRD_LO + 2], 0x020d_0000);
        assert_eq!(s.slots[SLOT_CB_SRD_HI + 2], 0x00c6_0001);
    }

    /// `multidraw_enabled` mirrors the single-source `lg1xx_env_truthy` parse:
    /// true when the option is non-empty and does not start with `0`. C:
    /// `lg1xx_state_map.c:2288` `lg1xx_multidraw_enabled` and `:47`
    /// `lg1xx_env_truthy`.
    #[test]
    fn multidraw_enabled_mirrors_the_env_truthy_parse() {
        assert!(!multidraw_enabled(None));
        assert!(!multidraw_enabled(Some("")));
        assert!(!multidraw_enabled(Some("0")));
        assert!(!multidraw_enabled(Some("00")));
        assert!(!multidraw_enabled(Some("0x0")));
        assert!(!multidraw_enabled(Some("0abc")));
        assert!(multidraw_enabled(Some("1")));
        assert!(multidraw_enabled(Some("2")));
        assert!(multidraw_enabled(Some("abc")));
    }

    /// `draw_segment_count` returns 1 with the gate off, for a single draw, or
    /// for an invalid count, so the caller takes the historical single-segment
    /// path byte for byte. C: `lg1xx_state_map.c:2294`
    /// `lg1xx_draw_segment_count`.
    #[test]
    fn draw_segment_count_falls_back_to_one() {
        assert_eq!(draw_segment_count(0, true), 1);
        assert_eq!(draw_segment_count(1, true), 1);
        assert_eq!(draw_segment_count(5, true), 5);
        assert_eq!(draw_segment_count(5, false), 1);
        assert_eq!(draw_segment_count(0, false), 1);
        assert_eq!(draw_segment_count(1, false), 1);
    }

    /// The clear path with every input set: the clear fallbacks (prim 0 to
    /// TRIANGLES, `num_attrs` 0 to 1, `vertex_count` 0 to 3), the descriptor table
    /// with the X11 offsets, the event VAs, the bound surface patches and
    /// `cb_surface` with the shipped `size_derive` overwrite of slots 23 and 39,
    /// the VBO SRD pointer and the clear colour. C: `lg1xx_state_map.c:2240`
    /// `lg1xx_state_map_apply_clear`.
    #[test]
    fn apply_clear_clear_path_writes_the_defaults() {
        let input = MapInput {
            prim: 0,
            num_attrs: 0,
            vertex_count: 0,
            flags: MAP_X11,
            arena_va: 0x0000_1000_0000,
            vs_va: 0x0000_2000_0000,
            fs_va: 0x0000_3000_0000,
            cbuf: Some(capture_cbuf()),
            vbo_srd_va: 0x0000_4000_0000,
            clear: Some(PipeClear {
                r: 1.0,
                g: 0.5,
                b: 0.25,
                a: 1.0,
            }),
            ..MapInput::default()
        };
        let mut s = DrawState::default();
        s.slots[SLOT_INITIATOR] = 0xdead_beef;
        apply_clear(&mut s, &input, CbSurfaceGates::default(), false);

        // The clear fallbacks: prim 0 becomes TRIANGLES (4), num_attrs 0
        // becomes 1 and vertex_count 0 becomes 3, so the initiator is BIT30 |
        // (4 << 8) with no attribute field (one attribute, no varying).
        assert_eq!(s.slots[SLOT_INITIATOR], 0x4000_0400);
        assert_eq!(s.slots[SLOT_VERTEX_COUNT], 3);

        // The descriptor table with the X11 B, C and F offsets.
        assert_eq!(s.slots[SLOT_DESC_BASE_LO], 0x1000_0000);
        assert_eq!(s.slots[SLOT_DESC_A_LO], 0x1000_0100);
        assert_eq!(s.slots[SLOT_DESC_B_LO], 0x1000_2c00);
        assert_eq!(s.slots[SLOT_DESC_F_LO], 0x1000_3400);

        // The event VAs.
        assert_eq!(s.slots[SLOT_EVENT1_VA_LO], 0x2000_0000);
        assert_eq!(s.slots[SLOT_EVENT2_VA_LO], 0x3000_0000);

        // The bound surface: the cb_surface SRD, the X11 slot 20 and blend
        // base, and the derived slot 38 and slot 49.
        assert_eq!(s.slots[SLOT_CB_SRD_LO], 0x020d_0000);
        assert_eq!(s.slots[SLOT_CB_SRD_HI], 0x00c6_0001);
        assert_eq!(s.slots[SLOT_CB_BASE_LO], 0x3080_0000);
        assert_eq!(s.slots[SLOT_CB_BLEND_CTRL], 0x7800_0000);
        assert_eq!(s.slots[SLOT_MISC38], 0x0100_0000);
        assert_eq!(s.slots[SLOT_MISC49], 0x0100_0100);

        // The shipped size_derive overwrite of the clear path: slot 23 is 0 and
        // slot 39 is 1, replacing the cb_surface values 0x0400ffff and
        // 0x00040000.
        assert_eq!(s.slots[SLOT_VIEWPORT], 0x0000_0000);
        assert_eq!(s.slots[SLOT_CB_SIZE], 0x0000_0001);

        // The VBO SRD pointer overrides the descriptor C offset at slot 84.
        assert_eq!(s.slots[SLOT_DESC_C_LO], 0x4000_0000);
        assert_eq!(s.slots[SLOT_DESC_C_LO + 1], 0x0000_0000);

        // The clear colour overwrites the descriptor D and E VAs at slots
        // 100..103.
        assert_eq!(s.slots[SLOT_CLEAR_R], 0x3f80_0000);
        assert_eq!(s.slots[SLOT_CLEAR_G], 0x3f00_0000);
        assert_eq!(s.slots[SLOT_CLEAR_B], 0x3e80_0000);
        assert_eq!(s.slots[SLOT_CLEAR_A], 0x3f80_0000);
    }

    /// Without the X11 flag the bound surface block is skipped even when a
    /// cbuf is present: no x11 patches, no `cb_surface`, and slots 23 and 39 keep
    /// the init values. The descriptor table and the event VAs still run. C:
    /// `lg1xx_state_map.c:2259` the `if (x11 && ...)` gate.
    #[test]
    fn apply_clear_non_x11_skips_the_surface_block() {
        let input = MapInput {
            flags: 0,
            arena_va: 0x0000_1000_0000,
            vs_va: 0x0000_2000_0000,
            cbuf: Some(capture_cbuf()),
            ..MapInput::default()
        };
        let mut s = DrawState::default();
        apply_clear(&mut s, &input, CbSurfaceGates::default(), false);

        // The init values survive: no cb_surface overwrite.
        assert_eq!(s.slots[SLOT_VIEWPORT], CB_PITCH_FORMAT);
        assert_eq!(s.slots[SLOT_CB_SIZE], CB_SIZE);
        // The CB SRD slots stay zero, the init does not write them and there
        // are no x11 patches.
        assert_eq!(s.slots[SLOT_CB_SRD_LO], 0x0000_0000);
        assert_eq!(s.slots[SLOT_CB_SRD_HI], 0x0000_0000);
        // The slot 20 keeps the init headless base.
        assert_eq!(s.slots[SLOT_CB_BASE_LO], CB_BASE_VA);
        // The descriptor table and the event VAs still run.
        assert_eq!(s.slots[SLOT_DESC_BASE_LO], 0x1000_0000);
        assert_eq!(s.slots[SLOT_EVENT1_VA_LO], 0x2000_0000);
    }

    /// With the `size_derive` gate off the clear path keeps the `cb_surface` slot
    /// 23 and slot 39 values instead of the 0 and 1 overwrite. C:
    /// `lg1xx_state_map.c:2262` the `lg1xx_size_derive_enabled()` gate.
    #[test]
    fn apply_clear_size_derive_off_keeps_the_cb_surface_values() {
        let input = MapInput {
            flags: MAP_X11,
            cbuf: Some(capture_cbuf()),
            ..MapInput::default()
        };
        let gates = CbSurfaceGates {
            size_derive: false,
            ..CbSurfaceGates::default()
        };
        let mut s = DrawState::default();
        apply_clear(&mut s, &input, gates, false);

        // cb_surface wrote these and the size_derive overwrite did not run.
        assert_eq!(s.slots[SLOT_VIEWPORT], 0x0400_ffff);
        assert_eq!(s.slots[SLOT_CB_SIZE], 0x0004_0000);
    }

    /// The VBO SRD pointer is written after the descriptor table, so it
    /// overrides the C-offset VA at slot 84, and a zero pointer leaves the
    /// descriptor C offset in place. C: `lg1xx_state_map.c:2270` the
    /// `if (in->vbo_srd_va)` write after `apply_desc_table`.
    #[test]
    fn apply_clear_vbo_srd_overrides_the_desc_table_c_offset() {
        let input = MapInput {
            flags: MAP_X11,
            arena_va: 0x0000_1000_0000,
            vbo_srd_va: 0x0000_4000_0000,
            ..MapInput::default()
        };
        let mut s = DrawState::default();
        apply_clear(&mut s, &input, CbSurfaceGates::default(), false);
        // The desc table wrote slot 84 = arena + 0x2b00 = 0x10002b00, then the
        // VBO SRD overrode it.
        assert_eq!(s.slots[SLOT_DESC_C_LO], 0x4000_0000);
        assert_eq!(s.slots[SLOT_DESC_C_LO + 1], 0x0000_0000);

        // A zero vbo_srd_va leaves the desc-table C offset in place.
        let mut s2 = DrawState::default();
        let input2 = MapInput {
            flags: MAP_X11,
            arena_va: 0x0000_1000_0000,
            vbo_srd_va: 0,
            ..MapInput::default()
        };
        apply_clear(&mut s2, &input2, CbSurfaceGates::default(), false);
        assert_eq!(s2.slots[SLOT_DESC_C_LO], 0x1000_2b00);
    }

    /// The `clear_ia_bit22` gate threads to `set_initiator`, but with the shipped
    /// `INITIATOR_2ATTR` (0x01010000, bits 24 and 16, no bit 22) clearing bit 22
    /// is a no-op, so the gate does not change the initiator and both arms
    /// agree. The C inline comment "0x41400400 -> 0x41000400" at
    /// `lg1xx_state.c:95` is stale. C: `lg1xx_state.c:85`
    /// `lg1xx_draw_state_set_initiator`.
    #[test]
    fn apply_clear_clear_ia_bit22_is_a_noop_on_the_shipped_constants() {
        let input = MapInput {
            num_attrs: 2,
            ..MapInput::default()
        };
        let mut s_off = DrawState::default();
        apply_clear(&mut s_off, &input, CbSurfaceGates::default(), false);
        let mut s_on = DrawState::default();
        apply_clear(&mut s_on, &input, CbSurfaceGates::default(), true);
        // prim 0 becomes TRIANGLES (4), two attributes set INITIATOR_2ATTR,
        // and bit 22 is not set in it, so the gate changes nothing.
        assert_eq!(s_off.slots[SLOT_INITIATOR], 0x4101_0400);
        assert_eq!(s_on.slots[SLOT_INITIATOR], 0x4101_0400);
    }

    /// With the X11 flag set but a zero cbuf `base_va`, the bound surface block
    /// is skipped: no x11 patches, no `cb_surface`, the CB SRD slots stay zero and
    /// slot 20 keeps the init headless base. C: `lg1xx_state_map.c:2259` the
    /// `in->cbuf->base_va` term of the gate.
    #[test]
    fn apply_clear_x11_zero_base_va_skips_the_surface_block() {
        let input = MapInput {
            flags: MAP_X11,
            cbuf: Some(PipeFbCbuf::default()),
            ..MapInput::default()
        };
        let mut s = DrawState::default();
        apply_clear(&mut s, &input, CbSurfaceGates::default(), false);
        // The surface block is skipped, the CB SRD slots stay zero.
        assert_eq!(s.slots[SLOT_CB_SRD_LO], 0x0000_0000);
        assert_eq!(s.slots[SLOT_CB_SRD_HI], 0x0000_0000);
        // Slot 20 keeps the init headless base.
        assert_eq!(s.slots[SLOT_CB_BASE_LO], CB_BASE_VA);
        // Slot 23 and 39 keep the init values.
        assert_eq!(s.slots[SLOT_VIEWPORT], CB_PITCH_FORMAT);
        assert_eq!(s.slots[SLOT_CB_SIZE], CB_SIZE);
    }

    /// With a zero `arena_va` the descriptor table is skipped and the descriptor
    /// slots stay at zero. C: `lg1xx_state_map.c:2254` the `if (in->arena_va)`
    /// guard.
    #[test]
    fn apply_clear_zero_arena_va_skips_the_desc_table() {
        let input = MapInput {
            arena_va: 0,
            ..MapInput::default()
        };
        let mut s = DrawState::default();
        apply_clear(&mut s, &input, CbSurfaceGates::default(), false);
        // The descriptor slots stay zero, apply_desc_table did not run.
        assert_eq!(s.slots[SLOT_DESC_BASE_LO], 0x0000_0000);
        assert_eq!(s.slots[SLOT_DESC_A_LO], 0x0000_0000);
        assert_eq!(s.slots[SLOT_DESC_B_LO], 0x0000_0000);
        assert_eq!(s.slots[SLOT_DESC_C_LO], 0x0000_0000);
        assert_eq!(s.slots[SLOT_DESC_D_LO], 0x0000_0000);
        assert_eq!(s.slots[SLOT_DESC_E_LO], 0x0000_0000);
        assert_eq!(s.slots[SLOT_DESC_F_LO], 0x0000_0000);
    }

    /// A minimal geometry draw input: a non-textured 3-vertex triangle with no
    /// bound surface, no arena, no shaders and no state pointers. Every apply
    /// test starts from this and overrides the field it exercises.
    fn apply_test_input() -> MapInput {
        MapInput {
            prim: PRIM_TRIANGLES,
            num_attrs: 1,
            vertex_count: 3,
            ..MapInput::default()
        }
    }

    /// A bound render surface with the given geometry, the capture base VA and
    /// the BGRA8 slot51 format.
    fn bound_cbuf(width: u32, height: u32, pitch: u32, size: u32, is_offscreen: u32) -> PipeFbCbuf {
        PipeFbCbuf {
            base_va: 0x0001_020d_0000,
            width,
            height,
            pitch,
            srd_format: 0x00c6_0000,
            size,
            is_offscreen,
        }
    }

    /// The default path with a minimal geometry input leaves the init state
    /// unchanged: every block that writes rewrites its slot to the value the
    /// init already holds, and the two default-on gates `cb_offscreen_surf` and
    /// `rt_num_bits` find no surface and no render target. C:
    /// `lg1xx_state_map.c:978` the whole function.
    #[test]
    fn apply_default_path_leaves_the_init_state() {
        let input = apply_test_input();
        let mut got = DrawState::default();
        apply(
            &mut got,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        let mut want = DrawState::default();
        draw_state_init(&mut want);
        assert_eq!(got, want);
    }

    /// The initiator and vertex count write the raw prim and count. C:
    /// `lg1xx_state_map.c:1047` and `:1048`.
    #[test]
    fn apply_writes_the_initiator_and_vertex_count() {
        let input = apply_test_input();
        let mut s = DrawState::default();
        apply(
            &mut s,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        assert_eq!(
            s.slots[SLOT_INITIATOR],
            INITIATOR_BIT30 | (PRIM_TRIANGLES << INITIATOR_PRIM_SHIFT)
        );
        assert_eq!(s.slots[SLOT_VERTEX_COUNT], 3);
    }

    /// Apply writes the closed slot 5 `vertices_per_patch` when it is nonzero,
    /// and a zero keeps the init default 3. C: `lg1xx_state_map.c:1052` to `:1053`.
    #[test]
    fn apply_writes_vertices_per_patch_when_nonzero() {
        let input = MapInput {
            vertices_per_patch: 6,
            ..apply_test_input()
        };
        let mut s = DrawState::default();
        apply(
            &mut s,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        assert_eq!(s.slots[5], 6);
    }

    /// Apply passes the raw prim and vertex count with no fallbacks, so prim 0
    /// gives the bare initiator word and a zero count stays zero. C:
    /// `lg1xx_state_map.c:1047` and `:1048`.
    #[test]
    fn apply_passes_the_raw_initiator_and_count_without_fallbacks() {
        let input = MapInput {
            prim: 0,
            vertex_count: 0,
            ..apply_test_input()
        };
        let mut s = DrawState::default();
        apply(
            &mut s,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        assert_eq!(s.slots[SLOT_INITIATOR], INITIATOR_BIT30);
        assert_eq!(s.slots[SLOT_VERTEX_COUNT], 0);
    }

    /// The textured flag threads into the initiator varying arm. C:
    /// `lg1xx_state_map.c:1047` passes `in->textured` as the varying argument
    /// to `lg1xx_draw_state_set_initiator` (`lg1xx_state.c:99`), so a
    /// `textured: 1` draw with one attribute sets `INITIATOR_1ATTR_VARYING`.
    #[test]
    fn apply_threads_textured_into_the_initiator_varying_arm() {
        let input = MapInput {
            textured: 1,
            ..apply_test_input()
        };
        let mut s = DrawState::default();
        apply(
            &mut s,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        assert_eq!(
            s.slots[SLOT_INITIATOR],
            INITIATOR_BIT30 | INITIATOR_1ATTR_VARYING | (PRIM_TRIANGLES << INITIATOR_PRIM_SHIFT)
        );
    }

    /// Two attributes set the 2attr field, and the clear bit 22 gate is a
    /// no-op on the shipped 2attr constant, so both arms give the same word.
    /// C: `lg1xx_state_map.c:1047` and `lg1xx_state.c:96`.
    #[test]
    fn apply_two_attributes_set_the_2attr_field() {
        let input = MapInput {
            num_attrs: 2,
            ..apply_test_input()
        };
        let want = INITIATOR_BIT30 | (PRIM_TRIANGLES << INITIATOR_PRIM_SHIFT) | INITIATOR_2ATTR;
        let mut s = DrawState::default();
        apply(
            &mut s,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        assert_eq!(s.slots[SLOT_INITIATOR], want);

        let gates = ApplyGates {
            clear_ia_bit22: true,
            ..ApplyGates::default()
        };
        let mut s2 = DrawState::default();
        apply(&mut s2, &input, CbSurfaceGates::default(), gates);
        assert_eq!(s2.slots[SLOT_INITIATOR], want);
    }

    /// The slot 86 reset is a no-op on the zeroed init, and the S10 diagnostic
    /// runs after it so it wins. C: `lg1xx_state_map.c:1003` and `:1011`.
    #[test]
    fn apply_slot86_reset_is_a_noop_and_test_s10_wins() {
        let input = apply_test_input();
        let mut s = DrawState::default();
        apply(
            &mut s,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        assert_eq!(s.slots[SLOT_DRAW1_CLEAR_A], 0x0000_0000);

        let gates = ApplyGates {
            slot86_reset: true,
            ..ApplyGates::default()
        };
        let mut s2 = DrawState::default();
        apply(&mut s2, &input, CbSurfaceGates::default(), gates);
        assert_eq!(s2.slots[SLOT_DRAW1_CLEAR_A], 0x0000_0000);

        let gates = ApplyGates {
            slot86_reset: true,
            test_s10: Some(0x3f80_0000),
            ..ApplyGates::default()
        };
        let mut s3 = DrawState::default();
        apply(&mut s3, &input, CbSurfaceGates::default(), gates);
        assert_eq!(s3.slots[SLOT_DRAW1_CLEAR_A], 0x3f80_0000);
    }

    /// The slot 68 VS head tracks the declarations: the vgpr decl writes byte
    /// 1, the sgpr decl writes byte 0, and the bit 11 proxy raises bit 11 for
    /// two or more attributes or the gate. C: `lg1xx_state_map.c:1025` to
    /// `:1044`.
    #[test]
    fn apply_slot68_tracks_the_vs_declarations() {
        let input = MapInput {
            vs_vgpr_decl: 9,
            ..apply_test_input()
        };
        let mut s = DrawState::default();
        apply(
            &mut s,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        assert_eq!(s.slots[SLOT_EVENT1_HEAD], 0x0000_0910);

        let input = MapInput {
            num_attrs: 2,
            ..apply_test_input()
        };
        let mut s2 = DrawState::default();
        apply(
            &mut s2,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        assert_eq!(s2.slots[SLOT_EVENT1_HEAD], 0x0000_0c10);

        let gates = ApplyGates {
            test_slot68_bit11: true,
            ..ApplyGates::default()
        };
        let mut s3 = DrawState::default();
        apply(
            &mut s3,
            &apply_test_input(),
            CbSurfaceGates::default(),
            gates,
        );
        assert_eq!(s3.slots[SLOT_EVENT1_HEAD], 0x0000_0c10);

        let input = MapInput {
            vs_sgpr_decl: 20,
            ..apply_test_input()
        };
        let mut s4 = DrawState::default();
        apply(
            &mut s4,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        assert_eq!(s4.slots[SLOT_EVENT1_HEAD], 0x0000_0414);
    }

    /// The textured quad block writes the five hardcoded slots. C:
    /// `lg1xx_state_map.c:1084` to `:1091`. With `vertex_count` zero the block
    /// falls back to 6 and the vertex window below skips its slot 8 write, so
    /// the slot 8 assertion sees the block's own value.
    #[test]
    fn apply_textured_block_writes_the_quad_slots() {
        let input = MapInput {
            textured: 1,
            vertex_count: 0,
            ..apply_test_input()
        };
        let mut s = DrawState::default();
        apply(
            &mut s,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        assert_eq!(s.slots[8], 5);
        assert_eq!(s.slots[SLOT_EVENT1_PARAM], 0x0064_0401);
        assert_eq!(s.slots[SLOT_EVENT2_HEAD], 0x0000_1820);
        assert_eq!(s.slots[SLOT_EVENT2_PARAM], 0x00a4_0202);
        assert_eq!(s.slots[SLOT_EVENT2_EXTRA], 0x0002_0002);
    }

    /// The FS head derivation writes the decl bytes into slot 92. C:
    /// `lg1xx_state_map.c:1118` to `:1134`.
    #[test]
    fn apply_fs_head_derivation_writes_the_decl_bytes() {
        let input = MapInput {
            fs_vgpr_decl: 5,
            fs_sgpr_decl: 20,
            ..apply_test_input()
        };
        let mut s = DrawState::default();
        apply(
            &mut s,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        // init 0x1810, the vgpr write zeroes bits 8 to 15 so byte1 5 gives
        // 0x0510, then the sgpr write gives byte0 20 and 0x0514.
        assert_eq!(s.slots[SLOT_EVENT2_HEAD], 0x0000_0514);
    }

    /// With `fs_vgpr_decl` zero and `fs_vgpr_floor` set, the GOV-0154 floor arm
    /// writes the ceiling into slot 92 byte 1, the oracle and FS BIN path. C:
    /// `lg1xx_state_map.c:1122` to `:1127`.
    #[test]
    fn apply_writes_the_vgpr_floor_ceiling() {
        let input = MapInput {
            fs_vgpr_floor: 0x40,
            ..apply_test_input()
        };
        let mut s = DrawState::default();
        apply(
            &mut s,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        // init 0x1810, the floor arm zeroes bits 8 to 15 so byte1 0x40 gives
        // 0x4010.
        assert_eq!(s.slots[SLOT_EVENT2_HEAD], 0x0000_4010);
    }

    /// The raise-only gate writes a decl byte only when it exceeds the current
    /// byte. C: `lg1xx_state_map.c:1120` and `:1131`.
    #[test]
    fn apply_fs_head_raise_only_raises_only() {
        let input = MapInput {
            fs_vgpr_decl: 5,
            fs_sgpr_decl: 20,
            ..apply_test_input()
        };
        let gates = ApplyGates {
            fs_head_raise_only: true,
            ..ApplyGates::default()
        };
        let mut s = DrawState::default();
        apply(&mut s, &input, CbSurfaceGates::default(), gates);
        // byte1 5 is not above the init 0x18 so it stays, byte0 20 is above
        // the init 0x10 so it writes: 0x1810 becomes 0x1814.
        assert_eq!(s.slots[SLOT_EVENT2_HEAD], 0x0000_1814);
    }

    /// The legacy gate bypasses the whole FS head block, so slot 92 and the
    /// carrier slot 96 keep their init values. C: `lg1xx_state_map.c:1114`.
    #[test]
    fn apply_fs_head_legacy_bypasses_the_block() {
        let input = MapInput {
            fs_vgpr_decl: 5,
            fs_sgpr_decl: 20,
            fs_input_ena: 0x1234,
            ..apply_test_input()
        };
        let gates = ApplyGates {
            fs_head_legacy: true,
            ..ApplyGates::default()
        };
        let mut s = DrawState::default();
        apply(&mut s, &input, CbSurfaceGates::default(), gates);
        assert_eq!(s.slots[SLOT_EVENT2_HEAD], 0x0000_1810);
        assert_eq!(s.slots[SLOT_EVENT2_EXTRA], 0x0001_0001);
    }

    /// The carrier gate takes the slot 96 low half from the ADDR field, and
    /// without it the low half comes from ENA. C: `lg1xx_state_map.c:1143`.
    #[test]
    fn apply_slot96_carriers_use_addr_when_the_gate_is_on() {
        let input = MapInput {
            fs_input_ena: 0x0001,
            fs_input_addr: 0x0002,
            ..apply_test_input()
        };
        let gates = ApplyGates {
            fs_head_from_carriers: true,
            ..ApplyGates::default()
        };
        let mut s = DrawState::default();
        apply(&mut s, &input, CbSurfaceGates::default(), gates);
        assert_eq!(s.slots[SLOT_EVENT2_EXTRA], 0x0001_0002);

        let mut s2 = DrawState::default();
        apply(
            &mut s2,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        assert_eq!(s2.slots[SLOT_EVENT2_EXTRA], 0x0001_0001);
    }

    /// The element-count gate writes slot 96 from the attribute count, and the
    /// value knob runs after it so it wins. C: `lg1xx_state_map.c:1172` and
    /// `:1182`.
    #[test]
    fn apply_slot96_from_attrs_and_test_slot96_val() {
        let input = MapInput {
            num_attrs: 2,
            ..apply_test_input()
        };
        let gates = ApplyGates {
            slot96_from_attrs: true,
            ..ApplyGates::default()
        };
        let mut s = DrawState::default();
        apply(&mut s, &input, CbSurfaceGates::default(), gates);
        assert_eq!(s.slots[SLOT_EVENT2_EXTRA], 0x0002_0002);

        let input = MapInput {
            ..apply_test_input()
        };
        let mut s2 = DrawState::default();
        apply(&mut s2, &input, CbSurfaceGates::default(), gates);
        assert_eq!(s2.slots[SLOT_EVENT2_EXTRA], 0x0001_0001);

        let gates = ApplyGates {
            slot96_from_attrs: true,
            test_slot96_val: Some(0x0003_0003),
            ..ApplyGates::default()
        };
        let mut s3 = DrawState::default();
        apply(&mut s3, &input, CbSurfaceGates::default(), gates);
        assert_eq!(s3.slots[SLOT_EVENT2_EXTRA], 0x0003_0003);
    }

    /// The vertex index window writes start to slots 6 and 7 and start plus
    /// count minus one to slot 8. C: `lg1xx_state_map.c:1199` to `:1203`.
    #[test]
    fn apply_vertex_index_window_derives_slots_6_7_8() {
        let input = MapInput {
            vertex_count: 6,
            start: 3,
            ..apply_test_input()
        };
        let mut s = DrawState::default();
        apply(
            &mut s,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        assert_eq!(s.slots[6], 3);
        assert_eq!(s.slots[7], 3);
        assert_eq!(s.slots[8], 8);
    }

    /// The code-length derivations write the plus-20 field into slots 69 and
    /// 93. C: `lg1xx_state_map.c:1211` and `:1230`.
    #[test]
    fn apply_code_length_derivations_write_slots_69_and_93() {
        let input = MapInput {
            vs_code_size: 80,
            fs_code_size: 160,
            fs_input_vgprs: 4,
            ..apply_test_input()
        };
        let mut s = DrawState::default();
        apply(
            &mut s,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        // (80 + 20) << 16 | 0x401.
        assert_eq!(s.slots[SLOT_EVENT1_PARAM], 0x0064_0401);
        // (160 + 20) << 16 | 4 << 8 | 2.
        assert_eq!(s.slots[SLOT_EVENT2_PARAM], 0x00b4_0402);
    }

    /// Under the legacy gate the slot 93 byte1 source is zero, so with no code
    /// size the block does not run and slot 93 keeps its init value. C:
    /// `lg1xx_state_map.c:1232`.
    #[test]
    fn apply_slot93_legacy_falls_back_to_the_constant() {
        let input = MapInput {
            fs_input_vgprs: 4,
            ..apply_test_input()
        };
        let gates = ApplyGates {
            fs_head_legacy: true,
            ..ApplyGates::default()
        };
        let mut s = DrawState::default();
        apply(&mut s, &input, CbSurfaceGates::default(), gates);
        assert_eq!(s.slots[SLOT_EVENT2_PARAM], 0x003c_0202);
    }

    /// Without a code size but with the FS input vgpr count, the slot 93 block
    /// runs and writes byte 1 over the init high half. C:
    /// `lg1xx_state_map.c:1234`.
    #[test]
    fn apply_slot93_fs_input_vgprs_writes_byte1() {
        let input = MapInput {
            fs_input_vgprs: 4,
            ..apply_test_input()
        };
        let mut s = DrawState::default();
        apply(
            &mut s,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        // The init high half 0x003c0000, byte1 4, byte0 2.
        assert_eq!(s.slots[SLOT_EVENT2_PARAM], 0x003c_0402);
    }

    /// The size derive overwrite writes the closed geometry constants to slots
    /// 23 and 39, overriding the surface-derived values. C:
    /// `lg1xx_state_map.c:1281`.
    #[test]
    fn apply_size_derive_overwrites_slot23_and_39() {
        let input = MapInput {
            cbuf: Some(bound_cbuf(512, 256, 0x800, 0x80000, 0)),
            ..apply_test_input()
        };
        let mut s = DrawState::default();
        apply(
            &mut s,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        assert_eq!(s.slots[SLOT_VIEWPORT], 0x0400_ffff);
        assert_eq!(s.slots[SLOT_CB_SIZE], 0x0004_0000);

        let cb_gates = CbSurfaceGates {
            size_derive: false,
            ..CbSurfaceGates::default()
        };
        let mut s2 = DrawState::default();
        apply(&mut s2, &input, cb_gates, ApplyGates::default());
        // The surface pitch and size stay.
        assert_eq!(s2.slots[SLOT_VIEWPORT], 0x0800_ffff);
        assert_eq!(s2.slots[SLOT_CB_SIZE], 0x0008_0000);
    }

    /// The slot 32 derive writes the viewport precision pack, and the legacy
    /// gate keeps it zero. C: `lg1xx_state_map.c:1292`.
    #[test]
    fn apply_slot32_derive_and_legacy() {
        let input = MapInput {
            cbuf: Some(bound_cbuf(800, 600, 0x800, 0x80000, 0)),
            ..apply_test_input()
        };
        let mut s = DrawState::default();
        apply(
            &mut s,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        assert_eq!(s.slots[SLOT_CB_BLEND_ALT32], 0x029d_07ae);

        let gates = ApplyGates {
            slot32_legacy: true,
            ..ApplyGates::default()
        };
        let mut s2 = DrawState::default();
        apply(&mut s2, &input, CbSurfaceGates::default(), gates);
        assert_eq!(s2.slots[SLOT_CB_BLEND_ALT32], 0x0000_0000);
    }

    /// The T-FBP block replaces the slot 20 base for an offscreen surface and
    /// for the display linear gates, keeping the cull bits. C:
    /// `lg1xx_state_map.c:1316` to `:1345`.
    #[test]
    fn apply_t_fbp_sets_the_surface_bases() {
        let offscreen = MapInput {
            cbuf: Some(bound_cbuf(256, 256, 0x400, 0x40000, 1)),
            ..apply_test_input()
        };
        let mut s = DrawState::default();
        apply(
            &mut s,
            &offscreen,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        assert_eq!(s.slots[SLOT_RAST_CULL_BITS], 0x2080_1000);

        let gates = ApplyGates {
            cb_offscreen_surf: false,
            ..ApplyGates::default()
        };
        let mut s2 = DrawState::default();
        apply(&mut s2, &offscreen, CbSurfaceGates::default(), gates);
        // The gate off keeps the X11 base.
        assert_eq!(s2.slots[SLOT_RAST_CULL_BITS], 0x3080_0000);

        let onscreen = MapInput {
            cbuf: Some(bound_cbuf(256, 256, 0x400, 0x40000, 0)),
            ..apply_test_input()
        };
        let gates = ApplyGates {
            cb_display_linear: Some(false),
            ..ApplyGates::default()
        };
        let mut s3 = DrawState::default();
        apply(&mut s3, &onscreen, CbSurfaceGates::default(), gates);
        assert_eq!(s3.slots[SLOT_RAST_CULL_BITS], 0x3080_1000);

        let gates = ApplyGates {
            cb_display_linear: Some(true),
            ..ApplyGates::default()
        };
        let mut s4 = DrawState::default();
        apply(&mut s4, &onscreen, CbSurfaceGates::default(), gates);
        assert_eq!(s4.slots[SLOT_RAST_CULL_BITS], 0x2080_1000);

        let gates = ApplyGates {
            present_linear_cb: true,
            ..ApplyGates::default()
        };
        let mut s5 = DrawState::default();
        apply(&mut s5, &onscreen, CbSurfaceGates::default(), gates);
        assert_eq!(s5.slots[SLOT_RAST_CULL_BITS], 0x3080_1000);
    }

    /// The slot 21 and 22 derive writes the scissor rectangle from the bound
    /// surface for a textured draw, clamped to 0x4000, and the legacy gate
    /// keeps the old constant. C: `lg1xx_state_map.c:1359` to `:1371`.
    #[test]
    fn apply_slot21_22_derive_and_legacy() {
        let input = MapInput {
            textured: 1,
            cbuf: Some(bound_cbuf(512, 256, 0x800, 0x80000, 0)),
            ..apply_test_input()
        };
        let mut s = DrawState::default();
        apply(
            &mut s,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        assert_eq!(s.slots[SLOT_CB_BASE_HI], 0x0200_0000);
        assert_eq!(s.slots[SLOT_CB_SLICE], 0x0100_0000);

        let gates = ApplyGates {
            slot21_22_legacy: true,
            ..ApplyGates::default()
        };
        let mut s2 = DrawState::default();
        apply(&mut s2, &input, CbSurfaceGates::default(), gates);
        assert_eq!(s2.slots[SLOT_CB_BASE_HI], 0x0100_0000);
        assert_eq!(s2.slots[SLOT_CB_SLICE], 0x0100_0000);

        let clamp = MapInput {
            textured: 1,
            cbuf: Some(bound_cbuf(0x8000, 0x8000, 0x800, 0x80000, 0)),
            ..apply_test_input()
        };
        let mut s3 = DrawState::default();
        apply(
            &mut s3,
            &clamp,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        assert_eq!(s3.slots[SLOT_CB_BASE_HI], 0x4000_0000);
        assert_eq!(s3.slots[SLOT_CB_SLICE], 0x4000_0000);
    }

    /// The custom viewport override writes the four transform floats to slots
    /// 116 to 119, only in X11. C: `lg1xx_state_map.c:1375` to `:1380`.
    #[test]
    fn apply_custom_viewport_writes_slots_116_to_119_in_x11() {
        let vp = PipeViewport {
            translate: [4.0, 5.0, 0.0],
            scale: [2.0, 3.0, 1.0],
        };
        let input = MapInput {
            viewport: Some(vp),
            flags: MAP_X11,
            ..apply_test_input()
        };
        let mut s = DrawState::default();
        apply(
            &mut s,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        assert_eq!(s.slots[SLOT_VIEWPORT_0], f32_bits(4.0));
        assert_eq!(s.slots[SLOT_VIEWPORT_0 + 1], f32_bits(6.0));
        assert_eq!(s.slots[SLOT_VIEWPORT_0 + 2], f32_bits(4.0));
        assert_eq!(s.slots[SLOT_VIEWPORT_0 + 3], f32_bits(5.0));

        let input = MapInput {
            viewport: Some(vp),
            ..apply_test_input()
        };
        let mut s2 = DrawState::default();
        apply(
            &mut s2,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        // Without the X11 flag the override is skipped and the slots stay zero.
        assert_eq!(s2.slots[SLOT_VIEWPORT_0], 0x0000_0000);
        assert_eq!(s2.slots[SLOT_VIEWPORT_0 + 3], 0x0000_0000);
    }

    /// The VBO SRD pointer writes slot 84, the constant buffers write the
    /// user-data SGPR slots, and the S45 arena knob writes slot 80 after the
    /// constants so it wins. C: `lg1xx_state_map.c:1385`, `:1390` and `:1405`.
    #[test]
    fn apply_vbo_srd_consts_and_ia_s45() {
        let input = MapInput {
            vbo_srd_va: 0xabc0_0000,
            ..apply_test_input()
        };
        let mut s = DrawState::default();
        apply(
            &mut s,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        assert_eq!(s.slots[SLOT_DESC_C_LO], 0xabc0_0000);
        assert_eq!(s.slots[SLOT_DESC_C_LO + 1], 0x0000_0000);

        let input = MapInput {
            consts: [
                Some(PipeConst {
                    base_va: 0x1110_0000,
                    shader: 0,
                    start_slot: 4,
                    ..PipeConst::default()
                }),
                Some(PipeConst {
                    base_va: 0x2220_0000,
                    shader: 1,
                    start_slot: 2,
                    ..PipeConst::default()
                }),
            ],
            ..apply_test_input()
        };
        let mut s2 = DrawState::default();
        apply(
            &mut s2,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        // VS user data at slot 76 + 4 = 80.
        assert_eq!(s2.slots[SLOT_DESC_BASE_LO + 4], 0x1110_0000);
        assert_eq!(s2.slots[SLOT_DESC_BASE_LO + 5], 0x0000_0000);
        // FS user data at slot 100 + 2 = 102.
        assert_eq!(s2.slots[SLOT_DESC_D_LO + 2], 0x2220_0000);
        assert_eq!(s2.slots[SLOT_DESC_D_LO + 3], 0x0000_0000);

        let input = MapInput {
            arena_va: 0x1000_0000,
            num_attrs: 2,
            consts: [
                Some(PipeConst {
                    base_va: 0x1110_0000,
                    shader: 0,
                    start_slot: 4,
                    ..PipeConst::default()
                }),
                None,
            ],
            ..apply_test_input()
        };
        let gates = ApplyGates {
            test_ia_s45_arena: true,
            ..ApplyGates::default()
        };
        let mut s3 = DrawState::default();
        apply(&mut s3, &input, CbSurfaceGates::default(), gates);
        // arena 0x10000000 + 0x2880 overwrites the constant slot.
        assert_eq!(s3.slots[SLOT_DESC_S45_LO], 0x1000_2880);
        assert_eq!(s3.slots[SLOT_DESC_S45_LO + 1], 0x0000_0000);
    }

    /// The `RT_NUM_BITS` gate writes the three-bit field to slot 20 on every
    /// draw with a nonzero render-target count. C: `lg1xx_state_map.c:1465`.
    #[test]
    fn apply_rt_num_bits_writes_slot20_field() {
        let input = MapInput {
            rt_num: 3,
            ..apply_test_input()
        };
        let mut s = DrawState::default();
        apply(
            &mut s,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        // (3 - 1) & 7 = 2, so slot 20 gains 2 << 16 over the init base.
        assert_eq!(s.slots[SLOT_RAST_CULL_BITS], CB_BASE_VA | (2 << 16));

        let gates = ApplyGates {
            rt_num_bits: false,
            ..ApplyGates::default()
        };
        let mut s2 = DrawState::default();
        apply(&mut s2, &input, CbSurfaceGates::default(), gates);
        assert_eq!(s2.slots[SLOT_RAST_CULL_BITS], CB_BASE_VA);

        let zero = MapInput {
            ..apply_test_input()
        };
        let mut s3 = DrawState::default();
        apply(
            &mut s3,
            &zero,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        assert_eq!(s3.slots[SLOT_RAST_CULL_BITS], CB_BASE_VA);
    }

    /// The dsa, rast and blend writers run only when their pointer is present.
    /// C: `lg1xx_state_map.c:1420` to `:1425`.
    #[test]
    fn apply_wires_dsa_rast_and_blend_only_when_present() {
        let mut s = DrawState::default();
        apply(
            &mut s,
            &apply_test_input(),
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        assert_eq!(s.slots[SLOT_DB_CONTROL], 0x0000_0000);
        assert_eq!(s.slots[SLOT_CB_BASE_LO], CB_BASE_VA);

        let input = MapInput {
            dsa: Some(PipeDepthStencil {
                depth_enabled: 1,
                depth_writemask: 1,
                ..PipeDepthStencil::default()
            }),
            rast: Some(PipeRasterizer {
                cull_face: FACE_BACK,
                ..PipeRasterizer::default()
            }),
            blend: Some(PipeBlend {
                colormask: 0xf,
                ..PipeBlend::default()
            }),
            ..apply_test_input()
        };
        let mut s2 = DrawState::default();
        apply(
            &mut s2,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        assert_eq!(
            s2.slots[SLOT_DB_CONTROL],
            DB_CTRL_Z_ENABLE | DB_CTRL_Z_WRITE
        );
        assert_eq!(s2.slots[SLOT_CB_BASE_LO], CB_BASE_VA | SLOT20_CULL_BACK);
        assert_eq!(s2.slots[SLOT_CB_BLEND_CTRL], colormask_bits(0xf));
    }

    /// Apply threads `rt_blend_slots` to `apply_rt_blend` when `num_rts > 1`,
    /// so the per-RT control word reaches slot 41. C: `lg1xx_state_map.c:1428`
    /// to `:1429`.
    #[test]
    fn apply_threads_rt_blend_slots_to_apply_rt_blend() {
        let mut blend = PipeBlend {
            num_rts: 2,
            ..PipeBlend::default()
        };
        blend.rt[1] = PipeRtBlend {
            blend_enable: 1,
            rgb_func: BLEND_ADD,
            rgb_src_factor: BLENDFACTOR_SRC_ALPHA,
            rgb_dst_factor: BLENDFACTOR_ZERO,
            alpha_func: BLEND_ADD,
            alpha_src_factor: BLENDFACTOR_SRC_ALPHA,
            alpha_dst_factor: BLENDFACTOR_ZERO,
            colormask: 0xf,
        };
        let input = MapInput {
            blend: Some(blend),
            ..apply_test_input()
        };
        let gates = ApplyGates {
            rt_blend_slots: true,
            ..ApplyGates::default()
        };
        let mut s = DrawState::default();
        apply(&mut s, &input, CbSurfaceGates::default(), gates);
        assert_eq!(s.slots[SLOT_CB_BLEND_CTRL + 1], 0x7c46_2231);
    }

    /// Apply threads `rt_blend_slots` to `apply_rt_blend`, so with the gate off
    /// the per-RT control word does not reach slot 41. C:
    /// `lg1xx_state_map.c:1428` to `:1429`.
    #[test]
    fn apply_threads_rt_blend_slots_off_writes_nothing() {
        let mut blend = PipeBlend {
            num_rts: 2,
            ..PipeBlend::default()
        };
        blend.rt[1] = PipeRtBlend {
            blend_enable: 1,
            rgb_func: BLEND_ADD,
            rgb_src_factor: BLENDFACTOR_SRC_ALPHA,
            rgb_dst_factor: BLENDFACTOR_ZERO,
            alpha_func: BLEND_ADD,
            alpha_src_factor: BLENDFACTOR_SRC_ALPHA,
            alpha_dst_factor: BLENDFACTOR_ZERO,
            colormask: 0xf,
        };
        let input = MapInput {
            blend: Some(blend),
            ..apply_test_input()
        };
        let gates = ApplyGates {
            rt_blend_slots: false,
            ..ApplyGates::default()
        };
        let mut s = DrawState::default();
        apply(&mut s, &input, CbSurfaceGates::default(), gates);
        assert_eq!(s.slots[SLOT_CB_BLEND_CTRL + 1], 0);
    }

    /// Apply threads `rt_cb_srd_slots` to `apply_rt_cb_srd` when `rt_num > 1`,
    /// so the RT1 CB SRD reaches slots 52/53. C: `lg1xx_state_map.c:1431` to
    /// `:1432`.
    #[test]
    fn apply_threads_rt_cb_srd_slots_to_apply_rt_cb_srd() {
        let mut rt = [PipeFbCbuf::default(); MAX_RT];
        rt[1] = capture_cbuf();
        let input = MapInput {
            rt_cbufs: Some(rt),
            rt_num: 2,
            ..apply_test_input()
        };
        let gates = ApplyGates {
            rt_cb_srd_slots: true,
            ..ApplyGates::default()
        };
        let cb_gates = CbSurfaceGates {
            rb_swap_fix: 1,
            ..CbSurfaceGates::default()
        };
        let mut s = DrawState::default();
        apply(&mut s, &input, cb_gates, gates);
        assert_eq!(s.slots[SLOT_CB_SRD_LO + 2], 0x020d_0000);
        assert_eq!(s.slots[SLOT_CB_SRD_HI + 2], 0x00c6_0001);
    }

    /// Apply threads `rt_cb_srd_slots` to `apply_rt_cb_srd`, so with the gate
    /// off the per-RT CB SRD does not reach slots 52/53. C:
    /// `lg1xx_state_map.c:1431` to `:1432`.
    #[test]
    fn apply_threads_rt_cb_srd_slots_off_writes_nothing() {
        let mut rt = [PipeFbCbuf::default(); MAX_RT];
        rt[1] = capture_cbuf();
        let input = MapInput {
            rt_cbufs: Some(rt),
            rt_num: 2,
            ..apply_test_input()
        };
        let gates = ApplyGates {
            rt_cb_srd_slots: false,
            ..ApplyGates::default()
        };
        let cb_gates = CbSurfaceGates {
            rb_swap_fix: 1,
            ..CbSurfaceGates::default()
        };
        let mut s = DrawState::default();
        apply(&mut s, &input, cb_gates, gates);
        assert_eq!(s.slots[SLOT_CB_SRD_LO + 2], 0);
        assert_eq!(s.slots[SLOT_CB_SRD_HI + 2], 0);
    }

    /// Apply threads `attr_table_retired` to `attr_table`, so the retired gate
    /// skips the attribute table write and slot 10 stays zero. C:
    /// `lg1xx_state_map.c:1062` to `:1063`.
    #[test]
    fn apply_threads_attr_table_retired_to_attr_table() {
        let input = MapInput {
            num_attrs: 2,
            ..apply_test_input()
        };
        let gates = ApplyGates {
            attr_table_on: true,
            attr_table_retired: true,
            ..ApplyGates::default()
        };
        let mut s = DrawState::default();
        apply(&mut s, &input, CbSurfaceGates::default(), gates);
        assert_eq!(s.slots[10], 0);
    }

    /// Apply threads `zbuf` to `apply_dsa`, so the Z SRD reaches slots 66/67.
    /// C: `lg1xx_state_map.c:1420` to `:1421`.
    #[test]
    fn apply_threads_zbuf_to_apply_dsa() {
        let input = MapInput {
            dsa: Some(PipeDepthStencil {
                depth_enabled: 0,
                ..PipeDepthStencil::default()
            }),
            zbuf: Some(PipeFbZbuf {
                base_va: 0x0001_020d_0000,
                srd_format: 0x2500_0000,
                ..PipeFbZbuf::default()
            }),
            ..apply_test_input()
        };
        let mut s = DrawState::default();
        apply(
            &mut s,
            &input,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        assert_eq!(s.slots[SLOT_DB_DEPTH_VA_LO], 0x020d_0000);
        assert_eq!(s.slots[SLOT_DB_DEPTH_VA_HI], 0x2500_0001);
    }

    /// The SPI input map gate selects the attribute table or the SPI map for
    /// the eight slots. C: `lg1xx_state_map.c:1062` to `:1069`.
    #[test]
    fn apply_spi_input_map_gate_selects_the_writer() {
        let input = MapInput {
            num_attrs: 2,
            ..apply_test_input()
        };
        // SPI map off, attr table on: the identity writer runs, slot 10 byte1
        // carries attribute index 1.
        let gates = ApplyGates {
            attr_table_on: true,
            ..ApplyGates::default()
        };
        let mut s = DrawState::default();
        apply(&mut s, &input, CbSurfaceGates::default(), gates);
        assert_eq!(s.slots[10], 0x0000_0100);

        // SPI map on: the identity writer is skipped, and the SPI map with no
        // inputs writes nothing, so slot 10 stays zero.
        let gates = ApplyGates {
            spi_input_map: true,
            attr_table_on: true,
            ..ApplyGates::default()
        };
        let mut s2 = DrawState::default();
        apply(&mut s2, &input, CbSurfaceGates::default(), gates);
        assert_eq!(s2.slots[10], 0x0000_0000);
    }

    /// A textured draw forces the X11 descriptor offsets even without the X11
    /// flag. C: `lg1xx_state_map.c:1254`.
    #[test]
    fn apply_textured_forces_the_x11_desc_offsets() {
        let arena = 0x1000_0000;
        let plain = MapInput {
            arena_va: arena,
            ..apply_test_input()
        };
        let mut s = DrawState::default();
        apply(
            &mut s,
            &plain,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        // Headless B offset, truncated to u32 like set_va.
        assert_eq!(
            s.slots[SLOT_DESC_B_LO],
            u32::try_from(arena.wrapping_add(u64::from(ARENA_DESC_OFF_B_HL))).unwrap_or(u32::MAX)
        );

        let textured = MapInput {
            arena_va: arena,
            textured: 1,
            ..apply_test_input()
        };
        let mut s2 = DrawState::default();
        apply(
            &mut s2,
            &textured,
            CbSurfaceGates::default(),
            ApplyGates::default(),
        );
        // X11 B offset, truncated to u32 like set_va.
        assert_eq!(
            s2.slots[SLOT_DESC_B_LO],
            u32::try_from(arena.wrapping_add(u64::from(ARENA_DESC_OFF_B_X11))).unwrap_or(u32::MAX)
        );
    }
}
