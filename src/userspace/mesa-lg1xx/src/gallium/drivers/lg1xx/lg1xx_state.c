/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 *
 * DRAW 0x89 state-block builder. Pure C (stdint only) so it can be compiled
 * standalone for the M0b self-test.
 *
 * Fixed-slot defaults are taken verbatim from tools/drm/capture/ib_000001.bin
 * (the closed-source driver's real first-frame DRAW); every slot that carries
 * a GPU VA (descriptor table, event writeback, per-frame VBO/constant blocks)
 * defaults to 0 and is filled later — the only field still missing from a
 * full replay is the CB surface base, which lives in context-init state rather
 * than in this DRAW packet (docs/命令流捕获分析.md §10.1).
 */

#include <stdlib.h>
#include <string.h>

#include <stdio.h> /* T-DRAW1-RECT-HW-R2 */
#include "lg1xx_state.h"
#include "lg1xx_state_map.h"

/* Env-gated 判别旋钮 helper: `name` 设为非空且非 "0" 时为真, 否则 (未设/空/"0")
 * = 现行为 (零行为)。用于 D1/D2 真机判别实验, 不影响任何默认路径。 */
static int
lg1xx_test_env(const char *name)
{
   const char *v = getenv(name);
   return v && v[0] && v[0] != '0';
}

/* float bits -> uint32_t (bit-preserving), for the inline clear colour. */
static uint32_t
lg1xx_f32_bits(float f)
{
   uint32_t u;
   memcpy(&u, &f, sizeof(u));
   return u;
}

void
lg1xx_draw_state_init(struct lg1xx_draw_state *s)
{
   memset(s->slots, 0, sizeof(s->slots));

   /* Draw control (captured). */
   s->slots[LG1XX_SLOT_INITIATOR] = LG1XX_INITIATOR_BIT30 | (4u << LG1XX_INITIATOR_PRIM_SHIFT); /* 1 attr triangles */
   s->slots[LG1XX_SLOT_VERTEX_COUNT] = 3;
   s->slots[4] = 0x00000001;
   s->slots[5] = 0x00000003;
   s->slots[8] = 0x00000002;
   /* CB surface: fixed 256x256 internal render target, fully inlined (no arena
    * descriptor, no GEM BO) — §11.3. */
   s->slots[LG1XX_SLOT_CB_BASE_LO] = LG1XX_CB_BASE_VA;      /* 0x20800000 */
   s->slots[LG1XX_SLOT_CB_BASE_HI] = 0;
   s->slots[LG1XX_SLOT_CB_SLICE]   = 0;
   s->slots[LG1XX_SLOT_VIEWPORT]   = LG1XX_CB_PITCH_FORMAT; /* 0x0400ffff */
   s->slots[LG1XX_SLOT_CB_SIZE]    = LG1XX_CB_SIZE;         /* 0x00040000 */
   s->slots[27] = 0x3f800000; /* 1.0 */
   s->slots[30] = 0x3f800000; /* 1.0 */
   s->slots[31] = 0x80000000; /* -0.0 */

   /* Event writeback blocks (captured header/param/value; VA left 0). */
   s->slots[LG1XX_SLOT_EVENT1_HEAD]  = 0x00000410;
   s->slots[LG1XX_SLOT_EVENT1_PARAM] = 0x00480401;
   s->slots[LG1XX_SLOT_EVENT1_VALUE] = 0x5a5a5000;
   s->slots[LG1XX_SLOT_EVENT2_HEAD]  = 0x00001810;
   s->slots[LG1XX_SLOT_EVENT2_PARAM] = 0x003c0202;
   s->slots[LG1XX_SLOT_EVENT2_EXTRA] = 0x00010001;
   s->slots[LG1XX_SLOT_EVENT2_VALUE] = 0x5a5a5000;

   /* Guard-band / viewport transform constants (8 floats). */
   s->slots[LG1XX_SLOT_GUARDBAND + 0] = 0xffc00000; /* NaN */
   s->slots[LG1XX_SLOT_GUARDBAND + 1] = 0xffc00000; /* NaN */
   s->slots[LG1XX_SLOT_GUARDBAND + 2] = 0x7f800000; /* +inf */
   s->slots[LG1XX_SLOT_GUARDBAND + 3] = 0x7f800000; /* +inf */
   s->slots[LG1XX_SLOT_GUARDBAND + 4] = 0x3f800000; /* 1.0 */
   s->slots[LG1XX_SLOT_GUARDBAND + 5] = 0x3f800000; /* 1.0 */
   s->slots[LG1XX_SLOT_GUARDBAND + 6] = 0x00000000; /* 0.0 */
   s->slots[LG1XX_SLOT_GUARDBAND + 7] = 0x3f800000; /* 1.0 */
}

void
lg1xx_draw_state_set_initiator(struct lg1xx_draw_state *s,
                               unsigned prim, unsigned num_attrs,
                               unsigned varying)
{
   uint32_t v = LG1XX_INITIATOR_BIT30 | (prim << LG1XX_INITIATOR_PRIM_SHIFT);

   if (num_attrs >= 2) {
      uint32_t attr = LG1XX_INITIATOR_2ATTR;   /* bit24 (varying) | bit22 */
      /* D1 判别旋钮 (env-gated, 默认未设 = 现行为逐字节不变):
       * LG1XX_TEST_CLEAR_IA_BIT22=1 时清 bit22 (IA/上下文级第2属性隐式取指
       * 触发位), 0x41400400 -> 0x41000400, 仅影响 2attr 路径。 */
      if (lg1xx_test_env("LG1XX_TEST_CLEAR_IA_BIT22"))
         attr &= ~LG1XX_INITIATOR_IA_BIT22;
      v |= attr;
   } else if (varying)
      v |= LG1XX_INITIATOR_1ATTR_VARYING;

   s->slots[LG1XX_SLOT_INITIATOR] = v;
}

void
lg1xx_draw_state_set_vertex_count(struct lg1xx_draw_state *s, unsigned n)
{
   s->slots[LG1XX_SLOT_VERTEX_COUNT] = n;
}

void
lg1xx_draw_state_set_cb_base_va(struct lg1xx_draw_state *s, uint64_t va)
{
   lg1xx_draw_state_set_va(s, LG1XX_SLOT_CB_BASE_LO, va);
}

void
lg1xx_draw_state_set_viewport(struct lg1xx_draw_state *s, uint32_t v)
{
   s->slots[LG1XX_SLOT_VIEWPORT] = v;
}

void
lg1xx_draw_state_set_va(struct lg1xx_draw_state *s,
                        unsigned lo_slot, uint64_t va)
{
   s->slots[lo_slot] = (uint32_t)(va & 0xffffffffu);
   s->slots[lo_slot + 1] = (uint32_t)(va >> 32);
}

void
lg1xx_draw_state_set_desc_table(struct lg1xx_draw_state *s, uint64_t arena_va)
{
   /* Descriptor-table base = arena +0x0000; fixed entries at captured offsets.
    * §42: per-frame entries B (0x1800), C (0x1700 = VBO vertex-fetch desc,
    * CRITICAL), F (0x2000) are required — the §23 in-vivo bisect proved the IB
    * renders only when these three slots are present. */
   lg1xx_draw_state_set_va(s, LG1XX_SLOT_DESC_BASE_LO, arena_va + 0x0000);
   lg1xx_draw_state_set_va(s, LG1XX_SLOT_DESC_A_LO,    arena_va + 0x0100);
   /* §70: B/C/F 对齐闭源渲染配方（m0b_invivo 实测 +0x2c00/+0x2b00/+0x3400）。 */
   lg1xx_draw_state_set_va(s, LG1XX_SLOT_DESC_B_LO,    arena_va + 0x2c00);
   lg1xx_draw_state_set_va(s, LG1XX_SLOT_DESC_C_LO,    arena_va + 0x2b00);
   lg1xx_draw_state_set_va(s, LG1XX_SLOT_DESC_D_LO,    arena_va + 0x0080);
   lg1xx_draw_state_set_va(s, LG1XX_SLOT_DESC_E_LO,    arena_va + 0x0200);
   lg1xx_draw_state_set_va(s, LG1XX_SLOT_DESC_F_LO,    arena_va + 0x3400);
}

void
lg1xx_draw_state_set_event_va(struct lg1xx_draw_state *s, uint64_t va1,
                              uint64_t va2)
{
   if (va1)
      lg1xx_draw_state_set_va(s, LG1XX_SLOT_EVENT1_VA_LO, va1);
   if (va2)
      lg1xx_draw_state_set_va(s, LG1XX_SLOT_EVENT2_VA_LO, va2);
}

void
lg1xx_draw_state_set_x11_patches(struct lg1xx_draw_state *s, uint64_t cb_va)
{
   /* Render-surface descriptor slot50/51 (GCN SRD, base_hi=1): our 256KB CB BO. */
   lg1xx_draw_state_set_va(s, 50, cb_va);
   s->slots[51] = 0x00c60001;   /* base_hi=1 + format (h10 SRD, §20-validated) */

   /* Fixed surface + misc slots (§20 replace_v4).  NOTE: slot21/22 (CB 高 32/
    * slice 数组) 是纹理 quad (1 attr + 1 varying) 专有的 0x01000000, 非纹理
    * (const 三角形, m0b_invivo_b) 保持 0 —— 不在本通用 patch 里无条件设置, 由
    * lg1xx_state_map_apply 按 in->textured 判别后回灌 (见 state_map.c)。 */
   s->slots[20] = 0x30800000;
   s->slots[24] = 0x01000000;
   s->slots[25] = 0x01000000;
   s->slots[31] = 0xc3000000;
   /* slot38 (高度<<16) / slot49 ({宽:高} 16:16) 不再在此写死 256<<16 / 256:256：
    * 那会把非 256 高的渲染面裁到 256 行 (clear 真机定谳 2026-09-07)。本函数只
    * 收 cb_va 不收 height，故这两个槽改由调用方回灌：lg1xx_state_map_apply /
    * _apply_clear 在本函数之后立即调用 lg1xx_state_map_cb_surface()，由其从
    * 绑定面的 cb->height / cb->width 派生，编码与 lg1xx_draw_state_build_draw1
    * 的 slot38/49 完全一致 (height<<16 / (width<<16)|height)。此处保持 init 的
    * 0，不再硬编码。
    * slot40（= LG1XX_SLOT_CB_BLEND_CTRL）= CB blend 控制字 + 颜色写掩码（W-B1/W-B2
    * 定谳）：0x78000000 = blend 关 + 掩码 A,R,G,B 全开。此处写基值，随后
    * lg1xx_state_map_apply_blend() 会按当前 blend CSO 重建掩码/混合位。 */
   s->slots[40] = 0x78000000;

   /* Viewport 256/128 (§20: non-NaN viewport makes FS run). */
   s->slots[116] = 0x43800000;  /* 256.0f */
   s->slots[117] = 0x43800000;  /* 256.0f */
   s->slots[118] = 0x43000000;  /* 128.0f */
   s->slots[119] = 0x43000000;  /* 128.0f */

   /* Guard band -1.0 / 0.0078125 (replaces headless NaN/inf). */
   s->slots[120] = 0xbf800000;  /* -1.0f */
   s->slots[121] = 0xbf800000;  /* -1.0f */
   s->slots[122] = 0x3c000000;  /* 0.0078125f */
   s->slots[123] = 0x3c000000;  /* 0.0078125f */
}

unsigned
lg1xx_draw_state_emit(const struct lg1xx_draw_state *s,
                      uint32_t *out, unsigned max_dw)
{
   unsigned i;

   if (max_dw < LG1XX_DRAW_PKG_DWORDS)
      return 0;

   out[0] = LG1XX_GSPKT(LG1XX_GSPKT_DRAW, LG1XX_STATE_SLOTS + 1); /* 129 */
   out[1] = 0x0000000f;
   for (i = 0; i < LG1XX_STATE_SLOTS; i++)
      out[2 + i] = s->slots[i];

   return LG1XX_DRAW_PKG_DWORDS;
}

unsigned
lg1xx_draw_state_emit_ib(const struct lg1xx_draw_state *s,
                         uint32_t *out, unsigned max_dw)
{
   unsigned i;

   if (max_dw < LG1XX_IB_DWORDS)
      return 0;

   /* Preamble 0x88 (frame/segment setup). */
   out[0] = LG1XX_GSPKT(LG1XX_GSPKT_EVENT, 1);
   out[1] = 0x00000003;

   /* DRAW package. */
   lg1xx_draw_state_emit(s, &out[2], LG1XX_DRAW_PKG_DWORDS);

   /* Trailer 0x88 (flush) + NOP padding to 144 dwords. */
   out[2 + LG1XX_DRAW_PKG_DWORDS]     = LG1XX_GSPKT(LG1XX_GSPKT_EVENT, 1);
   out[2 + LG1XX_DRAW_PKG_DWORDS + 1] = 0x00000003;
   for (i = 2 + LG1XX_DRAW_PKG_DWORDS + 2; i < LG1XX_IB_DWORDS; i++)
      out[i] = LG1XX_GSPKT(LG1XX_GSPKT_NOP, 0);

   return LG1XX_IB_DWORDS;
}

/* ------------------------------------------------------------------ *
 * DRAW#1 (clear / frame-start) state generation.                      *
 *                                                                     *
 * This is the state-generated counterpart of DRAW#2's                  *
 * lg1xx_state_map_apply(): the clear colour + resolved VAs are the    *
 * inputs; every other slot is a byte-verified clear-rect constant.    *
 * The fixed slots are referenced through the named macros in          *
 * lg1xx_state.h (no raw slot numbers scattered here), and the CB      *
 * render-surface SRD reuses the same encoder as DRAW#2                *
 * (lg1xx_state_map_cb_srd).                                           *
 * ------------------------------------------------------------------ */

/* Default clear colour (byte-verified against m0b_invivo_b dw[4..131];
 * the closed driver's first-frame clear, matching h16's constant too). */
static const struct lg1xx_draw1_params lg1xx_draw1_defaults = {
   .clear_r = 0.2f, .clear_g = 0.4f, .clear_b = 0.6f, .clear_a = 1.0f,
};

void
lg1xx_draw_state_build_draw1(struct lg1xx_draw_state *s,
                             const struct lg1xx_draw1_params *p)
{
   struct lg1xx_pipe_fb_cbuf cb;
   uint32_t cb_srd[2];

   /* DRAW#1 has no arena/VBO descriptor defaults to start from (its VS
    * user-data slots carry the inline clear colour instead), so clear the
    * block rather than lg1xx_draw_state_init()'s DRAW#2 defaults. */
   memset(s->slots, 0, sizeof(s->slots));

   /* Draw control: RECTLIST fullscreen rect + inline varying. */
   s->slots[LG1XX_SLOT_INITIATOR]    = LG1XX_DRAW1_INITIATOR;
   s->slots[LG1XX_SLOT_VERTEX_COUNT] = 3;
   s->slots[LG1XX_SLOT_DRAWCTRL] = 0x00000001;   /* fixed (§3.1) */

   /* GOV-0166/A (env gate LG1XX_CLEAR_DBCTRL, default OFF => wire bytes unchanged):
    * the closed clear DRAW (initiator 0x41010f00) emits
    *   slot34 = 0x1f = Z_ENABLE | Z_WRITE | ZFUNC(7 = gallium PIPE_FUNC_ALWAYS)
    * in 491 of 667 closed clear DRAWs (the other 176 are the NULL-DSA case,
    * gsgpu_drawcall_set_pipe_state.c:257); ours emitted slot34 = 0 in 2261/2261
    * clear DRAWs (CBDBSPI-STATIC-PUSH.md item 3).  Gate off => byte-identical. */
   if (lg1xx_test_env("LG1XX_CLEAR_DBCTRL")) /* GOV-0166/A */
      s->slots[LG1XX_SLOT_DB_CONTROL] =
            LG1XX_DB_CTRL_Z_ENABLE | LG1XX_DB_CTRL_Z_WRITE
          | LG1XX_DB_CTRL_ZFUNC(7u /* PIPE_FUNC_ALWAYS */);

   /* Clear raster target: unmapped inline surface, size = 1 (§3.4). */
   s->slots[LG1XX_SLOT_CB_BASE_LO] = LG1XX_DRAW1_CLEAR_SURFACE;   /* slot 20 */
   s->slots[LG1XX_SLOT_CB_SIZE]    = LG1XX_DRAW1_CLEAR_SIZE;      /* slot 39 */

   /* T-SCISSOR-CLEAR (gate LG1XX_SCISSOR_CLEAR, default off): honour a
    * sub-rect clear with the hardware scissor instead of leaving the whole
    * surface clear.  Closed packing (gsgpu_drawcall_set_pipe_state, ELF
    * 0x17f3a8, :738-760):
    *   slot21 = min_x | (max_x << 16)   slot22 = min_y | (max_y << 16)
    * each clamped to 0x4000; consumption gated by slot20 bit10 (scissor_en).
    * `p->scissor_enable == 0` (gate off / NULL rect) leaves slot20/21/22 as
    * the byte-verified DRAW#1 constants => zero regression. */
   if (p->scissor_enable) { /* T-SCISSOR-CLEAR */
      uint32_t mnx = p->scissor_min_x > 0x4000u ? 0x4000u : p->scissor_min_x; /* T-SCISSOR-CLEAR */
      uint32_t mxx = p->scissor_max_x > 0x4000u ? 0x4000u : p->scissor_max_x; /* T-SCISSOR-CLEAR */
      uint32_t mny = p->scissor_min_y > 0x4000u ? 0x4000u : p->scissor_min_y; /* T-SCISSOR-CLEAR */
      uint32_t mxy = p->scissor_max_y > 0x4000u ? 0x4000u : p->scissor_max_y; /* T-SCISSOR-CLEAR */
      s->slots[LG1XX_SLOT_CB_BASE_HI] |= (mnx | (mxx << 16));       /* slot 21 */ /* T-SCISSOR-CLEAR */
      s->slots[LG1XX_SLOT_CB_SLICE]   |= (mny | (mxy << 16));       /* slot 22 */ /* T-SCISSOR-CLEAR */
      s->slots[LG1XX_SLOT_RAST_CULL_BITS] |= (1u << 10);            /* slot20 b10 scissor_en */ /* T-SCISSOR-CLEAR */
   } /* T-SCISSOR-CLEAR */

   /* Fixed floats (§3.1). */
   s->slots[LG1XX_SLOT_FLOAT27] = 0x3f800000;   /* 1.0 */
   s->slots[LG1XX_SLOT_FLOAT30] = 0x3f800000;   /* 1.0 */
   s->slots[LG1XX_SLOT_FLOAT31] = 0x80000000;   /* -0.0 */

   /* Misc slots shared with the X11 draw layout (§20).  MISC38 = 高度<<16、
    * MISC40 = slot40 = CB blend 控制字 + 颜色写掩码（W-B1/W-B2 定谳；0x78000000 =
    * blend 关 + 掩码全开，**非宽度编码**）；DRAW#1(clear) 不消费 blend 状态，保持基值。
    * 真机 IB dump 定谳：MISC38 硬编码 256<<16 致高度卡 256；改为从 cb_height 派生。 */
   s->slots[LG1XX_SLOT_DRAW1_MISC38] = (p->cb_height)
      ? ((p->cb_height & 0xffffu) << 16) : LG1XX_DRAW1_MISC38_VALUE;
   /* T-SLOT38-DRAW1: DRAW1（内联清屏）不经 cb_surface ⇒ 是 slot38 的第二写点。
    * 仅 LG1XX_PAD_256=1（BO 已 pad）时改为闭源 fb_pitch=align(W,256)<<16；
    * 未设/0 ⇒ 上面原值逐字节不变；256² 恒等（align(256,256)=256=cb_height）。 */
   if (lg1xx_test_env("LG1XX_PAD_256") && p->cb_width) { /* T-SLOT38-DRAW1 */
      s->slots[LG1XX_SLOT_DRAW1_MISC38] = /* T-SLOT38-DRAW1 */
         (((p->cb_width + 255u) & ~255u) & 0xffffu) << 16; /* T-SLOT38-DRAW1 */
   } /* T-SLOT38-DRAW1 */
   /* T-PACK-HW-WH: slot38 = **行距**（元素，含 padding），与 cb_surface/ STRIDE_TRUTH 同源；
    * T-PACK-HW-WH: PAD_256 时 = align(W,256)，否则 = 紧凑 W（自有 BO 的 stride/4）。
    * T-PACK-HW-WH: `LG1XX_PACK_WH_LEGACY=1` ⇒ 上面旧语义（cb_height<<16）逐字节不变。 */
   if (!lg1xx_test_env("LG1XX_PACK_WH_LEGACY") && p->cb_width) { /* T-PACK-HW-WH */
      uint32_t pel = p->cb_width; /* T-PACK-HW-WH */
      if (lg1xx_test_env("LG1XX_PAD_256")) /* T-PACK-HW-WH */
         pel = (p->cb_width + 255u) & ~255u; /* T-PACK-HW-WH */
      s->slots[LG1XX_SLOT_DRAW1_MISC38] = (pel & 0xffffu) << 16; /* T-PACK-HW-WH */
   } /* T-PACK-HW-WH */
   /* T-PITCH-UNIFY: 清屏 slot38 与 DRAW#2 slot38 / CPU 去瓦片 / BO stride 取**同一**权威
    * （cb_pitch = 真实 stride；0 ⇒ 回退 image_srd_pitch 口径）。默认开；
    * `LG1XX_PITCH_UNIFY=0` ⇒ 上面原值逐字节不变。 */
   if (lg1xx_pitch_unify_enabled() && p->cb_width) {                   /* T-PITCH-UNIFY */
      s->slots[LG1XX_SLOT_DRAW1_MISC38] =                               /* T-PITCH-UNIFY */
         (lg1xx_pitch_uni_el(p->cb_width, p->cb_pitch) & 0xffffu) << 16; /* T-PITCH-UNIFY */
   }                                                                    /* T-PITCH-UNIFY */
   s->slots[LG1XX_SLOT_DRAW1_MISC40] = LG1XX_DRAW1_MISC40_VALUE;
   /* MISC49 = packed 16:16 CB surface size {width:height} (§20/§11.3, this is
    * what bounds the RECTLIST clear extent, NOT POS_S5).  Full-screen clear
    * sets it from the bound surface; default = closed-source 256x256. */
   /* T-DRAW1-RECT-HW-R2: DRAW1 清屏矩形的**高度在高 16 位**（闭源 clear 包实证：
    * T-DRAW1-RECT-HW-R2: slot49=slot81=0x02580320=(600<<16)|800，slot38=1024）。
    * T-DRAW1-RECT-HW-R2: 直接构造 {H:W}，**不经 pack_wh** —— 否则 LG1XX_CB_GEOM_HW49=1
    * T-DRAW1-RECT-HW-R2: 会让 pack_wh 再翻一次（双翻 ⇒ 退回 {W:H} ⇒ R76 越界 fault 复现）。
    * T-DRAW1-RECT-HW-R2: 仅 LG1XX_PAD_256=1 生效；256² 恒等（H==W）。 */
   /* T-PACK-HW-WH: 朝向统一后 DRAW1 直接走 pack_wh（= {H:W}），T-DRAW1-RECT-HW-R2 的
    * T-PACK-HW-WH: 「双翻保护」随之退役 —— 两者同批，避免只退不统导致 v1 行为回潮。 */
   s->slots[LG1XX_SLOT_DRAW1_MISC49] = (p->cb_width && p->cb_height) /* T-PACK-HW-WH */
      ? lg1xx_state_map_pack_wh(p->cb_width, p->cb_height) /* T-PACK-HW-WH */
      : LG1XX_DRAW1_MISC49_VALUE; /* T-PACK-HW-WH */

   /* VS program block (event1): I-cache-flush head 0x810. */
   s->slots[LG1XX_SLOT_EVENT1_HEAD]  = LG1XX_DRAW1_EVENT1_HEAD;
   s->slots[LG1XX_SLOT_EVENT1_PARAM] = LG1XX_DRAW1_EVENT1_PARAM;
   s->slots[LG1XX_SLOT_EVENT1_VALUE] = 0x5a5a5000;

   /* Inline varying = fullscreen-rect position helpers (s4..s6) + clear
    * colour (s7..s10) + degenerate clip (s11).  VS user data s4..s11 <- slots
    * 80..87 (SGPR doc §2.2).  The clear colour is genuine state (glClearColor);
    * it lands R/G/B/A in slots 83..86. */
   s->slots[LG1XX_SLOT_DRAW1_POS_S4]  = LG1XX_DRAW1_POS_S4_VALUE;
   /* POS_S5 = packed 16:16 clear-rect size {width:height}; default = the
    * closed-source 256x256 (0x01000100).  Full-screen clear sets it from the
    * bound surface so DRAW#1 clears the whole frame, not just the top-left
    * 256x256 corner. */
   s->slots[LG1XX_SLOT_DRAW1_POS_S5] = (p->cb_width && p->cb_height) /* T-PACK-HW-WH */
      ? lg1xx_state_map_pack_wh(p->cb_width, p->cb_height) /* T-PACK-HW-WH: slot81 同朝向 {H:W} */
      : LG1XX_DRAW1_POS_S5_VALUE; /* T-PACK-HW-WH */
   s->slots[LG1XX_SLOT_DRAW1_POS_S6]  = LG1XX_DRAW1_POS_S6_VALUE;
   s->slots[LG1XX_SLOT_DRAW1_CLEAR_R] = lg1xx_f32_bits(p->clear_r);
   s->slots[LG1XX_SLOT_DRAW1_CLEAR_G] = lg1xx_f32_bits(p->clear_g);
   s->slots[LG1XX_SLOT_DRAW1_CLEAR_B] = lg1xx_f32_bits(p->clear_b);
   s->slots[LG1XX_SLOT_DRAW1_CLEAR_A] = lg1xx_f32_bits(p->clear_a);
   s->slots[LG1XX_SLOT_DRAW1_INLINE_S11] = LG1XX_DRAW1_INLINE_S11_VALUE;

   /* FS program block (event2). */
   s->slots[LG1XX_SLOT_EVENT2_HEAD]  = 0x00001810;
   s->slots[LG1XX_SLOT_EVENT2_PARAM] = LG1XX_DRAW1_EVENT2_PARAM;
   s->slots[LG1XX_SLOT_EVENT2_EXTRA] = 0x00010001;
   s->slots[LG1XX_SLOT_EVENT2_VALUE] = 0x5a5a5000;

   /* Viewport 0 + degenerate guardband (the clear rect is driven by the inline
    * VS position, not the viewport — §3.1). */
   s->slots[LG1XX_SLOT_GUARDBAND + 0] = 0xffc00000;   /* NaN */
   s->slots[LG1XX_SLOT_GUARDBAND + 1] = 0xffc00000;   /* NaN */
   s->slots[LG1XX_SLOT_GUARDBAND + 2] = 0x7f800000;   /* +inf */
   s->slots[LG1XX_SLOT_GUARDBAND + 3] = 0x7f800000;   /* +inf */
   s->slots[LG1XX_SLOT_GUARDBAND + 4] = 0x3f800000;   /* 1.0 */
   s->slots[LG1XX_SLOT_GUARDBAND + 5] = 0x3f800000;   /* 1.0 */
   s->slots[LG1XX_SLOT_GUARDBAND + 6] = 0x00000000;   /* 0.0 */
   s->slots[LG1XX_SLOT_GUARDBAND + 7] = 0x3f800000;   /* 1.0 */

   /* Resolved VAs.  The CB render-surface SRD (slot 50/51) is the *same*
    * descriptor DRAW#2 uses, so reuse its encoder (lg1xx_state_map_cb_srd,
    * §19.2/§20); the shader-program VAs (slot 70/71 = VS h13, 94/95 = FS h14)
    * use the common 64-bit VA setter. */
   if (p->cb_va) {
      memset(&cb, 0, sizeof(cb));   /* T6：新增 is_offscreen 字段必须显式清零 */
      cb.base_va    = p->cb_va;
      /* GOV-0200: the caller passes the format-derived code (0 = legacy). */
      cb.srd_format = p->cb_srd_format ? p->cb_srd_format
                                       : LG1XX_CB_SRD_FORMAT_BGRA8;
      /* T-FBO AB1（D15）：DRAW#1 的 CB 格式码必须与**同一面**的 DRAW#2 一致
       * （闭源同一面的 clear 与几何用同一格式码，全仓 83/83 面成立）。 */
      cb.is_offscreen = p->is_offscreen;
      lg1xx_state_map_cb_srd(&cb, cb_srd);
      s->slots[LG1XX_SLOT_CB_SRD_LO] = cb_srd[0];
      s->slots[LG1XX_SLOT_CB_SRD_HI] = cb_srd[1];
   }
   if (p->vs_va)
      lg1xx_draw_state_set_va(s, LG1XX_SLOT_EVENT1_VA_LO, p->vs_va);
   if (p->fs_va)
      lg1xx_draw_state_set_va(s, LG1XX_SLOT_EVENT2_VA_LO, p->fs_va);

   /* T-FBO AB1（D15 后半）：深度面 SRD（slot66/67）—— 闭源 clear 包在绑定深度
    * 附件时也带这两槽（phase21 `closed_slots.txt` 离屏 clear = {0x02150000,
    * 0x25000001}），与 DRAW#2 的"SRD 随深度附件绑定出现"同规则。未传 zbuf /
    * base_va==0 → 一槽不写（与改动前逐字节相同）。 */
   if (p->zbuf && p->zbuf->base_va) {
      uint32_t zsrd[2];

      lg1xx_state_map_zbuf_srd(p->zbuf, zsrd);
      s->slots[LG1XX_SLOT_DB_DEPTH_VA_LO] = zsrd[0];
      s->slots[LG1XX_SLOT_DB_DEPTH_VA_HI] = zsrd[1];
   }

   /* DRAW#1 descriptor-table VAs: only base (76/77), D (+0x80 → 100/101) and
    * F (+0x2000 → 106/107) are referenced; the other desc entries are the
    * inline clear colour (slots 82..87 above). */
   if (p->arena_va) {
      lg1xx_draw_state_set_va(s, LG1XX_SLOT_DESC_BASE_LO, p->arena_va + 0x0000);
      lg1xx_draw_state_set_va(s, LG1XX_SLOT_DESC_D_LO,   p->arena_va + 0x0080);
      lg1xx_draw_state_set_va(s, LG1XX_SLOT_DESC_F_LO,   p->arena_va + 0x2000);
   }
}

unsigned
lg1xx_draw_state_emit_ib_dual(const struct lg1xx_draw_state *draw2,
                              uint64_t arena_va, uint64_t event1_va,
                              uint64_t event2_va, uint64_t cb_va,
                              uint32_t *out, unsigned max_dw)
{
   struct lg1xx_draw1_params p = lg1xx_draw1_defaults;
   struct lg1xx_draw_state draw1;
   unsigned i;

   if (max_dw < LG1XX_IB_DWORDS_DUAL)
      return 0;

   /* DRAW#1 is state-generated (clear colour + VAs), not a verbatim blob. */
   p.cb_va    = cb_va;
   p.vs_va    = event1_va;
   p.fs_va    = event2_va;
   p.arena_va = arena_va;
   lg1xx_draw_state_build_draw1(&draw1, &p);

   /* [0] preamble, [2..131] DRAW#1, [132..261] DRAW#2, [262] trailer, NOP×8. */
   out[0] = LG1XX_GSPKT(LG1XX_GSPKT_EVENT, 1);
   out[1] = 0x00000003;
   out[2] = LG1XX_GSPKT(LG1XX_GSPKT_DRAW, LG1XX_STATE_SLOTS + 1);
   out[3] = 0x0000000f;
   for (i = 0; i < LG1XX_STATE_SLOTS; i++)
      out[4 + i] = draw1.slots[i];

   out[132] = LG1XX_GSPKT(LG1XX_GSPKT_DRAW, LG1XX_STATE_SLOTS + 1);
   out[133] = 0x0000000f;
   for (i = 0; i < LG1XX_STATE_SLOTS; i++)
      out[134 + i] = draw2->slots[i];

   out[262] = LG1XX_GSPKT(LG1XX_GSPKT_EVENT, 1);
   out[263] = 0x00000003;
   for (i = 264; i < LG1XX_IB_DWORDS_DUAL; i++)
      out[i] = LG1XX_GSPKT(LG1XX_GSPKT_NOP, 0);

   return LG1XX_IB_DWORDS_DUAL;
}

/* A/B-3: 双 DRAW 同 IB，闭源 272dw 布局逐字（含第二个 0x88 前导）。 */
unsigned
lg1xx_draw_state_emit_ib_dual_tex(const struct lg1xx_draw_state *draw2,
                                  const struct lg1xx_draw1_params *draw1,
                                  uint32_t *out, unsigned max_dw)
{
   struct lg1xx_draw_state d1;
   unsigned i;

   if (max_dw < LG1XX_IB_DWORDS_DUAL)
      return 0;

   lg1xx_draw_state_build_draw1(&d1, draw1);

   /* [0..3] 前导 0x88 + DRAW#1 头 0x89。 */
   out[0] = LG1XX_GSPKT(LG1XX_GSPKT_EVENT, 1);   /* 0x00010088 */
   out[1] = 0x00000003;
   out[2] = LG1XX_GSPKT(LG1XX_GSPKT_DRAW, LG1XX_STATE_SLOTS + 1);  /* 0x00810089 */
   out[3] = 0x0000000f;
   for (i = 0; i < LG1XX_STATE_SLOTS; i++)
      out[4 + i] = d1.slots[i];

   /* [132..135] 第二个 0x88 前导 + DRAW#2 头（闭源逐字关键结构）。 */
   out[132] = LG1XX_GSPKT(LG1XX_GSPKT_EVENT, 1);
   out[133] = 0x00000003;
   out[134] = LG1XX_GSPKT(LG1XX_GSPKT_DRAW, LG1XX_STATE_SLOTS + 1);
   out[135] = 0x0000000f;
   for (i = 0; i < LG1XX_STATE_SLOTS; i++)
      out[136 + i] = draw2->slots[i];

   /* [264..265] 尾 0x88 + NOP×6。 */
   out[264] = LG1XX_GSPKT(LG1XX_GSPKT_EVENT, 1);
   out[265] = 0x00000003;
   for (i = 266; i < LG1XX_IB_DWORDS_DUAL; i++)
      out[i] = LG1XX_GSPKT(LG1XX_GSPKT_NOP, 0);

   return LG1XX_IB_DWORDS_DUAL;
}

void
lg1xx_draw_state_set_draw1(struct lg1xx_draw_state *s,
                           uint64_t arena_va, uint64_t event1_va,
                           uint64_t event2_va, uint64_t cb_va)
{
   struct lg1xx_draw1_params p = lg1xx_draw1_defaults;

   p.cb_va    = cb_va;
   p.vs_va    = event1_va;
   p.fs_va    = event2_va;
   p.arena_va = arena_va;

   lg1xx_draw_state_build_draw1(s, &p);
}

/* ------------------------------------------------------------------ *
 * DRAW#2 textured-quad state generation — 闭源 textured_closed/        *
 * ib_000000.bin DRAW#2 (dw[136..263]) 逐槽对齐。                      *
 *                                                                     *
 * 固定槽（闭源权威字节, 见 闭源纹理draw捕获对拍子代理报告 §5.6 与      *
 * 本报告的反汇编）逐槽硬编码；只有 VA 项（vs/fs .text、arena desc 表、 *
 * CB SRD）在运行期重定位。slot50/51 是唯一「刻意偏离」：闭源 headless   *
 * 捕获 = 0（无 GEM CB），本驱动写 cb_va 的 GEM 渲染面 SRD 以支持       *
 * glReadPixels 读回（与 clear 路径的 CB 接线一致）。                   *
 * ------------------------------------------------------------------ */
void
lg1xx_draw_state_build_draw2_tex(struct lg1xx_draw_state *s,
                                 const struct lg1xx_draw2_tex_params *p)
{
   struct lg1xx_pipe_fb_cbuf cb;
   uint32_t cb_srd[2];
   unsigned vc = p->vertex_count ? p->vertex_count : 6;

   /* DRAW#2 无 DRAW#1 的内联 varying 槽（slot80..87 内联色/矩形）——从零开始。 */
   memset(s->slots, 0, sizeof(s->slots));

   /* Draw control: initiator 0x41010400（bit30 | prim4<<8 | bit24 | bit16,
    * 闭源 attr 编码）、slot2=顶点数、slot4/5 固定、slot8=顶点数-1（6→5）。 */
   s->slots[LG1XX_SLOT_INITIATOR]    = 0x41010400u;
   s->slots[LG1XX_SLOT_VERTEX_COUNT] = vc;
   s->slots[4] = 0x00000001u;
   s->slots[5] = 0x00000003u;
   s->slots[8] = vc - 1;

   /* Inline CB surface（闭源 DRAW#2 固定值，非 GEM BO）+ 表面几何。
    * slot21/22/25/38/40/49 与视口 Y 翻转（slot31）按真光栅化 X11 权威值
    * texquad_x11/ib_000001.bin（真实TRIANGLES状态块捕获报告 §4.1）回填，
    * 取代此前的 headless 空跑值（headless: slot21/22/25/38/40/49=0、
    * slot31=+128.0 —— 真机 0 片元）。 */
   s->slots[LG1XX_SLOT_CB_BASE_LO] = 0x30800000u;   /* slot 20 */
   s->slots[LG1XX_SLOT_CB_BASE_HI] = 0x01000000u;   /* slot 21 (X11) */
   s->slots[LG1XX_SLOT_CB_SLICE]   = 0x01000000u;   /* slot 22 (X11) */
   s->slots[LG1XX_SLOT_VIEWPORT]   = 0x0400ffffu;   /* slot 23 pitch/format */
   s->slots[LG1XX_SLOT_MISC24]     = 0x01000000u;   /* slot 24 */
   s->slots[LG1XX_SLOT_MISC25]     = 0x01000000u;   /* slot 25 (X11 misc) */
   s->slots[27] = 0x3f800000u;   /* 1.0 */
   s->slots[30] = 0x3f800000u;   /* 1.0 */
   s->slots[LG1XX_SLOT_MISC31]    = 0xc3000000u;   /* slot 31 = -128.0 (X11 视口 Y 翻转) */
   s->slots[LG1XX_SLOT_MISC38]    = 0x01000000u;   /* slot 38 (X11 misc) */
   s->slots[LG1XX_SLOT_CB_SIZE]   = 0x00040000u;   /* slot 39 256 KB */
   s->slots[LG1XX_SLOT_MISC40]    = 0x78000000u;   /* slot 40 = blend 控制 + 掩码全开 */
   s->slots[LG1XX_SLOT_MISC49]    = 0x01000100u;   /* slot 49 (X11 misc) */

   /* Event1 = VS program 块（cache-flush 头 0x410, param 0x00640401）。 */
   s->slots[LG1XX_SLOT_EVENT1_HEAD]  = 0x00000410u;
   s->slots[LG1XX_SLOT_EVENT1_PARAM] = 0x00640401u;
   s->slots[LG1XX_SLOT_EVENT1_VALUE] = 0x5a5a5000u;

   /* Event2 = FS program 块（头 0x1820 —— 非程序化路径的 0x1810；param
    * 0x00a40202, extra 0x00020002）。 */
   s->slots[LG1XX_SLOT_EVENT2_HEAD]  = 0x00001820u;
   s->slots[LG1XX_SLOT_EVENT2_PARAM] = 0x00a40202u;
   s->slots[LG1XX_SLOT_EVENT2_EXTRA] = 0x00020002u;
   s->slots[LG1XX_SLOT_EVENT2_VALUE] = 0x5a5a5000u;

   /* Viewport {256,256,128,+128}（真 X11 值 slot119=+128，非 headless 的 -128）。 */
   s->slots[116] = 0x43800000u;   /* 256.0 */
   s->slots[117] = 0x43800000u;   /* 256.0 */
   s->slots[118] = 0x43000000u;   /* 128.0 */
   s->slots[119] = 0x43000000u;   /* +128.0 (X11 视口 Y) */

   /* Guard band（真 X11 8 float：slot121=-1.0，非 headless 的 +1.0）。 */
   s->slots[120] = 0xbf800000u;   /* -1.0 */
   s->slots[121] = 0xbf800000u;   /* -1.0 (X11 guardband Y) */
   s->slots[122] = 0x3c000000u;   /* 0.0078125 */
   s->slots[123] = 0x3c000000u;   /* 0.0078125 */
   s->slots[124] = 0x3f800000u;   /* 1.0 */
   s->slots[125] = 0x3f800000u;   /* 1.0 */
   s->slots[126] = 0x00000000u;   /* 0.0 */
   s->slots[127] = 0x3f800000u;   /* 1.0 */

   /* ---- VA 项 ---- */

   /* CB render-surface SRD (slot 50/51) = cb_va GEM 渲染面（唯一刻意偏离，见上）。 */
   if (p->cb_va) {
      memset(&cb, 0, sizeof(cb));   /* T6：新增 is_offscreen 字段必须显式清零 */
      cb.base_va    = p->cb_va;
      cb.srd_format = LG1XX_CB_SRD_FORMAT_BGRA8;
      cb.is_offscreen = 0;          /* 复刻路径 = 上屏/窗口面 → 保持 0x00c6 */
      lg1xx_state_map_cb_srd(&cb, cb_srd);
      s->slots[LG1XX_SLOT_CB_SRD_LO] = cb_srd[0];
      s->slots[LG1XX_SLOT_CB_SRD_HI] = cb_srd[1];
   }

   /* VS/FS program VAs。 */
   if (p->vs_va)
      lg1xx_draw_state_set_va(s, LG1XX_SLOT_EVENT1_VA_LO, p->vs_va);
   if (p->fs_va)
      lg1xx_draw_state_set_va(s, LG1XX_SLOT_EVENT2_VA_LO, p->fs_va);

   /* Descriptor-table VAs（76..107）：X11 配方（B=0x2c00/C=0x2b00/F=0x3400），
    * 与闭源 DRAW#2 逐槽一致；slot84/85 = VBO SRD、slot106/107 = image SRD 表基址。 */
   if (p->arena_va)
      lg1xx_draw_state_set_desc_table(s, p->arena_va);
}
