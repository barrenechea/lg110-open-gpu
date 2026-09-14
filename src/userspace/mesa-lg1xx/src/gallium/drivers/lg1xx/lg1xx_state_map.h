/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 *
 * lg1xx_state_map.h — A3: "gallium state -> 128-slot DRAW state block" mapper.
 *
 * This is a PURE, standalone module (depends only on <stdint.h>, <stdbool.h> and
 * lg1xx_state.h, which is itself stdint-only).  It does NOT depend on gallium,
 * winsys, or any BO/VM machinery: the caller resolves every GPU VA up front and
 * passes them in `struct lg1xx_map_input`.  This lets the mapping be
 * byte-verified offline against the captured IBs
 * (tools/drm/capture/ib_000001.bin = headless single DRAW,
 *  tools/drm/capture/m0b_invivo_b/ib_000001.bin = X11 dual DRAW).
 *
 * Slot numbering convention (identical to lg1xx_state.h):
 *     slot N  ==  IB dword [N + 4]      (the DRAW payload starts at dw[3]:
 *                                         dw[3]=0x0f sub-command, slots = dw[4..131])
 *
 * Every mapping below is annotated with its full provenance chain
 *   "gallium field -> slot N -> evidence (doc §x / capture dw offset)".
 *
 * STATUS LEGEND (be honest, do not invent):
 *   [定论]   byte-level verified against a capture sample
 *   [高]     strong indirect evidence (SGPR semantics, field diff), not bit-decoded
 *   [待验证] no capture evidence yet; emitted as captured-default or 0, MUST NOT
 *            be treated as authoritative until a targeted capture confirms it
 *
 * ─────────────────────────────────────────────────────────────────────────────
 * KNOWN SLOT MAP (authoritative, byte-verified) — see lg1xx_state.h for the
 * fixed defaults.  The mapper's *added value* is turning gallium values into
 * these slots instead of hard-coding them:
 *
 *   initiator        slot 0   bits[8:15]=prim(GL enum), bit24(+bit26)=attr count,
 *                             bit30=1   (§10.2 / §3.2 SGPR doc / ib dw[4]=0x40000400)
 *   vertex count     slot 2   = draw count   (§11.4 / ib dw[6]=3)
 *   CB base          slot 20/21  inline fixed surface VA  (§11.3)
 *   CB slice         slot 22      = 0                    (§11.3)
 *   CB pitch/fmt     slot 23      = (pitch<<16)|0xffff   (§10.1/§11.3, ib dw[27]=0x0400ffff)
 *   CB size          slot 39      = bytes (256KB=0x40000)(§11.3)
 *   CB surface SRD   slot 50/51   = {base_lo, base_hi|format} (§19.2/§20, X11: 0x020d0000/0x00c60001)
 *   VS program VA    slot 70/71   (§14/§19.2, event1 block)
 *   FS program VA    slot 94/95   (§14/§19.2, event2 block)
 *   desc-table VAs   slot 76..115 (7 x (lo,hi) pairs)     (§4.2/§9/§23)
 *   VBO SRD pointer  slot 84/85   -> VS s[8:9]            (§2.3 SGPR doc, 铁证)
 *   viewport         slot 116..119 (4 float)              (§20)
 *   guard band       slot 120..127 (8 float)              (§4.3/§20)
 */

#ifndef LG1XX_STATE_MAP_H
#define LG1XX_STATE_MAP_H

#include <stdbool.h>
#include <stdint.h>

#include "lg1xx_state.h"

/* ------------------------------------------------------------------ *
 * Flags for `lg1xx_map_input::flags`.                                 *
 * ------------------------------------------------------------------ */
#define LG1XX_MAP_X11       (1u << 0)  /* display context: desc-table B/C/F use the
                                         * X11 offsets (0x2c00/0x2b00/0x3400, §70) +
                                         * the custom viewport formula override.
                                         * The state-VALUE slots (20/24/25/31/38/40/
                                         * 49/50/51/116-123, plus textured 21/22) are
                                         * now UNIFIED: any
                                         * bound render surface (cbuf->base_va != 0)
                                         * emits the §20-validated X11 values
                                         * regardless of this flag (miss 根因第二层
                                         * 修复, 2026-09-07).  Only a truly empty run
                                         * (cbuf->base_va == 0) keeps the headless
                                         * empty-run layout. */

/* Primitive type for the initiator (slot 0, bits[8:15]).  These are the
 * GALLIUM pipe_prim_type values, which coincide numerically with the GL enum
 * for points/lines/triangles (PIPE_PRIM_TRIANGLES == GL_TRIANGLES == 4), so
 * the value shifts straight into the initiator byte (§10.2 "=GL 枚举"). */
enum lg1xx_prim {
   LG1XX_PRIM_POINTS         = 0,
   LG1XX_PRIM_LINES          = 1,
   LG1XX_PRIM_LINE_LOOP      = 2,
   LG1XX_PRIM_LINE_STRIP     = 3,
   LG1XX_PRIM_TRIANGLES      = 4,
   LG1XX_PRIM_TRIANGLE_STRIP = 5,
   LG1XX_PRIM_TRIANGLE_FAN   = 6,
   LG1XX_PRIM_QUADS          = 7,
   /* 15 == RECTLIST: the LG1xx clear fullscreen rect (DRAW#1) primitive,
    * NOT a gallium prim — see SGPR doc §3.2 ("15=RECTLIST 全屏矩形"). */
   LG1XX_PRIM_RECTLIST       = 15,
};

/* Face / polygon-mode enums mirroring gallium p_defines.h (stable values).
 * Only needed for the 待验证 rasterizer mapping; kept minimal. */
enum lg1xx_face {
   LG1XX_FACE_NONE           = 0,
   LG1XX_FACE_FRONT          = 1,
   LG1XX_FACE_BACK           = 2,
   LG1XX_FACE_FRONT_AND_BACK = 3,
};
enum lg1xx_poly_mode {
   LG1XX_POLY_FILL  = 0,
   LG1XX_POLY_LINE  = 1,
   LG1XX_POLY_POINT = 2,
};

/* Blend enums mirroring gallium src/util/blend.h (stable values, byte-for-byte
 * the same as PIPE_BLEND_x / PIPE_BLENDFACTOR_x / PIPE_LOGICOP_x).  Kept here
 * because this module must stay standalone (no p_state.h).  Verified against
 * this tree's util/blend.h: PIPE_BLENDFACTOR_ONE=1, PIPE_BLENDFACTOR_ZERO=0x11
 * (INVERT_BIT 0x10 | ONE), PIPE_BLEND_ADD=0. */
enum lg1xx_blend_func {
   LG1XX_BLEND_ADD              = 0,
   LG1XX_BLEND_SUBTRACT         = 1,
   LG1XX_BLEND_REVERSE_SUBTRACT = 2,
   LG1XX_BLEND_MIN              = 3,
   LG1XX_BLEND_MAX              = 4,
};

#define LG1XX_BLENDFACTOR_INVERT_BIT 0x10
enum lg1xx_blendfactor {
   LG1XX_BLENDFACTOR_ONE              = 1,
   LG1XX_BLENDFACTOR_SRC_COLOR        = 2,
   LG1XX_BLENDFACTOR_SRC_ALPHA        = 3,
   LG1XX_BLENDFACTOR_DST_ALPHA        = 4,
   LG1XX_BLENDFACTOR_DST_COLOR        = 5,
   LG1XX_BLENDFACTOR_SRC_ALPHA_SATURATE = 6,
   LG1XX_BLENDFACTOR_CONST_COLOR      = 7,
   LG1XX_BLENDFACTOR_CONST_ALPHA      = 8,
   LG1XX_BLENDFACTOR_SRC1_COLOR       = 9,
   LG1XX_BLENDFACTOR_SRC1_ALPHA       = 10,
   LG1XX_BLENDFACTOR_ZERO             = LG1XX_BLENDFACTOR_INVERT_BIT | LG1XX_BLENDFACTOR_ONE,
   LG1XX_BLENDFACTOR_INV_SRC_COLOR    = LG1XX_BLENDFACTOR_INVERT_BIT | LG1XX_BLENDFACTOR_SRC_COLOR,
   LG1XX_BLENDFACTOR_INV_SRC_ALPHA    = LG1XX_BLENDFACTOR_INVERT_BIT | LG1XX_BLENDFACTOR_SRC_ALPHA,
   LG1XX_BLENDFACTOR_INV_DST_ALPHA    = LG1XX_BLENDFACTOR_INVERT_BIT | LG1XX_BLENDFACTOR_DST_ALPHA,
   LG1XX_BLENDFACTOR_INV_DST_COLOR    = LG1XX_BLENDFACTOR_INVERT_BIT | LG1XX_BLENDFACTOR_DST_COLOR,
   LG1XX_BLENDFACTOR_INV_CONST_COLOR  = LG1XX_BLENDFACTOR_INVERT_BIT | LG1XX_BLENDFACTOR_CONST_COLOR,
   LG1XX_BLENDFACTOR_INV_CONST_ALPHA  = LG1XX_BLENDFACTOR_INVERT_BIT | LG1XX_BLENDFACTOR_CONST_ALPHA,
   LG1XX_BLENDFACTOR_INV_SRC1_COLOR   = LG1XX_BLENDFACTOR_INVERT_BIT | LG1XX_BLENDFACTOR_SRC1_COLOR,
   LG1XX_BLENDFACTOR_INV_SRC1_ALPHA   = LG1XX_BLENDFACTOR_INVERT_BIT | LG1XX_BLENDFACTOR_SRC1_ALPHA,
};

/* Color-write-mask bits mirroring gallium src/util/format/u_formats.h:56-61
 * (PIPE_MASK_R=0x1, G=0x2, B=0x4, A=0x8; PIPE_MASK_RGBA=0xf).  Kept here because
 * this module stays standalone (no u_formats.h). */
#define LG1XX_COLORMASK_R 0x1u
#define LG1XX_COLORMASK_G 0x2u
#define LG1XX_COLORMASK_B 0x4u
#define LG1XX_COLORMASK_A 0x8u

/* ------------------------------------------------------------------ *
 * Slot indices that are NOT yet defined in lg1xx_state.h.             *
 * ------------------------------------------------------------------ */

/* CB render-surface descriptor (GCN color-buffer SRD, base_hi=1) — §19.2/§20. */
#define LG1XX_SLOT_CB_SRD_LO   50
#define LG1XX_SLOT_CB_SRD_HI   51
/* Render-surface SRD dword1: base_hi in bits[15:0], data/num-format in
 * bits[31:16].  BGRA8 x8888 => 0x00c6 (capture slot51 = 0x00c60001).  [高]
 * T6（phase10 `closed_fbo_wt_fbo_on` 定谳）：闭源**按是否离屏**区分该格式码 ——
 *   离屏（FBO 附件纹理）CB SRD = `0x02110000` / **`0x00e40001`**（格式码 0x00e4）
 *   上屏（窗口/scanout 面）    = `0x020d0000` / `0x00c60001`（格式码 0x00c6）
 * 其余字段（base_hi/geometry）不变；写穿硬判据 = pass B image SRD base_lo == pass A CB VA。 */
#define LG1XX_CB_SRD_FORMAT_BGRA8   0x00c60000u
#define LG1XX_CB_SRD_FORMAT_OFFSCREEN 0x00e40000u   /* 离屏 CB 格式码（phase10） */
/* GOV-0200 + GOV-0467 (**LG1XX_RB_SWAP_FIX 默认开 = 1**；显式 0/off/no/false = legacy): the second observed channel order.
 * 0x00c6 is the order the window/scanout path uses and is byte-proven correct
 * there (window 5-colour readback all correct); 0x00e4 is the other order and is
 * what the role-based selector wrongly hands to offscreen surfaces.  The fix
 * selects by the target's pipe_format, not by surface role. */
#define LG1XX_CB_SRD_FORMAT_RGBA8   0x00e40000u
#define LG1XX_CB_SRD_BASEHI_MASK    0x0000ffffu
/* GOV-0467: `LG1XX_RB_SWAP_FIX` 的**单一权威解析**（定义在 `lg1xx_context.c`）。
 * ⛔ `lg1xx_state_map.c` 必须调用它，**不得**自行再写一份 env 解析。根因：该文件曾用裸
 * `lg1xx_test_env`（真值语义，未设=false=legacy）⇒ 与 context.c 的三态默认（未设=1）
 * 矛盾 ⇒ 门只开一半、且被该函数后半段覆盖（GOV-0467）。 */
uint32_t lg1xx_rb_swap_fix(void);

/* Misc fixed draw-state slots, byte-captured in the X11 context (§20
 * "slot20/24/25/38/40/49"); semantics 待验证, values are the validated
 * constants reproduced by lg1xx_draw_state_set_x11_patches(). */
#define LG1XX_SLOT_MISC24     24
#define LG1XX_SLOT_MISC25     25
#define LG1XX_SLOT_MISC31     31
#define LG1XX_SLOT_MISC38     38
#define LG1XX_SLOT_MISC40     40   /* == LG1XX_SLOT_CB_BLEND_CTRL：CB blend 控制字 +
                                    * 颜色写掩码（W-B1/W-B2 定谳，非宽度编码）*/
#define LG1XX_SLOT_MISC49     49

/* Viewport transform floats (§20). 4 floats at slots 116..119. */
#define LG1XX_SLOT_VIEWPORT_0  116
#define LG1XX_SLOT_VIEWPORT_3  119
/* Guard band / clip-adjust floats (§4.3/§20). 8 floats at slots 120..127. */
#define LG1XX_SLOT_GUARDBAND   120   /* (re-export of lg1xx_state.h value) */

/* Descriptor-table arena offsets (slot 76..115, 7 VA pairs).  Two validated
 * sets: headless (ib_000001.bin) vs X11 render (m0b_invivo_b, §70). */
#define LG1XX_ARENA_DESC_OFF_BASE    0x0000u   /* slot 76/77 */
#define LG1XX_ARENA_DESC_OFF_A       0x0100u   /* slot 78/79 */
#define LG1XX_ARENA_DESC_OFF_B_HL    0x1800u   /* slot 82/83 (headless) */
#define LG1XX_ARENA_DESC_OFF_C_HL    0x1700u   /* slot 84/85 (headless = VBO SRD) */
#define LG1XX_ARENA_DESC_OFF_D       0x0080u   /* slot 100/101 */
#define LG1XX_ARENA_DESC_OFF_E       0x0200u   /* slot 102/103 */
#define LG1XX_ARENA_DESC_OFF_F_HL    0x2000u   /* slot 106/107 (headless) */
#define LG1XX_ARENA_DESC_OFF_B_X11   0x2c00u   /* slot 82/83 (X11, §70) */
#define LG1XX_ARENA_DESC_OFF_C_X11   0x2b00u   /* slot 84/85 (X11 = VBO SRD, §70) */
#define LG1XX_ARENA_DESC_OFF_F_X11   0x3400u   /* slot 106/107 (X11, §70) */
#define LG1XX_ARENA_DESC_OFF_S45     0x2880u   /* slot 80/81 (s[4:5]) 常量区; ⛔我方自定偏移,
                                                 * **非闭源锚**: 闭源几何 draw 的该槽 = arena+0x3c80 族
                                                 * 且逐 draw 变化, delta==0x2880 的捕获全是我方样本
                                                 * (runs/scratch/src-align/const-path/closed/FINDINGS.md)。 */
#define LG1XX_ARENA_DESC_OFF_FS45    0x4000u   /* T-FS-CONSTBUF: FS 常量区（避开导入快照 +0x3c00） */

/* ------------------------------------------------------------------ *
 * Minimal input structs (self-defined field sets; stdint-only).       *
 * These deliberately mirror the *shape* of the gallium pipe_* states  *
 * without pulling in p_state.h, so the module stays standalone.       *
 * ------------------------------------------------------------------ */

/* gallium pipe_viewport_state { translate[3], scale[3] }.
 * -> slot 116..119 (viewport) + slot 120..127 (guard band).  [待验证 formula] */
struct lg1xx_pipe_viewport {
   float translate[3];
   float scale[3];
};

/* gallium pipe_scissor_state { minx, miny, maxx, maxy }.
 * -> slot ? (NOT yet located in any capture).  [待验证] */
struct lg1xx_pipe_scissor {
   uint32_t minx, miny, maxx, maxy;
};

/* gallium pipe_blend_state mirror (rt[0] only; gallium field names verified
 * against this tree's p_state.h:364-394 — the per-RT fields live in
 * pipe_rt_blend_state, NOT flattened onto pipe_blend_state).
 * -> slot 36/37 (低置信假说, <CAPTURE>); blend_enable==0 或逻辑恒等时不写任何槽
 * (回归护栏，见 lg1xx_state_map_apply_blend)。
 *
 * 字段集 = 「最终必须抵达 128 槽」的 GL blend 状态：rt[0] 的 enable/func/factor/
 * colormask + logicop + MRT(independent_blend_enable/max_rt) + A2C/A2O。本驱动
 * 不支持 EXT/ARB advanced blend，故 advanced_blend_func/dither/blend_coherent/
 * is_yuv 有意不镜像。 */
/* GOV-0363 (#3 per-RT blend, env gate LG1XX_RT_BLEND_SLOTS, default off).
 * The closed writer FUN_ram_0027f3a8 @ELF 0x17f3a8 (L381-427 of the decomp)
 * copies the pre-packed per-RT blend array into closed slots 40..47, one
 * 32-bit control word per RT, i.e. slot(40+i) = src[i], i = 0..7.  The word
 * layout is the SAME as slot 40 (RT0) — see the LG1XX_SLOT40_* macros — so
 * the RT0 encoder's field mapping applies unchanged.
 *
 * ⚠ EXERCISE STATUS: the copy is driven by the framebuffer's nr_cbufs
 * (closed: *(u8*)(fb+0x627) == pipe_framebuffer_state.nr_cbufs).  In the whole
 * captured corpus nr_cbufs == 1 in 9097/9097 closed DRAW packets (two
 * independent byte detectors: slots 41..47 are 0 in 9097/9097, and
 * slot20[18:16] — the closed `mrt_num = nr_cbufs-1` field, written at
 * FUN_ram_0027f3a8 L82-84 — is 0 in 9097/9097).  These slots are therefore
 * formula-complete but UNEXERCISED.  Do NOT land this gate until the MRT
 * criterion in runs/scratch/rt-slots/RESULT.md §5 has actually been run. */
struct lg1xx_pipe_rt_blend {
   unsigned blend_enable;
   unsigned rgb_func;          /* enum lg1xx_blend_func (PIPE_BLEND_x) */
   unsigned rgb_src_factor;    /* enum lg1xx_blendfactor (PIPE_BLENDFACTOR_x) */
   unsigned rgb_dst_factor;
   unsigned alpha_func;
   unsigned alpha_src_factor;
   unsigned alpha_dst_factor;
   unsigned colormask;         /* PIPE_MASK_RGBA = 0xf */
};
#define LG1XX_MAX_RT 8

struct lg1xx_pipe_blend {
   unsigned blend_enable;
   unsigned rgb_func;          /* enum lg1xx_blend_func (PIPE_BLEND_x) */
   unsigned rgb_src_factor;    /* enum lg1xx_blendfactor (PIPE_BLENDFACTOR_x) */
   unsigned rgb_dst_factor;
   unsigned alpha_func;
   unsigned alpha_src_factor;
   unsigned alpha_dst_factor;
   unsigned colormask;         /* PIPE_MASK_RGBA = 0xf */

   /* pipe_blend_state 顶层字段（同一 CSO 的其它 GL 状态） */
   unsigned logicop_enable;    /* glEnable(GL_COLOR_LOGIC_OP) */
   unsigned logicop_func;      /* PIPE_LOGICOP_x */
   unsigned independent_blend_enable;
   unsigned max_rt;            /* # of cbufs - 1 */
   unsigned alpha_to_coverage; /* GL_SAMPLE_ALPHA_TO_COVERAGE */
   unsigned alpha_to_one;      /* GL_SAMPLE_ALPHA_TO_ONE */

   /* GOV-0363 (LG1XX_RT_BLEND_SLOTS, default off): RT0..RT7 blend state.
    * rt[0] duplicates the scalar fields above and is NOT read (slot 40 keeps
    * its existing encoder); rt[1 .. num_rts-1] feed closed slots 41..47.
    * num_rts == nr_cbufs (closed reads *(u8*)(fb+0x627)).  Appended last so
    * every existing struct offset is unchanged; the whole struct is memset by
    * lg1xx_fill_blend(), so an unfilled entry is a defined zero. */
   struct lg1xx_pipe_rt_blend rt[LG1XX_MAX_RT];
   unsigned num_rts;
};

/* gallium pipe_depth_stencil_alpha_state (minimal: depth + stencil).
 * -> slot ? (depth/stencil not exercised in the minimal capture).  [待验证] */
struct lg1xx_pipe_depth_stencil {
   unsigned depth_enabled;
   unsigned depth_writemask;
   unsigned depth_func;
   unsigned stencil_enabled;
   unsigned stencil_func;
   unsigned stencil_ref;
   unsigned stencil_valuemask;
   unsigned stencil_writemask;
};

/* gallium pipe_rasterizer_state (cull/fill subset).
 * -> cull_face 映射到 **slot 20 的 bit7/bit8**（真机 W2 三档定谳，见
 *    lg1xx_state.h 的 LG1XX_SLOT_RAST_CULL_BITS / LG1XX_SLOT20_CULL_*）。
 *    fill_front/back 尚未定位槽位（本驱动只走 FILL，暂无捕获需求）。 */
struct lg1xx_pipe_rasterizer {
   unsigned front_ccw;
   unsigned cull_face;     /* enum lg1xx_face */
   unsigned fill_front;    /* enum lg1xx_poly_mode */
   unsigned fill_back;
   unsigned scissor;
   unsigned depth_clip;
};

/* gallium framebuffer color buffer (cbufs[0]->texture, simplified to the
 * surface parameters the CB needs).
 * -> slot 20/21/22/23/39 (inline fixed surface) + slot 50/51 (GEM render
 *    surface SRD).  base_va == 0 means "no GEM render surface" (headless). */
struct lg1xx_pipe_fb_cbuf {
   uint64_t base_va;       /* GEM render-surface VA (X11) or 0 (headless) */
   uint32_t width;
   uint32_t height;
   uint32_t pitch;         /* bytes per row (256-wide BGRA8 => 0x400) */
   uint32_t srd_format;    /* slot51 data/num-format (BGRA8 => 0x00c60000) */
   uint32_t size;          /* total bytes (256x256x4 => 0x40000) */
   uint32_t is_offscreen;  /* T6：FBO 离屏附件（非 scanout/DISPLAY/SHARED 面）
                            * → slot51 格式码改用 0x00e4（phase10 定谳）。
                            * 0 = 上屏/未知（保持 0x00c6 零回归）。 */
};

/* gallium framebuffer depth buffer (framebuffer.zsbuf, simplified).
 * -> slot 66/67 深度面 2-dword 内联描述符 (与 CB slot 50/51 同构)。
 *    base_va == 0 表示「未绑定/未映射深度面」→ apply_dsa 跳过深度 SRD 发射
 *    (保持现行为)。srd_format 为 dword1 的 surface-info 高位 (D24=0x2500)。
 *    depth_func/writemask 单独经 dsa 指针进入 (见 map_input)。 */
struct lg1xx_pipe_fb_zbuf {
   uint64_t base_va;       /* Z-surface GEM VA (0 = 无深度面) */
   uint32_t width;
   uint32_t height;
   uint32_t pitch;         /* bytes per row */
   uint32_t srd_format;    /* slot67 surface-info 高位 (D24 => 0x25000000) */
   uint32_t size;          /* total bytes */
};

/* gallium pipe_vertex_buffer (buffers[i].buffer.resource + stride).
 * -> VBO SRD (4 dwords, arena content) + slot 84/85 pointer (VS s[8:9]).
 * The 4-dword GCN buffer SRD layout is §15.3 / §11.2:
 *   { base_lo, base_hi | stride<<16, num_records, dst_sel+format+type } */
#define LG1XX_MAX_VERTEX_ATTRS 16
struct lg1xx_pipe_vbo {
   uint64_t base_va;       /* attr0 vertex data VA (unified base) */
   uint32_t stride;        /* bytes per vertex (2 floats => 8) */
   uint32_t num_records;   /* bytes (3 verts x 8B => 24) */
   uint32_t srd_format;    /* dst_sel/format/type (R32G32_FLOAT => 0x0005f22c) */

   /* Multi-attribute extension (2attr vec2 phase 1): per-attribute fetch
    * descriptors.  attr_base_va[a] = unified base + elements[a].src_offset;
    * attr_num_records[a] = BO_size − attr base offset (= num_records −
    * src_offset, 闭源逐属性递减语义, Q3/P2 定谳).  stride/format are
    * per-attribute (uniform for interleaved vec2, diverge at the vec3 phase).
    * num_attrs >= 1 always (single-attr path fills entry 0 with base_va and
    * leaves the rest zero). */
   unsigned num_attrs;
   uint64_t attr_base_va[LG1XX_MAX_VERTEX_ATTRS];
   uint32_t attr_stride[LG1XX_MAX_VERTEX_ATTRS];
   uint32_t attr_format[LG1XX_MAX_VERTEX_ATTRS];
   uint32_t attr_num_records[LG1XX_MAX_VERTEX_ATTRS];
};

/* gallium pipe_constant_buffer (minimal).  Mapped to a user-data SGPR slot:
 *   VS user data s[0..15] = slots 76..91, FS user data s[0..15] = slots 100..115
 * (SGPR doc §2.1).  The *exact* slot index depends on which SGPR the compiled
 * shader reads the pointer from — [待验证] — so the caller supplies the
 * 0-based user-data index `start_slot`. */
struct lg1xx_pipe_const {
   uint64_t base_va;
   uint32_t size;
   unsigned shader;        /* 0 = VS, 1 = FS */
   unsigned start_slot;    /* which user-data SGPR (0..15) receives this VA */
};

/* Minimal mirror of gallium pipe_constant_buffer (pure C, no gallium/winsys):
 * the caller resolves the pipe_resource side up front (maps it or leaves it
 * NULL), so the copy logic below stays testable standalone (tools/isa/a3). */
struct lg1xx_const_src {
   const void *buffer;      /* mapped pipe_resource data, or NULL */
   const void *user_buffer; /* CPU pointer; used when `buffer` is NULL */
   uint32_t buffer_offset;  /* byte offset within the chosen source */
   uint32_t buffer_size;    /* bytes readable by the shader */
};

/* Copy a VS/FS constant buffer into the arena const region and build the
 * lg1xx_pipe_const descriptor (shader=0 VS, start_slot=4 => slot 80/81 = s[4:5]
 * uniform-table base).  `dst`/`dst_va` point at the arena const region
 * (arena map + LG1XX_ARENA_DESC_OFF_S45).  When `buffer` is NULL the data is
 * taken from `user_buffer` (the default uniform block is delivered as a user
 * buffer, not a pipe_resource).  Returns 0 and fills *out on success, -1 when
 * there is no source to copy (out stays zeroed). */
int lg1xx_state_map_fill_const(struct lg1xx_pipe_const *out,
                               uint8_t *dst, uint64_t dst_va,
                               const struct lg1xx_const_src *src);
 /* T-FS-CONSTBUF */
/* T-FS-CONSTBUF: 与上面同源，但可指定 stage（0=VS、1=FS）。旧签名保留为
 * shader=0 的薄包装（tools/isa/a3、tools/isa/sr_labels 的既有调用点不动）。 T-FS-CONSTBUF */
int lg1xx_state_map_fill_const_stage(struct lg1xx_pipe_const *out, /* T-FS-CONSTBUF */
                                     uint8_t *dst, uint64_t dst_va, /* T-FS-CONSTBUF */
                                     const struct lg1xx_const_src *src, /* T-FS-CONSTBUF */
                                     unsigned shader); /* T-FS-CONSTBUF */

/* ------------------------------------------------------------------ *
 * A5 clear: clear-colour + fullscreen-clear slot mapping (RE-D §5).  *
 * ------------------------------------------------------------------ */

/* FS user data slots that carry the clear colour as raw float32:
 * s[i] <- slot 100+i (SGPR doc §2.1), same mechanism as DRAW#1's VS
 * slots 82..86 (128槽位留白语义假说 §2.5).  The clear FS (RE-D §5.2)
 * reads s0..s3 = R/G/B/A and writes MRT0 (R←v3,G←v2,B←v1,A←v0, h16
 * channel routing). */
#define LG1XX_SLOT_CLEAR_R   100
#define LG1XX_SLOT_CLEAR_G   101
#define LG1XX_SLOT_CLEAR_B   102
#define LG1XX_SLOT_CLEAR_A   103

/* RE-D §5.2 clear FS .text (7 dwords, channel routing h16-verified):
 *   v_mov v3,s0 (R←slot100) / v_mov v2,s1 (G←101) / v_mov v1,s2 (B←102) /
 *   v_mov v0,s3 (A←103) / exp MRT0 en=15 src=v3,v2,v1,v0 / s_endpgm. */
#define LG1XX_CLEAR_FS_NUM_DWORDS 7
extern const uint32_t lg1xx_clear_fs_text[LG1XX_CLEAR_FS_NUM_DWORDS];

/* ------------------------------------------------------------------ *
 * DRAW#1 inline textured-quad shaders (M3Q_DRAW1=1 / LG1XX_DRAW1_TEX=1).
 *                                                                     *
 * These are the parallel-path (clear untouched) DRAW#1 shaders that   *
 * replace "clear colour" with "texture UV" so a textured quad renders *
 * through DRAW#1's inline-varying path (no DRAW#2 vertex fetch).      *
 *                                                                     *
 *   VS (32 dw): position = h13 verbatim (vid + s5 -> fullscreen       *
 *     RECTLIST rect, exp pos0 done); PARAM0 exports the inline UV     *
 *     instead of the clear colour: vid0->(0,0) vid1->(1,0)            *
 *     vid2->(0,1), exp param0.  Uses only v0..v3 + s4/s5/s6 (same     *
 *     VGPR/SGPR footprint as h13 -> the byte-verified DRAW#1 EVENT    *
 *     config stays valid).                                            *
 *                                                                     *
 *   FS (14 dw): v_interp_mov 变体（并行假说）——用 v_interp_mov (0xDE,
 *     slot=2=p0, raw 内联 varying) 读 2 分量 UV，替换闭源 fs_text.bin 的
 *     v_interp_p1/p2 (0xDC/0xDD 重心坐标真插值)。保留 s_load_dwordx8/x4
 *     (image/sampler SRD 内容) + image_sample (srsrc=s8, ssamp=s0,
 *     word1=0x00080002) + exp MRT0(done+vm)。无 exec/WQM 序言、无 4×
 *     image_sample（point filter 不需导数）。interp_mov slot=2=p0 与 h14
 *     (lg1xx_draw1_fs[] 的 de000200/de010201/...) 逐字同款。
 *     ★ MIMG 读「s_load 装入 SGPR 的 SRD 内容」, 不是 SRD VA 指针.
 *
 * Slot wiring (DRAW#1 纹理路径 lg1xx_emit_draw1_textured):
 *   FS s[6:7] <- slot 106/107 = image SRD 表基址 (arena+0x3400); image SRD 8dw
 *   @+0x00, sampler SRD 4dw @+0x30 (FS 的 s_load 偏移 0/0x30 与之对齐).
 * ------------------------------------------------------------------ */
#define LG1XX_DRAW1_VS_TEX_NUM_DWORDS 32
#define LG1XX_DRAW1_FS_TEX_NUM_DWORDS 14
extern const uint32_t lg1xx_draw1_vs_tex[LG1XX_DRAW1_VS_TEX_NUM_DWORDS];
extern const uint32_t lg1xx_draw1_fs_tex[LG1XX_DRAW1_FS_TEX_NUM_DWORDS];

/* DRAW#1 MUBUF-format texture-sampling FS (26 dw) — 并行假说路径
 * (LG1XX_DRAW1_TEX_MUBUF=1)，与 lg1xx_draw1_fs_tex（MIMG image_sample）互斥。
 *
 * 假说：纹理采样走 MUBUF buffer_load_format_xyzw（读 4-dword 纹理缓冲 SRD，与
 * VBO SRD 同布局，lg1xx_state_map_texbuf_srd），而非 MIMG image_sample（其 8-dword
 * image SRD 的 word2/word4 编码待多尺寸捕获定谳）。与 lg1xx_draw1_fs_tex 的差异：
 *   - 只 s_load 一份 4-dword 缓冲 SRD 内容（s[0:3] ← s[6:7]=slot106/107），
 *     无 image(8dw)+sampler(4dw) 两份 s_load。
 *   - 采样 = buffer_load_format_xyzw（MUBUF opcode 0x03，GCN VI 编号，与已验证的
 *     顶点取指 buffer_load_format 同族），vdata=v2 为「纹素线性索引」(v*256+u)，
 *     srsrc=s[0:3] 为缓冲 SRD 内容，结果落 v2..v5。
 *   - UV → 索引：u*255/v*255 → cvt_i32_f32 → (v<<8)|u → buffer_load。
 *   - interp 仍 v_interp_mov（slot=2=p0，与 lg1xx_draw1_fs_tex 一致）——A/B 只换
 *     采样指令与 SRD，其余逐字保持。 */
#define LG1XX_DRAW1_FS_TEX_MUBUF_NUM_DWORDS 26
extern const uint32_t lg1xx_draw1_fs_tex_mubuf[LG1XX_DRAW1_FS_TEX_MUBUF_NUM_DWORDS];

/* ------------------------------------------------------------------ *
 * DRAW#2 textured-quad shaders (M3Q_DRAW2=1 / LG1XX_DRAW2_TEX=1).    *
 *                                                                     *
 * 闭源纹理 draw 的 DRAW#2 真实顶点取指 shader（textured_closed/       *
 * vs_text.bin + fs_text.bin, 逐字）。与 DRAW#1 内联路径的区别：        *
 *   VS (20 dw): buffer_load_format 顶点取指（s_load VBO SRD →          *
 *     v_add vertex_id → buffer_load pos.xy → exp pos0(done=1) →        *
 *     s_waitcnt expcnt(0) → v_mad uv=pos*0.5+0.5 → exp param0 →        *
 *     s_endpgm。真实属性（param0 varying）经重心坐标插值。             *
 *   FS (36 dw): fs_text.bin 逐字（v_interp_p1/p2 重心插值 + 4×image_sample）。
 *     注意：DRAW#1 的 lg1xx_draw1_fs_tex 已换 v_interp_mov 变体（14 dw），
 *     本 DRAW#2 数组保持 fs_text.bin 原样不动（另一子代理的 DRAW#2 路径）。  *
 *                                                                     *
 * Slot wiring (DRAW#2 纹理路径 lg1xx_emit_draw2_textured):            *
 *   VS s[8:9] <- slot 84/85 = VBO SRD 表基址 (arena+0x2b00);          *
 *   FS s[6:7] <- slot 106/107 = image SRD 表基址 (arena+0x3400)。      *
 * ------------------------------------------------------------------ */
#define LG1XX_DRAW2_VS_TEX_NUM_DWORDS 20
#define LG1XX_DRAW2_FS_TEX_NUM_DWORDS 36
extern const uint32_t lg1xx_draw2_vs_tex[LG1XX_DRAW2_VS_TEX_NUM_DWORDS];
extern const uint32_t lg1xx_draw2_fs_tex[LG1XX_DRAW2_FS_TEX_NUM_DWORDS];

/* ------------------------------------------------------------------ *
 * A/B-1 判别 VS：固定位置导出（无 buffer_load 顶点取指）。            *
 *                                                                     *
 * 与 lg1xx_draw2_vs_tex（vs_text.bin 逐字）的唯一区别：位置不再从 VBO  *
 * 取指（去掉 s_load VBO SRD + buffer_load_format），改为用顶点 id v0  *
 * 内联选择 6 顶点全屏 quad 的 NDC 坐标（pos ∈ {±1}²，与 VBO quad 逐点  *
 * 一致）。UV 仍走 v_mad uv=pos*0.5+0.5，FS 仍逐字用 fs_text.bin。      *
 * 寄存器足迹仍 v0..v3（≤ 闭源 VS），故 event1 param 0x00640401 不变。 *
 *                                                                     *
 * 由 tools/isa/lg1xx_encoder.c 逐指令编码，exp pos0 字节 0xf00008cf   *
 * 与闭源逐字一致（tgt=12, done=1）。                                   *
 * ------------------------------------------------------------------ */
#define LG1XX_DRAW2_VS_FIXED_NUM_DWORDS 39
extern const uint32_t lg1xx_draw2_vs_fixed[LG1XX_DRAW2_VS_FIXED_NUM_DWORDS];

/* gallium glClearColor value; the A5 clear input. */
struct lg1xx_pipe_clear {
   float r, g, b, a;
};

/* ------------------------------------------------------------------ *
 * The resolved mapper input.                                          *
 * ------------------------------------------------------------------ */
struct lg1xx_map_input {
   /* geometry / draw parameters */
   unsigned prim;          /* enum lg1xx_prim (gallium pipe_prim_type) */
   unsigned num_attrs;     /* vertex element count (initiator bit24/26) */
   unsigned vertex_count;
   unsigned vertices_per_patch; /* closed slot 5 = draw_info->vertices_per_patch
                                 * [FUN_ram_0027ed58 @ELF 0x17ed58, Ghidra
                                 * "draw_info->vertices_per_patch" debug string].
                                 * 0 = keep the captured default (slot5 = 3). */
   unsigned start;         /* glDrawArrays(first)：顶点索引窗口起点。
                            * slot6 = slot7 = start、slot8 = start+count-1
                            * （闭源 depth_AB 定谳）。start=0 → 与旧行为逐字节一致。 */
   unsigned textured;      /* 1 = FS 采样纹理 (1 attr + 1 varying quad): backfill
                              slot21/22 = 0x01000000 (CB 高 32/slice 数组). 非纹理
                              draw 保持 0 (m0b_invivo_b const 三角形 byte-exact). */

   /* resolved GPU VAs (caller: winsys/arena). 0 = leave unset. */
   uint64_t arena_va;      /* descriptor arena base (slot 76..115) */
   uint64_t vs_va;         /* VS .text VA (slot 70/71) */
   unsigned vs_code_size;  /* VS .text byte size (vs->num_dwords*4); slot69 码长
                              派生用. 0 = 未给 -> slot69 回落旧默认。 */
   unsigned vs_input_vgprs;/* slot69 byte1 = closed VS+0x135
                              (si_shader_info.num_input_vgprs) [FUN_ram_0027eb60
                              ELF 0x17eb60: st.b *(u8)(VS+0x135), +0x115].
                              0 = no truth -> 0x04, byte-identical to every
                              observed closed DRAW packet. */
   unsigned vs_vgpr_decl;  /* CR-A-002: slot68 byte1 = round4(该 VS 的 num_vgprs)。
                              0 = 无真值（oracle/BIN/stub/签名重编未成功）
                              -> 回落 num_attrs>=2 代理条件。 */
   unsigned vs_sgpr_decl;  /* CR-A-003: slot68 byte0 = round16(该 VS 的 num_sgprs)。
                              0 = 无真值（oracle/BIN/stub/签名重编未成功）
                              -> 保持 init byte0=0x10（零变化）。 */
   unsigned fs_code_size;  /* FS .text byte size (fs->num_dwords*4); slot93 码长
                              派生用. 0 = 未给 -> slot93 保持旧默认 (零变化)。
                              仅 LG1XX_FS_BIN 闭源直塞时设。 */
   uint64_t fs_va;         /* FS .text VA (slot 94/95) */
   unsigned fs_sgpr_decl;  /* slot92 byte0 = round16(FS num_sgprs) [closed
                              FUN_ram_0027eb60: (u32@FS+0xd8+0x0F)&0xF0].
                              0 = no truth (oracle/BIN/stub) -> keep init. */
   unsigned fs_vgpr_decl;  /* slot92 byte1 = round4(FS num_vgprs) [closed
                              (u32@FS+0xdc+3)&0xFC]. 0 = no truth -> keep init. */
   unsigned fs_input_ena;  /* slot96 = ADDR|[ENA<<16]; E = ADDR = ENA here
                              (FS input mask, closed FS+0xf4/+0xf8). 0 = no
                              truth -> keep legacy constant. */
   unsigned fs_input_addr; /* CONSUMER DRAFT: slot96 low half = ADDR
                              (closed FS+0xf8). 0 = unset => keep ADDR := ENA.
                              Only filled when LG1XX_FS_HEAD_FROM_CARRIERS=1. */
   unsigned fs_input_vgprs;/* slot93 byte1 = weight(ADDR) = closed FS+0x135
                              (info.num_input_vgprs). 0 = no truth -> 0x02. */
   uint64_t vbo_srd_va;    /* VBO SRD location in arena (slot 84/85).
                              If 0, uses arena_va + C-offset for the mode. */

   /* state pointers (NULL => captured default / 0). */
   const struct lg1xx_pipe_viewport     *viewport;
   const struct lg1xx_pipe_scissor      *scissor;     /* [待验证] no-op */
   const struct lg1xx_pipe_blend        *blend;       /* -> slot 40 (blend + colormask) */
   const struct lg1xx_pipe_depth_stencil *dsa;        /* -> slot 34 (深度控制字) */
   const struct lg1xx_pipe_rasterizer   *rast;        /* -> slot 20 bit7/8 (cull, W2 定谳) */
   const struct lg1xx_pipe_fb_zbuf      *zbuf;        /* 深度面 (NULL/va=0 = 不发射 Z SRD) */
   const struct lg1xx_pipe_fb_cbuf      *cbuf;
   /* GOV-0364 (#4 per-RT CB SRD, env gate LG1XX_RT_CB_SRD_SLOTS, default off):
    * RT1..RT7 descriptors -> closed slots 52..65 (pair at slot 50+2i / 51+2i).
    * `cbuf` above stays RT0 (slots 50/51, already emitted by
    * lg1xx_state_map_cb_surface).  rt_num == nr_cbufs; only indices
    * 1 .. rt_num-1 are read, so RT0 is byte-untouched even with the gate on.
    * Appended last: rt_cbufs == NULL (every pre-existing caller) is inert. */
   const struct lg1xx_pipe_fb_cbuf      *rt_cbufs;
   unsigned                              rt_num;
   const struct lg1xx_pipe_vbo          *vbo;
   const struct lg1xx_pipe_const        *consts[2];   /* [0]=VS, [1]=FS */
   const struct lg1xx_pipe_clear        *clear;       /* A5: -> slots 100..103 */

   unsigned flags;         /* LG1XX_MAP_X11 ... */

   /* GOV-0154 (option A, oracle/FS_BIN diagnostic path only): the injected
    * closed FS body may reference up to v102 (kMaxRegs=103) while the FS-head
    * hardcoded defaults declare byte1=0x18 (24).  When non-zero this is the
    * true ceiling round4(103)=0x68 written into slot92 byte1 *instead of* the
    * ACO derivation (which is skipped on that path).  0 = disabled; the field
    * is only ever set on the oracle / LG1XX_FS_BIN path behind
    * LG1XX_FS_HEAD_ORACLE_MAX, so the ACO path stays byte-identical.
    * Appended last so every existing offset is unchanged. */
   unsigned fs_vgpr_floor;

   /* GOV-0166/B: per-FS-input SPI map (closed 32-byte array -> slots 10/11 for
    * inputs 0..7 and slots 14..19 for inputs 8..31).  Consumed only when the env
    * gate LG1XX_SPI_INPUT_MAP is on; NULL / 0 = no information => nothing is
    * written and the legacy wire bytes are kept.  Appended last so every existing
    * struct offset is unchanged. */
   const struct lg1xx_fs_input *fs_inputs;
   unsigned                     num_fs_inputs;
};

/* ------------------------------------------------------------------ *
 * Pure encoders (arena / SRD byte producers, unit-testable alone).    *
 * ------------------------------------------------------------------ */

/* Encode a 4-dword GCN buffer SRD for a vertex buffer (§15.3/§11.2).
 * [定论] — byte-verified against capture: base 0x1020d0000, stride 8,
 * num_records 24, format 0x0005f22c => {0x020d0000,0x00080001,0x18,0x5f22c}. */
void lg1xx_state_map_vbo_srd(const struct lg1xx_pipe_vbo *vbo,
                             uint32_t out_srd[4]);

/* Encode the 2-dword CB render-surface SRD (slot 50/51) (§19.2/§20).
 * [定论] — byte-verified: base_hi=1 + BGRA8 => {base_lo, 0x00c60001}. */
void lg1xx_state_map_cb_srd(const struct lg1xx_pipe_fb_cbuf *cb,
                            uint32_t out_srd[2]);
/* T-TILED-read: LG110 CB 写布局 TILED4 的纯函数逆置换（默认关 LG1XX_READ_DETILE）。 */
/* T-TILED-read: 模型 A(x,y)=(y/4)*P+(x/4)*64+(y%4)*16+(x%4)*4，**P = 16*pitch_el = 4*pitch_bytes**。 */
/* T-TILED-read: pitch 与 image SRD 的 word4 同源（lg1xx_image_srd_pitch），避免「带距与 SRD 脱钩」。 */
/* T-TILED-read: 取证 = 我方/闭源离屏 RT BO 都逐字节 == permute(期望图)；闭源 800x600 窗口 BO 去瓦片 = bunny。 */
/* T-TILED-read: 边界 = 4 字节像素、w/h 均为 4 的倍数、level 0、src_bytes >= (h/4)*P；否则返回 false。 */
/* T-TILED-read-pitchfix: image SRD word4 的 pitch（元素数）唯一来源。 */
/* T-TILED-read-pitchfix: 我方 = width（不 pad）；`LG1XX_SRD_PITCH_ALIGN=1` 时 = align(width,256)（闭源口径）。 */
/* T-TILED-read-pitchfix: 带距 = 16*pitch_el（等价 4*pitch_bytes）——SRD 与去瓦片必须用同一个它。 */
uint32_t lg1xx_image_srd_pitch(uint32_t width); /* T-TILED-read-pitchfix */
/* T-PITCH-UNIFY: 行距**唯一权威** —— 真实 BO stride（字节，导入面/自有分配）优先，
 * 否则与分配/导出同口径（LG1XX_PAD_256 ⇒ align(W,256)，否则紧凑 W）。
 * GPU 写(slot38)/清屏(DRAW#1 slot38)/CPU 去瓦片(P=16*pitch_el)/BO stride 四处都必须取本函数。 */
bool lg1xx_pitch_unify_enabled(void); /* T-PITCH-UNIFY */
uint32_t lg1xx_pitch_uni_el(uint32_t width, uint32_t stride_bytes); /* T-PITCH-UNIFY */
/* T-TILE-PERM-SWAP: 两级方向开关 + 统一瓦片寻址（默认关 = 现行为逐字节不变）。 */
bool lg1xx_tile_xy_swap(void); /* T-TILE-PERM-SWAP */
bool lg1xx_tile_macro_swap(void); /* T-TILE-PERM-SWAP */
uint32_t lg1xx_tile_perm(uint32_t x, uint32_t y); /* T-TILE-PERM-SWAP */
uint32_t lg1xx_tile_perm_linear(uint32_t x, uint32_t y); /* T-TILE-PERM-SWAP */
uint64_t lg1xx_tile_addr(uint32_t x, uint32_t y, uint32_t P, bool linear_order); /* T-TILE-PERM-SWAP */
void lg1xx_tile_perm_trace(const char *who); /* T-TILE-PERM-SWAP */
bool lg1xx_detile_rgba8(const void *src, uint64_t src_bytes, /* T-TILED-read */
                        unsigned w, unsigned h, void *dst); /* T-TILED-read */
/* T-TILED-read-pitchfix: 显式指定 pitch（元素数）的版本，供单测对拍「带距由 SRD pitch 决定」。 */
bool lg1xx_detile_rgba8_pitch(const void *src, uint64_t src_bytes, /* T-TILED-read-pitchfix */
                              unsigned w, unsigned h, uint32_t pitch_el, /* T-TILED-read-pitchfix */
                              void *dst); /* T-TILED-read-pitchfix */

/* ------------------------------------------------------------------ *
 * P0 textured-path SRD encoders (MIMG image / sampler / MUBUF-format  *
 * texture-buffer descriptors).  These are the LG110 texture sampling  *
 * descriptors.  NONE of the LG110 image/sampler SRD layouts has been  *
 * byte-captured from a textured draw yet, so the layouts below are    *
 * best-effort GCN SI/VI models marked [待验证] — the real-hardware     *
 * A/B (capture a textured draw from gsgpu_dri) is the closure.  The   *
 * texture-buffer SRD reuses the byte-verified VBO buffer-SRD layout   *
 * (§15.3) with a [待验证] RGBA8 data/num-format.                       *
 * ------------------------------------------------------------------ */

/* GCN SI/VI image data-format / num-format enum values (V_008F14_*, sid.h).
 * K 定谳 (2026-09-08): 8_8_8_8=0x0A / 32_32=0x0B / UNORM=0x00 / FLOAT=0x07
 * (H 旧值 13/14/1/8 是错的).  [待验证] LG110 textured-draw capture pending. */
#define LG1XX_TEX_DFMT_8_8_8_8    0x0A   /* RGBA8 / BGRA8 */
#define LG1XX_TEX_DFMT_32_32      0x0B   /* R32G32_FLOAT */
#define LG1XX_TEX_DFMT_Z16        0x15   /* 可采样深度纹理 Z16（phase9 dt_z16 定谳） */
#define LG1XX_TEX_NFMT_UNORM      0x00
#define LG1XX_TEX_NFMT_FLOAT      0x07

/* GCN SI image-SRD word3 TYPE + identity DST_SEL swizzle (V_008F1C_*, sid.h).
 * DST_SEL identity = X<-SQ_SEL_X(4), Y<-SQ_SEL_Y(5), Z<-SQ_SEL_Z(6),
 * W<-SQ_SEL_W(7) = 0xFAC.  NOTE: K 报告 §6.2 写 0x688（dst_sel=(0,1,2,3)）
 * 是错的——0/1/2/3 = SQ_SEL_0/SQ_SEL_1/RESERVED_0/RESERVED_1，非恒等；
 * sid.h SQ_SEL_X/Y/Z/W = 4/5/6/7，且本树字节级验证的 buffer SRD 0x0005f22c
 * (R32G32_FLOAT) 的 DST_SEL_X=4/DST_SEL_Y=5 佐证。  [待真机] 捕获待定。 */
#define LG1XX_IMG_TYPE_2D          0x09   /* V_008F1C_SQ_RSRC_IMG_2D */
#define LG1XX_IMG_DST_SEL_XYZW     0xFAC  /* identity RGBA swizzle（颜色纹理） */
/* T-FMT（2026-09-10）定谳：闭源**可采样深度纹理**（Z16）的 image SRD 用
 * dst_sel = **0x324**，不是颜色纹理的 0xFAC。字节证据
 * tools/drm/dmesg_evidence/phase9_cappkg_2026-09-09/closed_depthtex_dt_z16/：
 *   bo/ref_000022_ib0003_dw0013_va_00000001_010c7090.bin@0x200 与
 *   frame1/bo_h8_off10310c000.bin@0x7090（3 份副本逐字节同）：
 *     02110000 81500001 40400100 90000324 00200001 ...
 * 全语料统计（16.2k 份 .bin，tools/scan_srd_tables.py）：dst_sel 只出现
 * 0xFAC（856 份颜色纹理）与 0x324（6 份，全部 dfmt=0x15 深度纹理）
 * ⇒ dst_sel 与 dfmt 强相关。
 * ⚠ 我方**不改** dst_sel：本驱动 FS 走 s_load_dwordx8 读 SRD、深度值取
 * component0，不经纹理单元的 dst_sel swizzle，故 0x324/0xFAC 对采样结果无影响。
 * 若将来改走 MIMG image_sample 采样深度纹理，再按此常量切换。 */
#define LG1XX_IMG_DST_SEL_DEPTH    0x324  /* 闭源深度纹理 dst_sel（Z16 样本） */
/* T-DST-SEL-DEPTH（候选 #23）定谳补样：闭源**4 B/texel 深度态**（dfmt=0x0a）的 image
 * SRD 用 dst_sel = **0xF2E**，与颜色恒等 0xFAC 及 2 B/texel 深度态 0x324 三足鼎立。
 * 字节证据 runs/scratch/src-align/closed-z16attach/RESULT-CLOSED-Z16ATTACH.md:28 与
 * z16-depthtex/evidence/srd-scan.txt（同一 arena，passA 的 5 次 draw）：
 *     020d0000 80a00001 40400100 90000f2e 00200001
 * 对照同一 arena 内 2 B/texel 档（ib_0003）：
 *     02110000 81500001 40400100 90000324 00200001
 * ⇒ dst_sel 随该 SRD 的 data_format 变：dfmt=0x0a -> 0xF2E、dfmt=0x15 -> 0x324。
 * ⚠ 0xF2E 相对 0x324 多出的高位（0x800 段）语义未解；本常量只做**逐字节对齐**，
 * ⛔ 不声称已理解其位域。门 LG1XX_IMG_DST_SEL_DEPTH 默认关 => 零行为变化。 */
#define LG1XX_IMG_DST_SEL_DEPTH_4BPT 0xF2E  /* 闭源 4 B/texel 深度态 dst_sel（word3=0x90000f2e 样本） */

/* 8-dword MIMG image resource descriptor (闭源纹理 draw 捕获权威 2026-09-08,
 * arena.bin@0x3400, 取代 GCN SI 参考):
 *   [0] base_addr[31:0]
 *   [1] base_hi[7:0] | data_format[25:20](6b) | num_format[29:26](4b)
 *       | bit31(render-bound/tiled 旗标)
 *   [2] bit30(0x40000000) | WIDTH[13:0] | HEIGHT[27:14]  (反解自 256² 权威 0x40400100)
 *   [3] dst_sel[11:0](=0xFAC identity) | base_level[15:12]=0
 *       | last_level[19:16] | type[31:28](=2D 0x09)
 *   [4] pitch[26:13](=元素数 width) | [12:0]=1
 *   [5..7] 0
 * last_level 由调用方传「实际 last level 索引」（base_level 相对 0，闭源 256×256
 * 全 mip 链 =8）。base_va 应由调用方加 mip level 偏移后传入。 */
void lg1xx_state_map_image_srd(uint64_t base_va, uint32_t width, uint32_t height,
                               uint32_t depth, uint32_t pitch,
                               uint32_t data_format, uint32_t num_format,
                               uint32_t last_level, uint32_t out_srd[8]);

/* T-FMT：同 lg1xx_state_map_image_srd，但显式指定 word3 的 dst_sel swizzle。
 * swizzle = LG1XX_IMG_DST_SEL_XYZW（颜色，恒等）或 LG1XX_IMG_DST_SEL_DEPTH
 * （闭源深度纹理 Z16 样本 0x324）。供单测逐 dw 对拍闭源深度纹理 SRD；
 * 生产路径（颜色 + 深度采样）目前仍用上面的恒等版本，见 .h 中常量注释。 */
void lg1xx_state_map_image_srd_swz(uint64_t base_va, uint32_t width, uint32_t height,
                                   uint32_t depth, uint32_t pitch,
                                   uint32_t data_format, uint32_t num_format,
                                   uint32_t last_level, uint32_t dst_sel,
                                   uint32_t out_srd[8]);

/* SRD-ALIGN: 行距显式（元素）且布局显式的版本。pitch_el = BO 真实行距
 * （res->stride / blocksize）；0 = 回退旧 width 派生口径。tiled != 0 ⇒
 * word1[31] 置位（TILED4/8）。这是 SRD 声明的唯一取值点；旧 _swz() 保留
 * 旧字节供 tools/isa 单测对拍。 */
void lg1xx_state_map_image_srd_ex(uint64_t base_va, uint32_t width, uint32_t height,
                                  uint32_t depth, uint32_t pitch_el,
                                  uint32_t data_format, uint32_t num_format,
                                  uint32_t last_level, uint32_t dst_sel,
                                  uint32_t tiled, uint32_t out_srd[8]);

/* T-MIP（G-Mipmap 审计）: image SRD word3[25] POW2_PAD 应用。闭源定谳 =
 * 「本资源有 mip 链」：8 档 last_level=0 的样本恒 0（fbo_wt/depthtex 256²、
 * glmark2 210²/512²/800×600、texfmt 4²、multitex 2²、golden 1²），3 档满链
 * 样本恒 1（attr3/texquad/mipmap 256²，word3=0x92080fac）。GCN 同款公式见
 * lg1xx_texture_pow2_pad() 注释。`lg1xx_state_map_image_srd()` 自身恒置 1
 * （既有字节，默认零回归）；只有调用方按门控显式调用本函数才改写。 */
void lg1xx_state_map_image_srd_pow2pad(uint32_t out_srd[8], uint32_t pad);
void lg1xx_state_map_image_srd_level(uint32_t out_srd[8], uint32_t first_level,
                                   uint32_t last_level_abs);

/* 4-dword sampler descriptor (闭源 719 样本定谳 2026-09-10 T-MIP 审计).
 *   [0] clamp_x[2:0] | clamp_y[5:3] | clamp_z[8:6] | force_unnormalized[15](=0)
 *       | [30:29]：**闭源全部样本恒 0**（gfx7 该位域是 FILTER_MODE/COMPAT_MODE，
 *         不是 XY 过滤；我方旧 `filter` 参数把 min_img_filter 写这里 = 口径错，
 *         见 lg1xx_context.c 的 LG1XX_SAMP_FILTER 门）
 *   [1] min_lod[11:0] | max_lod[23:12]  (4.8 定点 = lod*256；闭源恒 0x00f00000)
 *   [2] bit29=DISABLE_LSB_CEIL(恒 1) | xy_mag[21:20] | xy_min[23:22]
 *       （0=POINT / 1=BILINEAR；闭源 point 档 0x20000000、bilinear 档 0x20500000）
 *       | **mip_filter[27:26]** ← `mip_filter_bits`（phase9 mip_point 定谳：
 *         nearest-mipmap 实测 word2=0x24000000 = 0x20000000|1<<26；
 *         none 保持 0x20000000 零回归。linear 变体 [待捕获]）
 *   [3] 0 (border color ptr/type)
 * `mip_filter_bits` 由 lg1xx_texture_mip_filter_word2() 生成（已移位值）；
 * xy 过滤位由 lg1xx_texture_xy_filter_word2() 生成，调用方按门控或入 word2。 */
void lg1xx_state_map_sampler_srd(uint32_t wrap_s, uint32_t wrap_t, uint32_t wrap_r,
                                 uint32_t filter, float min_lod, float max_lod,
                                 uint32_t mip_filter_bits, uint32_t out_srd[4]);

/* 4-dword texture-buffer SRD (MUBUF-format fallback), reusing the byte-verified
 * VBO buffer-SRD layout (§15.3): {base_lo, base_hi|stride<<16, num_records,
 * dst_sel+format}.  `srd_format` is the buffer-SRD dword3 (R32G32_FLOAT is the
 * VBO-validated 0x0005f22c; RGBA8 is [待验证]). */
void lg1xx_state_map_texbuf_srd(uint64_t base_va, uint32_t stride,
                                uint32_t num_records, uint32_t srd_format,
                                uint32_t out_srd[4]);

/* Encode the 4 viewport floats (slot 116..119) from a gallium viewport.
 * [待验证] — the exact float layout is inferred (see .c), but the two known
 * outputs are byte-verified: 256x256 X11 => {256,256,128,128}; headless => 0. */
void lg1xx_state_map_viewport_floats(const struct lg1xx_pipe_viewport *vp,
                                     uint32_t out[4]);

/* Set a user-data SGPR slot from a constant-buffer VA (VS slot 76+i /
 * FS slot 100+i).  [待验证] exact slot index is shader-dependent. */
void lg1xx_state_map_set_user_data(struct lg1xx_draw_state *s,
                                   unsigned shader, unsigned i, uint64_t va);

/* ------------------------------------------------------------------ *
 * Main entry: translate `in` into the 128-slot draw state `out`.     *
 *                                                                     *
 * `out` is fully initialized (fixed defaults first), then overridden  *
 * by every mapped group.  This is the single convergence point for    *
 * "gallium state -> slot" (M1 约定 3); callers (A2/A4/A5) must NOT     *
 * scatter slot numbers in draw_vbo.                                   *
 * ------------------------------------------------------------------ */
void lg1xx_state_map_apply(struct lg1xx_draw_state *out,
                           const struct lg1xx_map_input *in);

/* dsa + zbuf → DB 槽 (34 / 66 / 67)。**两个门独立**（depth_AB 真机三档定谳）：
 *   (a) 控制字 slot34：仅当 dsa!=NULL 且 depth_enabled!=0 时写
 *       = Z_ENABLE | (writemask? Z_WRITE:0) | Z_FUNC(func)；
 *   (b) 深度面 SRD slot66/67：只要 zbuf!=NULL 且 base_va!=0 就写（与 depth_enabled
 *       无关——闭源 nodepth 档 slot34=0 而 slot66/67 非零）。
 * 回归护栏：zbuf==NULL 或 base_va==0 时不写任何深度槽。 */
void lg1xx_state_map_apply_dsa(struct lg1xx_draw_state *out,
                               const struct lg1xx_pipe_depth_stencil *dsa,
                               const struct lg1xx_pipe_fb_zbuf *zbuf);

/* rasterizer(cull) → **slot 20**（真机 W2 三档定谳；旧假说 26/28 证伪）。
 * 编码 = 基值 | (BACK? bit8 : 0) | (FRONT? bit7 : 0)，无独立 enable 位；
 * slot20 同时是 CB 基址，故本函数只 **OR**（基值由 init / set_x11_patches 先设）。
 * cull_face==NONE 或 rast==NULL 时一槽不写。front_ccw(CW) 组合未真机验证。 */
void lg1xx_state_map_apply_rast(struct lg1xx_draw_state *out,
                                const struct lg1xx_pipe_rasterizer *rast);

/* blend → **slot 40**（CB blend 控制字 + 颜色写掩码；W-B1/W-B2 五档定谳，旧假说
 * 36/37 证伪）。
 *   (a) 颜色写掩码位**始终构造**（bit30=A、bits[29:27]=R/G/B，RGB 组内位序待捕获）；
 *   (b) blend_enable && !逻辑恒等 时再填 enable/comb/rgb+alpha factor；
 *   (c) blend==NULL 时**一槽不写**（保持 lg1xx_state.c 的既有值）；
 *   (d) 未捕获的 factor/comb 组合 → 该组按恒等回落（ADD/ONE/ZERO），不臆造。
 * 零回归：默认 colormask=0xf + blend 关 → slot40 恰为既有基值 0x78000000。 */
void lg1xx_state_map_apply_blend(struct lg1xx_draw_state *out,
                                 const struct lg1xx_pipe_blend *blend);

/* blend 是否「逻辑恒等」= 硬件结果与直写 src 相同（src=ONE, dst=ZERO, func=ADD,
 * 且 logicop 关闭）。恒等时无需写任何槽（护栏）。blend==NULL 视为恒等。 */
bool lg1xx_blend_is_identity(const struct lg1xx_pipe_blend *blend);

/* 深度面 2-dword DB SRD 编码（镜像 lg1xx_state_map_cb_srd）。定谳：
 *   srd[0]=base_lo ; srd[1]=(surface_info<<16)|base_hi。
 * T-FMT（2026-09-10）：surface_info 由调用方（lg1xx_zbuf_srd_format）给出；
 * 闭源对 Z16 深度附件也用 D24 码 0x2500（见 lg1xx_state.h）。 */
void lg1xx_state_map_zbuf_srd(const struct lg1xx_pipe_fb_zbuf *zb,
                              uint32_t out_srd[2]);

/* A5: encode the clear colour into FS user-data slots 100..103 (raw float32). */
void lg1xx_state_map_set_clear_color(struct lg1xx_draw_state *s,
                                     const struct lg1xx_pipe_clear *c);

/* T-FBO（S3）：MISC49 (slot 49) / POS_S5 (slot 81) 的 {宽:高} 16:16 打包值。
 * 默认 = `(W<<16)|H`（现行为；256² 面逐字节不变）；`LG1XX_CB_GEOM_HW49=1` 时
 * = `(H<<16)|W`（闭源 800×600 非对称样本的朝向，A/B 旋钮，默认关）。 */
uint32_t lg1xx_state_map_pack_wh(uint32_t width, uint32_t height);

/* A5: overwrite the CB render-surface SRD (slot 50/51, format-aware via
 * lg1xx_state_map_cb_srd), the inline CB surface geometry (pitch/size,
 * slots 23/39) and the fullscreen viewport (116..119) from the actual target
 * surface (cbufs[0]).  viewport = {W, H, W/2, H/2} (RE-D §2.6); the surface
 * geometry must match cbufs[0] to avoid RB out-of-bounds writes (§69). */
void lg1xx_state_map_cb_surface(struct lg1xx_draw_state *s,
                                const struct lg1xx_pipe_fb_cbuf *cb);

/* A5: build the fullscreen-clear DRAW state block — the clear counterpart of
 * lg1xx_state_map_apply() (M1 约定 3, single-sourced).  Clear colour -> FS
 * user data 100..103, target surface -> CB SRD + inline surface + viewport,
 * fullscreen guardband (RE-D §5.2).  scissor/blend/dsa/rasterizer slots stay
 * 0 (fullscreen = captured default, RE-D §5.1). */
void lg1xx_state_map_apply_clear(struct lg1xx_draw_state *out,
                                 const struct lg1xx_map_input *in);

/* ------------------------------------------------------------------ *
 * 多段 draw（num_draws > 1）分段策略 —— 纯函数（无 gallium/winsys/BO）*
 * ------------------------------------------------------------------ *
 * pipe_draw_info::draws[]/num_draws 来自 glMultiDraw* / st 的分段下发。
 * 历史实现只消费 draws[0]（start/count），num_draws 被丢弃 → 多段绘制漏画。
 * 修复策略 = 每一段各发射一个独立 DRAW IB，每段各自走
 * lg1xx_state_map_apply()，故 slot6/7/8 恒为 (start, start, start+count-1)
 * （D-1 定谳：DRAW#1 (0,3) → 0/0/2、DRAW#2 (3,3) → 3/3/5）。
 *
 * 门控与分段数两个决策点抽成纯函数，使 a3 离线单测可直接断言两侧分支
 * （与 lg1xx_cb_retry_max_attempts(const char *opt) 同款「把 getenv 结果
 * 当参数传入」的约定，避免在纯 C 层引入 mesa util 依赖）。
 */

/* LG1XX_MULTIDRAW 门控解析（opt = os_get_option("LG1XX_MULTIDRAW") 或 NULL）：
 *   NULL / 空串 / 首字符 '0'  -> false = 历史行为（只发射 draws[0]）
 *   其它非零值               -> true  = 按 draws[0..num_draws-1] 顺序逐段发射
 * 默认（未设）为 false：单段路径逐字节不变（零回归），真机由执行者显式
 * `export LG1XX_MULTIDRAW=1` 打开。 */
bool lg1xx_multidraw_enabled(const char *opt);

/* 一次 draw 调用要发射的分段数：
 *   enabled=false              -> 恒 1（忽略 num_draws，历史行为）
 *   enabled=true,  num_draws>1 -> num_draws
 *   enabled=true,  num_draws<=1 -> 1（含 num_draws==0 的防御性输入）
 * 返回 1 时调用方必须走与历史完全相同的单段路径。 */
unsigned lg1xx_draw_segment_count(unsigned num_draws, bool enabled);

/* ------------------------------------------------------------------ *
 * P-SRD: 闭源 SRD 构造器逐位移植（env 门 LG1XX_CLOSED_SRD）
 * 见 lg1xx_state_map.c 的 P-SRD 段；地址 = 闭源 ELF vaddr。
 * ------------------------------------------------------------------ */
uint32_t lg1xx_state_map_wrap_closed(uint32_t pipe_wrap);
uint32_t lg1xx_state_map_border_closed(float r, float g, float b, float a);
uint32_t lg1xx_state_map_dst_sel_closed(uint32_t sel_x, uint32_t sel_y,
                                        uint32_t sel_z, uint32_t sel_w);
void lg1xx_state_map_image_srd_closed(uint64_t base_va, uint32_t width, uint32_t height,
                                      uint32_t pitch_el, uint32_t dfmt, uint32_t nfmt,
                                      uint32_t closed_res11, uint32_t closed_res12,
                                      uint32_t closed_res0xbc,
                                      uint32_t base_level_in, uint32_t last_level_in,
                                      uint32_t sel_x, uint32_t sel_y, uint32_t sel_z,
                                      uint32_t sel_w, uint32_t mtype, uint32_t out_srd[8]);
void lg1xx_state_map_sampler_srd_closed(uint32_t wrap_s, uint32_t wrap_t, uint32_t wrap_r,
                                        uint32_t min_linear, uint32_t mag_linear,
                                        uint32_t mip_nonzero, uint32_t max_anisotropy,
                                        uint32_t depth_compare,
                                        float min_lod, float max_lod, float lod_bias,
                                        float border_r, float border_g,
                                        float border_b, float border_a,
                                        uint32_t out_srd[4]);


#endif /* LG1XX_STATE_MAP_H */
