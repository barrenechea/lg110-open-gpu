//! The LG110 state types: the Gallium pipe state mirrors, the DRAW state
//! block, and the DRAW#1 and DRAW#2 parameter structs.
//!
//! Every struct here is a field-for-field mirror of a C `struct` in the
//! reference, `lg1xx_state.h` and `lg1xx_state_map.h`, with the source line
//! cited. The mirrors are owned data with no pointers, so the crate stays
//! `no_std` with `forbid(unsafe_code)` and a pure `state_map_apply` can take
//! them by value. Where the C uses a `const T *` pointer with NULL meaning
//! "use the captured default", the Rust mirror uses `Option<T>` with `None`
//! meaning the same. The field types map C `unsigned` and `uintN_t` to `u32`
//! and `uN`, and C `float` to `f32`.
//!
//! Two types are deferred to later slices because they need the Mesa base or
//! the differential harness design, recorded in `RUST_PORT.md`:
//! `lg1xx_map_input` (the apply input, slice 14d) and `lg1xx_sampler_state`
//! (which wraps the Gallium `pipe_sampler_state`, past slice 14b: the 14b-i
//! `sampler_srd` encoder takes raw `u32` inputs and does not need it).

/// The per-RT blend array bound. C: `lg1xx_state_map.h:267`
/// `LG1XX_MAX_RT 8`. It is a `usize` because it sizes an array.
pub const MAX_RT: usize = 8;

/// The per-attribute VBO fetch array bound. C: `lg1xx_state_map.h:357`
/// `LG1XX_MAX_VERTEX_ATTRS 16`. It is a `usize` because it sizes arrays.
pub const MAX_VERTEX_ATTRS: usize = 16;

/// The FS input map array bound. C: `lg1xx_state.h:353` `LG1XX_MAX_FS_INPUTS 32`.
/// It is a `usize` because it sizes an array.
pub const MAX_FS_INPUTS: usize = 32;

/// The DRAW state block, the output of the state map. C: `lg1xx_state.h:363`
/// `struct lg1xx_draw_state` holding `uint32_t slots[LG1XX_STATE_SLOTS]`.
///
/// `Default` zeroes every slot, matching the C caller that memsets the struct
/// before filling it. `PartialEq` compares the slots, which is what the
/// differential harness checks against the C output.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DrawState {
    pub slots: [u32; crate::slots::STATE_SLOTS],
}

impl Default for DrawState {
    fn default() -> Self {
        Self {
            slots: [0u32; crate::slots::STATE_SLOTS],
        }
    }
}

/// One FS input map entry, the SPI PS-input control word source. C:
/// `lg1xx_state.h:354` `struct lg1xx_fs_input`.
///
/// GOV-0166/B: the closed writer packs a per-FS-input control word from
/// (semantic, index, interpolate) and copies the bytes into slots 10/11 and
/// 14..19. Carried fields are the inputs to that packing.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct FsInput {
    /// FS input semantic name, 0 means not carried. C: `lg1xx_state.h:355`.
    pub semantic_name: u8,
    /// FS input semantic index, the NIR location. C: `lg1xx_state.h:356`.
    pub semantic_index: u8,
    /// The interpolation mode, a `glsl_interp_mode` value. C: `lg1xx_state.h:357`.
    pub interpolate: u8,
    /// bit0 is flat shade, bit1 is pt or sprite texture. C: `lg1xx_state.h:358`.
    pub flags: u8,
    /// The VS-output parameter offset, the OFFSET field. C: `lg1xx_state.h:359`.
    pub param_offset: u16,
    /// 0 to 3, valid when `param_offset` is 0x20. C: `lg1xx_state.h:360`.
    pub default_val: u16,
}

/// Mirror of `lg1xx_pipe_viewport`, the gallium `pipe_viewport_state`. C:
/// `lg1xx_state_map.h:221`. Feeds slots 116..119 (viewport) and 120..127
/// (guard band), formula pending capture.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct PipeViewport {
    pub translate: [f32; 3],
    pub scale: [f32; 3],
}

/// Mirror of `lg1xx_pipe_scissor`, the gallium `pipe_scissor_state`. C:
/// `lg1xx_state_map.h:228`. The slot is not yet located in any capture.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct PipeScissor {
    pub minx: u32,
    pub miny: u32,
    pub maxx: u32,
    pub maxy: u32,
}

/// Mirror of `lg1xx_pipe_rt_blend`, one render target's blend state. C:
/// `lg1xx_state_map.h:257`. GOV-0363: the closed writer copies the pre-packed
/// per-RT array into closed slots 40..47, one 32-bit control word per RT, and
/// the word layout is the same as slot 40. `rt[0]` duplicates the scalar
/// fields and is not read. `rt[1 .. num_rts-1]` feed slots 41..47.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct PipeRtBlend {
    pub blend_enable: u32,
    pub rgb_func: u32,
    pub rgb_src_factor: u32,
    pub rgb_dst_factor: u32,
    pub alpha_func: u32,
    pub alpha_src_factor: u32,
    pub alpha_dst_factor: u32,
    /// `PIPE_MASK_RGBA` is 0xf. C: `lg1xx_state_map.h:265`.
    pub colormask: u32,
}

/// Mirror of `lg1xx_pipe_blend`, the gallium `pipe_blend_state` subset. C:
/// `lg1xx_state_map.h:269`. Feeds slot 40 (blend and colormask). When the
/// blend mirror is `None` (the C NULL pointer) no slot is written. With
/// `blend_enable` 0 or an identity logic the mask bits are still reconstructed
/// on slot 40, which with the default colormask 0xf reproduces the pre-set
/// 0x78000000 base byte-for-byte (`lg1xx_state_map.h:834-838`). The driver does
/// not support advanced blend, so `advanced_blend_func`, `dither`,
/// `blend_coherent` and `is_yuv` are deliberately not mirrored.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct PipeBlend {
    pub blend_enable: u32,
    pub rgb_func: u32,
    pub rgb_src_factor: u32,
    pub rgb_dst_factor: u32,
    pub alpha_func: u32,
    pub alpha_src_factor: u32,
    pub alpha_dst_factor: u32,
    /// `PIPE_MASK_RGBA` is 0xf. C: `lg1xx_state_map.h:277`.
    pub colormask: u32,
    /// `glEnable(GL_COLOR_LOGIC_OP)`. C: `lg1xx_state_map.h:280`.
    pub logicop_enable: u32,
    pub logicop_func: u32,
    pub independent_blend_enable: u32,
    /// The number of cbufs minus one. C: `lg1xx_state_map.h:283`.
    pub max_rt: u32,
    /// `GL_SAMPLE_ALPHA_TO_COVERAGE`. C: `lg1xx_state_map.h:284`.
    pub alpha_to_coverage: u32,
    /// `GL_SAMPLE_ALPHA_TO_ONE`. C: `lg1xx_state_map.h:285`.
    pub alpha_to_one: u32,
    /// GOV-0363 per-RT blend state, `rt[0]` duplicates the scalar fields above.
    /// C: `lg1xx_state_map.h:293`.
    pub rt: [PipeRtBlend; MAX_RT],
    /// The number of render targets, equal to `nr_cbufs`. C:
    /// `lg1xx_state_map.h:294`.
    pub num_rts: u32,
}

/// Mirror of `lg1xx_pipe_depth_stencil`, the gallium
/// `pipe_depth_stencil_alpha_state` subset. C: `lg1xx_state_map.h:299`.
/// Feeds slot 34 (the depth control word).
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct PipeDepthStencil {
    pub depth_enabled: u32,
    pub depth_writemask: u32,
    pub depth_func: u32,
    pub stencil_enabled: u32,
    pub stencil_func: u32,
    pub stencil_ref: u32,
    pub stencil_valuemask: u32,
    pub stencil_writemask: u32,
}

/// Mirror of `lg1xx_pipe_rasterizer`, the gallium `pipe_rasterizer_state`
/// cull and fill subset. C: `lg1xx_state_map.h:314`. `cull_face` maps to slot
/// 20 bit7 and bit8 (the W2 three-tier finding). `fill_front` and `fill_back`
/// are not yet located, the driver only uses FILL.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct PipeRasterizer {
    pub front_ccw: u32,
    /// A `lg1xx_face` value. C: `lg1xx_state_map.h:316`.
    pub cull_face: u32,
    /// A `lg1xx_poly_mode` value. C: `lg1xx_state_map.h:317`.
    pub fill_front: u32,
    pub fill_back: u32,
    pub scissor: u32,
    pub depth_clip: u32,
}

/// Mirror of `lg1xx_pipe_fb_cbuf`, the framebuffer colour buffer reduced to
/// the surface parameters the CB needs. C: `lg1xx_state_map.h:327`. Feeds
/// slots 20..23 and 39 (the inline fixed surface) and 50/51 (the GEM render
/// surface SRD). `base_va` of 0 means no GEM render surface (headless).
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct PipeFbCbuf {
    /// The GEM render-surface VA on X11, or 0 on headless. C:
    /// `lg1xx_state_map.h:328`.
    pub base_va: u64,
    pub width: u32,
    pub height: u32,
    /// Bytes per row, 0x400 for a 256-wide BGRA8 surface. C:
    /// `lg1xx_state_map.h:331`.
    pub pitch: u32,
    /// The slot51 data and num-format, 0x00c60000 for BGRA8. C:
    /// `lg1xx_state_map.h:332`.
    pub srd_format: u32,
    /// Total bytes, 0x40000 for 256x256x4. C: `lg1xx_state_map.h:333`.
    pub size: u32,
    /// T6: a non-zero value marks an FBO offscreen attachment, which switches
    /// the slot51 format code to 0x00e4 (phase10 finding). 0 means on-screen
    /// or unknown, keeping 0x00c6. C: `lg1xx_state_map.h:334`.
    pub is_offscreen: u32,
}

/// Mirror of `lg1xx_pipe_fb_zbuf`, the framebuffer depth buffer reduced. C:
/// `lg1xx_state_map.h:344`. Feeds the slots 66/67 depth-surface inline
/// descriptor. `base_va` of 0 means no depth surface, so the Z SRD is skipped.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct PipeFbZbuf {
    /// The Z-surface GEM VA, 0 means no depth surface. C: `lg1xx_state_map.h:345`.
    pub base_va: u64,
    pub width: u32,
    pub height: u32,
    /// Bytes per row. C: `lg1xx_state_map.h:348`.
    pub pitch: u32,
    /// The slot67 surface-info high bits, 0x25000000 for D24. C:
    /// `lg1xx_state_map.h:349`.
    pub srd_format: u32,
    /// Total bytes. C: `lg1xx_state_map.h:350`.
    pub size: u32,
}

/// Mirror of `lg1xx_pipe_vbo`, the gallium `pipe_vertex_buffer`. C:
/// `lg1xx_state_map.h:358`. Feeds the VBO SRD (4 dwords, arena content) and
/// the slot 84/85 pointer (VS `s[8:9]`). The multi-attribute fields carry a
/// per-attribute fetch descriptor, where `attr_base_va[a]` is the unified base
/// plus `elements[a].src_offset` and `attr_num_records[a]` is the BO size minus
/// the attribute base offset.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct PipeVbo {
    /// The attr0 vertex data VA, the unified base. C: `lg1xx_state_map.h:359`.
    pub base_va: u64,
    /// Bytes per vertex, 8 for two floats. C: `lg1xx_state_map.h:360`.
    pub stride: u32,
    /// Bytes, 24 for three vertices of 8 bytes. C: `lg1xx_state_map.h:361`.
    pub num_records: u32,
    /// The `dst_sel`, format and type, 0x0005f22c for `R32G32_FLOAT`. C:
    /// `lg1xx_state_map.h:362`.
    pub srd_format: u32,
    /// Always at least 1, the single-attr path fills entry 0. C:
    /// `lg1xx_state_map.h:371`.
    pub num_attrs: u32,
    pub attr_base_va: [u64; MAX_VERTEX_ATTRS],
    pub attr_stride: [u32; MAX_VERTEX_ATTRS],
    pub attr_format: [u32; MAX_VERTEX_ATTRS],
    pub attr_num_records: [u32; MAX_VERTEX_ATTRS],
}

/// Mirror of `lg1xx_pipe_const`, the gallium `pipe_constant_buffer` subset. C:
/// `lg1xx_state_map.h:383`. Maps to a user-data SGPR slot, VS user data
/// `s[0..15]` at slots 76..91 and FS user data `s[0..15]` at slots 100..115.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct PipeConst {
    pub base_va: u64,
    pub size: u32,
    /// 0 is VS, 1 is FS. C: `lg1xx_state_map.h:386`.
    pub shader: u32,
    /// Which user-data SGPR (0 to 15) receives this VA. C:
    /// `lg1xx_state_map.h:387`.
    pub start_slot: u32,
}

/// Mirror of `lg1xx_pipe_clear`, the A5 clear colour. C: `lg1xx_state_map.h:525`.
/// Feeds slots 100..103.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct PipeClear {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

/// Mirror of `lg1xx_draw1_params`, the DRAW#1 clear-state parameters. C:
/// `lg1xx_state.h:371`. These are the parts of DRAW#1 that are genuinely state
/// rather than fixed clear-rect plumbing. `clear_rgba` flows from `glClearColor`
/// and the VAs are resolved by the caller. The C holds `zbuf` as a
/// `const struct lg1xx_pipe_fb_zbuf *`, mirrored here as an owned `Option`.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Draw1Params {
    /// The clear colour, feeding slots 83..86 (VS s7..s10). C:
    /// `lg1xx_state.h:372`.
    pub clear_r: f32,
    pub clear_g: f32,
    pub clear_b: f32,
    pub clear_a: f32,
    /// The shared render surface, slots 50/51. C: `lg1xx_state.h:373`.
    pub cb_va: u64,
    /// The h13 clear VS, slots 70/71. C: `lg1xx_state.h:374`.
    pub vs_va: u64,
    /// The h14 interpolation FS, slots 94/95. C: `lg1xx_state.h:375`.
    pub fs_va: u64,
    /// The descriptor base, slots 76/77, plus 0x80 at 100/101 and 0x2000 at
    /// 106/107. C: `lg1xx_state.h:376`.
    pub arena_va: u64,
    /// The clear rect width, slot 81 `POS_S5` high 16. C: `lg1xx_state.h:377`.
    pub cb_width: u32,
    /// The clear rect height, slot 81 `POS_S5` low 16. C: `lg1xx_state.h:378`.
    pub cb_height: u32,
    /// T-PITCH-UNIFY: the CB surface real row pitch in bytes, 0 falls back to
    /// the `lg1xx_pitch_uni_el` width. C: `lg1xx_state.h:381`.
    pub cb_pitch: u32,
    /// T-FBO AB1: the CB surface role, 0 is on-screen (0x00c6), 1 is an offscreen
    /// attachment (0x00e4). C: `lg1xx_state.h:384`.
    pub is_offscreen: u32,
    /// T-FBO AB1: the depth attachment, `None` or a zero `base_va` skips the
    /// depth SRD. C: `lg1xx_state.h:387`.
    pub zbuf: Option<PipeFbZbuf>,
    /// T-SCISSOR-CLEAR: the clear scissor rect, clamped to 0x4000, gated on
    /// slot20 bit10. C: `lg1xx_state.h:398`.
    pub scissor_min_x: u16,
    pub scissor_max_x: u16,
    pub scissor_min_y: u16,
    pub scissor_max_y: u16,
    pub scissor_enable: u8,
    /// GOV-0200 and GOV-0467: the CB SRD channel-order code for the clear
    /// target, 0 falls back to the legacy BGRA8 code. C: `lg1xx_state.h:404`.
    pub cb_srd_format: u32,
}

/// Mirror of `lg1xx_draw2_tex_params`, the DRAW#2 textured-quad state block
/// parameters. C: `lg1xx_state.h:504`. The only VA items are relocated at
/// run time.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Draw2TexParams {
    /// The render surface, slots 50/51, the GEM CB SRD. C: `lg1xx_state.h:505`.
    pub cb_va: u64,
    /// The VS .text VA, slots 70/71. C: `lg1xx_state.h:506`.
    pub vs_va: u64,
    /// The FS .text VA, slots 94/95. C: `lg1xx_state.h:507`.
    pub fs_va: u64,
    /// The descriptor table base, slots 76/77. C: `lg1xx_state.h:508`.
    pub arena_va: u64,
    /// The vertex count, 6, slot 2 is n and slot 8 is n-1. C: `lg1xx_state.h:509`.
    pub vertex_count: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The array bounds pin the C `#define` values.
    #[test]
    fn array_bounds_match_the_c_defines() {
        assert_eq!(MAX_RT, 8);
        assert_eq!(MAX_VERTEX_ATTRS, 16);
        assert_eq!(MAX_FS_INPUTS, 32);
    }

    /// A default `DrawState` is all zero, matching the C caller that memsets
    /// the struct before filling it.
    #[test]
    fn default_draw_state_is_all_zero() {
        let s = DrawState::default();
        assert!(s.slots.iter().all(|&v| v == 0));
        assert_eq!(s.slots.len(), crate::slots::STATE_SLOTS);
    }
}
