//! The LG110 state-block slot indices and the fixed state-block sizes.
//!
//! The slot is the index into the 128-dword state block of a DRAW packet
//! (slot = IB dword - 4). Every constant here is a transcription of a `#define`
//! in the C reference, `lg1xx_state.h` and `lg1xx_state_map.h`, with the source
//! line cited so a C-side change is traceable. The values were verified
//! field-by-field against `tools/drm/capture/ib_000001.bin` in the C header.
//!
//! The slot indices and the packet lengths are `usize`, because they index and
//! size arrays, mirroring the typeless C macros. The slot values are the C
//! numbers unchanged.
//!
//! Several names alias the same dword where the C does. Slot 20 is both the CB
//! base low word and the rasterizer cull bits, slot 40 is both the misc name and
//! the CB blend control, and slots 80 to 85 carry both the descriptor-table names
//! and the DRAW#1 names. Each C macro keeps its own Rust name so the alias stays
//! traceable, and the C header marks the disproved or legacy ones.

/// The number of dwords in the state block, the length of `DrawState::slots`.
/// C: `lg1xx_state.h:36` `LG1XX_STATE_SLOTS 128`.
pub const STATE_SLOTS: usize = 128;

/// The graphics IB length in dwords. C: `lg1xx_state.h:37` `LG1XX_IB_DWORDS 144`.
pub const IB_DWORDS: usize = 144;

/// The dual-draw IB length in dwords. C: `lg1xx_state.h:38`
/// `LG1XX_IB_DWORDS_DUAL 272`.
pub const IB_DWORDS_DUAL: usize = 272;

/// The DRAW package length in dwords, header plus the 0x0f mode word plus the
/// 128 slots. C: `lg1xx_state.h:39` `LG1XX_DRAW_PKG_DWORDS 130`.
pub const DRAW_PKG_DWORDS: usize = 130;

// ---------------------------------------------------------------------------
// State-block slot indices. C: `lg1xx_state.h:48` to `:344` and
// `lg1xx_state_map.h:155` to `:430`.
// ---------------------------------------------------------------------------

/// Slot 0, the packet initiator. C: `lg1xx_state.h:48`.
pub const SLOT_INITIATOR: usize = 0;

/// Slot 2, the vertex count. C: `lg1xx_state.h:49`.
pub const SLOT_VERTEX_COUNT: usize = 2;

/// Slot 4, the draw control word, fixed value 0x00000001. C: `lg1xx_state.h:341`
/// `LG1XX_SLOT_DRAWCTRL 4`.
pub const SLOT_DRAWCTRL: usize = 4;

/// Slot 20, the CB base low word. It also carries the cull bits at bit 7 and
/// bit 8, so the cull bits must be OR'd into the existing base, never overwrite
/// it. C: `lg1xx_state.h:50` `LG1XX_SLOT_CB_BASE_LO 20`.
pub const SLOT_CB_BASE_LO: usize = 20;

/// Slot 20 again under the rasterizer name, the same dword as
/// `SLOT_CB_BASE_LO`. C: `lg1xx_state.h:179` `LG1XX_SLOT_RAST_CULL_BITS 20`.
pub const SLOT_RAST_CULL_BITS: usize = 20;

/// Slot 21, the scissor extent word, not the CB base high word despite the
/// legacy name. T-PACK-HW-WH: the dword is the scissor range (max<<16)|min,
/// slot21 packs `min_x|min_y`. C: `lg1xx_state.h:52` `LG1XX_SLOT_CB_BASE_HI 21`.
pub const SLOT_CB_BASE_HI: usize = 21;

/// Slot 22, the CB slice and array index. C: `lg1xx_state.h:56` marks it 0, but
/// the textured-quad backfill overwrites it from the bound surface height
/// (`lg1xx_state_map.c:1369`). Non-textured draws keep 0.
pub const SLOT_CB_SLICE: usize = 22;

/// Slot 23, the CB pitch and format word, fixed value 0x0400ffff. C:
/// `lg1xx_state.h:57` `LG1XX_SLOT_VIEWPORT 23`.
pub const SLOT_VIEWPORT: usize = 23;

/// Slot 24, a fixed misc draw-state slot. C: `lg1xx_state_map.h:181`.
pub const SLOT_MISC24: usize = 24;

/// Slot 25, a fixed misc draw-state slot. C: `lg1xx_state_map.h:182`.
pub const SLOT_MISC25: usize = 25;

/// Slot 26, the disproved old rasterizer cull slot. The W2 three-tier capture
/// proved it always reads zero, so it is kept for grep history only. C:
/// `lg1xx_state.h:182` `LG1XX_SLOT_RAST_CULL 26`.
pub const SLOT_RAST_CULL: usize = 26;

/// Slot 27, a fixed 1.0 float slot. C: `lg1xx_state.h:342` `LG1XX_SLOT_FLOAT27`.
pub const SLOT_FLOAT27: usize = 27;

/// Slot 30, a fixed 1.0 float slot. C: `lg1xx_state.h:343` `LG1XX_SLOT_FLOAT30`.
pub const SLOT_FLOAT30: usize = 30;

/// Slot 31, a fixed -0.0 float slot on the headless and DRAW#1 path. C:
/// `lg1xx_state.h:344` `LG1XX_SLOT_FLOAT31`.
pub const SLOT_FLOAT31: usize = 31;

/// Slot 31 under the misc name, the same dword as `SLOT_FLOAT31`. C:
/// `lg1xx_state_map.h:183` `LG1XX_SLOT_MISC31`.
pub const SLOT_MISC31: usize = 31;

/// Slot 32, an alternate CB blend slot from the disproved 36/37 hypothesis. C:
/// `lg1xx_state.h:238` `LG1XX_SLOT_CB_BLEND_ALT32`.
pub const SLOT_CB_BLEND_ALT32: usize = 32;

/// Slot 33, the DB stencil control, observed always zero. C: `lg1xx_state.h:160`.
pub const SLOT_DB_STENCIL: usize = 33;

/// Slot 34, the depth-buffer control word. C: `lg1xx_state.h:159`.
pub const SLOT_DB_CONTROL: usize = 34;

/// Slot 35, an alternate CB blend slot from the disproved 36/37 hypothesis. C:
/// `lg1xx_state.h:239` `LG1XX_SLOT_CB_BLEND_ALT35`.
pub const SLOT_CB_BLEND_ALT35: usize = 35;

/// Slot 36, the CB blend control word from the disproved 36/37 hypothesis, kept
/// for grep history only. C: `lg1xx_state.h:236` `LG1XX_SLOT_CB_BLEND_CONTROL`.
pub const SLOT_CB_BLEND_CONTROL: usize = 36;

/// Slot 37, the CB blend func word from the disproved 36/37 hypothesis, kept for
/// grep history only. C: `lg1xx_state.h:237` `LG1XX_SLOT_CB_BLEND_FUNC`.
pub const SLOT_CB_BLEND_FUNC: usize = 37;

/// Slot 38, a fixed misc draw-state slot. C: `lg1xx_state_map.h:184` and
/// `lg1xx_state.h:331` `LG1XX_SLOT_DRAW1_MISC38`.
pub const SLOT_MISC38: usize = 38;

/// Slot 38 under the DRAW#1 name, the same dword as `SLOT_MISC38`. C:
/// `lg1xx_state.h:331`.
pub const SLOT_DRAW1_MISC38: usize = 38;

/// Slot 39, the CB size word, fixed value 0x40000 (256 KB). C:
/// `lg1xx_state.h:58` `LG1XX_SLOT_CB_SIZE 39`.
pub const SLOT_CB_SIZE: usize = 39;

/// Slot 40, the CB blend control and colour write mask word. C:
/// `lg1xx_state.h:204` `LG1XX_SLOT_CB_BLEND_CTRL 40`.
pub const SLOT_CB_BLEND_CTRL: usize = 40;

/// Slot 40 under the misc name, the same dword as `SLOT_CB_BLEND_CTRL`. C:
/// `lg1xx_state_map.h:185` `LG1XX_SLOT_MISC40 40`.
pub const SLOT_MISC40: usize = 40;

/// Slot 40 under the DRAW#1 name, the same dword. C: `lg1xx_state.h:332`
/// `LG1XX_SLOT_DRAW1_MISC40 40`.
pub const SLOT_DRAW1_MISC40: usize = 40;

/// Slot 49, a fixed misc draw-state slot. C: `lg1xx_state_map.h:187` and
/// `lg1xx_state.h:333` `LG1XX_SLOT_DRAW1_MISC49`.
pub const SLOT_MISC49: usize = 49;

/// Slot 49 under the DRAW#1 name, the same dword. C: `lg1xx_state.h:333`.
pub const SLOT_DRAW1_MISC49: usize = 49;

/// Slot 50, the CB render-surface SRD base low word. C: `lg1xx_state_map.h:155`.
pub const SLOT_CB_SRD_LO: usize = 50;

/// Slot 51, the CB render-surface SRD base high and format word. C:
/// `lg1xx_state_map.h:156`.
pub const SLOT_CB_SRD_HI: usize = 51;

/// Slot 66, the depth-surface VA low word. C: `lg1xx_state.h:161`.
pub const SLOT_DB_DEPTH_VA_LO: usize = 66;

/// Slot 67, the depth-surface VA high and surface-info word. C:
/// `lg1xx_state.h:162`.
pub const SLOT_DB_DEPTH_VA_HI: usize = 67;

/// Slot 68, the first event packet head. C: `lg1xx_state.h:59`.
pub const SLOT_EVENT1_HEAD: usize = 68;

/// Slot 69, the first event packet parameter. C: `lg1xx_state.h:60`.
pub const SLOT_EVENT1_PARAM: usize = 69;

/// Slot 70, the first event VA low word. C: `lg1xx_state.h:61`.
pub const SLOT_EVENT1_VA_LO: usize = 70;

/// Slot 71, the first event VA high word. C: `lg1xx_state.h:62`.
pub const SLOT_EVENT1_VA_HI: usize = 71;

/// Slot 73, the first event value. C: `lg1xx_state.h:63`.
pub const SLOT_EVENT1_VALUE: usize = 73;

/// Slot 76, the descriptor-table base low word, arena offset 0x0000. C:
/// `lg1xx_state.h:64` `LG1XX_SLOT_DESC_BASE_LO 76`.
pub const SLOT_DESC_BASE_LO: usize = 76;

/// Slot 77, the descriptor-table base high word. C: `lg1xx_state.h:65`.
pub const SLOT_DESC_BASE_HI: usize = 77;

/// Slot 78, the descriptor table A low word, arena offset 0x0100. C:
/// `lg1xx_state.h:66`.
pub const SLOT_DESC_A_LO: usize = 78;

/// Slot 79, the descriptor table A high word. C: `lg1xx_state.h:67`.
pub const SLOT_DESC_A_HI: usize = 79;

/// Slot 80, the `s[4:5]` user-data low word. C: `lg1xx_state.h:72`
/// `LG1XX_SLOT_DESC_S45_LO 80`.
pub const SLOT_DESC_S45_LO: usize = 80;

/// Slot 80 under the DRAW#1 name, the same dword. C: `lg1xx_state.h:314`
/// `LG1XX_SLOT_DRAW1_POS_S4 80`.
pub const SLOT_DRAW1_POS_S4: usize = 80;

/// Slot 81, the `s[4:5]` user-data high word. C: `lg1xx_state.h:73`.
pub const SLOT_DESC_S45_HI: usize = 81;

/// Slot 81 under the DRAW#1 name, the same dword. C: `lg1xx_state.h:315`.
pub const SLOT_DRAW1_POS_S5: usize = 81;

/// Slot 82, the descriptor table B low word, arena offset 0x1800 headless. C:
/// `lg1xx_state.h:68` and `lg1xx_state_map.h:199`.
pub const SLOT_DESC_B_LO: usize = 82;

/// Slot 82 under the DRAW#1 name, the same dword. C: `lg1xx_state.h:316`.
pub const SLOT_DRAW1_POS_S6: usize = 82;

/// Slot 83, the descriptor table B high word. C: `lg1xx_state.h:69`.
pub const SLOT_DESC_B_HI: usize = 83;

/// Slot 83 under the DRAW#1 name, the same dword. C: `lg1xx_state.h:317`.
pub const SLOT_DRAW1_CLEAR_R: usize = 83;

/// Slot 84, the descriptor table C low word, arena offset 0x1700 headless. C:
/// `lg1xx_state.h:70` and `lg1xx_state_map.h:200`.
pub const SLOT_DESC_C_LO: usize = 84;

/// Slot 84 under the DRAW#1 name, the same dword. C: `lg1xx_state.h:318`.
pub const SLOT_DRAW1_CLEAR_G: usize = 84;

/// Slot 85, the descriptor table C high word. C: `lg1xx_state.h:71`.
pub const SLOT_DESC_C_HI: usize = 85;

/// Slot 85 under the DRAW#1 name, the same dword. C: `lg1xx_state.h:319`.
pub const SLOT_DRAW1_CLEAR_B: usize = 85;

/// Slot 86, the DRAW#1 clear alpha slot. C: `lg1xx_state.h:320`.
pub const SLOT_DRAW1_CLEAR_A: usize = 86;

/// Slot 87, the DRAW#1 inline `s[11]` slot. C: `lg1xx_state.h:321`.
pub const SLOT_DRAW1_INLINE_S11: usize = 87;

/// Slot 92, the second event packet head. C: `lg1xx_state.h:74`.
pub const SLOT_EVENT2_HEAD: usize = 92;

/// Slot 93, the second event packet parameter. C: `lg1xx_state.h:75`.
pub const SLOT_EVENT2_PARAM: usize = 93;

/// Slot 94, the second event VA low word. C: `lg1xx_state.h:76`.
pub const SLOT_EVENT2_VA_LO: usize = 94;

/// Slot 95, the second event VA high word. C: `lg1xx_state.h:77`.
pub const SLOT_EVENT2_VA_HI: usize = 95;

/// Slot 96, the second event extra word. C: `lg1xx_state.h:78`.
pub const SLOT_EVENT2_EXTRA: usize = 96;

/// Slot 97, the second event value. C: `lg1xx_state.h:79`.
pub const SLOT_EVENT2_VALUE: usize = 97;

/// Slot 100, the descriptor table D low word, arena offset 0x0080, and the A5
/// clear red slot, the same dword. C: `lg1xx_state.h:80` and
/// `lg1xx_state_map.h:427` `LG1XX_SLOT_CLEAR_R 100`.
pub const SLOT_DESC_D_LO: usize = 100;

/// Slot 100 under the A5 clear name, the same dword as `SLOT_DESC_D_LO`. C:
/// `lg1xx_state_map.h:427`.
pub const SLOT_CLEAR_R: usize = 100;

/// Slot 101, the descriptor table D high word and the A5 clear green slot, the
/// same dword. C: `lg1xx_state.h:81` and `lg1xx_state_map.h:428`.
pub const SLOT_DESC_D_HI: usize = 101;

/// Slot 101 under the A5 clear name, the same dword as `SLOT_DESC_D_HI`. C:
/// `lg1xx_state_map.h:428`.
pub const SLOT_CLEAR_G: usize = 101;

/// Slot 102, the descriptor table E low word, arena offset 0x0200, and the A5
/// clear blue slot, the same dword. C: `lg1xx_state.h:82` and
/// `lg1xx_state_map.h:429`.
pub const SLOT_DESC_E_LO: usize = 102;

/// Slot 102 under the A5 clear name, the same dword as `SLOT_DESC_E_LO`. C:
/// `lg1xx_state_map.h:429`.
pub const SLOT_CLEAR_B: usize = 102;

/// Slot 103, the descriptor table E high word and the A5 clear alpha slot, the
/// same dword. C: `lg1xx_state.h:83` and `lg1xx_state_map.h:430`.
pub const SLOT_DESC_E_HI: usize = 103;

/// Slot 103 under the A5 clear name, the same dword as `SLOT_DESC_E_HI`. C:
/// `lg1xx_state_map.h:430`.
pub const SLOT_CLEAR_A: usize = 103;

/// Slot 106, the descriptor table F low word, arena offset 0x2000 headless. C:
/// `lg1xx_state.h:84` and `lg1xx_state_map.h:203`.
pub const SLOT_DESC_F_LO: usize = 106;

/// Slot 107, the descriptor table F high word. C: `lg1xx_state.h:85`.
pub const SLOT_DESC_F_HI: usize = 107;

/// Slot 116, the first viewport transform float. The viewport occupies four
/// floats at slots 116 to 119. C: `lg1xx_state_map.h:190`.
pub const SLOT_VIEWPORT_0: usize = 116;

/// Slot 119, the last viewport transform float. C: `lg1xx_state_map.h:191`.
pub const SLOT_VIEWPORT_3: usize = 119;

/// Slot 120, the start of the eight guard-band floats at slots 120 to 127. C:
/// `lg1xx_state.h:86` and `lg1xx_state_map.h:193`.
pub const SLOT_GUARDBAND: usize = 120;

// ---------------------------------------------------------------------------
// Fixed state-block values the draw-state helpers write. C: `lg1xx_state.h`
// `:261` to `:272`.
// ---------------------------------------------------------------------------

/// The initiator bit 30, set on every draw. C: `lg1xx_state.h:261`.
pub const INITIATOR_BIT30: u32 = 1u32 << 30;

/// The shift of the primitive field inside the initiator word. C:
/// `lg1xx_state.h:262`.
pub const INITIATOR_PRIM_SHIFT: u32 = 8;

/// The two-attribute initiator field, bit 24 (varying) and bit 16. C:
/// `lg1xx_state.h:263`.
pub const INITIATOR_2ATTR: u32 = 0x0101_0000;

/// The second-attribute implicit-fetch trigger bit, bit 22. C:
/// `lg1xx_state.h:264`.
pub const INITIATOR_IA_BIT22: u32 = 0x0040_0000;

/// The one-attribute plus one-varying initiator field, bit 24 and bit 16. C:
/// `lg1xx_state.h:265`.
pub const INITIATOR_1ATTR_VARYING: u32 = 0x0101_0000;

/// The headless CB base VA written to slot 20. C: `lg1xx_state.h:270`.
pub const CB_BASE_VA: u32 = 0x2080_0000;

/// The headless CB pitch and format written to slot 23, pitch 0x400 for a
/// 256-wide BGRA8 surface. C: `lg1xx_state.h:271`.
pub const CB_PITCH_FORMAT: u32 = 0x0400_ffff;

/// The headless CB size written to slot 39, 256 KB. C: `lg1xx_state.h:272`.
pub const CB_SIZE: u32 = 0x0004_0000;

// ---------------------------------------------------------------------------
// Arena descriptor-table offsets, added to the arena VA to place each
// descriptor entry. C: `lg1xx_state_map.h:197` to `:207`.
// ---------------------------------------------------------------------------

/// The descriptor base offset, slots 76/77. C: `lg1xx_state_map.h:197`.
pub const ARENA_DESC_OFF_BASE: u32 = 0x0000;

/// The descriptor A offset, slots 78/79. C: `lg1xx_state_map.h:198`.
pub const ARENA_DESC_OFF_A: u32 = 0x0100;

/// The headless descriptor B offset, slots 82/83. C: `lg1xx_state_map.h:199`.
pub const ARENA_DESC_OFF_B_HL: u32 = 0x1800;

/// The headless descriptor C offset, slots 84/85, the VBO vertex-fetch
/// descriptor. C: `lg1xx_state_map.h:200`.
pub const ARENA_DESC_OFF_C_HL: u32 = 0x1700;

/// The descriptor D offset, slots 100/101. C: `lg1xx_state_map.h:201`.
pub const ARENA_DESC_OFF_D: u32 = 0x0080;

/// The descriptor E offset, slots 102/103. C: `lg1xx_state_map.h:202`.
pub const ARENA_DESC_OFF_E: u32 = 0x0200;

/// The headless descriptor F offset, slots 106/107. C: `lg1xx_state_map.h:203`.
pub const ARENA_DESC_OFF_F_HL: u32 = 0x2000;

/// The X11 descriptor B offset, slots 82/83. C: `lg1xx_state_map.h:204`.
pub const ARENA_DESC_OFF_B_X11: u32 = 0x2c00;

/// The X11 descriptor C offset, slots 84/85, the VBO SRD. C:
/// `lg1xx_state_map.h:205`.
pub const ARENA_DESC_OFF_C_X11: u32 = 0x2b00;

/// The X11 descriptor F offset, slots 106/107. C: `lg1xx_state_map.h:206`.
pub const ARENA_DESC_OFF_F_X11: u32 = 0x3400;

/// The descriptor S45 offset, slots 80/81, the constant region. C:
/// `lg1xx_state_map.h:207`. Self-defined, not a closed anchor: the closed
/// geometry draw puts this slot in the arena+0x3c80 family, varying per draw,
/// so a capture with delta 0x2880 is our own sample.
pub const ARENA_DESC_OFF_S45: u32 = 0x2880;

// ---------------------------------------------------------------------------
// Gallium enum values the C header reproduces standalone, plus the slot 20,
// 34 and 40 field bits. C: `lg1xx_state_map.h:94` to `:148` and
// `lg1xx_state.h:180` to `:246`.
// ---------------------------------------------------------------------------

/// Cull no face, `LG1XX_FACE_NONE`. C: `lg1xx_state_map.h:95`.
pub const FACE_NONE: u32 = 0;
/// Cull the front face only, `LG1XX_FACE_FRONT`. C: `lg1xx_state_map.h:96`.
pub const FACE_FRONT: u32 = 1;
/// Cull the back face only, `LG1XX_FACE_BACK`. C: `lg1xx_state_map.h:97`.
pub const FACE_BACK: u32 = 2;
/// Cull both faces, `LG1XX_FACE_FRONT_AND_BACK`. C: `lg1xx_state_map.h:98`.
pub const FACE_FRONT_AND_BACK: u32 = 3;

/// The `LG1XX_PRIM_TRIANGLES` primitive, the gallium `PIPE_PRIM_TRIANGLES`
/// value, the clear-path initiator default. C: `lg1xx_state_map.h:83`.
pub const PRIM_TRIANGLES: u32 = 4;

/// The blend function ADD, the only captured comb. C: `lg1xx_state_map.h:112`.
pub const BLEND_ADD: u32 = 0;

/// The invert bit the inverse blend factors share. C: `lg1xx_state_map.h:119`.
pub const BLENDFACTOR_INVERT_BIT: u32 = 0x10;
/// `LG1XX_BLENDFACTOR_ONE`. C: `lg1xx_state_map.h:121`.
pub const BLENDFACTOR_ONE: u32 = 1;
/// `LG1XX_BLENDFACTOR_SRC_ALPHA`. C: `lg1xx_state_map.h:123`.
pub const BLENDFACTOR_SRC_ALPHA: u32 = 3;
/// `LG1XX_BLENDFACTOR_DST_ALPHA`, not in the captured factor set. C:
/// `lg1xx_state_map.h:124`.
pub const BLENDFACTOR_DST_ALPHA: u32 = 4;
/// `LG1XX_BLENDFACTOR_ZERO`, the invert bit OR one. C: `lg1xx_state_map.h:131`.
pub const BLENDFACTOR_ZERO: u32 = BLENDFACTOR_INVERT_BIT | BLENDFACTOR_ONE;
/// `LG1XX_BLENDFACTOR_INV_SRC_ALPHA`, the invert bit OR src alpha. C:
/// `lg1xx_state_map.h:133`.
pub const BLENDFACTOR_INV_SRC_ALPHA: u32 = BLENDFACTOR_INVERT_BIT | BLENDFACTOR_SRC_ALPHA;

/// The colour-write-mask bits, mirroring the gallium `PIPE_MASK_*` values. C:
/// `lg1xx_state_map.h:145` to `:148`.
pub const COLORMASK_R: u32 = 0x1;
/// `LG1XX_COLORMASK_G`. C: `lg1xx_state_map.h:146`.
pub const COLORMASK_G: u32 = 0x2;
/// `LG1XX_COLORMASK_B`. C: `lg1xx_state_map.h:147`.
pub const COLORMASK_B: u32 = 0x4;
/// `LG1XX_COLORMASK_A`. C: `lg1xx_state_map.h:148`.
pub const COLORMASK_A: u32 = 0x8;

/// The `LG1XX_MAP_X11` flag, bit 0 of `MapInput::flags`, the display-context
/// marker that selects the X11 descriptor offsets and the custom viewport
/// override. C: `lg1xx_state_map.h:61`.
pub const MAP_X11: u32 = 1u32 << 0;

/// The slot 20 back-face cull bit, bit 8. C: `lg1xx_state.h:180`.
pub const SLOT20_CULL_BACK: u32 = 1u32 << 8;
/// The slot 20 front-face cull bit, bit 7. C: `lg1xx_state.h:181`.
pub const SLOT20_CULL_FRONT: u32 = 1u32 << 7;

/// The slot 40 blend-enable bit, bit 0. C: `lg1xx_state.h:205`.
pub const SLOT40_BLEND_ENABLE: u32 = 1u32 << 0;
/// The slot 40 blue colour-write-mask bit, bit 27. C: `lg1xx_state.h:212`.
pub const SLOT40_MASK_B: u32 = 1u32 << 27;
/// The slot 40 green colour-write-mask bit, bit 28. C: `lg1xx_state.h:213`.
pub const SLOT40_MASK_G: u32 = 1u32 << 28;
/// The slot 40 red colour-write-mask bit, bit 29. C: `lg1xx_state.h:214`.
pub const SLOT40_MASK_R: u32 = 1u32 << 29;
/// The slot 40 alpha colour-write-mask bit, bit 30. C: `lg1xx_state.h:215`.
pub const SLOT40_MASK_A: u32 = 1u32 << 30;
/// The slot 40 all four colour-write-mask bits, 0x78000000. C:
/// `lg1xx_state.h:217`.
pub const SLOT40_MASK_ALL: u32 = 0xfu32 << 27;
/// The slot 40 comb field width, 3 bits, the mask inside `LG1XX_SLOT40_COMB`
/// and `LG1XX_SLOT40_ACOMB`. C: `lg1xx_state.h:206`, `:209`.
pub const SLOT40_COMB_MASK: u32 = 0x7;
/// The slot 40 factor field width, 5 bits, the mask inside `LG1XX_SLOT40_CSRC`,
/// `CDST`, `ASRC` and `ADST`. C: `lg1xx_state.h:207` to `:211`.
pub const SLOT40_FACTOR_MASK: u32 = 0x1f;
/// The slot 40 blend control field mask, bits 0 to 26, the OR of the enable,
/// comb, src, dst and alpha fields. C: `lg1xx_state.h:218` to `:220`.
pub const SLOT40_BLEND_ALL: u32 = SLOT40_BLEND_ENABLE
    | (SLOT40_COMB_MASK << 1)
    | (SLOT40_FACTOR_MASK << 4)
    | (SLOT40_FACTOR_MASK << 9)
    | (SLOT40_COMB_MASK << 14)
    | (SLOT40_FACTOR_MASK << 17)
    | (SLOT40_FACTOR_MASK << 22);

/// The slot 40 hardware factor code ZERO, 0x11, not 0. C: `lg1xx_state.h:228`.
pub const SLOT40_FACTOR_ZERO: u32 = 0x11;
/// The slot 40 hardware factor code ONE. C: `lg1xx_state.h:229`.
pub const SLOT40_FACTOR_ONE: u32 = 1;
/// The slot 40 hardware factor code `SRC_ALPHA`. C: `lg1xx_state.h:230`.
pub const SLOT40_FACTOR_SRC_ALPHA: u32 = 3;
/// The slot 40 one-minus flag bit inside the five-bit factor field. C:
/// `lg1xx_state.h:231`.
pub const SLOT40_FACTOR_ONE_MINUS_BIT: u32 = 0x10;
/// The slot 40 comb code ADD. C: `lg1xx_state.h:232`.
pub const SLOT40_COMB_ADD: u32 = 0;

/// The slot 34 depth-test enable bit, bit 0. C: `lg1xx_state.h:244`.
pub const DB_CTRL_Z_ENABLE: u32 = 1u32 << 0;
/// The slot 34 depth-write enable bit, bit 1. C: `lg1xx_state.h:245`.
pub const DB_CTRL_Z_WRITE: u32 = 1u32 << 1;

#[cfg(test)]
mod tests {
    use super::*;

    /// Every slot index must fall inside the state block, so a transcription
    /// error that pushes an index past the array fails here. It is a deliberate
    /// backstop: `slot_indices_match_the_c_header` pins each value, so an
    /// out-of-range index fails here even when the value test's literal matches
    /// it.
    #[test]
    fn every_slot_index_is_inside_the_state_block() {
        const ALL: &[usize] = &[
            SLOT_INITIATOR,
            SLOT_VERTEX_COUNT,
            SLOT_DRAWCTRL,
            SLOT_CB_BASE_LO,
            SLOT_RAST_CULL_BITS,
            SLOT_CB_BASE_HI,
            SLOT_CB_SLICE,
            SLOT_VIEWPORT,
            SLOT_MISC24,
            SLOT_MISC25,
            SLOT_RAST_CULL,
            SLOT_FLOAT27,
            SLOT_FLOAT30,
            SLOT_FLOAT31,
            SLOT_MISC31,
            SLOT_CB_BLEND_ALT32,
            SLOT_DB_STENCIL,
            SLOT_DB_CONTROL,
            SLOT_CB_BLEND_ALT35,
            SLOT_CB_BLEND_CONTROL,
            SLOT_CB_BLEND_FUNC,
            SLOT_MISC38,
            SLOT_DRAW1_MISC38,
            SLOT_CB_SIZE,
            SLOT_CB_BLEND_CTRL,
            SLOT_MISC40,
            SLOT_DRAW1_MISC40,
            SLOT_MISC49,
            SLOT_DRAW1_MISC49,
            SLOT_CB_SRD_LO,
            SLOT_CB_SRD_HI,
            SLOT_DB_DEPTH_VA_LO,
            SLOT_DB_DEPTH_VA_HI,
            SLOT_EVENT1_HEAD,
            SLOT_EVENT1_PARAM,
            SLOT_EVENT1_VA_LO,
            SLOT_EVENT1_VA_HI,
            SLOT_EVENT1_VALUE,
            SLOT_DESC_BASE_LO,
            SLOT_DESC_BASE_HI,
            SLOT_DESC_A_LO,
            SLOT_DESC_A_HI,
            SLOT_DESC_S45_LO,
            SLOT_DRAW1_POS_S4,
            SLOT_DESC_S45_HI,
            SLOT_DRAW1_POS_S5,
            SLOT_DESC_B_LO,
            SLOT_DRAW1_POS_S6,
            SLOT_DESC_B_HI,
            SLOT_DRAW1_CLEAR_R,
            SLOT_DESC_C_LO,
            SLOT_DRAW1_CLEAR_G,
            SLOT_DESC_C_HI,
            SLOT_DRAW1_CLEAR_B,
            SLOT_DRAW1_CLEAR_A,
            SLOT_DRAW1_INLINE_S11,
            SLOT_EVENT2_HEAD,
            SLOT_EVENT2_PARAM,
            SLOT_EVENT2_VA_LO,
            SLOT_EVENT2_VA_HI,
            SLOT_EVENT2_EXTRA,
            SLOT_EVENT2_VALUE,
            SLOT_DESC_D_LO,
            SLOT_CLEAR_R,
            SLOT_DESC_D_HI,
            SLOT_CLEAR_G,
            SLOT_DESC_E_LO,
            SLOT_CLEAR_B,
            SLOT_DESC_E_HI,
            SLOT_CLEAR_A,
            SLOT_DESC_F_LO,
            SLOT_DESC_F_HI,
            SLOT_VIEWPORT_0,
            SLOT_VIEWPORT_3,
            SLOT_GUARDBAND,
        ];
        for &slot in ALL {
            assert!(
                slot < STATE_SLOTS,
                "slot {slot} is past the {STATE_SLOTS}-dword block"
            );
        }
    }

    /// The slot count and the packet lengths pin the C header values.
    #[test]
    fn state_block_and_packet_sizes_match_the_c_header() {
        assert_eq!(STATE_SLOTS, 128);
        assert_eq!(IB_DWORDS, 144);
        assert_eq!(IB_DWORDS_DUAL, 272);
        assert_eq!(DRAW_PKG_DWORDS, 130);
    }

    /// Every slot index pins its C literal, so a transcription error inside the
    /// block fails here, not only at the range bound. The values are the C
    /// numbers unchanged.
    #[test]
    fn slot_indices_match_the_c_header() {
        assert_eq!(SLOT_INITIATOR, 0);
        assert_eq!(SLOT_VERTEX_COUNT, 2);
        assert_eq!(SLOT_DRAWCTRL, 4);
        assert_eq!(SLOT_CB_BASE_LO, 20);
        assert_eq!(SLOT_RAST_CULL_BITS, 20);
        assert_eq!(SLOT_CB_BASE_HI, 21);
        assert_eq!(SLOT_CB_SLICE, 22);
        assert_eq!(SLOT_VIEWPORT, 23);
        assert_eq!(SLOT_MISC24, 24);
        assert_eq!(SLOT_MISC25, 25);
        assert_eq!(SLOT_RAST_CULL, 26);
        assert_eq!(SLOT_FLOAT27, 27);
        assert_eq!(SLOT_FLOAT30, 30);
        assert_eq!(SLOT_FLOAT31, 31);
        assert_eq!(SLOT_MISC31, 31);
        assert_eq!(SLOT_CB_BLEND_ALT32, 32);
        assert_eq!(SLOT_DB_STENCIL, 33);
        assert_eq!(SLOT_DB_CONTROL, 34);
        assert_eq!(SLOT_CB_BLEND_ALT35, 35);
        assert_eq!(SLOT_CB_BLEND_CONTROL, 36);
        assert_eq!(SLOT_CB_BLEND_FUNC, 37);
        assert_eq!(SLOT_MISC38, 38);
        assert_eq!(SLOT_DRAW1_MISC38, 38);
        assert_eq!(SLOT_CB_SIZE, 39);
        assert_eq!(SLOT_CB_BLEND_CTRL, 40);
        assert_eq!(SLOT_MISC40, 40);
        assert_eq!(SLOT_DRAW1_MISC40, 40);
        assert_eq!(SLOT_MISC49, 49);
        assert_eq!(SLOT_DRAW1_MISC49, 49);
        assert_eq!(SLOT_CB_SRD_LO, 50);
        assert_eq!(SLOT_CB_SRD_HI, 51);
        assert_eq!(SLOT_DB_DEPTH_VA_LO, 66);
        assert_eq!(SLOT_DB_DEPTH_VA_HI, 67);
        assert_eq!(SLOT_EVENT1_HEAD, 68);
        assert_eq!(SLOT_EVENT1_PARAM, 69);
        assert_eq!(SLOT_EVENT1_VA_LO, 70);
        assert_eq!(SLOT_EVENT1_VA_HI, 71);
        assert_eq!(SLOT_EVENT1_VALUE, 73);
        assert_eq!(SLOT_DESC_BASE_LO, 76);
        assert_eq!(SLOT_DESC_BASE_HI, 77);
        assert_eq!(SLOT_DESC_A_LO, 78);
        assert_eq!(SLOT_DESC_A_HI, 79);
        assert_eq!(SLOT_DESC_S45_LO, 80);
        assert_eq!(SLOT_DRAW1_POS_S4, 80);
        assert_eq!(SLOT_DESC_S45_HI, 81);
        assert_eq!(SLOT_DRAW1_POS_S5, 81);
        assert_eq!(SLOT_DESC_B_LO, 82);
        assert_eq!(SLOT_DRAW1_POS_S6, 82);
        assert_eq!(SLOT_DESC_B_HI, 83);
        assert_eq!(SLOT_DRAW1_CLEAR_R, 83);
        assert_eq!(SLOT_DESC_C_LO, 84);
        assert_eq!(SLOT_DRAW1_CLEAR_G, 84);
        assert_eq!(SLOT_DESC_C_HI, 85);
        assert_eq!(SLOT_DRAW1_CLEAR_B, 85);
        assert_eq!(SLOT_DRAW1_CLEAR_A, 86);
        assert_eq!(SLOT_DRAW1_INLINE_S11, 87);
        assert_eq!(SLOT_EVENT2_HEAD, 92);
        assert_eq!(SLOT_EVENT2_PARAM, 93);
        assert_eq!(SLOT_EVENT2_VA_LO, 94);
        assert_eq!(SLOT_EVENT2_VA_HI, 95);
        assert_eq!(SLOT_EVENT2_EXTRA, 96);
        assert_eq!(SLOT_EVENT2_VALUE, 97);
        assert_eq!(SLOT_DESC_D_LO, 100);
        assert_eq!(SLOT_CLEAR_R, 100);
        assert_eq!(SLOT_DESC_D_HI, 101);
        assert_eq!(SLOT_CLEAR_G, 101);
        assert_eq!(SLOT_DESC_E_LO, 102);
        assert_eq!(SLOT_CLEAR_B, 102);
        assert_eq!(SLOT_DESC_E_HI, 103);
        assert_eq!(SLOT_CLEAR_A, 103);
        assert_eq!(SLOT_DESC_F_LO, 106);
        assert_eq!(SLOT_DESC_F_HI, 107);
        assert_eq!(SLOT_VIEWPORT_0, 116);
        assert_eq!(SLOT_VIEWPORT_3, 119);
        assert_eq!(SLOT_GUARDBAND, 120);
    }

    /// The aliased names must resolve to the same dword, so a rename that
    /// splits an alias fails here.
    #[test]
    fn aliased_slot_names_share_the_same_dword() {
        assert_eq!(SLOT_CB_BASE_LO, SLOT_RAST_CULL_BITS);
        assert_eq!(SLOT_CB_BLEND_CTRL, SLOT_MISC40);
        assert_eq!(SLOT_CB_BLEND_CTRL, SLOT_DRAW1_MISC40);
        assert_eq!(SLOT_MISC38, SLOT_DRAW1_MISC38);
        assert_eq!(SLOT_MISC49, SLOT_DRAW1_MISC49);
        assert_eq!(SLOT_FLOAT31, SLOT_MISC31);
        assert_eq!(SLOT_DESC_S45_LO, SLOT_DRAW1_POS_S4);
        assert_eq!(SLOT_DESC_S45_HI, SLOT_DRAW1_POS_S5);
        assert_eq!(SLOT_DESC_B_LO, SLOT_DRAW1_POS_S6);
        assert_eq!(SLOT_DESC_B_HI, SLOT_DRAW1_CLEAR_R);
        assert_eq!(SLOT_DESC_C_LO, SLOT_DRAW1_CLEAR_G);
        assert_eq!(SLOT_DESC_C_HI, SLOT_DRAW1_CLEAR_B);
        assert_eq!(SLOT_DESC_D_LO, SLOT_CLEAR_R);
        assert_eq!(SLOT_DESC_D_HI, SLOT_CLEAR_G);
        assert_eq!(SLOT_DESC_E_LO, SLOT_CLEAR_B);
        assert_eq!(SLOT_DESC_E_HI, SLOT_CLEAR_A);
    }

    /// The fixed state-block values and the arena descriptor offsets must match
    /// the C macros, so a transcription error fails here at the definition site.
    /// C: `lg1xx_state.h:261` to `:272` and `lg1xx_state_map.h:197` to `:207`.
    #[test]
    fn fixed_values_and_arena_offsets_match_the_c_macros() {
        assert_eq!(INITIATOR_BIT30, 0x4000_0000);
        assert_eq!(INITIATOR_PRIM_SHIFT, 8);
        assert_eq!(INITIATOR_2ATTR, 0x0101_0000);
        assert_eq!(INITIATOR_IA_BIT22, 0x0040_0000);
        assert_eq!(INITIATOR_1ATTR_VARYING, 0x0101_0000);
        assert_eq!(CB_BASE_VA, 0x2080_0000);
        assert_eq!(CB_PITCH_FORMAT, 0x0400_ffff);
        assert_eq!(CB_SIZE, 0x0004_0000);
        assert_eq!(ARENA_DESC_OFF_BASE, 0x0000);
        assert_eq!(ARENA_DESC_OFF_A, 0x0100);
        assert_eq!(ARENA_DESC_OFF_B_HL, 0x1800);
        assert_eq!(ARENA_DESC_OFF_C_HL, 0x1700);
        assert_eq!(ARENA_DESC_OFF_D, 0x0080);
        assert_eq!(ARENA_DESC_OFF_E, 0x0200);
        assert_eq!(ARENA_DESC_OFF_F_HL, 0x2000);
        assert_eq!(ARENA_DESC_OFF_B_X11, 0x2c00);
        assert_eq!(ARENA_DESC_OFF_C_X11, 0x2b00);
        assert_eq!(ARENA_DESC_OFF_F_X11, 0x3400);
        assert_eq!(ARENA_DESC_OFF_S45, 0x2880);
    }

    /// The gallium enum values and the slot 20, 34 and 40 field bits must match
    /// the C macros, so a transcription error fails here at the definition site.
    /// C: `lg1xx_state_map.h:94` to `:148` and `lg1xx_state.h:180` to `:246`.
    #[test]
    fn blend_rast_depth_constants_match_the_c_macros() {
        assert_eq!(FACE_NONE, 0);
        assert_eq!(FACE_FRONT, 1);
        assert_eq!(FACE_BACK, 2);
        assert_eq!(FACE_FRONT_AND_BACK, 3);
        assert_eq!(BLEND_ADD, 0);
        assert_eq!(BLENDFACTOR_INVERT_BIT, 0x10);
        assert_eq!(BLENDFACTOR_ONE, 1);
        assert_eq!(BLENDFACTOR_SRC_ALPHA, 3);
        assert_eq!(BLENDFACTOR_DST_ALPHA, 4);
        assert_eq!(BLENDFACTOR_ZERO, 0x11);
        assert_eq!(BLENDFACTOR_INV_SRC_ALPHA, 0x13);
        assert_eq!(COLORMASK_R, 0x1);
        assert_eq!(COLORMASK_G, 0x2);
        assert_eq!(COLORMASK_B, 0x4);
        assert_eq!(COLORMASK_A, 0x8);
        assert_eq!(SLOT20_CULL_BACK, 0x100);
        assert_eq!(SLOT20_CULL_FRONT, 0x80);
        assert_eq!(SLOT40_BLEND_ENABLE, 0x1);
        assert_eq!(SLOT40_MASK_B, 0x0800_0000);
        assert_eq!(SLOT40_MASK_G, 0x1000_0000);
        assert_eq!(SLOT40_MASK_R, 0x2000_0000);
        assert_eq!(SLOT40_MASK_A, 0x4000_0000);
        assert_eq!(SLOT40_MASK_ALL, 0x7800_0000);
        assert_eq!(SLOT40_COMB_MASK, 0x7);
        assert_eq!(SLOT40_FACTOR_MASK, 0x1f);
        assert_eq!(SLOT40_BLEND_ALL, 0x07ff_ffff);
        assert_eq!(SLOT40_FACTOR_ZERO, 0x11);
        assert_eq!(SLOT40_FACTOR_ONE, 1);
        assert_eq!(SLOT40_FACTOR_SRC_ALPHA, 3);
        assert_eq!(SLOT40_FACTOR_ONE_MINUS_BIT, 0x10);
        assert_eq!(SLOT40_COMB_ADD, 0);
        assert_eq!(DB_CTRL_Z_ENABLE, 0x1);
        assert_eq!(DB_CTRL_Z_WRITE, 0x2);
    }

    /// The map flag and the prim default must match the C macros, so a
    /// transcription error fails here at the definition site. C:
    /// `lg1xx_state_map.h:61` and `:83`.
    #[test]
    fn map_flag_and_prim_match_the_c_macros() {
        assert_eq!(MAP_X11, 1);
        assert_eq!(PRIM_TRIANGLES, 4);
    }
}
