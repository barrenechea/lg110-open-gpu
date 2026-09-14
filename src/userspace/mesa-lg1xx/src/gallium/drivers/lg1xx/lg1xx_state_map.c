/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 *
 * A3 slot mapper: translate a minimal gallium-state snapshot into the
 * 128-slot DRAW 0x89 state block.  Pure C (stdint + lg1xx_state.h), no
 * gallium/winsys/BO dependency, so it can be unit-tested standalone against
 * tools/drm/capture/ib_000001.bin (headless) and
 * tools/drm/capture/m0b_invivo_b/ib_000001.bin (X11 dual DRAW).
 *
 * Reference (all byte-level, see docs/命令流捕获分析.md + docs/SGPR映射与DRAW语义.md):
 *   §3/§4   DRAW 0x89 layout, event blocks, desc-table VA list
 *   §9      slot = IB dw - 4 (the §9.1 table has a known -3 off-by-one)
 *   §10.2   initiator bits[8:15]=prim, bit24=attr count (§10.2)
 *   §11.2/§15.3  VBO SRD {base_lo, base_hi|stride<<16, num_records, fmt}
 *   §11.3   CB inline surface (slot 20/21/22/23/39)
 *   §14/§19.2  VS/FS .text VA = slot 70/71, 94/95
 *   §19.2/§20    render-surface SRD slot 50/51 + X11 viewport/guardband/slot31
 *   §2.3    SGPR doc: VS s[i]<-slot(76+i), FS s[i]<-slot(100+i), s[8:9]<-84/85
 */

#include <stdio.h> /* T-SRD-BASE-MASK */
#include <stdlib.h>
#include <string.h>

#include "lg1xx_state_map.h"
#include "util/u_debug.h" /* T-RT-NUM-BITS: debug_get_bool_option（默认开语义） */

/* T-SIZE-DERIVE: 前向声明（几何调用点在 cb_surface 定义之前即使用）。 */ /* T-SIZE-DERIVE */
static int lg1xx_size_derive_enabled(void);        /* T-SIZE-DERIVE */
static uint32_t lg1xx_next_pow2_16(uint32_t v);    /* T-SIZE-DERIVE */
/* T-PITCH-POW2: 行距权威口径 = next_pow2(W)（≥16 元素）；前向声明（image_srd_pitch 在其之前）。 */
static uint32_t lg1xx_pitch_pow2_el(uint32_t width); /* T-PITCH-POW2 */
/* GOV-0363/0364: per-RT (MRT) writers — defined after the blend/RT encoders
 * they reuse; both are env-gated and default off. */
static void lg1xx_state_map_apply_rt_blend(struct lg1xx_draw_state *out,
                                           const struct lg1xx_pipe_blend *blend);
static void lg1xx_state_map_apply_rt_cb_srd(struct lg1xx_draw_state *out,
                                            const struct lg1xx_pipe_fb_cbuf *rt,
                                            unsigned n);

/* Env 值的唯一真值判定：非空且首字符非 '0' 时为真（未设/空/"0"/"0x0" = 假）。
 * 单点定义，供 lg1xx_test_env（按名取 getenv）与 lg1xx_multidraw_enabled
 * （由调用方传入 os_get_option 结果）共用，避免两套「真值」语义漂移。 */
static int
lg1xx_env_truthy(const char *v)
{
   return v && v[0] && v[0] != '0';
}

/* Env-gated 判别旋钮 helper: `name` 设为非空且非 "0" 时为真, 否则 (未设/空/"0")
 * = 现行为 (零行为)。用于 D1/D2 真机判别实验, 不影响任何默认路径。 */
static int
lg1xx_test_env(const char *name)
{
   return lg1xx_env_truthy(getenv(name));
}

/* float bits -> uint32_t (bit-preserving), for viewport/guardband floats. */
static uint32_t
f32_bits(float f)
{
   uint32_t u;
   memcpy(&u, &f, sizeof(u));
   return u;
}

/* T-SLOT-PARITY: 2/d 的 f64 位型（与 T-SLOT123-TRUNC 的 double 表达式同源，
 * 全驱动仅此一处计算 2/W、2/H，避免 slot32/122/123 各算各的）。 */
static uint64_t /* T-SLOT-PARITY */
lg1xx_recip2_bits(unsigned d) /* T-SLOT-PARITY */
{ /* T-SLOT-PARITY */
   union { double d; uint64_t u; } v; /* T-SLOT-PARITY */
   v.d = 2.0 / (double)d; /* T-SLOT-PARITY */
   return v.u; /* T-SLOT-PARITY */
} /* T-SLOT-PARITY */

/* round16(b) = (b & ~0xffff) + (b & 0x8000 ? 0x10000 : 0)：低 16 位就近进位。 */
static uint32_t /* T-SLOT-PARITY */
lg1xx_recip2_round16(unsigned d) /* T-SLOT-PARITY */
{ /* T-SLOT-PARITY */
   uint64_t b = lg1xx_recip2_bits(d); /* T-SLOT-PARITY */
   return (uint32_t)((b & ~0xffffull) + /* T-SLOT-PARITY */
                     ((b & 0x8000ull) ? 0x10000ull : 0ull)); /* T-SLOT-PARITY */
} /* T-SLOT-PARITY */

/* slot32 = 视口精度打包（闭源 st.w …,128 @0x180a4c）。 */
static uint32_t /* T-SLOT-PARITY */
lg1xx_recip2_slot32(unsigned w, unsigned h) /* T-SLOT-PARITY */
{ /* T-SLOT-PARITY */
   return ((lg1xx_recip2_round16(h) >> 3) & 0x3ffe000u) | /* T-SLOT-PARITY */
          ((lg1xx_recip2_round16(w) >> 16) & 0x1fffu); /* T-SLOT-PARITY */
} /* T-SLOT-PARITY */

/* ------------------------------------------------------------------ *
 * Pure SRD / viewport encoders.                                       *
 * ------------------------------------------------------------------ */

/* T-SRD-BASE-MASK: SRD 的 base_hi 只占 word1[7:0]（8 位）。旧式 (base_va>>32)
 * 不掩码 ⇒ 脏高位同时污染 stride[31:16] 与 base_hi[7:0]（R37 #3/#6）。
 * 旋钮开：掩码到 8 位 + 脏位一次性告警；默认关：原样返回（逐字节零回归）。 */
static uint32_t /* T-SRD-BASE-MASK */
lg1xx_srd_base_hi(uint64_t base_va) /* T-SRD-BASE-MASK */
{ /* T-SRD-BASE-MASK */
   uint64_t hi = base_va >> 32; /* T-SRD-BASE-MASK */
   if (lg1xx_test_env("LG1XX_SRD_BASE_MASK")) { /* T-SRD-BASE-MASK */
      if (hi & ~0xffull) { /* T-SRD-BASE-MASK */
         static bool warned_dirty = false; /* T-SRD-BASE-MASK */
         if (!warned_dirty) { /* T-SRD-BASE-MASK */
            warned_dirty = true; /* T-SRD-BASE-MASK */
            fprintf(stderr, "[lg1xx-reject] srd-base-dirty va=0x%llx " /* T-SRD-BASE-MASK */
                    "(base_hi masked to 8 bits)\n", /* T-SRD-BASE-MASK */
                    (unsigned long long)base_va); /* T-SRD-BASE-MASK */
         } /* T-SRD-BASE-MASK */
      } /* T-SRD-BASE-MASK */
      return (uint32_t)(hi & 0xffu); /* T-SRD-BASE-MASK */
   } /* T-SRD-BASE-MASK */
   return (uint32_t)hi; /* T-SRD-BASE-MASK */
} /* T-SRD-BASE-MASK */

void
lg1xx_state_map_vbo_srd(const struct lg1xx_pipe_vbo *vbo, uint32_t out_srd[4])
{
   /* GCN buffer SRD, §15.3/§11.2:
    *   dword0 = base[31:0]
    *   dword1 = base[63:32] | (stride << 16)      (capture: 0x00080001)
    *   dword2 = num_records (= byte size)          (capture: 0x18 = 24)
    *   dword3 = dst_sel + data_format + num_format (capture: 0x0005f22c) */
   out_srd[0] = (uint32_t)(vbo->base_va & 0xffffffffu);
   out_srd[1] = lg1xx_srd_base_hi(vbo->base_va) | (vbo->stride << 16); /* T-SRD-BASE-MASK */
   out_srd[2] = vbo->num_records;
   out_srd[3] = vbo->srd_format;
}

void
lg1xx_state_map_cb_srd(const struct lg1xx_pipe_fb_cbuf *cb, uint32_t out_srd[2])
{
   /* Render-surface descriptor (slot 50/51), §19.2/§20:
    *   dword0 = base[31:0]
    *   dword1 = base[63:32] | data/num-format
    * capture (BGRA8, base_hi=1): {0x020d0000, 0x00c60001}.
    * T6（phase10 `closed_fbo_wt_fbo_on` 定谳）：离屏附件（FBO 纹理）的格式码为
    * **0x00e4**（`0x02110000`/`0x00e40001`），上屏窗口面仍 **0x00c6**；其余字段
    * 不变。`is_offscreen` 由 lg1xx_fill_cbuf 按绑定旗标判定（见 .h）。 */
   /* GOV-0200 + GOV-0467 (**LG1XX_RB_SWAP_FIX 默认开 = 1**；显式 0/off/no/false = legacy): the channel order must follow
    * the target's pipe_format, not the surface role.  Callers set
    * cb->srd_format from lg1xx_cb_srd_format_code() (DRAW#2 via
    * lg1xx_fill_cbuf, DRAW#1 via lg1xx_draw1_params.cb_srd_format); with the
    * gate on we take it verbatim and ignore is_offscreen.  Gate off => the
    * exact legacy expression.  NOTE: do NOT also reorder on the transfer/
    * detile side -- that would cancel this fix. */
   /* GOV-0467: 与 `lg1xx_context.c` 的 `lg1xx_rb_swap_fix()` **同一解析**（单一权威）。
    * ⛔ 不得在此自行解析 env：旧代码用裸 `lg1xx_test_env`（未设=false=legacy），与
    * context.c 的"未设=1"矛盾 ⇒ 门只开一半并被本函数覆盖。 */
   uint32_t fmt = (lg1xx_rb_swap_fix() != 0) /* GOV-0200 + GOV-0467 */
                     ? cb->srd_format /* GOV-0200 */
                     : (cb->is_offscreen ? LG1XX_CB_SRD_FORMAT_OFFSCREEN
                                         : cb->srd_format);

   out_srd[0] = (uint32_t)(cb->base_va & 0xffffffffu);
   out_srd[1] = ((uint32_t)(cb->base_va >> 32) & LG1XX_CB_SRD_BASEHI_MASK) | fmt;
}
/* T-TILED-read-pitchfix: image SRD word4 的 pitch（元素数）唯一来源。
 * 带距 = 16*pitch_el（= 4*pitch_bytes）——SRD 编码与去瓦片必须共用本函数，
 * 否则非 256 宽（我方 pitch=width，未 pad）会出现「SRD 说 800、去瓦片按 1024」的脱钩。 */
uint32_t /* T-TILED-read-pitchfix */
lg1xx_image_srd_pitch(uint32_t width) /* T-TILED-read-pitchfix */
{ /* T-TILED-read-pitchfix */
   uint32_t pe = width & 0x3fffu; /* T-TILED-read-pitchfix */
   /* T-PITCH-POW2: unify 档（默认开）⇒ 与 lg1xx_pitch_uni_el / BO stride 同一口径 = next_pow2(W)。
    * 闭源实测（node-dump 640×480 真机原始 IB）：256→256 / 512→512 / 210→256 / **640→1024** /
    * 800→1024 / 1920→2048 ⇒ `ALIGN(W,256)` 在 640 上答错（768），被否。 */
   if (lg1xx_pitch_unify_enabled()) /* T-PITCH-POW2 */
      return lg1xx_pitch_pow2_el(width); /* T-PITCH-POW2 */
   if (lg1xx_test_env("LG1XX_SRD_PITCH_ALIGN") || /* T-TILED-read-pitchfix */
       lg1xx_test_env("LG1XX_PAD_256")) /* T-PAD-256: 成对 pad 时 SRD pitch 同步对齐 */
      pe = (pe + 255u) & ~255u; /* T-TILED-read-pitchfix */
   return pe; /* T-TILED-read-pitchfix */
} /* T-TILED-read-pitchfix */
/* T-PITCH-UNIFY: 行距统一开关。默认**开**（= 修正花屏的正式行为）； */ /* T-PITCH-UNIFY */
/* T-PITCH-UNIFY: `LG1XX_PITCH_UNIFY=0` ⇒ 逐字节回退 #16-T（DRAW#2 slot38 = next_pow2_16(W) 旧口径）。 */ /* T-PITCH-UNIFY */
/* T-PITCH-UNIFY: 默认开的理由：旧口径只在 next_pow2_16(W)==align(W,256)（或 ==W）时自洽， */ /* T-PITCH-UNIFY */
/* T-PITCH-UNIFY: 其余宽度每 4 行分带错位 16*(pow2-align) 字节 ⇒ 结构化花屏；256² 两口径恒等 ⇒ 零回归。 */ /* T-PITCH-UNIFY */
bool /* T-PITCH-UNIFY */
lg1xx_pitch_unify_enabled(void) /* T-PITCH-UNIFY */
{ /* T-PITCH-UNIFY */
   const char *v = getenv("LG1XX_PITCH_UNIFY"); /* T-PITCH-UNIFY */
   return !(v && v[0] == '0'); /* T-PITCH-UNIFY */
} /* T-PITCH-UNIFY */

/* T-PITCH-POW2: 宽度口径的**唯一计算**（元素数）—— `next_pow2(W)`，下限 16 元素。 */ /* T-PITCH-POW2 */
/* T-PITCH-POW2: 闭源锚点 256→256 / 512→512 / 210→256 / 640→1024 / 800→1024 / 1920→2048。 */ /* T-PITCH-POW2 */
/* T-PITCH-POW2: `lg1xx_screen.c:lg1xx_pad256_stride()` 有同公式独立副本（该文件不 include 本头）； */ /* T-PITCH-POW2 */
/* T-PITCH-POW2: 一致性由 (a) 离线 harness 宽度矩阵、(b) 去瓦片 fail-closed 守卫双重把关。 */ /* T-PITCH-POW2 */
static uint32_t /* T-PITCH-POW2 */
lg1xx_pitch_pow2_el(uint32_t width) /* T-PITCH-POW2 */
{ /* T-PITCH-POW2 */
   uint32_t pe = lg1xx_next_pow2_16(width); /* T-PITCH-POW2 */
   /* DIVERGE-3 (env-gated arm, default unchanged): 闭源 pitch 下限 = 64
    * 元素（1x1/2x2/64x64 实测 pitch=64；ALIGN(W,256)=256 被 64x64 证伪）。
    * 只抬 SRD 不抬 BO 会脱钩，故与 lg1xx_pad256_stride 成对。 */
   uint32_t pitch_min = 16u; /* T-PITCH-POW2 */
   const char *min64 = getenv("LG1XX_PITCH_MIN64"); /* T-PITCH-POW2 */
   if (min64 && min64[0] && min64[0] != '0') /* T-PITCH-POW2 */
      pitch_min = 64u; /* T-PITCH-POW2 */
   if (pe < pitch_min) /* T-PITCH-POW2 */
      pe = pitch_min; /* T-PITCH-POW2 */
   return pe & 0x3fffu; /* T-PITCH-POW2 */
} /* T-PITCH-POW2 */

/* T-PITCH-UNIFY: 行距（元素）唯一权威 —— 与 lg1xx_image_srd_pitch 同口径，
 * 但**优先采用真实 stride**（导入 BO / res->stride），使 GPU/CPU/BO 三者不可能脱钩。 */
uint32_t /* T-PITCH-UNIFY */
lg1xx_pitch_uni_el(uint32_t width, uint32_t stride_bytes) /* T-PITCH-UNIFY */
{ /* T-PITCH-UNIFY */
   if (stride_bytes) /* T-PITCH-UNIFY */
      return (stride_bytes / 4u) & 0x3fffu; /* T-PITCH-UNIFY */
   return lg1xx_pitch_pow2_el(width); /* T-PITCH-POW2 */
} /* T-PITCH-UNIFY */
/* T-TILE-PERM-SWAP: 瓦片寻址的两级方向开关（默认关 = 现行为逐字节不变）。
 * T-TILE-PERM-SWAP: 宏级 = band(y>>2) 与 tile 列(x>>2) 的角色；瓦片级 = 4×4 内置换。
 * T-TILE-PERM-SWAP: 二者独立，便于真机二分「整图转置」还是「4×4 内转置」。 */
bool /* T-TILE-PERM-SWAP */
lg1xx_tile_xy_swap(void) /* T-TILE-PERM-SWAP */
{ /* T-TILE-PERM-SWAP */
   return lg1xx_test_env("LG1XX_TILE_XY_SWAP") != 0; /* T-TILE-PERM-SWAP */
} /* T-TILE-PERM-SWAP */

bool /* T-TILE-PERM-SWAP */
lg1xx_tile_macro_swap(void) /* T-TILE-PERM-SWAP */
{ /* T-TILE-PERM-SWAP */
   return lg1xx_test_env("LG1XX_TILE_MACRO_SWAP") != 0; /* T-TILE-PERM-SWAP */
} /* T-TILE-PERM-SWAP */

/* T-TILE-PERM-SWAP: 瓦片内 4×4 置换（present-detile / lsx 口径）。
 * T-TILE-PERM-SWAP: normal = ((y&2)<<2)|((x&2)<<1)|((y&1)<<1)|(x&1)；swap = x/y 位角色对调。 */
/* T-TILE-PERM-UNIFY: 两条 detile 路径的瓦片内序**统一开关**（默认不设 = 维持现状：两套并存）。
 * T-TILE-PERM-UNIFY:   =present  → 两条都用 present(2×2 子块 / lsx) 序
 * T-TILE-PERM-UNIFY:   =readback → 两条都用 readback(行主序) 序
 * T-TILE-PERM-UNIFY: 目的：真机一次 A/B 判定「哪一套才是 HW 真布局」。 */
static int /* T-TILE-PERM-UNIFY */
lg1xx_tile_unify(void) /* T-TILE-PERM-UNIFY */
{ /* T-TILE-PERM-UNIFY */
   const char *v = getenv("LG1XX_TILE_PERM_UNIFY"); /* T-TILE-PERM-UNIFY */
   /* T-TILE-PERM-RDB2X2: 默认 = present（2×2 子块序）。h10-readpath 独立确证（mod-4 平坦度
    * T-TILE-PERM-RDB2X2: spread 0.073 vs 行主序 1.455）+ 闭源探针 M-drv 16/16 + 真机非单色
    * T-TILE-PERM-RDB2X2: BO 逐字节 3/3 ⇒ 读回侧必须与 present/DDX 同序，真机 A/B 已可省。
    * T-TILE-PERM-RDB2X2: `off` = 旧「不统一」语义（回读 = 行主序），用于逐字节回退。 */
   if (v && v[0]) { /* T-TILE-PERM-RDB2X2 */
      if (strcmp(v, "readback") == 0) /* T-TILE-PERM-UNIFY */
         return 2; /* T-TILE-PERM-UNIFY */
      if (strcmp(v, "off") == 0) /* T-TILE-PERM-RDB2X2 */
         return 3; /* T-TILE-PERM-RDB2X2 */
      if (strcmp(v, "present") == 0) /* T-TILE-PERM-UNIFY */
         return 1; /* T-TILE-PERM-UNIFY */
   } /* T-TILE-PERM-RDB2X2 */
   return 1; /* T-TILE-PERM-RDB2X2: 默认 present */
} /* T-TILE-PERM-UNIFY */

/* T-TILE-PERM-UNIFY: present(2×2 子块) 序的**索引** 0..15。 */
static uint32_t /* T-TILE-PERM-UNIFY */
lg1xx_tile_perm_present_idx(uint32_t x, uint32_t y) /* T-TILE-PERM-UNIFY */
{ /* T-TILE-PERM-UNIFY */
   if (lg1xx_tile_xy_swap()) /* T-TILE-PERM-UNIFY */
      return ((x & 2u) << 2) | ((y & 2u) << 1) | ((x & 1u) << 1) | (y & 1u); /* T-TILE-PERM-UNIFY */
   return ((y & 2u) << 2) | ((x & 2u) << 1) | ((y & 1u) << 1) | (x & 1u); /* T-TILE-PERM-UNIFY */
} /* T-TILE-PERM-UNIFY */

/* T-TILE-PERM-UNIFY: readback(行主序) 序的**索引** 0..15。 */
static uint32_t /* T-TILE-PERM-UNIFY */
lg1xx_tile_perm_readback_idx(uint32_t x, uint32_t y) /* T-TILE-PERM-UNIFY */
{ /* T-TILE-PERM-UNIFY */
   if (lg1xx_tile_xy_swap()) /* T-TILE-PERM-UNIFY */
      return (x & 3u) * 4u + (y & 3u); /* T-TILE-PERM-UNIFY */
   return (y & 3u) * 4u + (x & 3u); /* T-TILE-PERM-UNIFY */
} /* T-TILE-PERM-UNIFY */

uint32_t /* T-TILE-PERM-SWAP */
lg1xx_tile_perm(uint32_t x, uint32_t y) /* T-TILE-PERM-SWAP */
{ /* T-TILE-PERM-SWAP */
   int u = lg1xx_tile_unify(); /* T-TILE-PERM-UNIFY */
   if (u == 2) /* T-TILE-PERM-UNIFY */
      return lg1xx_tile_perm_readback_idx(x, y); /* T-TILE-PERM-UNIFY */
   if (u == 3) /* T-TILE-PERM-RDB2X2: `off` = 旧语义（本函数本来就返回 present 序） */
      return lg1xx_tile_perm_present_idx(x, y); /* T-TILE-PERM-RDB2X2 */
   return lg1xx_tile_perm_present_idx(x, y); /* T-TILE-PERM-SWAP */
} /* T-TILE-PERM-SWAP */

/* T-TILE-PERM-SWAP: 线性瓦片内序（readback-detile 口径，**(y&3)*16+(x&3)*4**)——
 * T-TILE-PERM-SWAP: 与 present-detile 的置换序**不同**（本开关同时可 A/B 这一点）。 */
uint32_t /* T-TILE-PERM-SWAP */
lg1xx_tile_perm_linear(uint32_t x, uint32_t y) /* T-TILE-PERM-SWAP */
{ /* T-TILE-PERM-SWAP */
   /* T-TILE-PERM-SWAP: 返回**索引 0..15**（lg1xx_tile_addr 再 *4 得字节偏移），
    * T-TILE-PERM-SWAP: 故此处 = (y&3)*4 + (x&3)，与调用点原式 (y&3)*16+(x&3)*4 等价。 */
   int u = lg1xx_tile_unify(); /* T-TILE-PERM-RDB2X2 */
   /* T-TILE-PERM-RDB2X2: 读回侧出厂序 = 2×2 子块（present 序）；`readback`/`off` 才回旧行主序。 */
   if (u == 2 || u == 3) /* T-TILE-PERM-RDB2X2 */
      return lg1xx_tile_perm_readback_idx(x, y); /* T-TILE-PERM-RDB2X2 */
   return lg1xx_tile_perm_present_idx(x, y); /* T-TILE-PERM-RDB2X2 */
} /* T-TILE-PERM-SWAP */

/* T-TILE-PERM-SWAP: 统一瓦片寻址。linear_order 选择瓦片内序口径（true=线性/present 用 false）。 */
uint64_t /* T-TILE-PERM-SWAP */
lg1xx_tile_addr(uint32_t x, uint32_t y, uint32_t P, bool linear_order) /* T-TILE-PERM-SWAP */
{ /* T-TILE-PERM-SWAP */
   uint32_t bx = x >> 2, by = y >> 2, t, p; /* T-TILE-PERM-SWAP */
   p = linear_order ? lg1xx_tile_perm_linear(x, y) : lg1xx_tile_perm(x, y); /* T-TILE-PERM-SWAP */
   if (lg1xx_tile_macro_swap()) { t = bx; bx = by; by = t; } /* T-TILE-PERM-SWAP */
   return (uint64_t)by * P + (uint64_t)bx * 64u + (uint64_t)p * 4u; /* T-TILE-PERM-SWAP */
} /* T-TILE-PERM-SWAP */

/* T-TILE-PERM-SWAP: LG1XX_TRACE=1 时打印一次实际生效的一级/二级方向（与窗口时刻对账）。 */
void /* T-TILE-PERM-SWAP */
lg1xx_tile_perm_trace(const char *who) /* T-TILE-PERM-SWAP */
{ /* T-TILE-PERM-SWAP */
   static bool done; /* T-TILE-PERM-SWAP */
   if (done) /* T-TILE-PERM-SWAP */
      return; /* T-TILE-PERM-SWAP */
   done = true; /* T-TILE-PERM-SWAP */
   if (lg1xx_test_env("LG1XX_TRACE")) /* T-TILE-PERM-SWAP */
      fprintf(stderr, "[dbg-tileperm] %s macro=%s xy=%s unify=%d\n", who ? who : "?", /* T-TILE-PERM-SWAP */
              lg1xx_tile_macro_swap() ? "swap" : "normal", /* T-TILE-PERM-SWAP */
              lg1xx_tile_xy_swap() ? "xy_swap" : "normal", /* T-TILE-PERM-SWAP */
              lg1xx_tile_unify()); /* T-TILE-PERM-SWAP */
} /* T-TILE-PERM-SWAP */

bool /* T-TILED-read */
lg1xx_detile_rgba8(const void *src, uint64_t src_bytes, /* T-TILED-read */
                   unsigned w, unsigned h, void *dst) /* T-TILED-read */
{ /* T-TILED-read */
   return lg1xx_detile_rgba8_pitch(src, src_bytes, w, h, /* T-TILED-read-pitchfix */
                                   lg1xx_image_srd_pitch(w), dst); /* T-TILED-read-pitchfix */
} /* T-TILED-read */
bool /* T-TILED-read-pitchfix */
lg1xx_detile_rgba8_pitch(const void *src, uint64_t src_bytes, /* T-TILED-read-pitchfix */
                         unsigned w, unsigned h, uint32_t pitch_el, /* T-TILED-read-pitchfix */
                         void *dst) /* T-TILED-read-pitchfix */
{ /* T-TILED-read-pitchfix */
   const uint8_t *s = (const uint8_t *)src; /* T-TILED-read-pitchfix */
   uint8_t *d = (uint8_t *)dst; /* T-TILED-read-pitchfix */
   unsigned P, x, y; /* T-TILED-read-pitchfix */
   if (!s || !d || !w || !h || (w & 3u) || !pitch_el) /* T-CB-HEIGHT4-R4 */
      return false; /* T-CB-HEIGHT4-R4 */
   P = 16u * pitch_el; /* T-CB-HEIGHT4-R4 */
   lg1xx_tile_perm_trace("readback-detile"); /* T-TILE-PERM-SWAP */
   if ((uint64_t)P * (uint64_t)((h + 3u) >> 2) > src_bytes) /* T-CB-HEIGHT4-R4: 末分带 ceil(H/4) */
      return false; /* T-CB-HEIGHT4-R4 */
   for (y = 0; y < h; y++) { /* T-TILED-read-pitchfix */
      for (x = 0; x < w; x++) { /* T-TILED-read-pitchfix */
         uint64_t a = lg1xx_tile_addr(x, y, P, true); /* T-TILE-PERM-SWAP: 线性瓦片内序（默认=原式） */
         memcpy(d + ((uint64_t)y * w + x) * 4u, s + a, 4); /* T-TILED-read-pitchfix */
      } /* T-TILED-read-pitchfix */
   } /* T-TILED-read-pitchfix */
   return true; /* T-TILED-read-pitchfix */
} /* T-TILED-read-pitchfix */

/* SRD-ALIGN: 显式行距（元素）+ 显式布局的 image SRD 版本。
 * pitch_el == 0 ⇒ 回退旧口径（由 width 派生，lg1xx_image_srd_pitch）。
 * tiled != 0 ⇒ word1[31] 置位。旧 lg1xx_state_map_image_srd()/_swz()
 * 语义逐字节不变（pitch 忽略、tiled 恒 1）。 */
/* P-SRD-FIELDS P2 (env gate LG1XX_SRD_PITCH_POW2, default off).
 * Closed anchor: pitch_el = max(64, next_pow2(width)) (GOV-0357 §2:
 * 1->64 / 210->256 / 640->1024 / 800->1024 / 1920->2048). */
static bool
lg1xx_srd_pitch_pow2(void)
{
   const char *v = getenv("LG1XX_SRD_PITCH_POW2");
   return v && v[0] == '1';
}

static uint32_t
lg1xx_closed_pitch_el_arg(uint32_t width)
{
   uint32_t pe = 1u;
   while (pe < width && pe < 0x8000u)
      pe <<= 1;
   if (pe < 64u)
      pe = 64u;
   return pe & 0x3fffu;
}

void
lg1xx_state_map_image_srd_ex(uint64_t base_va, uint32_t width, uint32_t height,
                             uint32_t depth, uint32_t pitch_el,
                             uint32_t data_format, uint32_t num_format,
                             uint32_t last_level, uint32_t dst_sel,
                             uint32_t tiled, uint32_t out_srd[8])
{
   /* LG110 image resource descriptor (8 dword) — 闭源纹理 draw 捕获权威
    * (2026-09-08, tools/drm/capture/textured_closed/arena.bin@0x3400), 取代此前的
    * GCN SI sid.h 参考 (MIMG-SRD 报告 §6.2 的 word2/word4 编码被证与 LG110 不符)：
    *   256×256 RGBA8 (base=0x1020d0000) 权威字节:
    *     020d0000 80a00001 40400100 92080fac 00200001 00000000 00000000 00000000
    *   word0 [31:0]  = BASE_ADDRESS[31:0]
    *   word1 [7:0]   = BASE_ADDRESS[39:32] (8-bit base_hi)
    *          [25:20]= DATA_FORMAT (6-bit)   [29:26]= NUM_FORMAT (4-bit)
    *          [31]   = 0x80000000 (render-bound/tiled flag, 闭源"real"SRD 置位;
    *                    staging 副本不置位)  [待多尺寸对拍]
    *   word2 = bit30(0x40000000, 恒置旗标) | WIDTH[13:0] | HEIGHT[27:14]
    *          (反解自闭源 256² 权威 0x40400100; 宽高直接存放, 非 -1)
    *   word3 [11:0]  = DST_SEL swizzle (颜色 identity 0xFAC / 闭源深度纹理 0x324)
    *          [31:28]= TYPE (2D=0x09)
    *          [15:12]= BASE_LEVEL (=0, base_va 指向 base level) [19:16]= LAST_LEVEL
    *          [25]=render-bound flag
    *   word4 [26:13] = PITCH = 元素数 (=width, 非字节 stride)  [12:0]=1
    *   word5..7 = 0
    * NOTE: word2 位域为单尺寸(256²)反解假说, 待闭源多尺寸捕获定谳 bit30 语义;
    * LAST_LEVEL 已参数化, word4 pitch=元素数(width) 已参数化。
    * T-FMT（2026-09-10）: dst_sel 参数化仅为让单测能逐 dw 对拍闭源深度纹理
    * SRD（0x324）。闭源深度纹理样本见 lg1xx_state_map.h 的
    * LG1XX_IMG_DST_SEL_DEPTH；生产路径传 LG1XX_IMG_DST_SEL_XYZW（零行为变化）。 */
   (void)depth;
   memset(out_srd, 0, 8 * sizeof(uint32_t));
   out_srd[0] = (uint32_t)(base_va & 0xffffffffu);
   out_srd[1] = (tiled ? 0x80000000u : 0u) |
                ((uint32_t)(base_va >> 32) & 0xffu) |
                ((data_format & 0x3fu) << 20) |
                ((num_format & 0xfu) << 26);
   /* word2 = bit30(恒置旗标) | WIDTH[13:0] | HEIGHT[27:14]。
    * 反解自闭源 256×256 权威字节 0x40400100 = 0x40000000 | 0x100 | 0x100<<14，
    * 宽度/高度直接存放（非 GCN SI 的 -1，后者 0x003fc0ff 已被闭源捕获证伪）。
    * [待多尺寸捕获定谳] bit30 语义；512² 预测 word2 = 0x40800200。 */
   out_srd[2] = 0x40000000u |
                (width  & 0x3fffu) |
                ((height & 0x3fffu) << 14);
   out_srd[3] = ((uint32_t)LG1XX_IMG_TYPE_2D << 28) |
                0x02000000u |                       /* bit25: render-bound flag */
                ((last_level & 0xfu) << 16) |       /* LAST_LEVEL (0..15) */
                (dst_sel & 0xfffu);
   /* SRD-ALIGN: 行距以 BO 真实行距为准（pitch_el，元素数）；0 = 旧口径。
    * 旧代码丢弃调用方传入的 pitch 并改用 width 派生，导致导入/短行距 BO
    * 的 SRD 声明一个 BO 并不具备的 pitch（QST-0304 / QST-0307）。 */
   /* P2: gate off = original (stride/bs); on = closed next_pow2(W) anchor */
   out_srd[4] = ((lg1xx_srd_pitch_pow2()
                     ? (lg1xx_closed_pitch_el_arg(width) & 0x3fffu)
                     : (pitch_el ? (pitch_el & 0x3fffu)
                                 : lg1xx_image_srd_pitch(width))) << 13) | 1u;
   out_srd[5] = 0;   /* base_array / last_array = 0 (single array) */
   out_srd[6] = 0;   /* min_lod_warn / compression = 0 */
   out_srd[7] = 0;
}

void
lg1xx_state_map_image_srd_swz(uint64_t base_va, uint32_t width, uint32_t height,
                              uint32_t depth, uint32_t pitch,
                              uint32_t data_format, uint32_t num_format,
                              uint32_t last_level, uint32_t dst_sel,
                              uint32_t out_srd[8])
{
   /* 旧语义：pitch 参数不参与、word1[31] 恒置 —— 保持既有单测逐字节。 */
   lg1xx_state_map_image_srd_ex(base_va, width, height, depth, 0u,
                                data_format, num_format, last_level, dst_sel,
                                1u, out_srd);
}

void
lg1xx_state_map_image_srd(uint64_t base_va, uint32_t width, uint32_t height,
                          uint32_t depth, uint32_t pitch,
                          uint32_t data_format, uint32_t num_format,
                          uint32_t last_level, uint32_t out_srd[8])
{
   lg1xx_state_map_image_srd_swz(base_va, width, height, depth, pitch,
                                 data_format, num_format, last_level,
                                 LG1XX_IMG_DST_SEL_XYZW, out_srd);
}

void
lg1xx_state_map_image_srd_pow2pad(uint32_t out_srd[8], uint32_t pad)
{
   /* T-MIP: word3[25] = POW2_PAD（闭源 = 资源有 mip 链，见 .h 证据）。 */
   out_srd[3] = (out_srd[3] & ~0x02000000u) |
                (pad ? 0x02000000u : 0u);
}

/* P-SRD-LEVEL (env-gated, default OFF = byte-identical):
 * 引入 BASE_LEVEL[15:12] 并把 LAST_LEVEL[19:16] 改为**绝对值**。依据 (a) radeonsi 同构：
 *   si_create_sampler_view 传 first/last_level 绝对值 (si_state.c:3994-3995)；
 *   ac_build_texture_descriptor 写 S_008F1C_BASE_LEVEL(first_level) +
 *   S_008F1C_LAST_LEVEL(last_level) (ac_descriptors.c:440-441)，且 base_va 亦按
 *   base level 偏移 (ac_descriptors.c:656)。(b) 我方 base_va 已按
 *   lg1xx_resource_level_offset(first_level) 偏移 (context.c:2467) ⇒ 与 BASE_LEVEL 配套。
 * ⚠ 闭源语料 BASE_LEVEL 恒 0 ⇒ 本函数是**自洽性修复**，⛔ 不得声称为"闭源对齐"。 */
void
lg1xx_state_map_image_srd_level(uint32_t out_srd[8], uint32_t first_level,
                                uint32_t last_level_abs)
{
   const char *v = getenv("LG1XX_SRD_BASE_LEVEL");

   if (!(v && v[0] == '1'))
      return;
   /* 只动 word3[19:12]：LAST_LEVEL[19:16] = 绝对值、BASE_LEVEL[15:12] = first_level。 */
   out_srd[3] = (out_srd[3] & ~0x000ff000u) |
                ((last_level_abs & 0xfu) << 16) |
                ((first_level & 0xfu) << 12);
}

void
lg1xx_state_map_sampler_srd(uint32_t wrap_s, uint32_t wrap_t, uint32_t wrap_r,
                            uint32_t filter, float min_lod, float max_lod,
                            uint32_t mip_filter_bits, uint32_t out_srd[4])
{
   /* LG110 sampler descriptor (4 dword) — 闭源纹理 draw 捕获权威
    * (arena.bin@0x3430), 取代 GCN SI sid.h 参考 (MIMG-SRD 报告 §6.3):
    *   point + clamp_to_edge 权威字节: 00000012 00f00000 20000000 00000000
    *   word0 [2:0]=CLAMP_X [5:3]=CLAMP_Y [8:6]=CLAMP_Z
    *          [15]=FORCE_UNNORMALIZED(=0, normalized)  [30:29]=FILTER_MODE
    *   word1 [11:0]=MIN_LOD(=0)  [23:12]=MAX_LOD(=15, 4.8 定点 0xF00)  ← 闭源默认 15
    *   word2 = 0x20000000 | mip_filter[27:26]  ← 取代 H 的 (filter<<20|filter<<22)
    *   word3 = 0
    * G-Mipmap（phase9 closed_mipmap_mip_point 定谳）：闭源 nearest-mipmap 的
    * word2 = 0x24000000 = 0x20000000 | (1<<26) ⇒ **bit26 = MIP_FILTER**（此前
    * 硬编码 none）。`mip_filter_bits` 由 lg1xx_texture_mip_filter_word2() 给出
    * （已移位；none=0 → 既有单层纹理路径逐字节不变）。 */
   uint32_t flt = filter & 0x3u;
   (void)min_lod;
   (void)max_lod;
   memset(out_srd, 0, 4 * sizeof(uint32_t));
   out_srd[0] = (wrap_s & 0x7u) | ((wrap_t & 0x7u) << 3) | ((wrap_r & 0x7u) << 6) |
                (flt << 29);
   out_srd[1] = 0x00f00000u;   /* MAX_LOD = 15 (0xF00 4.8 定点), MIN_LOD = 0 */
   out_srd[2] = 0x20000000u | (mip_filter_bits & 0x0c000000u);   /* MIP_FILTER[27:26] */
   out_srd[3] = 0;
}

/* ================================================================== *
 * P-SRD: 闭源 SRD 构造器逐位移植（env 门 LG1XX_CLOSED_SRD，默认关）
 *
 * 目标函数（闭源 gsgpu_dri.so；Ghidra 地址 = ELF vaddr + 0x100000）：
 *   image  SRD 8dw : FUN_ram_0027a040 (ELF 0x17a040)
 *   sampler SRD 4dw: FUN_ram_00278050 (ELF 0x178050)
 *   border packer  : FUN_ram_00277ee0 (ELF 0x177ee0)
 * 表/常量全部从 ELF .rodata 直接 dump；表达式/移位/掩码照抄反编译与反汇编，
 * 不做"理解后重写"。未定谳的位保留闭源原式或显式标 UNKNOWN。
 * ================================================================== */

/* 闭源 clamp remap 表（ELF 0x689490，DAT_ram_00789490），8 x u32：
 *   {4,2,6,1,5,3,7,0}
 * 闭源 index = 3-bit clamp 值 - 1，仅 1..7 查表（asm 0x1780a8
 * `li.w $t4,6; bgeu $t4,$t1`）；值 0 走 bstrins $zero 清零（0x1780b8）。
 * 表值即 GCN SQ_TEX_CLAMP_*（refs/mesa-18.3.6/src/amd/common/sid.h:2370-2377）。 */
static const uint8_t lg1xx_closed_wrap_tab[8] = { 4u, 2u, 6u, 1u, 5u, 3u, 7u, 0u };

uint32_t
lg1xx_state_map_wrap_closed(uint32_t pipe_wrap)
{
   uint32_t idx = pipe_wrap - 1u;                          /* 0x17809c addi.w -1 */
   if (idx < 7u)                                           /* 0x1780a8 bgeu 6,idx */
      return (uint32_t)lg1xx_closed_wrap_tab[idx] & 7u;    /* 0x178354 andi 0x7 */
   return 0u;                                              /* 0x1780b8 bstrins 0 */
}

/* 闭源 border 分量打包（FUN_ram_00277ee0, ELF 0x177ee0）：
 *   c <= 0    -> 0
 *   c >= 1.0  -> 0xff
 *   否则      -> float(c*0.99609375f + 32768.0f) 的 bit[7:0]
 *   （asm 0x177f14 fmul / 0x177f18 fadd / 0x177f1c movfr2gr /
 *     0x177f20 bstrpick.w $a0,$t0,0x7,0x0；常量 0x66eb80=0.99609375f、
 *     0x66eb84=32768.0f）。该 float 低位字节写法等价 round(c*255)，但这就是
 *   闭源字面实现，故照抄（不要换成整数乘法）。 */
static uint32_t
lg1xx_closed_border_chan(float c)
{
   union { float f; uint32_t u; } v;

   if (!(0.0f < c))        /* 0x177ee8 fcmp.cule.s c,0  -> c <= 0 */
      return 0u;
   if (1.0f <= c)          /* 0x177efc fcmp.sle.s 1.0,c -> c >= 1 */
      return 0xffu;
   v.f = c * 0.99609375f + 32768.0f;
   return v.u & 0xffu;     /* 0x177f20 bstrpick.w 0x7,0x0 */
}

uint32_t
lg1xx_state_map_border_closed(float r, float g, float b, float a)
{
   return lg1xx_closed_border_chan(r)
        | (lg1xx_closed_border_chan(g) << 8)
        | (lg1xx_closed_border_chan(b) << 16)
        | (lg1xx_closed_border_chan(a) << 24);
}

/* 闭源 image SRD 的 DST_SEL swizzle 表（ELF 0x689630，DAT_ram_00789630）：
 * 前 5 项 {5,6,7,0,1}；index = sel-1，仅 sel∈1..5 查表，否则**默认 4**
 * （asm 0x17a490 `li.w $t4,4` / 0x17a49c `bltu $t4(4),idx`）。
 * 四个 selector 字节由 FUN_ram_0021ae78(格式 swizzle) 产出，离线不可复原；
 * 本移植用 corpus 定谳的两个 dst_sel 反解 selector：
 *   RGBA8 -> {0,1,2,3} => 4|5<<3|6<<6|7<<9 = 0xFAC
 *   Z16   -> {0,0,0,5} => 4|4<<3|4<<6|1<<9 = 0x324
 * 这是"用实测常量代入闭源表达式"，不是猜闭源内部语义。 */
static const uint8_t lg1xx_closed_swz_tab[5] = { 5u, 6u, 7u, 0u, 1u };

static uint32_t
lg1xx_closed_swz_comp(uint32_t sel)
{
   uint32_t idx = sel - 1u;                                /* 0x17a494 addi.w -1 */
   if (idx <= 4u)                                          /* 0x17a49c bltu 4,idx */
      return (uint32_t)lg1xx_closed_swz_tab[idx] & 7u;     /* 0x17a4b4 andi 0x7 */
   return 4u;                                              /* 0x17a490 默认 4 */
}

uint32_t
lg1xx_state_map_dst_sel_closed(uint32_t sel_x, uint32_t sel_y,
                               uint32_t sel_z, uint32_t sel_w)
{
   return lg1xx_closed_swz_comp(sel_x)          /* 0x17a4c4 bstrins [2:0] */
        | (lg1xx_closed_swz_comp(sel_y) << 3)   /* 0x17a4f0 bstrins [5:3] */
        | (lg1xx_closed_swz_comp(sel_z) << 6)   /* 0x17a520 bstrins [8:6] */
        | (lg1xx_closed_swz_comp(sel_w) << 9);  /* 0x17a544 bstrins [11:9] */
}

/* 闭源 image SRD 构造器 FUN_ram_0027a040 (ELF 0x17a040) 逐位移植。
 * 参数映射（闭源 -> 本函数）：
 *   param_1+0x11 -> closed_res11   (POW2_PAD 源；corpus = 资源有 mip 链)
 *   param_1+0x12 -> closed_res12   (>1 时 base_level=0, last_level=0x1f-LZCOUNT)
 *   param_6/7    -> base_level_in / last_level_in
 *   param_10/11  -> width / height
 *   param_9      -> pitch_el        (闭源调用方给出；corpus 口径 max(64,next_pow2(W)))
 *   dfmt/nfmt    -> word1[25:20] / word1[29:26]
 *   sel_x..sel_w -> DST_SEL swizzle selector
 *   mtype        -> word1[31:30]   (闭源构造器**不写**、保留旧值；置位者未定位) */
void
lg1xx_state_map_image_srd_closed(uint64_t base_va, uint32_t width, uint32_t height,
                                 uint32_t pitch_el, uint32_t dfmt, uint32_t nfmt,
                                 uint32_t closed_res11, uint32_t closed_res12,
                                 uint32_t closed_res0xbc,
                                 uint32_t base_level_in, uint32_t last_level_in,
                                 uint32_t sel_x, uint32_t sel_y, uint32_t sel_z,
                                 uint32_t sel_w, uint32_t mtype, uint32_t out_srd[8])
{
   uint32_t p6 = base_level_in & 0xfu;
   uint32_t p7 = last_level_in & 0xfu;
   uint32_t lv;
   uint32_t w1_dfmt_mtype;

   memset(out_srd, 0, 8 * sizeof(uint32_t));

   /* 0x17a42c..0x17a44c：bVar5 = *(byte*)(res+0xbc) & 3；bVar5 ∈ {2,3} 时
    * word1 整体清 0（连 DATA_FORMAT 一起），随后 +7 非对齐存只把 NUM_FORMAT
    * 写回。语料里所有 image SRD 都带 dfmt=10，故 res+0xbc ∈ {0,1}（本移植的
    * 调用方传自己的 layout 枚举：LINEAR=1）。语义未定位 -> U-2b。 */
   w1_dfmt_mtype = ((dfmt & 0x3fu) << 20) | (mtype << 30);
   if (((closed_res0xbc & 3u) == 2u) || ((closed_res0xbc & 3u) == 3u))
      w1_dfmt_mtype = 0u;

   /* word1 = DATA_FORMAT<<20 (0x17a408 bstrins.w $t3,$t5,0x19,0x14)
    *       | NUM_FORMAT<<26  (0x17a45c slli.d $t2,$t2,0x2，经 +7 非对齐存)
    *       | MTYPE<<30       (构造器保留旧值=0；置位者未定位 -> U-1)
    *       | base_hi         (调用方 FUN_ram_0027b688:95-97 写 base[39:32]) */
   out_srd[1] = ((nfmt & 0xfu) << 26) | w1_dfmt_mtype
              | (uint32_t)((base_va >> 32) & 0xffu);
   out_srd[0] = (uint32_t)(base_va & 0xffffffffu);

   /* word2 = 0x40000000 | W | H<<14
    * (0x17a454 lu32i.d 0x4000000000; 0x17a458 bstrpick W,0xd,0;
    *  0x17a468 slli W,8; 0x17a47c slli H,0x16; 0x17a498 st.d [s2+7] 非对齐存) */
   out_srd[2] = 0x40000000u | (width & 0x3fffu) | ((height & 0x3fffu) << 14);

   /* res+0x12 > 1 分支（0x17a578..0x17a590）：p6=0, p7=0x1f-LZCOUNT(byte|1) */
   if (1u < (closed_res12 & 0xffu)) {
      lv = (closed_res12 & 0xffu) | 1u;
      p6 = 0u;
      p7 = 0u;
      while (lv > 1u) { p7++; lv >>= 1; }                  /* floor(log2(lv)) */
   }

   /* word3 = TYPE(2D=9)<<28   (0x17a5xx uVar12: 9=2D)
    *       | POW2_PAD<<25      (0x17a480/0x17a548 (res+0x11!=0)<<0x19)
    *       | LAST_LEVEL<<16 | BASE_LEVEL<<12 (0x17a57x)
    *       | DST_SEL[11:0]     (0x17a4b8..0x17a54c swizzle 表) */
   out_srd[3] = (9u << 28)
              | ((closed_res11 != 0u ? 1u : 0u) << 25)
              | ((p7 & 0xfu) << 16)
              | ((p6 & 0xfu) << 12)
              | (lg1xx_state_map_dst_sel_closed(sel_x, sel_y, sel_z, sel_w) & 0xfffu);

   /* word4 = pitch<<13 | 1
    * (0x17a5xx param_9<<0xd；调用方 FUN_ram_0027b688:98-101 清 [13:0] 后置 bit0=1) */
   out_srd[4] = ((pitch_el & 0x1fffu) << 13) | 1u;
   out_srd[5] = 0u;   /* BASE_ARRAY / LAST_ARRAY：闭源清 0 */
   out_srd[6] = 0u;   /* MIN_LOD_WARN / COUNTER_BANK_ID：闭源清 0 */
   out_srd[7] = 0u;
}

/* 闭源 sampler SRD 构造器 FUN_ram_00278050 (ELF 0x178050) 逐位移植。
 * 闭源 state word0 位域（= 本函数实参）：
 *   [2:0] wrap_s  [5:3] wrap_t  [8:6] wrap_r   -> clamp 表
 *   bit9  MIN=BILINEAR     bit12 MAG=BILINEAR
 *   [11:10] mip filter（非 0 -> word2[27:26]=1；闭源该字段只有 1 bit）
 *   [16:14] depth compare   [22:18] max_anisotropy
 * word0[30:29] FILTER_MODE：闭源构造器**不写** -> 恒 0。 */
void
lg1xx_state_map_sampler_srd_closed(uint32_t wrap_s, uint32_t wrap_t, uint32_t wrap_r,
                                   uint32_t min_linear, uint32_t mag_linear,
                                   uint32_t mip_nonzero, uint32_t max_anisotropy,
                                   uint32_t depth_compare,
                                   float min_lod, float max_lod, float lod_bias,
                                   float border_r, float border_g,
                                   float border_b, float border_a,
                                   uint32_t out_srd[4])
{
   uint32_t minf, maxf, bias;
   uint32_t mag = (mag_linear ? 1u : 0u) + (max_anisotropy > 1u ? 2u : 0u);
   uint32_t min = (min_linear ? 1u : 0u) + (max_anisotropy > 1u ? 2u : 0u);
   uint32_t mip = mip_nonzero ? 1u : 0u;

   /* MIN_LOD (0x1780e8..0x178114 / 0x1783c0 / 0x178440):
    *   <=0 -> 0 ; >15 -> 0xf00 ; else (int)(v*256)&0xfff  (ftintrz.w.s 截断) */
   if (!(0.0f < min_lod))
      minf = 0u;
   else if (15.0f < min_lod)
      minf = 0xf00u;
   else
      minf = ((uint32_t)(int32_t)(min_lod * 256.0f)) & 0xfffu;

   /* MAX_LOD (0x17812c..0x178188 / 0x178460 / 0x1783f4): 同 MIN_LOD（cap 0xf00） */
   if (!(0.0f < max_lod))
      maxf = 0u;
   else if (15.0f < max_lod)
      maxf = 0xf00u;
   else
      maxf = ((uint32_t)(int32_t)(max_lod * 256.0f)) & 0xfffu;

   /* LOD_BIAS (0x178174..0x1781c4；0x178400 <=-16 -> 0x3000；0x178480 >16 -> 0x1000) */
   if (lod_bias <= -16.0f)
      bias = 0x3000u;
   else if (16.0f < lod_bias)
      bias = 0x1000u;
   else
      bias = ((uint32_t)(int32_t)(lod_bias * 256.0f)) & 0x3fffu;

   /* CLAMP_X/Y/Z 与 DEPTH_COMPARE：0x178350/0x178324/0x1782e0 查表；
    * depth compare 0x17810c bstrins [14:12]（identity，guard 恒真）。 */
   out_srd[0] = lg1xx_state_map_wrap_closed(wrap_s & 7u)
              | (lg1xx_state_map_wrap_closed(wrap_t & 7u) << 3)
              | (lg1xx_state_map_wrap_closed(wrap_r & 7u) << 6)
              | ((depth_compare & 7u) << 12);
   out_srd[1] = minf | (maxf << 12);            /* 0x17813c / 0x178184 bstrins */
   /* word2: MIN[23:22] (0x1781f4 slli $t1,6) | MAG[21:20] (0x1781f0 slli $t4,4)
    *        | MIP[27:26] (0x178238 bstrins 0x1b,0x1a) | bit29 (0x178394/0x178398) */
   out_srd[2] = bias | (mag << 20) | (min << 22) | (mip << 26) | 0x20000000u;
   /* word3 = 打包 border 颜色 (0x178240 bl FUN_ram_00277ee0; 0x178258 st.w +60) */
   out_srd[3] = lg1xx_state_map_border_closed(border_r, border_g, border_b, border_a);
}

void
lg1xx_state_map_texbuf_srd(uint64_t base_va, uint32_t stride,
                           uint32_t num_records, uint32_t srd_format,
                           uint32_t out_srd[4])
{
   /* Reuse the byte-verified VBO buffer-SRD layout (§15.3). */
   out_srd[0] = (uint32_t)(base_va & 0xffffffffu);
   out_srd[1] = lg1xx_srd_base_hi(base_va) | (stride << 16); /* T-SRD-BASE-MASK */
   out_srd[2] = num_records;
   out_srd[3] = srd_format;
}

void
lg1xx_state_map_viewport_floats(const struct lg1xx_pipe_viewport *vp,
                                uint32_t out[4])
{
   /* [待验证] inferred layout for slots 116..119:
    *   out[0] = scale.x * 2   (guard-band-adjusted x scale)
    *   out[1] = scale.y * 2
    *   out[2] = translate.x
    *   out[3] = translate.y
    * Hypothesis only; the two *validated* outputs are:
    *   256x256 X11 (scale 128/128, translate 128/128) => {256,256,128,128}
    *   headless => {0,0,0,0}  (no viewport => FS culled, §20).
    * Do NOT rely on the formula until a targeted capture confirms it. */
   out[0] = f32_bits(vp->scale[0] * 2.0f);
   out[1] = f32_bits(vp->scale[1] * 2.0f);
   out[2] = f32_bits(vp->translate[0]);
   out[3] = f32_bits(vp->translate[1]);
}

void
lg1xx_state_map_set_user_data(struct lg1xx_draw_state *s,
                              unsigned shader, unsigned i, uint64_t va)
{
   /* VS user data s[i] <- slot 76+i ; FS user data s[i] <- slot 100+i
    * (SGPR doc §2.1).  [待验证] which i a given constant lands in is decided
    * by the compiled shader's user-SGPR allocation. */
   unsigned lo = shader == 0 ? LG1XX_SLOT_DESC_BASE_LO
                             : LG1XX_SLOT_DESC_D_LO; /* 76 / 100 */
   lg1xx_draw_state_set_va(s, lo + i, va);
}

/* ------------------------------------------------------------------ *
 * Constant-buffer copy (arena const region, VS s[4:5]).               *
 * ------------------------------------------------------------------ */

int /* T-FS-CONSTBUF */
lg1xx_state_map_fill_const_stage(struct lg1xx_pipe_const *out, /* T-FS-CONSTBUF */
                                 uint8_t *dst, uint64_t dst_va, /* T-FS-CONSTBUF */
                                 const struct lg1xx_const_src *src, /* T-FS-CONSTBUF */
                                 unsigned shader) /* T-FS-CONSTBUF */
{
   const void *p;
   uint32_t n;

   memset(out, 0, sizeof(*out));
   if (!dst || !src)
      return -1;

   /* 默认 uniform 块常以 user_buffer (cb->buffer == NULL) 送达, 而非
    * pipe_resource; 优先 pipe_resource 数据, 缺失时回退 user_buffer。 */
   p = src->buffer ? src->buffer : src->user_buffer;
   if (!p)
      return -1;

   n = src->buffer_size;               /* 上限 clamp 到常量区余量 (4096B) */
   if (n > 4096)
      n = 4096;
   memcpy(dst, (const uint8_t *)p + src->buffer_offset, n);

   out->base_va    = dst_va;
   out->size       = n;
   out->shader     = shader; /* T-FS-CONSTBUF: 0=VS（slot 76+i）、1=FS（slot 100+i） */
   out->start_slot = 4;      /* VS slot 80/81=s[4:5]；FS slot 104/105=s[4:5] */ /* T-FS-CONSTBUF */
   return 0;
} /* T-FS-CONSTBUF */
 /* T-FS-CONSTBUF */
int /* T-FS-CONSTBUF */
lg1xx_state_map_fill_const(struct lg1xx_pipe_const *out, /* T-FS-CONSTBUF */
                           uint8_t *dst, uint64_t dst_va, /* T-FS-CONSTBUF */
                           const struct lg1xx_const_src *src) /* T-FS-CONSTBUF */
{ /* T-FS-CONSTBUF */
   return lg1xx_state_map_fill_const_stage(out, dst, dst_va, src, 0); /* T-FS-CONSTBUF */
}

/* ------------------------------------------------------------------ *
 * Mode-dependent descriptor-table VA application.                     *
 * ------------------------------------------------------------------ */

static void
apply_desc_table(struct lg1xx_draw_state *s, uint64_t arena_va, unsigned x11)
{
   /* 7 x (lo,hi) VA pairs (§4.2/§9/§23).  B/C/F offsets differ between the
    * headless capture (0x1800/0x1700/0x2000) and the in-vivo-validated X11
    * layout (0x2c00/0x2b00/0x3400, §70). */
   uint32_t off_b = x11 ? LG1XX_ARENA_DESC_OFF_B_X11 : LG1XX_ARENA_DESC_OFF_B_HL;
   uint32_t off_c = x11 ? LG1XX_ARENA_DESC_OFF_C_X11 : LG1XX_ARENA_DESC_OFF_C_HL;
   uint32_t off_f = x11 ? LG1XX_ARENA_DESC_OFF_F_X11 : LG1XX_ARENA_DESC_OFF_F_HL;

   lg1xx_draw_state_set_va(s, LG1XX_SLOT_DESC_BASE_LO, arena_va + LG1XX_ARENA_DESC_OFF_BASE);
   lg1xx_draw_state_set_va(s, LG1XX_SLOT_DESC_A_LO,    arena_va + LG1XX_ARENA_DESC_OFF_A);
   lg1xx_draw_state_set_va(s, LG1XX_SLOT_DESC_B_LO,    arena_va + off_b);
   lg1xx_draw_state_set_va(s, LG1XX_SLOT_DESC_C_LO,    arena_va + off_c);
   lg1xx_draw_state_set_va(s, LG1XX_SLOT_DESC_D_LO,    arena_va + LG1XX_ARENA_DESC_OFF_D);
   lg1xx_draw_state_set_va(s, LG1XX_SLOT_DESC_E_LO,    arena_va + LG1XX_ARENA_DESC_OFF_E);
   lg1xx_draw_state_set_va(s, LG1XX_SLOT_DESC_F_LO,    arena_va + off_f);
}

/* ------------------------------------------------------------------ *
 * S5: attribute/VB table — slots 10/11 (block bytes 0x28..0x2f) and
 * slots 14..19 (block bytes 0x38..0x4f).
 *
 * ⚠ T-ATTR-TABLE-RETIRED (2026-09-12): the "VS attribute/VB location" reading
 * below is REFUTED.  The closed producer of ctx+0x1759 is FUN_ram_00271a60
 * (= si_emit_spi_map): it walks the **FS input list** at
 * *(ctx+0x6d8 [FS binary]+0x28)+0x96, count +0x94, with three parallel byte
 * arrays semantic +0x96 / index +0xE6 / **interpolate +0x136**, and calls
 * FUN_ram_0026f5a8 (= si_get_ps_input_cntl) which returns an S_028644
 * SPI_PS_INPUT_CNTL word.  A pipe_vertex_element has no interpolate field, so
 * the walked array cannot be the vertex-element array.  The identity rule
 * `attr[i] = i` only coincided with the closed bytes for in-order,
 * fully-consumed inputs.  Authority: LG1XX_SPI_INPUT_MAP.  See
 * runs/scratch/missing43/RESOLVE.md.
 *
 * Closed writer: FUN_ram_0027ed58 @ELF 0x17ed58, block byte 0x28+i = attr[i]
 * for i=0..7 and byte 0x38+(i-8) = attr[i] for i=8..31 (0x30..0x37 = the IBO VA
 * in slots 12/13).  The source table is ctx+0x1759, produced by FUN_ram_00271a60
 * which walks the vertex-element state and stores, per element,
 * FUN_ram_0026f5a8(ctx, VS, elem.type, elem.index, elem.field) — the VS-side
 * input location of that element, or the constant 0x20 when the VS has no
 * matching input.  Elements beyond the bound count stay 0 (ctx is calloc'd).
 *
 * Corpus (runs/scratch/src-align/map/scan_all_slots.py, 8594 closed DRAWs):
 *   slot10 = 0x00000000 x8445, 0x00000100 x149   (attr[0]=0, attr[1]=1)
 *   slot11 = 0x00000000 x8594
 *   slots 14..19 = 0 x8594 each
 * The wider corpus (slots-drawinfo-attrib/RESULT.md) also shows
 *   slot10 = 0x03020100 (attr[0..3] = 0,1,2,3) and 0x00000020 (attr[0]=0x20,
 *   "element not consumed by the VS"), slot11 = 0x00000004.
 * Every non-zero observation is the in-order identity attr[i] = i, so the
 * location rule is reproduced here as attr[i] = i for i < num_attrs, and 0
 * beyond (the array is already zeroed).  The shader-side matching that
 * FUN_ram_0026f5a8 performs is NOT reproducible from our draw-state: a
 * pipe_vertex_element carries no (type,index,field) semantic, so the 0x20
 * "unconsumed element" value cannot be derived here (see S5-RESULT.md,
 * NEEDS-INPUT).  Our workloads are all in-order and fully consumed, for which
 * this model is exact.
 *
 * ENV GATE, DEFAULT OFF — LG1XX_ATTR_TABLE.  Off: the block stays as-is
 * (byte-exact, no change).  On: slots 10/11 (and 14..19 when num_attrs > 8)
 * become non-zero for draws with bound vertex elements, e.g. a 2-attribute
 * draw changes slot10 from 0x00000000 to 0x00000100; a 4-attribute draw
 * gives slot10 = 0x03020100 and slot11 = 0x00000004.
 * ------------------------------------------------------------------ */
static void
lg1xx_state_map_attr_table(struct lg1xx_draw_state *out,
                           const struct lg1xx_map_input *in)
{
   uint8_t *b = (uint8_t *)out->slots;
   unsigned i, n;

   /* T-ATTR-TABLE-RETIRED (env gate LG1XX_ATTR_TABLE_RETIRED, default off):
    * the identity `attr[i] = i` model is REFUTED by the closed evidence (see
    * the doc header above): slots 10/11/14-19 carry the FS SPI PS-input
    * control map, not a vertex-element/attribute location.  With this gate ON
    * the refuted writer no longer touches those eight slots.  Default OFF =>
    * today's bytes exactly (and LG1XX_ATTR_TABLE was already default off). */
   if (lg1xx_test_env("LG1XX_ATTR_TABLE_RETIRED"))
      return;

   if (!lg1xx_test_env("LG1XX_ATTR_TABLE"))
      return;

   n = in->num_attrs;
   if (n > 32u)
      n = 32u;

   for (i = 0; i < n; i++) {
      if (i < 8u)
         b[0x28u + i] = (uint8_t)i;          /* slots 10, 11 */
      else
         b[0x38u + (i - 8u)] = (uint8_t)i;   /* slots 14..19 */
   }
}

/* GOV-0166/B: pack the per-FS-input SPI map into slots 10/11 (FS inputs 0..7)
 * and 14..19 (FS inputs 8..31), one byte per input.  Closed byte layout:
 *   cntl = OFFSET[5:0] | DEFAULT_VAL[9:8] | FLAT_SHADE[10] | PT_SPRITE_TEX[17]
 *   byte = (cntl & 0x3f) | ((cntl >> 8) & 0x3) | ((cntl >> 11) & 0xff)
 * (FUN_ram_0026f5a8 return + FUN_ram_00271a60:92 pack; gsgpu_drawcall_set_draw_info
 * :58-82 copies bytes into the slots).  The eight target slots are owned here:
 * they are cleared first, then the provided entries are packed.  Caller gate:
 * LG1XX_SPI_INPUT_MAP (default off). */
static void
lg1xx_state_map_spi_inputs(struct lg1xx_draw_state *out,
                           const struct lg1xx_map_input *in)
{
   unsigned n, i;

   if (!in->fs_inputs || !in->num_fs_inputs)
      return;

   n = in->num_fs_inputs;
   if (n > LG1XX_MAX_FS_INPUTS)
      n = LG1XX_MAX_FS_INPUTS;

   out->slots[10] = 0; out->slots[11] = 0;
   out->slots[14] = 0; out->slots[15] = 0; out->slots[16] = 0;
   out->slots[17] = 0; out->slots[18] = 0; out->slots[19] = 0;

   for (i = 0; i < n; i++) {
      const struct lg1xx_fs_input *fi = &in->fs_inputs[i];
      uint32_t cntl = ((uint32_t)fi->param_offset & 0x3fu)
                    | (((uint32_t)fi->default_val & 0x3u) << 8)
                    | ((fi->flags & 0x1u) ? 0x400u : 0u)     /* FLAT_SHADE */
                    | ((fi->flags & 0x2u) ? 0x20000u : 0u);  /* PT_SPRITE_TEX */
      uint32_t byte = (cntl & 0x3fu) | ((cntl >> 8) & 0x3u)
                    | ((cntl >> 11) & 0xffu);
      unsigned slot  = (i < 8u) ? (10u + i / 4u) : (14u + (i - 8u) / 4u);
      unsigned shift = (i % 4u) * 8u;

      out->slots[slot] |= byte << shift;
   }
}

/* ------------------------------------------------------------------ *
 * Main entry.                                                         *
 * ------------------------------------------------------------------ */

void
lg1xx_state_map_apply(struct lg1xx_draw_state *out,
                      const struct lg1xx_map_input *in)
{
   unsigned x11 = (in->flags & LG1XX_MAP_X11) != 0;
   unsigned i;
   uint32_t e1_param_lo;

   /* Fixed defaults first (§11.4 "最小 DRAW 重放初始状态已闭合"). */
   lg1xx_draw_state_init(out);

   /* slot69 low half — closed author = FUN_ram_0027eb60 (gsgpu_dri.so ELF
    * 0x17eb60), VS block, executed whenever ctx+0x6c8 (current VS) != NULL:
    *   st.b 1                   @draw_state+0x114 -> byte0 = 0x01
    *   st.b *(u8)(VS+0x135)     @draw_state+0x115 -> byte1 = info.num_input_vgprs
    *   st.h FUN_ram_0028f998(VS)@draw_state+0x116 -> [31:16] = code_bytes + 20
    * so slot69 = ((code_bytes+20)<<16) | (num_input_vgprs<<8) | 0x01.
    * in->vs_input_vgprs == 0 today (our compiler exposes no VS input-VGPR
    * footprint); the 0x04 fallback is the value carried by every one of the 14350 DRAW
    * packets on record, so every current path stays byte-exact. */
   e1_param_lo = ((in->vs_input_vgprs ? in->vs_input_vgprs : 4u) & 0xffu) << 8 |
                 0x01u;

   /* T-SLOT86-RESET: slot86 = VS s10 = 顶点偏移，几何路径必须为 0；clear 路径的
    * slot86 = 清屏 alpha（属 DRAW#1 自己的状态块）。lg1xx_draw_state_init 已 memset 0，
    * 这里再显式写一次固定契约（默认关 ⇒ 逐字节零回归）。 */
   if (lg1xx_test_env("LG1XX_SLOT86_RESET")) /* T-SLOT86-RESET */
      out->slots[LG1XX_SLOT_DRAW1_CLEAR_A] = 0; /* T-SLOT86-RESET */

   /* T-TEST-S10: 诊断旋钮（默认关）——把几何状态块的 slot86（VS s10 = 顶点偏移）
    * 强制写成 `LG1XX_TEST_S10` 指定的 16 进制值，用于真机判别 1.0f 在 v0 还是 s10：
    *   TEST_S10=0x3F800000 ⇒ 应复现 fault VA；=0 ⇒ 若 fault 消失则 s10 是病灶；
    *   =0 仍 fault ⇒ 病灶在 v0。仅诊断，不参与任何默认路径。 */
   { /* T-TEST-S10 */
      const char *s10v = getenv("LG1XX_TEST_S10"); /* T-TEST-S10 */
      if (s10v && s10v[0]) /* T-TEST-S10 */
         out->slots[LG1XX_SLOT_DRAW1_CLEAR_A] = (uint32_t)strtoull(s10v, NULL, 0); /* T-TEST-S10 */
   } /* T-TEST-S10 */

   /* slot68 (event1 VS 头)：byte1（bit15:8）= round4(该 VS 的 num_vgprs)
    * （O3b/O3c 字段语义）。CR-A-002：num_attrs>=2 且拿到编译期真值时按
    * in->vs_vgpr_decl 精确写 byte1（2attr pos3+col3=9 ⇒ 0xC10；3attr=13
    * ⇒ 0x1010）。vs_vgpr_decl==0（oracle/BIN/stub/重编未成功）或无 1attr
    * 真值口径时回落 num_attrs>=2 代理条件（E-236 真机证 0xC10 有效）。
    * ★1attr 与 CLEAR 保持逐字节不变：1attr 不满足 num_attrs>=2 ⇒ 0x410；
    * CLEAR 走 build_draw1（lg1xx_state.c:329 的 0x810），不经本函数。 */
   /* ★2026-09-12 A-1068：闭源 FUN_ram_0027eb60 @0x17eb60 在 VS 非空时无条件写
    * draw_info+0x111 = (u32[VS+0xdc]+3)&0xfc —— 无 num_attrs 门。去掉该门。 */
   if (in->vs_vgpr_decl) {
      out->slots[LG1XX_SLOT_EVENT1_HEAD] =
         (out->slots[LG1XX_SLOT_EVENT1_HEAD] & ~0x0000ff00u) |
         ((in->vs_vgpr_decl & 0xffu) << 8);
   } else if (in->num_attrs >= 2 || lg1xx_test_env("LG1XX_TEST_SLOT68_BIT11")) {
      out->slots[LG1XX_SLOT_EVENT1_HEAD] |= 0x00000800u;
   }

   /* CR-A-003: slot68 byte0（bit7:0）= round16(该 VS 的 num_sgprs)，同闭源公式
    * `(u32@VS+0xd8 + 0x0F) & 0xF0`（slot68-bitfield-closed.md §2.1，PROVEN）。
    * 我方 init 基值 byte0 恒 0x10（=16）⇒ num_sgprs>16 的 VS 欠声明（实测
    * attr3c: sgprs=20 ⇒ 应 0x20）。作用域与 CR-A-002 对称：num_attrs>=2 且拿到
    * 编译期真值时精确写；1attr 保持 0x410、CLEAR 走 build_draw1(0x810) 不变。
    * 真值口径：round16 = 向上取整到 16 的倍数（**非** O6c §1 所写 round8 式样）。 */
   /* ★2026-09-12 A-1068：闭源同址无条件写 draw_info+0x110 = (u32[VS+0xd8]+15)&0xf0。 */
   if (in->vs_sgpr_decl) {
      out->slots[LG1XX_SLOT_EVENT1_HEAD] =
         (out->slots[LG1XX_SLOT_EVENT1_HEAD] & ~0x000000ffu) |
         (in->vs_sgpr_decl & 0xffu);
   }

   /* Draw control: initiator (slot 0) + vertex count (slot 2). */
   lg1xx_draw_state_set_initiator(out, in->prim, in->num_attrs, in->textured);
   lg1xx_draw_state_set_vertex_count(out, in->vertex_count);

   /* slot 5 = draw_info->vertices_per_patch (closed FUN_ram_0027ed58). 0 =
    * keep init default 3 (GL default patch size) => zero regression. */
   if (in->vertices_per_patch)
      out->slots[5] = in->vertices_per_patch;

   /* S5: attribute/VB table, slots 10/11 + 14..19 — env-gated (default off),
    * byte-exact when unset.  See lg1xx_state_map_attr_table() above. */
   /* T-ATTR-TABLE-RETIRED: LG1XX_SPI_INPUT_MAP owns these eight slots (its
    * producer is the closed si_emit_spi_map -> si_get_ps_input_cntl chain), so
    * the refuted identity writer must not run when the SPI map is enabled.
    * Byte-neutral: lg1xx_state_map_spi_inputs() clears the eight slots before
    * packing, so this only removes the ordering dependency. */
   if (!lg1xx_test_env("LG1XX_SPI_INPUT_MAP")) /* T-ATTR-TABLE-RETIRED */
      lg1xx_state_map_attr_table(out, in);

   /* GOV-0166/B: per-FS-input SPI map (slots 10/11 + 14..19) — env-gated
    * (LG1XX_SPI_INPUT_MAP, default off) and byte-exact when unset.  Deliberately
    * after attr_table so this map owns the eight slots when both gates are on. */
   if (lg1xx_test_env("LG1XX_SPI_INPUT_MAP")) /* GOV-0166/B */
      lg1xx_state_map_spi_inputs(out, in);

   /* 纹理 quad (1 attr + 1 varying) 专有 5 槽回灌 — 对齐复刻路径
    * lg1xx_draw_state_build_draw2_tex 的硬编码语义 (真机第二缺口 §4 定谳):
    *   slot8  = 顶点数-1 (6 顶点 quad -> 5; init 默认 2 只对 m0b const 三角
    *            3 顶点成立, 通用路径必须按顶点数派生)
    *   slot69 = event1(VS) param  0x00640401 回落默认 (下方按 vs_code_size
    *            派生覆盖; 非程序化默认 0x00480401)
    *   slot92 = event2(FS) head   0x00001820  (纹理程序块, 非 0x00001810)
    *   slot93 = event2(FS) param  0x00a40202  (非 0x003c0202) —— [2026-09-09] 现仅
    *            作 fs_code_size==0 的回落；正常路径由下方按实际 FS 码长派生覆盖
    *            （144B 只是复刻路径 FS 的长度，我方 ACO 纹理 FS 为 160B/200B）
    *   slot96 = event2(FS) extra  0x00020002  (非 0x00010001)
    * 非纹理路径的 slot8 由下方「顶点索引窗口」按 count 派生（start=0 时与 init
    * 默认 2 在 count=3 下同值，c2/a5/m0b byte-exact 回归不变）。 */
   if (in->textured) {
      unsigned vc = in->vertex_count ? in->vertex_count : 6;
      out->slots[8] = vc - 1;
      out->slots[LG1XX_SLOT_EVENT1_PARAM] = (0x0064u << 16) | e1_param_lo;
      out->slots[LG1XX_SLOT_EVENT2_HEAD]  = 0x00001820u;
      out->slots[LG1XX_SLOT_EVENT2_PARAM] = 0x00a40202u;
      out->slots[LG1XX_SLOT_EVENT2_EXTRA] = 0x00020002u;
   }

   /* ------------------------------------------------------------------ *
    * slot92/93/96 FS-head derivation - aligned to the closed driver
    * gsgpu_dri.so FUN_ram_0027eb60 (ELF 0x17eb60), FS block (disasm anchors
    * 17ec3c-17ecc0):
    *   st.b (FS+0xd8+0x0F)&0xF0 -> slot92 byte0   (round16 num_sgprs)
    *   st.b (FS+0xdc+3)&0xFC    -> slot92 byte1   (round4  num_vgprs)
    *   st.h (u16)FS+0xe8        -> slot92[31:16]  (lds_size; 0 in practice)
    *   st.b 2                   -> slot93 byte0
    *   st.b *(u8)(FS+0x135)     -> slot93 byte1   (info.num_input_vgprs)
    *   st.h (code_bytes+20)     -> slot93[31:16]
    *   st.h ADDR | ENA<<16      -> slot96          (SPI_PS_INPUT_ADDR/ENA)
    * The closed driver reads all of these from the compiled shader; this
    * driver synthesizes the input mask in our compiler (see
    * lg1xx_compiler.c:lg1xx_nir_ps_input_mask).  Truth missing => keep the
    * hardcoded defaults above (byte-exact legacy).
    * LG1XX_FS_HEAD_LEGACY=1 bypasses the whole block (A/B rollback).
    * LG1XX_FS_HEAD_RAISE_ONLY=1 makes slot92 raise-only (CR-A-011 posture). */
   {
      const char *lg = getenv("LG1XX_FS_HEAD_LEGACY");
      const char *ro = getenv("LG1XX_FS_HEAD_RAISE_ONLY");

      if (!(lg && lg[0] && lg[0] != '0')) {
         uint32_t h = out->slots[LG1XX_SLOT_EVENT2_HEAD];
         const int raise_only = (ro && ro[0] && ro[0] != '0');

         if (in->fs_vgpr_decl) {
            uint32_t b1 = in->fs_vgpr_decl & 0xffu;
            if (!raise_only || b1 > ((h >> 8) & 0xffu))
               h = (h & ~0x0000ff00u) | (b1 << 8);
         } else if (in->fs_vgpr_floor) {
            /* GOV-0154 (option A): oracle / LG1XX_FS_BIN only (the ACO path
             * has fs_vgpr_decl != 0 and never reaches this branch).  The
             * injected closed body may use up to v102; declare the true
             * ceiling instead of the hardcoded 0x18. */
            h = (h & ~0x0000ff00u) | ((in->fs_vgpr_floor & 0xffu) << 8);
         }
         if (in->fs_sgpr_decl) {
            uint32_t b0 = in->fs_sgpr_decl & 0xffu;
            if (!raise_only || b0 > (h & 0xffu))
               h = (h & ~0x000000ffu) | b0;
         }
         out->slots[LG1XX_SLOT_EVENT2_HEAD] = h;

         /* slot96 = ADDR(low16) | ENA(high16).
          * CONSUMER DRAFT (env-gated, default off): with
          * LG1XX_FS_HEAD_FROM_CARRIERS=1 the low half comes from the ADDR
          * carrier (closed FS+0xf8 / R_0286D0) and the high half from ENA
          * (closed FS+0xf4 / R_0286CC).  Unset => historical ADDR := ENA. */
         {
            const char *ca = getenv("LG1XX_FS_HEAD_FROM_CARRIERS");
            uint32_t addr = (ca && ca[0] && ca[0] != '0' && in->fs_input_addr)
                               ? (in->fs_input_addr & 0xffffu)
                               : (in->fs_input_ena & 0xffffu);
            if (in->fs_input_ena || addr)
               out->slots[LG1XX_SLOT_EVENT2_EXTRA] =
                  addr | ((in->fs_input_ena & 0xffffu) << 16);
         }
      }
   }

   /* CR-A-006-L (2026-09-12; closed-corpus adjudication: SD-3 survives).
    * Closed prim=4 geometry DRAWs key slot96 on the VERTEX-ELEMENT count and
    * saturate at 2: element count 1 (attr 0/0, 119 corpus packets) is always
    * 0x00010001; element count >= 2 (attr 0/1..5/5, 146 corpus packets across
    * cull_AB / depth_AB / blend_AB / oracle_batch / glmark2 / attr3 / vbo
    * clients) is always 0x00020002.  Inside oracle_batch_0909_1752 the same
    * client flips 0x00010001 (14 packets, 0/0) to 0x00020002 (46 packets, 1/1)
    * with the element count as the only change.  This driver currently
    * synthesises slot96 from in->fs_input_ena and in->fs_input_addr (above),
    * which falls back to 0x00010001 for 271 of 276 observed >=2-element
    * packets.
    * ENV GATE, DEFAULT OFF -- LG1XX_SLOT96_FROM_ATTRS.  Unset, empty or a
    * leading '0' means OFF (lg1xx_env_truthy semantics) and the whole block is
    * skipped, so the shipped bytes are unchanged.  On means slot96 is written
    * from the element count: num_attrs < 2 gives 0x00010001, else 0x00020002.
    * Scope is the geometry DRAWs that go through this function; CLEAR keeps its
    * own writer in lg1xx_state.c and is untouched.  Precedence: the
    * LG1XX_TEST_SLOT96_VAL block below runs after this one, so it wins when
    * both gates are set. */
   if (lg1xx_test_env("LG1XX_SLOT96_FROM_ATTRS")) {
      out->slots[LG1XX_SLOT_EVENT2_EXTRA] =
         (in->num_attrs >= 2u) ? 0x00020002u : 0x00010001u;
   }

   /* CR-A-006-K 判别旋钮（env-gated；未设/空 = 逐字节不变）：
    * slot96 = spi_ps_input_addr | (spi_ps_input_ena << 16)（低半=ADDR/FS+0xf8，高半=ENA/FS+0xf4；[订正 A-372]，原文写反）。三档预登记臂：
    *   0x00010001（现行，PERSP_SAMPLE）/ 0x00020002（PERSP_CENTER，闭源几何主值）
    *   / 0x00030003（两模态并集）；亦可给 0x00010002 解耦两半、0x00200020 复刻闭源。
    * 覆盖范围 = 经本函数的几何 DRAW；CLEAR 走 lg1xx_state.c:355（不在本臂内）。 */
   {
      const char *s96 = getenv("LG1XX_TEST_SLOT96_VAL");
      if (s96 && s96[0])
         out->slots[LG1XX_SLOT_EVENT2_EXTRA] = (uint32_t)strtoul(s96, NULL, 0);
   }

   /* 顶点索引窗口 start/count → slot6/7/8（闭源 depth_AB 定谳，2026-09-09）：
    *   slot6 = slot7 = start ; slot8 = start + count - 1
    * 证据（tools/drm/capture/depth_AB/{nodepth,depth,depthnowrite}/，两次几何 DRAW）：
    *   DRAW#1 (glDrawArrays(0,3)): s6=0 s7=0 s8=2
    *   DRAW#2 (glDrawArrays(3,3)): s6=3 s7=3 s8=5
    * 交叉核对全部闭源捕获（298 个几何包）：s8 恒 = count-1（start=0 的 count 值
    * 3/6/0x24/0xa824 各档自洽），s6=s7=0 除 DRAW#2 的 3/3。
    * 修复的缺陷：旧代码只把 count 传给 emit_draw，丢掉 glDrawArrays 的 first，
    * 且非纹理路径 slot8 恒为 init 的 2 → (3,3) 被当成 (0,3)。
    * 零回归：start=0 时 s6=s7=0、s8=count-1（= 旧行为，count=3 时 2 不变）。
    * count==0（未给）时保持上面 textured 回退 / init 默认，不写。 */
   if (in->vertex_count) {
      out->slots[6] = in->start;
      out->slots[7] = in->start;
      out->slots[8] = in->start + in->vertex_count - 1;
   }

   /* slot69 码长派生 (H3): EVENT1_PARAM = ((code_bytes+20)<<16) | e1_param_lo
    * (low half = closed byte0/byte1, see the block above).
    * 覆盖上面的默认值。vs_code_size==0 (调用方未给) 时回落旧默认
    * (textured 0x00640401 / 非纹理 init 0x00480401) —— 单属性 computed VS
    * = 20dw(80B) -> 0x00640401, 与旧默认同值, 逐字节零变化; 2attr VS = 23dw
    * (92B) -> 0x00700401。 */
   if (in->vs_code_size)
      out->slots[LG1XX_SLOT_EVENT1_PARAM] =
         (((in->vs_code_size + 20) << 16) | e1_param_lo);

   /* slot93 码长派生: EVENT2_PARAM = ((code_bytes+20)<<16)|0x0202。
    * [2026-09-09] 调用方 lg1xx_context.c:2411 现恒传实际 FS 码长（与 VS 对称），
    * 故这里对**所有** DRAW 覆盖上面的固定默认（含纹理硬编码 0x00a40202 —— 那是
    * 为复刻路径 144B FS 校准的旧值，而我方 ACO 纹理 FS 已是 160B/200B）。
    * fs_code_size == 0（调用方未给）时回落上面的默认，零回归护栏。
    * 依据：全库 136 样本审计，闭源 slot93 恒 == 实际 FS 码长（32/44/132/144/184B），
    * 我方 15 例失配。详见 docs/50-历史/glmark2战役/深度清屏与cull-VS诊断-报告.md §3。 */
   /* slot93 byte1 = FS info.num_input_vgprs [closed FS+0x135] = weight(ADDR);
    * 0x02 is the legacy constant fallback (closed corpus byte1 in {0x02,0x04}).
    * byte0 stays 0x02; [31:16] stays the code-length field. */
   /* ⛔ F3-A 订正（对抗复核 verify-f3f4，2026-09-12）：上方
    * `LG1XX_FS_HEAD_LEGACY` 门只包住 slot92/slot96 块，byte1 改写落在门外
    * ⇒ 声明为「逐字节回滚」的 A/B 开关实际**不**回滚 slot93 byte1
    * （mask 0x301 ⇒ ps_input_vgprs=4 ⇒ slot93 得 …|0x0402，而回滚应为 …|0x0202）。
    * 此处把 byte1 也纳入同一门：LEGACY 置位时 byte1 回落常量 0x02。 */
   {
      const char *lg93 = getenv("LG1XX_FS_HEAD_LEGACY");
      const unsigned fs_b1_src =
         (lg93 && lg93[0] && lg93[0] != '0') ? 0u : in->fs_input_vgprs;
      if (in->fs_code_size || fs_b1_src) {
         unsigned fs_b1 = (fs_b1_src ? fs_b1_src : 0x02u) & 0xffu;
         uint32_t hi = in->fs_code_size
                          ? (uint32_t)((in->fs_code_size + 20) << 16)
                          : (out->slots[LG1XX_SLOT_EVENT2_PARAM] & 0xffff0000u);
         out->slots[LG1XX_SLOT_EVENT2_PARAM] = hi | (fs_b1 << 8) | 0x02u;
      }
   }

   /* Descriptor-table VAs (slots 76..115).
    *
    * [2026-09-08 第三批缺口修复] B/C/F 描述符偏移选择不仅看 LG1XX_MAP_X11 标志，
    * 还并入 in->textured：带纹理的通用 DRAW#2 在真机命令里不设 LG1XX_WITH_X11，
    * 但闭源渲染权威 (m0b_invivo_b / build_draw2_tex) 证明其 B/C 应指向 X11 偏移
    * (0x2c00/0x2b00)。故 textured draw 强制走 X11 B/C/F 偏移；非纹理 draw 仍按
    * x11 标志选 headless 偏移 (0x1800/0x1700/0x2000)，c2/a5/m0b byte-exact 回归
    * 不变。注意：这里只并给 apply_desc_table，不提升 x11 标志本身——自定义
    * viewport formula (line 276, 待验证) 仍只由 LG1XX_MAP_X11 控制，textured 的
    * 全屏 viewport 继续由 lg1xx_state_map_cb_surface 提供。 */
   if (in->arena_va)
      apply_desc_table(out, in->arena_va, x11 || in->textured);

   /* Shader program VAs (slots 70/71 = VS, 94/95 = FS). */
   lg1xx_draw_state_set_event_va(out, in->vs_va, in->fs_va);

   /* CB render surface + viewport/guardband/misc.
    *
    * [2026-09-07 主线真机二分定谳] headless 状态值（slot40/49=0、CB SRD 50/51=0、
    * viewport=0、slot20=0x20800000、slot31=-0.0）在 builder 容器中会毒死整段 IB
    * （含 DRAW#1），而闭源 X11 值稳定工作（builder与复刻容器差异事实表 §2/§3）。
    * 因此：只要绑定了真实渲染面（cbuf->base_va != 0），就无条件套用 §20-validated
    * surface patches（固定 inline 面 slot20=0x30800000、slot31=0xc3000000、misc
    * 24/25/38/40/49、渲染面 SRD 50/51、合法 viewport 116-119 + guardband 120-123），
    * 不再区分 headless/X11 —— headless 双 DRAW 的 DRAW#2 因此与 X11 值一致。
    *
    * 唯一仍产出 headless 值的情形 = 完全无渲染面（cbuf->base_va==0，纯空跑捕获
    * 复现，仅 a3 test_headless 用）。LG1XX_MAP_X11 的其余语义（desc-table B/C/F
    * offset 0x2c00/0x2b00/0x3400、自定义 viewport formula）仍由 x11 标志控制，
    * 本改动只解绑「状态槽值」这一组。 */
   if (in->cbuf && in->cbuf->base_va) {
      lg1xx_draw_state_set_x11_patches(out, in->cbuf->base_va);
      /* Surface-geometry slots (23/39/50/51/116-119) + MISC38/49 must derive
       * from the bound render surface, not stay at x11_patches' hardcoded
       * 256×256 (which clips a textured quad to 256 rows).  Same overlay order
       * as the clear path (lg1xx_state_map_apply_clear).  x11_patches' fixed
       * slot20/24/25/31/40 + guardband are left untouched below. */
      lg1xx_state_map_cb_surface(out, in->cbuf);
      if (lg1xx_size_derive_enabled()) {                  /* T-SIZE-DERIVE */
         out->slots[LG1XX_SLOT_VIEWPORT] = 0x0400ffffu;   /* T-SIZE-DERIVE: 闭源几何恒值 */
         out->slots[LG1XX_SLOT_CB_SIZE]  = 0x00040000u;   /* T-SIZE-DERIVE: 闭源几何恒值 */
      }                                                   /* T-SIZE-DERIVE */

      /* T-SLOT32-DERIVE: 闭源 slot32 = 视口精度打包（`st.w …,128 @0x180a4c`），
       * 800x600 实测 0x029d07ae、256² 为 0（`runs/scratch/RD/a1048/desktop-RT.txt`）。
       * 公式已在树内（lg1xx_recip2_slot32，T-SLOT-PARITY），但仅在
       * `LG1XX_SLOT_PARITY=1` 时经 lg1xx_state_map_cb_surface 发射；默认发射 0
       * ⇒ 非 256 面分叉。此处默认派生；256² 公式值 = 0 = 旧值 ⇒ 零回归。
       * `LG1XX_SLOT32_LEGACY=1` 回退旧 0（A/B）。 */
      if (!lg1xx_test_env("LG1XX_SLOT_PARITY")) {                    /* T-SLOT32-DERIVE */
         out->slots[LG1XX_SLOT_CB_BLEND_ALT32] =                     /* T-SLOT32-DERIVE */
            lg1xx_test_env("LG1XX_SLOT32_LEGACY")                    /* T-SLOT32-DERIVE */
               ? 0u                                                  /* T-SLOT32-DERIVE */
               : lg1xx_recip2_slot32(in->cbuf->width, in->cbuf->height); /* T-SLOT32-DERIVE */
      }                                                              /* T-SLOT32-DERIVE */

      /* T-FBP（离屏「全红」根因）：slot20 的**面类型/布局基值**。
       *
       * 闭源全仓规则（本树只读扫描 + phase22_closed_fbobasic_ref）：
       *   · **离屏/线性 RT → 0x20801000**：glmark2 desktop 的 800×600 / 210×210
       *     离屏几何包 = `0x20801100`（含 cull bit8）、`fbo_lab fbobasic` 离屏
       *     DRAW = `0x20801000`（闭源权威）；
       *   · **显示/瓦片面 → 0x30800000**：窗口几何包 = `0x30800000|0x100`。
       * 我方 DRAW#2 恒用 `0x30800000`（`set_x11_patches`）⇒ 离屏 RT 被按
       * **TILED4（4×4 瓦片、64 B/tile、tile 行距 4096 B）**布局写入；真机 BO
       * 快照与该模型**逐像素完全一致**（16384/16384），而采样/回读按线性解释
       * ⇒ 离屏三探针全落在清屏色上（"全红"）。
       *
       * `LG1XX_CB_OFFSCREEN_SURF=1`：离屏面基值 → `0x20801000`（闭源值）；
       * `LG1XX_CB_DISPLAY_LINEAR=1`：显示面基值 → `0x30801000`（保留 role 3、
       *   只置 bit12 = 线性）；`=2` → `0x20801000`（备选，无闭源样本）。
       * 两者默认关（逐字节零回归）。cull 位 bit7/bit8 由 `apply_rast` 先 OR 进
       * slot20，此处**只替换基值、保留 cull 位**。 */
      {
         uint32_t keep = out->slots[LG1XX_SLOT_RAST_CULL_BITS] &
                         (LG1XX_SLOT20_CULL_BACK | LG1XX_SLOT20_CULL_FRONT);
         uint32_t base = 0;
         const char *evd;

         /* T-H10-S20: 离屏 RT 面基值**默认** = 闭源值 0x20801000（显示面仍 0x30800000）。 */
         /* T-H10-S20: 真机定谳（窗口 13 档①）：fbo_lab fbobasic + READ_DETILE=1 +
          * T-H10-S20: FBO_CLEAR_OFFSCREEN=1 + CB_OFFSCREEN_SURF=1 ⇒ OFFSCREEN 三点逐点全对
          * T-H10-S20: (绿,蓝,红) ⇒ slot20 bit28 即写侧行序位（0x30800000=显示/自上而下；
          * T-H10-S20: 0x20801000=离屏/自下而上）。`LG1XX_CB_OFFSCREEN_SURF=0`（仅该字面量）
          * T-H10-S20: 显式回退旧值，供 A/B 与 rollback。 */
         {
            const char *s20ev = getenv("LG1XX_CB_OFFSCREEN_SURF"); /* T-H10-S20 */
            if (in->cbuf->is_offscreen && /* T-H10-S20 */
                !(s20ev && s20ev[0] == '0' && !s20ev[1])) /* T-H10-S20 */
               base = 0x20801000u; /* T-H10-S20 */
         } /* T-H10-S20 */
         evd = getenv("LG1XX_CB_DISPLAY_LINEAR");
         if (!in->cbuf->is_offscreen && evd && evd[0])
            base = (evd[0] == '2') ? 0x20801000u : 0x30801000u;
         /* T-PRESENT-LINEAR-CB-R3: 上屏面 → 显示面基值 + bit12=线性。
          * T-PRESENT-LINEAR-CB-R3: **不改 slot38**：行距必须 = BO 实际元素 stride
          * T-PRESENT-LINEAR-CB-R3: （PAD_256 下 = align(W,256)，由 T-CB-GEOM-ALIGN 提供），
          * T-PRESENT-LINEAR-CB-R3: 否则 HW 按 slot38=W 走带距 ⇒ BO 尾部 60 行不写（R86）。 */
         if (!in->cbuf->is_offscreen && lg1xx_test_env("LG1XX_PRESENT_LINEAR_CB")) /* T-PRESENT-LINEAR-CB-R3 */
            base = 0x30801000u; /* T-PRESENT-LINEAR-CB-R3 */
         if (base)
            out->slots[LG1XX_SLOT_RAST_CULL_BITS] = base | keep;
      }

      /* 纹理 quad (1 attr + 1 varying) 专有 slot21/22 = 0x01000000 (CB 高 32/
       * slice 数组)。真机定谳: texquad_x11 slot21/22 = 0x01000000 (带纹理) vs
       * m0b_invivo_b = 0 (const 三角形), 见真实TRIANGLES状态块捕获报告 §2/§4.2。
       * 非纹理 draw 保持 0 以维持 c2 byte-exact 回归。 */
      /* T-SLOT21-22-DERIVE: 闭源 slot21/22 = scissor 矩形 `(max<<16)|min`，
       * 源自 drawcall `+0x4e0/+0x4e2/+0x4dc/+0x4de`，各自 clamp 0x4000 ——
       * decomp `gsgpu_drawcall_set_pipe_state.c:738-760`（函数 ELF 0x17f3a8）。
       * 800x600 全屏几何 draw 实测 closed 0x03200000/0x02580000
       * （`runs/scratch/RD/a1048/desktop-RT.txt` slot21/22）。我方旧常量
       * 0x01000000 是 256x256 `texquad_x11` 捕获的残值 ⇒ 非 256 面分叉。
       * 现按绑定面 W/H 派生（= 全屏 scissor，clamp 0x4000）；**256² 派生值与
       * 旧常量逐字节相等 ⇒ 零回归**。`LG1XX_SLOT21_22_LEGACY=1` 回退旧值（A/B）。 */
      if (in->textured && !lg1xx_test_env("LG1XX_SLOT_PARITY")) {   /* T-SLOT21-22-DERIVE */
         if (lg1xx_test_env("LG1XX_SLOT21_22_LEGACY")) {            /* T-SLOT21-22-DERIVE */
            out->slots[LG1XX_SLOT_CB_BASE_HI] = 0x01000000u;        /* slot 21 */ /* T-SLOT21-22-DERIVE */
            out->slots[LG1XX_SLOT_CB_SLICE]   = 0x01000000u;        /* slot 22 */ /* T-SLOT21-22-DERIVE */
         } else {                                                   /* T-SLOT21-22-DERIVE */
            uint32_t sx = in->cbuf->width  ? in->cbuf->width  : 0x100u;   /* T-SLOT21-22-DERIVE */
            uint32_t sy = in->cbuf->height ? in->cbuf->height : 0x100u;   /* T-SLOT21-22-DERIVE */
            if (sx > 0x4000u) sx = 0x4000u;                         /* T-SLOT21-22-DERIVE */
            if (sy > 0x4000u) sy = 0x4000u;                         /* T-SLOT21-22-DERIVE */
            out->slots[LG1XX_SLOT_CB_BASE_HI] = sx << 16;           /* slot 21 */ /* T-SLOT21-22-DERIVE */
            out->slots[LG1XX_SLOT_CB_SLICE]   = sy << 16;           /* slot 22 */ /* T-SLOT21-22-DERIVE */
         }                                                          /* T-SLOT21-22-DERIVE */
      }                                                             /* T-SLOT21-22-DERIVE */
   }

   /* Custom viewport override (only meaningful in X11; formula 待验证). */
   if (in->viewport && x11) {
      uint32_t vp[4];
      lg1xx_state_map_viewport_floats(in->viewport, vp);
      for (i = 0; i < 4; i++)
         out->slots[LG1XX_SLOT_VIEWPORT_0 + i] = vp[i];
   }

   /* VBO SRD pointer (slot 84/85 -> VS s[8:9], SGPR doc §2.3 铁证).
    * If the caller gives an explicit SRD location, point at it; otherwise the
    * desc-table C-offset (set above) is already correct. */
   if (in->vbo_srd_va)
      lg1xx_draw_state_set_va(out, LG1XX_SLOT_DESC_C_LO, in->vbo_srd_va);

   /* Constant buffers -> user-data SGPR slots (VS 76+i / FS 100+i).
    * [待验证] exact slot index is shader-dependent. */
   for (i = 0; i < 2; i++) {
      const struct lg1xx_pipe_const *c = in->consts[i];
      if (c && c->base_va)
         lg1xx_state_map_set_user_data(out, c->shader, c->start_slot,
                                       c->base_va);
   }

   /* D2 判别旋钮 (env-gated, 默认未设 = 现行为逐字节不变):
    * LG1XX_TEST_IA_S45_ARENA=1 且 num_attrs>=2 时, 用户数据槽 80/81 (VS s[4:5])
    * = arena+0x2880。⚠ 更正(2026-09-12): 0x2880 是**我方自定偏移**, ⛔ 不是
    * 闭源锚 —— 闭源几何 draw 的该槽是 arena+0x3c80 族且逐 draw 变化, 所有
    * delta==0x2880 的捕获都是我方样本 (const-path/closed/FINDINGS.md); 本注释
    * 原写的「闭源 2attr 矩阵/常量区基址, v2 Q2 §2.3」无闭源捕获支持, 已撤回。
    * 本旋钮仅改写指针, 不向 arena 0x2880 写内容。1attr/clear 路径不受影响。
    * 放在 consts 之后, 避免被 set_user_data(shader=0, start_slot=4) 覆写。 */
   if (in->arena_va && in->num_attrs >= 2 && lg1xx_test_env("LG1XX_TEST_IA_S45_ARENA"))
      lg1xx_draw_state_set_va(out, LG1XX_SLOT_DESC_S45_LO,
                              in->arena_va + LG1XX_ARENA_DESC_OFF_S45);

   /* depth-stencil + rasterizer(cull) + blend：接线。
    * 顺序要点（两处基值都在本块之前设好）：
    *   - apply_rast 把剔除位 **OR 进 slot20**，slot20 的 CB 基值已由
    *     lg1xx_draw_state_init()（headless 0x20800000）或
    *     lg1xx_draw_state_set_x11_patches()（绑定渲染面 0x30800000）设好；
    *   - apply_blend 读改写 **slot40**（blend 控制字 + 颜色写掩码），其基值
    *     0x78000000 同样由 set_x11_patches() 先设（掩码 A,R,G,B 全开 + blend 关）。
    * 本块位于函数末尾，故 OR/读改写都不会作用到未初始化基值。
    * 禁用时 apply_dsa 保持控制字槽 0、apply_rast 一槽不写（回归护栏）；
    * apply_blend 在 blend 关时只重建掩码位，默认 colormask=0xf 恰为 0x78000000。
    * scissor 仍保持 no-op（本缺口范围外）。 */
   if (in->dsa)
      lg1xx_state_map_apply_dsa(out, in->dsa, in->zbuf);
   if (in->rast)
      lg1xx_state_map_apply_rast(out, in->rast);
   if (in->blend)
      lg1xx_state_map_apply_blend(out, in->blend);
   /* GOV-0363 (#3 per-RT blend): closed slots 41..47.  Gate off => the callee
    * returns immediately and no slot is touched (today's bytes exactly). */
   if (in->blend && in->blend->num_rts > 1)
      lg1xx_state_map_apply_rt_blend(out, in->blend);
   /* GOV-0364 (#4 per-RT CB SRD): closed slots 52..65.  Gate off => no-op. */
   if (in->rt_cbufs && in->rt_num > 1)
      lg1xx_state_map_apply_rt_cb_srd(out, in->rt_cbufs, in->rt_num);
   /* T-RT-NUM-BITS (env gate LG1XX_RT_NUM_BITS, default off): closed
    * slot20[18:16] = (nr_cbufs - 1) & 7, written on EVERY draw.
    *
    * Closed authority: FUN_ram_0027f3a8 @ELF 0x17f3a8 (set_pipe_state), decomp
    * lines 82-84:
    *     *(byte *)(param_1 + 0x52) =
    *          *(byte *)(param_1 + 0x52) & 200 |
    *          (*(char *)(param_2 + 0x627) != '\0') * (*(char *)(param_2 + 0x627) - 1U & 7);
    * `param_1 + 0x52` is byte 2 of slot 20, so the field is slot20[18:16] (the
    * mask 200 == 0xC8 keeps bits 7/6/3 of that byte); the later rewrite at
    * lines 102-105 (`... | uVar6 & 0xb07f`) PRESERVES it, and the driver's own
    * debug print at line 201 is
    *     *(ushort *)(param_1 + 0x52) & 7        <- the `& 7` self-proof
    * => a three-bit field holding nr_cbufs - 1, i.e. 0 whenever nr_cbufs <= 1.
    * The corpus agrees: every captured slot20 value has that byte == 0x80 or
    * 0xC0, so mrt_num == 0 throughout, because nr_cbufs == 1 in all 9097
    * closed DRAW packets (runs/scratch/mrt-closed-align/RESULT.md section 2).
    *
    * We never wrote these bits, so with two colour attachments we emitted
    * mrt_num = 0 where the closed driver emits 1.  This gate supplies it.
    *
    * Shape: OR-only (never clear-and-set the dword), so the cull bits
    * [7]/[8] and every other bit of slot20 are untouched; unconditional on
    * every draw, exactly like the closed writer (no nr_cbufs >= 2 test); and
    * `rt_num ? (rt_num - 1) & 7 : 0` mirrors the closed
    * `(nrt != 0) * ((nrt - 1) & 7)`, including nrt == 0 where a bare
    * `(rt_num - 1) & 7` would wrap to 7.
    * `in->rt_num` is nr_cbufs: lg1xx_context.c assigns it unconditionally on
    * every draw, and PIPE_MAX_COLOR_BUFS == 8 so the LG1XX_MAX_RT clamp never
    * bites.  Default off => this statement is not evaluated at all and slot20
    * keeps today's bytes. */
   /* RECON-SRC-DEFAULTS (frozen #27): default ON; explicit "0"/false => OFF. */
   if (debug_get_bool_option("LG1XX_RT_NUM_BITS", true) && in->rt_num) /* T-RT-NUM-BITS */
      out->slots[LG1XX_SLOT_RAST_CULL_BITS] |= /* T-RT-NUM-BITS */
         (uint32_t)((in->rt_num - 1u) & 7u) << 16; /* T-RT-NUM-BITS */
   (void)in->scissor;
}

void
lg1xx_state_map_zbuf_srd(const struct lg1xx_pipe_fb_zbuf *zb, uint32_t out_srd[2])
{
   /* 深度面 2-dword 内联描述符 (slot 66/67)，与 CB slot 50/51 同构：
    *   srd[0] = base_lo ;  srd[1] = (surface_info<<16) | base_hi
    * surface_info = 0x2500 (D24)。Z16/Z32F 码待捕获。 */
   out_srd[0] = (uint32_t)(zb->base_va & 0xffffffffu);
   out_srd[1] = ((uint32_t)(zb->base_va >> 32) & LG1XX_ZBUF_SRD_BASEHI_MASK)
                | zb->srd_format;
}

void
lg1xx_state_map_apply_dsa(struct lg1xx_draw_state *out,
                          const struct lg1xx_pipe_depth_stencil *dsa,
                          const struct lg1xx_pipe_fb_zbuf *zbuf)
{
   /* 槽号定谳：34 = DB 控制字 (Z_ENABLE|Z_WRITE|Z_FUNC[4:2])、66/67 = 深度面
    * 2-dword 内联 SRD（深度槽位-离线解码；槽位再经 depth_AB 真机三档 A/B 定谳）。
    *
    * depth_AB 真机捕获（tools/drm/capture/depth_AB/，闭源栈；几何 DRAW 逐 dword
    * 复核过）：
    *   nodepth       附件绑定 + glDisable(GL_DEPTH_TEST)  slot34=0x00000000  slot66/67=0x02110000/0x25000001
    *   depth         LEQUAL + 写                          slot34=0x0000000f  slot66/67 同值
    *   depthnowrite  LEQUAL + 不写                        slot34=0x0000000d  slot66/67 同值
    * → 两个门互相独立（旧实现把 SRD 也挂在 depth_enabled 上是错的）：
    *   (a) 控制字 slot34 只在 depth_enabled 时写；
    *   (b) 深度面 SRD slot66/67 只要 zbuf->base_va 非 0 就写，与 depth_enabled 无关
    *       （「SRD 随深度附件绑定出现」，desktop 无深度写但绑定附件时同样有）。
    * 位义不要交换：0x0d = bit0(Z_ENABLE) | Z_FUNC[4:2]=3(LEQUAL)，0x0f 再加
    * bit1(Z_WRITE)，与 LG1XX_DB_CTRL_* 宏一致。
    *
    * 零回归护栏：zbuf==NULL 或 base_va==0 时不写任何深度槽（clear / 纹理 quad /
    * m3q / 3attr normal 等未绑定深度面的路径 128 槽字节逐字节不变）。 */
   if (dsa && dsa->depth_enabled) {
      out->slots[LG1XX_SLOT_DB_CONTROL] =
            LG1XX_DB_CTRL_Z_ENABLE
          | (dsa->depth_writemask ? LG1XX_DB_CTRL_Z_WRITE : 0u)
          | LG1XX_DB_CTRL_ZFUNC(dsa->depth_func);
   }

   if (zbuf && zbuf->base_va) {
      uint32_t zsrd[2];
      lg1xx_state_map_zbuf_srd(zbuf, zsrd);
      out->slots[LG1XX_SLOT_DB_DEPTH_VA_LO] = zsrd[0];
      out->slots[LG1XX_SLOT_DB_DEPTH_VA_HI] = zsrd[1];
   }
}

void
lg1xx_state_map_apply_rast(struct lg1xx_draw_state *out,
                           const struct lg1xx_pipe_rasterizer *rast)
{
   /* cull 位 = **slot 20**（真机 W2 三档定谳；旧假说 26/28 三档恒 0，已证伪）：
    *   nocull 0x30800000 / cull 0x30800100 (bit8=CULL_BACK) /
    *   cullfront 0x30800080 (bit7=CULL_FRONT)，无独立 enable 位。
    *
    * ⚠ slot20 同时是 CB 基址（LG1XX_SLOT_CB_BASE_LO）：基值在 apply 链更早处已设
    * 好 —— lg1xx_draw_state_init() 给 headless 0x20800000，
    * lg1xx_draw_state_set_x11_patches() 给绑定渲染面 0x30800000；本函数只 **OR**
    * 剔除位，绝不覆盖（覆盖 = 打飞 CB 基址 → 野 VA，红线 3）。clear/present DRAW
    * 走 lg1xx_draw_state_build_draw1()（slot20=0x00c01001）且不经本函数，故
    * 三档捕获里 clear DRAW 的 slot20 不变。
    *
    * 禁用护栏：cull_face==NONE（或 rast==NULL）时**一槽不写**，slot20 保持基值。
    * front_ccw：三档捕获均为默认 CCW(TRUE)；CW 组合未真机验证（glCullFace 直接
    * 指定剔除面、与绕序无关，故先按 face 直编码，待补捕获，不臆造）。 */
   if (!rast || rast->cull_face == LG1XX_FACE_NONE)
      return;

   if (rast->cull_face & LG1XX_FACE_BACK)
      out->slots[LG1XX_SLOT_RAST_CULL_BITS] |= LG1XX_SLOT20_CULL_BACK;
   if (rast->cull_face & LG1XX_FACE_FRONT)
      out->slots[LG1XX_SLOT_RAST_CULL_BITS] |= LG1XX_SLOT20_CULL_FRONT;

   (void)rast->front_ccw;   /* [待捕获] CW 组合未验证；face 直编码不含绕序 */
}

bool
lg1xx_blend_is_identity(const struct lg1xx_pipe_blend *blend)
{
   /* 「逻辑恒等」= 硬件结果与直写 src 相同：rgb/alpha 都 (func=ADD, src=ONE,
    * dst=ZERO) 且 logicop 关闭。GL 允许 glEnable(GL_BLEND) 配
    * glBlendFunc(GL_ONE, GL_ZERO)（语义等同关混合），此时写槽是纯风险。 */
   if (!blend)
      return true;
   if (blend->logicop_enable)
      return false;
   return blend->rgb_func == LG1XX_BLEND_ADD &&
          blend->rgb_src_factor == LG1XX_BLENDFACTOR_ONE &&
          blend->rgb_dst_factor == LG1XX_BLENDFACTOR_ZERO &&
          blend->alpha_func == LG1XX_BLEND_ADD &&
          blend->alpha_src_factor == LG1XX_BLENDFACTOR_ONE &&
          blend->alpha_dst_factor == LG1XX_BLENDFACTOR_ZERO;
}

/* gallium PIPE_BLENDFACTOR_x → LG110 slot40 factor 码。
 * 定谳子集（W-B1/W-B2）：ZERO=0、ONE=1、SRC_ALPHA=3、ONE_MINUS_SRC_ALPHA=19
 * （= 16|3，字段内 bit4 为 ONE_MINUS 标志）。其余组合**未捕获** → 返回 false，
 * 调用方按「该组恒等」回落（不臆造；待捕获清单见报告 §B.5）。 */
static bool
lg1xx_blend_factor_encode(unsigned factor, uint32_t *out)
{
   switch (factor) {
   case LG1XX_BLENDFACTOR_ZERO:
      *out = LG1XX_SLOT40_FACTOR_ZERO;
      return true;
   case LG1XX_BLENDFACTOR_ONE:
      *out = LG1XX_SLOT40_FACTOR_ONE;
      return true;
   case LG1XX_BLENDFACTOR_SRC_ALPHA:
      *out = LG1XX_SLOT40_FACTOR_SRC_ALPHA;
      return true;
   case LG1XX_BLENDFACTOR_INV_SRC_ALPHA:
      *out = LG1XX_SLOT40_FACTOR_ONE_MINUS_BIT | LG1XX_SLOT40_FACTOR_SRC_ALPHA;
      return true;
   default:
      *out = 0;
      return false;
   }
}

/* gallium PIPE_BLEND_x → slot40 comb fcn 码。仅 ADD=0 定谳；
 * SUBTRACT/REVERSE_SUBTRACT/MIN/MAX 未捕获 → false（回落 ADD + 恒等 factor）。 */
static bool
lg1xx_blend_comb_encode(unsigned func, uint32_t *out)
{
   if (func == LG1XX_BLEND_ADD) {
      *out = LG1XX_SLOT40_COMB_ADD;
      return true;
   }
   *out = LG1XX_SLOT40_COMB_ADD;
   return false;
}

void
lg1xx_state_map_apply_blend(struct lg1xx_draw_state *out,
                            const struct lg1xx_pipe_blend *blend)
{
   uint32_t mask_bits, v;
   bool enable;

   /* 槽号 = **slot 40**（真机 W-B1/W-B2 五档定谳，推翻旧假说 36/37）：
    *   noblend 0x78000000 / blendalpha 0x7cc62631 / blendone 0x78420211 /
    *   blendmask 0x44c62631。slot40 = CB blend 控制字 + 颜色写掩码，
    *   0x78000000 = blend 关 + 掩码 A,R,G,B 全开（**不是**宽度编码）。
    * 位域/编码见 lg1xx_state.h 的 LG1XX_SLOT40_* 宏。
    *
    * 护栏与顺序：
    *   (a) blend==NULL → 一槽不写（保持 lg1xx_state.c 的既有基值）；
    *   (b) 掩码位始终构造（bit30=A、bits[29:27]=R/G/B）；
    *   (c) blend_enable && !逻辑恒等 才填 enable/comb/factors；
    *   (d) 未捕获的 factor/comb → 该组恒等回落（ADD/ONE/ZERO），不臆造。
    * 本函数在 lg1xx_state_map_apply 末尾调用，slot40 基值已由更早的
    * lg1xx_draw_state_set_x11_patches()（0x78000000）设好，故采用
    * 「清本函数负责位 + 重建」的读改写，保留任何其它既有位。 */
   if (!blend)
      return;

   /* 颜色写掩码（始终构造）。⚠ RGB 在 bits[29:27] 内的位序待捕获确认。 */
   mask_bits = (blend->colormask & LG1XX_COLORMASK_A ? LG1XX_SLOT40_MASK_A : 0u)
             | (blend->colormask & LG1XX_COLORMASK_R ? LG1XX_SLOT40_MASK_R : 0u)
             | (blend->colormask & LG1XX_COLORMASK_G ? LG1XX_SLOT40_MASK_G : 0u)
             | (blend->colormask & LG1XX_COLORMASK_B ? LG1XX_SLOT40_MASK_B : 0u);

   enable = blend->blend_enable && !lg1xx_blend_is_identity(blend);

   v = out->slots[LG1XX_SLOT_CB_BLEND_CTRL];
   v &= ~(LG1XX_SLOT40_MASK_ALL | LG1XX_SLOT40_BLEND_ALL);
   v |= mask_bits;

   if (enable) {
      uint32_t comb, csrc, cdst, acomb, asrc, adst;
      bool rgb_ok, alpha_ok;

      rgb_ok = lg1xx_blend_comb_encode(blend->rgb_func, &comb)
             & lg1xx_blend_factor_encode(blend->rgb_src_factor, &csrc)
             & lg1xx_blend_factor_encode(blend->rgb_dst_factor, &cdst);
      if (!rgb_ok) {
         /* 未捕获 → rgb 组恒等（ADD + ONE/ZERO = 不混合），不臆造。 */
         comb = LG1XX_SLOT40_COMB_ADD;
         csrc = LG1XX_SLOT40_FACTOR_ONE;
         cdst = LG1XX_SLOT40_FACTOR_ZERO;
      }

      alpha_ok = lg1xx_blend_comb_encode(blend->alpha_func, &acomb)
               & lg1xx_blend_factor_encode(blend->alpha_src_factor, &asrc)
               & lg1xx_blend_factor_encode(blend->alpha_dst_factor, &adst);
      if (!alpha_ok) {
         acomb = LG1XX_SLOT40_COMB_ADD;
         asrc = LG1XX_SLOT40_FACTOR_ONE;
         adst = LG1XX_SLOT40_FACTOR_ZERO;
      }

      v |= LG1XX_SLOT40_BLEND_ENABLE
         | LG1XX_SLOT40_COMB(comb)
         | LG1XX_SLOT40_CSRC(csrc) | LG1XX_SLOT40_CDST(cdst)
         | LG1XX_SLOT40_ACOMB(acomb)
         | LG1XX_SLOT40_ASRC(asrc) | LG1XX_SLOT40_ADST(adst);
   }

   out->slots[LG1XX_SLOT_CB_BLEND_CTRL] = v;

   /* 未接线（本驱动不支持 / 未捕获）：logicop、MRT 独立混合、A2C/A2O。
    * 保留 (void) 以标注它们是**已知未消费**而非遗漏。 */
   (void)blend->logicop_func;
   (void)blend->independent_blend_enable;
   (void)blend->max_rt;
   (void)blend->alpha_to_coverage;
   (void)blend->alpha_to_one;
}

/* GOV-0363 (#3 per-RT blend, env gate LG1XX_RT_BLEND_SLOTS, default off).
 * Closed authority: FUN_ram_0027f3a8 @ELF 0x17f3a8, L381-427 of the decomp —
 *   slot(40+i) = ((const uint32_t *)prepacked)[i+1]   for i = 0..7
 * plus the L419-426 cleanup that clears bit0 (blend_enable) for RTs whose
 * alpha pair is the no-op pair and whose format cannot blend.  Word layout is
 * identical to slot 40, so the RT0 field macros/encoders are reused verbatim.
 * Early return when the gate is off => slots 41..47 keep the state struct's
 * zero-init, i.e. every emitted IB byte is unchanged. */
static void
lg1xx_state_map_apply_rt_blend(struct lg1xx_draw_state *out,
                               const struct lg1xx_pipe_blend *blend)
{
   unsigned i, n;

   if (!lg1xx_test_env("LG1XX_RT_BLEND_SLOTS")) /* GOV-0363 */
      return;

   n = blend->num_rts;
   if (n > LG1XX_MAX_RT)
      n = LG1XX_MAX_RT;
   for (i = 1; i < n; i++) {
      const struct lg1xx_pipe_rt_blend *rt = &blend->rt[i];
      uint32_t v;

      v = (rt->colormask & LG1XX_COLORMASK_A ? LG1XX_SLOT40_MASK_A : 0u)
        | (rt->colormask & LG1XX_COLORMASK_R ? LG1XX_SLOT40_MASK_R : 0u)
        | (rt->colormask & LG1XX_COLORMASK_G ? LG1XX_SLOT40_MASK_G : 0u)
        | (rt->colormask & LG1XX_COLORMASK_B ? LG1XX_SLOT40_MASK_B : 0u);

      if (rt->blend_enable &&
          !(rt->rgb_func == LG1XX_BLEND_ADD &&
            rt->rgb_src_factor == LG1XX_BLENDFACTOR_ONE &&
            rt->rgb_dst_factor == LG1XX_BLENDFACTOR_ZERO &&
            rt->alpha_func == LG1XX_BLEND_ADD &&
            rt->alpha_src_factor == LG1XX_BLENDFACTOR_ONE &&
            rt->alpha_dst_factor == LG1XX_BLENDFACTOR_ZERO)) {
         uint32_t comb, csrc, cdst, acomb, asrc, adst;

         /* Uncaptured factor/comb falls back to the group identity (ADD /
          * ONE / ZERO), exactly as the RT0 path does — no invention. */
         if (!(lg1xx_blend_comb_encode(rt->rgb_func, &comb) &
               lg1xx_blend_factor_encode(rt->rgb_src_factor, &csrc) &
               lg1xx_blend_factor_encode(rt->rgb_dst_factor, &cdst))) {
            comb = LG1XX_SLOT40_COMB_ADD;
            csrc = LG1XX_SLOT40_FACTOR_ONE;
            cdst = LG1XX_SLOT40_FACTOR_ZERO;
         }
         if (!(lg1xx_blend_comb_encode(rt->alpha_func, &acomb) &
               lg1xx_blend_factor_encode(rt->alpha_src_factor, &asrc) &
               lg1xx_blend_factor_encode(rt->alpha_dst_factor, &adst))) {
            acomb = LG1XX_SLOT40_COMB_ADD;
            asrc = LG1XX_SLOT40_FACTOR_ONE;
            adst = LG1XX_SLOT40_FACTOR_ZERO;
         }
         v |= LG1XX_SLOT40_BLEND_ENABLE
            | LG1XX_SLOT40_COMB(comb)
            | LG1XX_SLOT40_CSRC(csrc) | LG1XX_SLOT40_CDST(cdst)
            | LG1XX_SLOT40_ACOMB(acomb)
            | LG1XX_SLOT40_ASRC(asrc) | LG1XX_SLOT40_ADST(adst);
      }
      out->slots[LG1XX_SLOT_CB_BLEND_CTRL + i] = v; /* slot 40+i = 41..47 */
   }
}

/* GOV-0364 (#4 per-RT CB SRD, env gate LG1XX_RT_CB_SRD_SLOTS, default off).
 * Closed authority: FUN_ram_0027f3a8 @ELF 0x17f3a8, L563-613 of the decomp —
 *   for (i = 0; i < *(u8*)(fb+0x627) -- nr_cbufs; i++)
 *     8-byte pair at state+0xc8+8*i  (= slot 50+2i / 51+2i)
 *       dword0 = base_lo ;  dword1 = (base_hi & 0xf) | (data/num-format << 16)
 * which is exactly lg1xx_state_map_cb_srd()'s dword1 shape (0x00c60001 /
 * 0x00e40001).  i = 0 is RT0 and is ALREADY emitted by
 * lg1xx_state_map_cb_surface(), so this writer produces i >= 1 only and the
 * gate-on delta is exactly slots 52..65.  An unbound RT (base_va == 0) is
 * skipped, matching the closed `cbufs[i] == NULL` arm (L566/570).  Early
 * return when the gate is off => nothing touched. */
static void
lg1xx_state_map_apply_rt_cb_srd(struct lg1xx_draw_state *out,
                                const struct lg1xx_pipe_fb_cbuf *rt,
                                unsigned n)
{
   unsigned i;

   if (!lg1xx_test_env("LG1XX_RT_CB_SRD_SLOTS")) /* GOV-0364 */
      return;

   if (n > LG1XX_MAX_RT)
      n = LG1XX_MAX_RT;
   for (i = 1; i < n; i++) {
      uint32_t srd[2];

      if (!rt[i].base_va)
         continue;
      lg1xx_state_map_cb_srd(&rt[i], srd);
      out->slots[LG1XX_SLOT_CB_SRD_LO + 2 * i] = srd[0]; /* slot 50+2i */
      out->slots[LG1XX_SLOT_CB_SRD_HI + 2 * i] = srd[1]; /* slot 51+2i */
   }
}

/* ------------------------------------------------------------------ *
 * A5 clear (RE-D §5): clear colour -> FS user data, target surface -> *
 * CB SRD + inline surface + fullscreen viewport/guardband.           *
 * ------------------------------------------------------------------ */

const uint32_t lg1xx_clear_fs_text[LG1XX_CLEAR_FS_NUM_DWORDS] = {
   0xd8010003,  /* v_mov v3,s0  (R <- slot 100) */
   0xd8010102,  /* v_mov v2,s1  (G <- slot 101) */
   0xd8010201,  /* v_mov v1,s2  (B <- slot 102) */
   0xd8010300,  /* v_mov v0,s3  (A <- slot 103) */
   0xf000180f,  /* exp MRT0 en=15 (4 components) */
   0x00010203,  /* exp word1: comp0=R<-v3, G<-v2, B<-v1, A<-v0 (h16 routing) */
   0xe0000001,  /* s_endpgm */
};

/* DRAW#1 inline textured-quad VS (32 dw).  Position = h13 (vid + s5 fullscreen
 * rect), PARAM0 = inline UV (vid0->(0,0) vid1->(1,0) vid2->(0,1)) instead of the
 * clear colour.  Register footprint = v0..v3 + s4/s5/s6 (== h13, so the
 * byte-verified DRAW#1 EVENT config stays valid).  Byte-verified against
 * lg1xx_encoder.c in tools/isa/e7/test_e7.cpp Part C. */
const uint32_t lg1xx_draw1_vs_tex[LG1XX_DRAW1_VS_TEX_NUM_DWORDS] = {
   /* -- position (h13 semantic, register-relocated) -- */
   0xd8010501,  /* v_mov v1, s5            ; v1 = {w:h} */
   0xd8010403,  /* v_mov v3, s4            ; v3 = 0 (false value) */
   0xe80ca001,  /* v_cmp_eq_u32 s[0:1], v0, 1  ; vcc = (vid==1) */
   0x00008100,
   0xe8100009,  /* v_cndmask v2, v3, v1, vcc   ; v2 = (vid==1)? s5 : 0 */
   0x02000103,
   0xe8111008,  /* v_ashrrev_i32 v2, 16, v2    ; v2 = width */
   0x02000290,
   0xe8145001,  /* v_cvt_f32_i32 v2, v2        ; v2 = width float */
   0x02000002,
   0xd8019001,  /* v_mov v1, 16               ; v1 = 16 (height int) */
   0xe8145001,  /* v_cvt_f32_i32 v1, v1        ; v1 = 16.0 */
   0x01000001,
   0xd8010603,  /* v_mov v3, s6               ; v3 = 1.0 */
   0xf00008cf,  /* exp pos0 (done)            ; (height, width, 1.0, 1.0) */
   0x03030201,  /* src0=v1 src1=v2 src2=v3 src3=v3 */
   0xe000000c,  /* s_waitcnt */
   /* -- PARAM0 = inline UV -- */
   0xd8018001,  /* v_mov v1, 0                ; u false = 0.0 */
   0xe80ca001,  /* v_cmp_eq_u32 s[0:1], v0, 1  ; vcc = (vid==1) */
   0x00008100,
   0xe8100009,  /* v_cndmask v1, v1, v3, vcc   ; u = (vid==1)? 1.0 : 0.0 */
   0x01000301,
   0xd8018002,  /* v_mov v2, 0                ; v false = 0.0 */
   0xe80ca001,  /* v_cmp_eq_u32 s[0:1], v0, 2  ; vcc = (vid==2) */
   0x00008200,
   0xe8100009,  /* v_cndmask v2, v2, v3, vcc   ; v = (vid==2)? 1.0 : 0.0 */
   0x02000302,
    0xd801f204,  /* v_mov v4, 1.0              ; w = 1.0  ★T-V0-CLOBBER-FIX：原 0xd801f200(v_mov v0,1.0) 把硬件顶点索引寄存器 v0
                  * 写成 1.0f；VGPR 跨 draw 不复位 ⇒ 下一次几何 draw 的 v_add v7,v0,s10
                  * 读到 1.0f ⇒ 取指地址 = SRD.base + stride×0x3F800000，与实测 fault
                  * VA(0x6f40a0000 = 0x1000a0000 + 24×0x3F800000) 逐位吻合。改用 v4。 */
   0xd8018003,  /* v_mov v3, 0                ; z = 0.0 */
   0xf000020f,  /* exp param0                 ; (u, v, 0, 1.0) */
    0x04030201,  /* src0=v1(u) src1=v2(v) src2=v3(0) src3=v4(1.0) —— T-V0-CLOBBER-FIX （原 src3=v0） */
   0xe0000001,  /* s_endpgm */
};

/* DRAW#1 inline textured-quad FS (14 dw) — v_interp_mov 变体（并行假说）。
 *
 * 闭源 fs_text.bin 用 v_interp_p1/p2 (0xDC/0xDD 重心坐标真插值) 读 param0 的 UV；
 * 本变体换成 v_interp_mov (0xDE, slot=2=p0) —— h14 内联 varying 的 raw 读法
 * (lg1xx_draw1_fs[] 逐字实证 de000200/de010201/...)。保留闭源 fs_text.bin 的
 * SRD 装载 + MIMG + exp 语义：
 *   - s_load_dwordx8 s[8:15],s[6:7],0    (image SRD 内容 → s[8:15])
 *   - s_load_dwordx4 s[0:3],s[6:7],0x30  (sampler SRD 内容 → s[0:3])
 *   - v_interp_mov v2,p0,attr0.x / v3,p0,attr0.y (2 分量 UV, raw 读)
 *   - image_sample word1=0x00080002 (vaddr=v2 coords, vdata=v0 result,
 *     srsrc=s8, ssamp=s0) —— 结果 RGBA 落 v0..v3
 *   - exp mrt0 (done+vm) src v0..v3
 * 去掉 exec/WQM 序言 + 4×image_sample（point filter 不需导数），故 14 dw（vs 36）。
 * 与 DRAW#2 的 lg1xx_draw2_fs_tex（fs_text.bin 逐字 36 dw）不再相同——DRAW#2
 * 路径不动。 */
const uint32_t lg1xx_draw1_fs_tex[LG1XX_DRAW1_FS_TEX_NUM_DWORDS] = {
   0xd400097c,  /* s_mov_b32 m0, s9                  (interp 参数基址; s9=slot109=0) */
   0xc9080603,  /* s_load_dwordx8 s[8:15], s[6:7], 0 (image SRD 内容 → s[8:15]) */
   0x00000000,  /*   imm 0 */
   0xc9000602,  /* s_load_dwordx4 s[0:3], s[6:7], 0x30 (sampler SRD 内容 → s[0:3]) */
   0x00000030,  /*   imm 0x30 */
   0xde000202,  /* v_interp_mov v2, p0, attr0.x      (u; slot=2=p0, h14 同款) */
   0xde010203,  /* v_interp_mov v3, p0, attr0.y      (v) */
   0xe000000c,  /* s_waitcnt                         (等 s_load SRD + interp) */
   0xf4800f00,  /* image_sample word0 (op 0x20 SI, dmask F) */
   0x00080002,  /*   word1: vaddr=v2 srsrc=s8 ssamp=s0 */
   0xe000000c,  /* s_waitcnt                         (等 image_sample 结果) */
   0xf000180f,  /* exp mrt0 (done+vm) en=15 */
   0x03020100,  /*   exp src v0..v3 (R,G,B,A) */
   0xe0000001,  /* s_endpgm */
};

/* DRAW#1 MUBUF-format texture-sampling FS (26 dw) — 并行假说路径
 * (LG1XX_DRAW1_TEX_MUBUF=1)。与 lg1xx_draw1_fs_tex（MIMG image_sample）的唯一
 * 差异在采样指令与 SRD：
 *   - s_load 只载一份 4-dword 缓冲 SRD 内容 s[0:3] ← s[6:7]=slot106/107（VBO SRD
 *     同布局：{base_lo, base_hi|stride<<16, num_records, format}），非 image+sampler
 *     两份 SRD。
 *   - 采样 = buffer_load_format_xyzw（MUBUF opcode 0x03，GCN VI 编号，与已验证的
 *     顶点取指 buffer_load_format 同族）。vdata=v2 为「纹素线性索引」=v*256+u
 *     （stride=4 字节/纹素，structured index×stride 寻址，与 VBO 顶点取指一致），
 *     srsrc=s[0:3]，结果 RGBA 落 v2..v5。
 *   - interp 仍 v_interp_mov（slot=2=p0）——A/B 只换采样指令与 SRD，其余逐字。
 * UV→索引：u*255/v*255（浮点）→ cvt_i32_f32（截断，[0,255]）→ v<<8 | u。
 * 由 tools/isa/e7/test_e7.cpp 的 emit_fs_tex_mubuf_enc 逐指令交叉验证。 */
const uint32_t lg1xx_draw1_fs_tex_mubuf[LG1XX_DRAW1_FS_TEX_MUBUF_NUM_DWORDS] = {
   0xd400097c,  /* s_mov_b32 m0, s9                       (interp 参数基址) */
   0xc9000602,  /* s_load_dwordx4 s[0:3], s[6:7], 0x00    (buffer SRD 内容) */
   0x00000000,  /*   imm 0 */
   0xde000202,  /* v_interp_mov v2, p0, attr0.x           (u; slot=2=p0) */
   0xde010203,  /* v_interp_mov v3, p0, attr0.y           (v) */
   0xd400ff04,  /* s_mov_b32 s4, 255.0                    (物化: VOP3 无 32 位字面量) */
   0x437f0000,  /*   255.0f */
   0xe8105001,  /* v_mul_f32 v2, v2, s4                   (u*255) */
   0x02000402,
   0xe8105001,  /* v_mul_f32 v3, v3, s4                   (v*255) */
   0x03000403,
   0xe8148001,  /* v_cvt_i32_f32 v2, v2                   (u_int) */
   0x02000002,
   0xe8148001,  /* v_cvt_i32_f32 v3, v3                   (v_int) */
   0x03000003,
   0xe8112008,  /* v_lshlrev_b32 v3, 8, v3                (v_int << 8) */
   0x03000388,
   0xe8119009,  /* v_add_u32 v2, v2, v3                   (index = u | v<<8) */
   0x02000302,
   0xe000000c,  /* s_waitcnt                             (等 s_load SRD) */
   0xf8200003,  /* buffer_load_format_xyzw v2, s[0:3], 0  (opcode 0x03, format flag 0x20) */
   0x80000202,  /*   word1: vdata=v2 srsrc=s0 VADDR=v2 (纹素线性索引在 v2, 非 v0) */
   0xe000000c,  /* s_waitcnt                             (等 buffer_load 结果) */
   0xf000180f,  /* exp mrt0 (done+vm) en=15 */
   0x05040302,  /*   exp src v2..v5 (R,G,B,A) */
   0xe0000001,  /* s_endpgm */
};

/* DRAW#2 textured-quad VS (20 dw) — 闭源 textured_closed/vs_text.bin 逐字。
 * 真实顶点取指：s_load_dwordx4 载 VBO SRD(s[0:3] ← s[8:9]=slot84/85) →
 * v_add_u32 v0,v0,s10(顶点 id + offset, s10=slot86=0) → buffer_load_format
 * (opcode=0x01 XY 两分量) → exp pos0(done=1) → s_waitcnt expcnt(0)（双 export
 * 之间, 根因 C）→ v_mad uv=pos*0.5+0.5 → exp param0 → s_endpgm。
 * 与 DRAW#1 内联 VS 的区别：真实 buffer_load 顶点取指 + 双 export 间 waitcnt。 */
const uint32_t lg1xx_draw2_vs_tex[LG1XX_DRAW2_VS_TEX_NUM_DWORDS] = {
   0xc9000802,  /* s_load_dwordx4 s[0:3], s[8:9], 0   ; 载 VBO SRD */
   0x00000000,  /*   imm 0 */
   0xe8119081,  /* v_add_u32 v0, v0, s10              ; 顶点 id + offset */
   0x00000a00,  /*   v_add_u32 imm */
   0xd801f202,  /* v_mov_b32 v2, 1.0                  ; (inline 0xF2=1.0) */
   0xd8018003,  /* v_mov_b32 v3, 0                    ; (inline 0x80=0.0) */
   0xe000000c,  /* s_waitcnt                          ; 等 SRD */
   0xf8200001,  /* buffer_load_format v0, s[0:3], 0   ; 顶点取指 opcode=0x01 */
   0x80000000,  /*   buffer_load imm */
   0xe000000c,  /* s_waitcnt                          ; 等顶点数据 */
   0xf00008cf,  /* exp pos0 (done=1) */
   0x02030100,  /*   exp pos0 src */
   0xe000000c,  /* s_waitcnt expcnt(0)   ★ 双 export 之间 waitcnt（根因 C） */
   0xe81c1001,  /* v_mad uv.x = pos.x*0.5+0.5         ; inline 0xF0=0.5 */
   0x00f0f000,  /*   v_mad imm */
   0xe81c1001,  /* v_mad uv.y */
   0x01f0f001,  /*   v_mad imm */
   0xf000020f,  /* exp param0 (v_uv) */
   0x00000100,  /*   exp param0 src */
   0xe0000001,  /* s_endpgm */
};

/* A/B-1 判别 VS：固定位置导出（无 buffer_load 顶点取指）。与
 * lg1xx_draw2_vs_tex 的区别：位置由顶点 id v0 内联选择（6 顶点全屏 quad NDC
 * 坐标），不去 buffer_load 取 VBO。UV 仍 v_mad uv=pos*0.5+0.5。寄存器足迹
 * 仍 v0..v3（≤ 闭源），event1 param 0x00640401 不变。exp pos0 字节 0xf00008cf
 * 与闭源逐字一致。由 tools/isa/lg1xx_encoder.c 逐指令编码。 */
const uint32_t lg1xx_draw2_vs_fixed[LG1XX_DRAW2_VS_FIXED_NUM_DWORDS] = {
   0xd801f301,  /* v_mov_b32 v1, -1.0               (y 默认) */
   0xd801f202,  /* v_mov_b32 v2, 1.0                (候选 +1.0) */
   0xe80ca001,  /* v_cmp_eq_u32 s[0:1], v0, 2       (vid==2) */
   0x00008200,
   0xe8100009,  /* v_cndmask_b32 v1, v1, v2, vcc    (y = +1?) */
   0x01000201,
   0xe80ca001,  /* v_cmp_eq_u32 s[0:1], v0, 4       (vid==4) */
   0x00008400,
   0xe8100009,  /* v_cndmask_b32 v1, v1, v2, vcc */
   0x01000201,
   0xe80ca001,  /* v_cmp_eq_u32 s[0:1], v0, 5       (vid==5) */
   0x00008500,
   0xe8100009,  /* v_cndmask_b32 v1, v1, v2, vcc */
   0x01000201,
   0xd801f303,  /* v_mov_b32 v3, -1.0               (x 默认) */
   0xe80ca001,  /* v_cmp_eq_u32 s[0:1], v0, 1       (vid==1) */
   0x00008100,
   0xe8100009,  /* v_cndmask_b32 v3, v3, v2, vcc    (x = +1?) */
   0x03000203,
   0xe80ca001,  /* v_cmp_eq_u32 s[0:1], v0, 2       (vid==2) */
   0x00008200,
   0xe8100009,  /* v_cndmask_b32 v3, v3, v2, vcc */
   0x03000203,
   0xe80ca001,  /* v_cmp_eq_u32 s[0:1], v0, 4       (vid==4) */
   0x00008400,
   0xe8100009,  /* v_cndmask_b32 v3, v3, v2, vcc */
   0x03000203,
   0xd9010300,  /* v_mov_b32 v0, v3                  (v0 = pos.x) */
   0xd8018003,  /* v_mov_b32 v3, 0                   (z = 0) */
   0xf00008cf,  /* exp pos0 (done=1)                 ; (v0,v1,v3,v2)=(x,y,z,w) */
   0x02030100,
   0xe000000c,  /* s_waitcnt                          (双 export 间) */
   0xe81c1001,  /* v_mad v0 = v0*0.5+0.5              (uv.x) */
   0x00f0f000,
   0xe81c1001,  /* v_mad v1 = v1*0.5+0.5              (uv.y) */
   0x01f0f001,
   0xf000020f,  /* exp param0                         ; (v0,v1,v0,v0) */
   0x00000100,
   0xe0000001,  /* s_endpgm */
};

/* DRAW#2 textured-quad FS (36 dw) — 闭源 textured_closed/fs_text.bin 逐字。
 * s_load image/sampler SRD 内容 + v_interp_p1/p2 重心坐标真插值 + 4×image_sample。
 * 注意：DRAW#1 的 lg1xx_draw1_fs_tex 已换 v_interp_mov 变体（14 dw），本 DRAW#2
 * 数组保持 fs_text.bin 原样不动（另一子代理的 DRAW#2 路径）。 */
const uint32_t lg1xx_draw2_fs_tex[LG1XX_DRAW2_FS_TEX_NUM_DWORDS] = {
   0xd4017e04,  /* s_mov_b64 s[4:5], exec          (保存 exec) */
   0xd4077e7e,  /* s_wqm_b64 exec, exec            (WQM 全 quad) */
   0xd400097c,  /* s_mov_b32 m0, s9                (interp 参数基址) */
   0xc9080603,  /* s_load_dwordx8 s[8:15], s[6:7], 0   (image SRD 内容) */
   0x00000000,  /*   imm 0 */
   0xc9000602,  /* s_load_dwordx4 s[0:3], s[6:7], 0x30 (sampler SRD 内容) */
   0x00000030,  /*   imm 0x30 */
   0xdc000002,  /* v_interp_p1 v2, v0, attr0.x      (重心 I.x) */
   0xdc010003,  /* v_interp_p1 v3, v0, attr0.y      (重心 I.y) */
   0xdd000102,  /* v_interp_p2 v2, v1, attr0.x      (重心 J.x) */
   0xdd010103,  /* v_interp_p2 v3, v1, attr0.y      (重心 J.y) */
   0xa6047efe,  /* (透视校正) */
   0xe000000c,  /* s_waitcnt */
   0xd4008010,  /* s_mov_b32 s16, 0 */
   0xd4007e10,  /* s_mov_b32 s16, exec */
   0xd400ff7e,  /* s_mov_b32 exec, 0xf000f000 */
   0xf000f000,
   0xf4800f00,  /* image_sample word0 (op 0x20 dmask F) */
   0x00080002,  /* image_sample word1 (vdata=v2 srsrc=s8 ssamp=s0) */
   0xd400ff7e,  /* s_mov_b32 exec, 0x0f000f00 */
   0x0f000f00,
   0xf4800f00,  /* image_sample */
   0x00080002,
   0xd400ff7e,  /* s_mov_b32 exec, 0x00f000f0 */
   0x00f000f0,
   0xf4800f00,  /* image_sample */
   0x00080002,
   0xd400ff7e,  /* s_mov_b32 exec, 0x000f000f */
   0x000f000f,
   0xf4800f00,  /* image_sample */
   0x00080002,
   0xd400107e,  /* s_mov_b32 exec, s16 */
   0xe000000c,  /* s_waitcnt */
   0xf000180f,  /* exp mrt0 (done+vm) en=15 */
   0x03020100,  /* exp src v0..v3 (R,G,B,A) */
   0xe0000001,  /* s_endpgm */
};

void
lg1xx_state_map_set_clear_color(struct lg1xx_draw_state *s,
                                const struct lg1xx_pipe_clear *c)
{
   s->slots[LG1XX_SLOT_CLEAR_R] = f32_bits(c->r);
   s->slots[LG1XX_SLOT_CLEAR_G] = f32_bits(c->g);
   s->slots[LG1XX_SLOT_CLEAR_B] = f32_bits(c->b);
   s->slots[LG1XX_SLOT_CLEAR_A] = f32_bits(c->a);
}

/* T-FBO（S3）：MISC49 (slot 49) / POS_S5 (slot 81) 的 {宽:高} 打包值。
 * 默认（env 未设）= 现行为 `(W<<16)|H`；`LG1XX_CB_GEOM_HW49=1` 时改为
 * `(H<<16)|W` —— 闭源 800×600 面（全仓 50 个非对称 slot49 包全部）取该朝向；
 * 我方 256²/512²/210² 语料均对称 ⇒ **离线无法判别朝向**，故只作 A/B 旋钮。 */
uint32_t
lg1xx_state_map_pack_wh(uint32_t width, uint32_t height)
{
   /* T-PACK-HW-WH: 全局朝向统一 —— 闭源 `gsgpu_drawcall_set_pipe_state`（文件 0x17f3a8）
    * T-PACK-HW-WH: 写 slot49 为 `(fb_height<<16)|fb_width`；捕获 800x600 = 0x02580320；
    * T-PACK-HW-WH: 同朝向亦见于 slot81（`set_blit_data`，文件 0x181918）。h10-viewport 三线互证。
    * T-PACK-HW-WH: `LG1XX_PACK_WH_LEGACY=1` 回退旧 `(W<<16)|H`（逐字节回退，勿与新默认同开）。 */
   uint32_t hw = ((height & 0xffffu) << 16) | (width & 0xffffu); /* T-PACK-HW-WH */

   if (lg1xx_test_env("LG1XX_PACK_WH_LEGACY")) /* T-PACK-HW-WH */
      hw = ((width & 0xffffu) << 16) | (height & 0xffffu); /* T-PACK-HW-WH */
   if (lg1xx_test_env("LG1XX_CB_GEOM_HW49")) /* T-PACK-HW-WH: 旧旋钮在统一后冗余，保留兼容 */
      hw = ((height & 0xffffu) << 16) | (width & 0xffffu); /* T-PACK-HW-WH */
   return hw; /* T-PACK-HW-WH */
}

/* T-SLOT123-TRUNC: 闭源 0x1809d4/0x180a60 = double(2.0/W|H) → float 的**向零截断**
 * （非 IEEE 就近）。256²/512²/800 宽 截断==就近；600/210 差 1 ULP
 * （600: 0x3b5a740e → 0x3b5a740d = 闭源；210 同理）。仅作用于 T-VIEWPORT-DERIVE
 * 的 122/123 两行 ⇒ 该旋钮关时逐字节不变。 */
static float /* T-SLOT123-TRUNC */
lg1xx_trunc_div2(unsigned d) /* T-SLOT123-TRUNC */
{ /* T-SLOT123-TRUNC */
   double q = 2.0 / (double)d; /* T-SLOT123-TRUNC */
   float f = (float)q; /* T-SLOT123-TRUNC */
   if ((double)f > q) { /* T-SLOT123-TRUNC: 就近值在真值上方 ⇒ nextafterf(f,0) */
      uint32_t b = f32_bits(f) - 1u; /* T-SLOT123-TRUNC: f>0 ⇒ 位模式减 1 */
      memcpy(&f, &b, sizeof f); /* T-SLOT123-TRUNC */
   } /* T-SLOT123-TRUNC */
   return f; /* T-SLOT123-TRUNC */
} /* T-SLOT123-TRUNC */

/* T-SIZE-DERIVE: 尺寸派生总旋钮（**默认 ON**；仅显式 "0" 关闭 => 回退旧硬编码）。 */ /* T-SIZE-DERIVE */
/* T-SIZE-DERIVE: 复用既有 T-VIEWPORT-DERIVE 的 24/25/31/120-123 派生： */ /* T-SIZE-DERIVE */
/* T-SIZE-DERIVE: 闭源 V1（X11 几何 DRAW）800x600 = 24:W<<16 / 25:H<<16 / 31:-H/2 / */ /* T-SIZE-DERIVE */
/* T-SIZE-DERIVE: 122:2/W / 123:2/H；256x256 派生值与旧硬编码逐一相等（0x01000000 / */ /* T-SIZE-DERIVE */
/* T-SIZE-DERIVE: 0xc3000000 / 0x3c000000）⇒ 既有绿路径逐字节零回归。 */ /* T-SIZE-DERIVE */
/* T-SIZE-DERIVE: V2（停用族 = draw_state_init 默认：24/25=0 / 31=-0.0 / 116-119=0 / */ /* T-SIZE-DERIVE */
/* T-SIZE-DERIVE: 120-121=NaN / 122-123=+inf）不经过 cb_surface（本函数仅 x11 && */ /* T-SIZE-DERIVE */
/* T-SIZE-DERIVE: cbuf->base_va 时调用）⇒ V2 路径逐字节保留。 */ /* T-SIZE-DERIVE */
static int                                          /* T-SIZE-DERIVE */
lg1xx_size_derive_enabled(void)                     /* T-SIZE-DERIVE */
{                                                   /* T-SIZE-DERIVE */
   const char *v = getenv("LG1XX_SIZE_DERIVE");     /* T-SIZE-DERIVE */
                                                    /* T-SIZE-DERIVE */
   return !(v && v[0] == '0');                      /* T-SIZE-DERIVE */
}                                                   /* T-SIZE-DERIVE */

/* T-SIZE-DERIVE: 闭源 slot38 = next_pow2(width)<<16。四尺寸实测：256→256、 */
/* T-SIZE-DERIVE: 640→1024、800→1024、竖版 256x640→256；next_pow2(max(w,h)) 被 */
/* T-SIZE-DERIVE: 竖版否证。本表达式**集中在此一处**（改口径只改这里）。 */
static uint32_t                                     /* T-SIZE-DERIVE */
lg1xx_next_pow2_16(uint32_t v)                      /* T-SIZE-DERIVE */
{                                                   /* T-SIZE-DERIVE */
   uint32_t p = 1u;                                 /* T-SIZE-DERIVE */
                                                    /* T-SIZE-DERIVE */
   while (p < v && p < 0x8000u)                     /* T-SIZE-DERIVE */
      p <<= 1;                                      /* T-SIZE-DERIVE */
   return p & 0xffffu;                              /* T-SIZE-DERIVE */
}                                                   /* T-SIZE-DERIVE */

void
lg1xx_state_map_cb_surface(struct lg1xx_draw_state *s,
                           const struct lg1xx_pipe_fb_cbuf *cb)
{
   uint32_t cb_srd[2];
   uint32_t pitch = cb->pitch ? cb->pitch : 0x400;    /* 256 x 4 B */
   uint32_t size  = cb->size  ? cb->size  : 0x40000;  /* 256 KB */
   uint32_t width  = cb->width  ? cb->width  : 256;
   uint32_t height = cb->height ? cb->height : 256;
   float w = (float)width;
   float h = (float)height;

   /* Render-surface SRD (slot 50/51) — format-aware (A2 lg1xx_cb_srd_format
    * result carried in cb->srd_format), re-encoded over x11_patches' hardcoded
    * BGRA8 0x00c60001. */
   lg1xx_state_map_cb_srd(cb, cb_srd);
   s->slots[LG1XX_SLOT_CB_SRD_LO] = cb_srd[0];
   s->slots[LG1XX_SLOT_CB_SRD_HI] = cb_srd[1];

   /* Inline CB surface geometry (§11.3): pitch/size must match the actual
    * surface (§69 RB 越界写).  slot20 stays the fixed X11 inline surface
    * 0x30800000 (set by x11_patches); slot 23 = pitch<<16 | 0xffff. */
   /* T-S23-CONST: 默认关。闭源全尺寸 slot23 = 0x0400ffff（tile 行宽 1024 B | 0xffff），
    * 与 width 无关（800×600/210×210/256×256 全部 0x0400ffff，DRAW 包；clear 包 s23=0）。
    * 我方此前按 `pitch<<16|0xffff` 派生 ⇒ 只有 256 宽（pitch=1024）与闭源一致；
    * 210→0x0348ffff、800→0x0c80ffff、1920→0x1e00ffff 均偏离。开 = 恒发闭源常量。
    * 256 宽恒等（pitch=1024）⇒ 门禁 dump_slots 旋钮关时逐字节不变。 */
   s->slots[LG1XX_SLOT_VIEWPORT] = lg1xx_test_env("LG1XX_S23_CONST") /* T-S23-CONST */
      ? 0x0400ffffu : ((pitch << 16) | 0xffffu); /* T-S23-CONST */   /* slot 23 */
   /* T-STRIDE-TRUTH: slot23 **不**参与行距真值化 —— 闭源 800×600/210×210 几何包
    * T-STRIDE-TRUTH: s23 恒 0x0400ffff（tool-smith EVIDENCE-r9-window14 §5.1，独立复核），
    * T-STRIDE-TRUTH: 与 width 无关 ⇒ 派生化（pitch>>2 元素）会在 w≠256 引入回归；
    * T-STRIDE-TRUTH: 需要恒值时用既有 LG1XX_S23_CONST 旋钮。 */
   s->slots[LG1XX_SLOT_CB_SIZE]  = size;                      /* slot 39 */

   /* T-SLOT-PARITY（默认关，LG1XX_SLOT_PARITY=1）：与闭源 set_pipe_state 的剩余槽
    * 字节对齐。闭源无条件写、我方恒 0/异值 ⇒ 字节级 oracle 恒差。
    *   slot21/22 = scissor 矩形 (max<<16)|min（来源 pipe_scissor_state；未设 scissor
    *     ⇒ 全屏 max=面宽/面高、min=0；每项 clamp 0x4000）。消费受 slot20 bit10
    *     (scissor_en) 门控 —— 我方 slot20 恒不置该位（见报告 §消费判定）⇒ 仅字节对齐。
    *   slot32 = 视口精度打包（与 T-SLOT123-TRUNC 共用 lg1xx_recip2_* 同一 2/W、2/H）。
    *   slot39 = 0x00040000（闭源 256²/800×600/1920×1080 同值；我方 cb_surface 现写
    *     BO size，语义错位）。
    *   slot23 由既有 T-S23-CONST（LG1XX_S23_CONST）处理，本补丁不重复。 */
   if (lg1xx_test_env("LG1XX_SLOT_PARITY")) { /* T-SLOT-PARITY */
      uint32_t sx = width  > 0x4000u ? 0x4000u : width;  /* T-SLOT-PARITY */
      uint32_t sy = height > 0x4000u ? 0x4000u : height; /* T-SLOT-PARITY */
      s->slots[LG1XX_SLOT_CB_BASE_HI] = sx << 16; /* slot21 min_x=0 */ /* T-SLOT-PARITY */
      s->slots[LG1XX_SLOT_CB_SLICE]   = sy << 16; /* slot22 min_y=0 */ /* T-SLOT-PARITY */
      s->slots[LG1XX_SLOT_CB_BLEND_ALT32] = /* T-SLOT-PARITY */
         lg1xx_recip2_slot32(width, height); /* T-SLOT-PARITY */
      s->slots[LG1XX_SLOT_CB_SIZE] = 0x00040000u; /* slot39 */ /* T-SLOT-PARITY */
   } /* T-SLOT-PARITY */

   /* MISC38 = height<<16 (§11.3/§20).  clear 真机定谳 (2026-09-07): hardcoding
    * 256<<16 (0x01000000) clips DRAW#2 to 256 rows, so derive from the bound
    * surface height — same encoding as build_draw1's slot38.  1080 → 0x04380000.
    * MISC49 = packed 16:16 CB surface size {width:height} (IB dump 定谳
    * 0x07800438 = 1920:1080); this bounds the draw extent, not POS_S5.
    * MISC40 = slot40 = CB blend 控制字 + 颜色写掩码（W-B1/W-B2 定谳）：
    * 0x78000000 = blend 关 + 掩码 A,R,G,B 全开，**不是宽度编码**；clear 路径不
    * 消费 blend 状态，故保持 set_x11_patches 的基值 0x78000000。 */
   /* T-STRIDE-TRUTH: slot38 高16 = 行距（**元素数**）= cb->pitch/4（真实行距）；
    * T-STRIDE-TRUTH: 与 detile 的 P=16*pitch_el 严格互推（PAD=0/1 同口径，不再用 height）。 */
   if (lg1xx_test_env("LG1XX_STRIDE_TRUTH")) /* T-STRIDE-TRUTH */
      s->slots[LG1XX_SLOT_MISC38] = ((pitch >> 2) & 0xffffu) << 16; /* T-STRIDE-TRUTH */
   else if (!lg1xx_test_env("LG1XX_PACK_WH_LEGACY")) /* T-PACK-HW-WH: slot38 = 行距（元素, 含 padding） */
      s->slots[LG1XX_SLOT_MISC38] = ((pitch >> 2) & 0xffffu) << 16; /* T-PACK-HW-WH */
   else /* T-PACK-HW-WH: 旧语义 = height（256² 巧合相等；非 256 宽错误） */
   s->slots[LG1XX_SLOT_MISC38] = (height & 0xffffu) << 16; /* T-PACK-HW-WH */
   s->slots[LG1XX_SLOT_MISC49] = lg1xx_state_map_pack_wh(width, height);
   if (lg1xx_test_env("LG1XX_TRACE")) { /* T-PACK-WH-DIRECT */
      const int dlegacy = lg1xx_test_env("LG1XX_PACK_WH_LEGACY") ? 1 : 0; /* T-PACK-WH-DIRECT */
      fprintf(stderr, "[dbg-packwh] slot49=0x%08x slot38=0x%08x pack=%s\n", /* T-PACK-WH-DIRECT */
              s->slots[LG1XX_SLOT_MISC49], s->slots[LG1XX_SLOT_MISC38], /* T-PACK-WH-DIRECT */
              dlegacy ? "legacy" : "new"); /* T-PACK-WH-DIRECT */
   } /* T-PACK-WH-DIRECT */
   /* T-CB-GEOM-ALIGN: 仅当 LG1XX_PAD_256=1（BO/stride 已由 h10-readpath 的
    * T-PAD-256 pad 过）时才改：slot38 = align(W,256)<<16（硬件 P=16×slot38高16）、
    * slot49 = (H<<16)|W（闭源 800×600 = 0x02580320）。未设/0 ⇒ 上面两行原值，
    * 逐字节不变（防「只改 slot38 不 pad BO ⇒ HW 按 P=16384 越界写」）。 */
   if (lg1xx_test_env("LG1XX_PAD_256")) { /* T-CB-GEOM-ALIGN */
      s->slots[LG1XX_SLOT_MISC38] = lg1xx_test_env("LG1XX_STRIDE_TRUTH") /* T-STRIDE-TRUTH */
         ? (((pitch >> 2) & 0xffffu) << 16) /* T-STRIDE-TRUTH: 真实行距元素数 */
         : ((((width + 255u) & ~255u) & 0xffffu) << 16); /* T-CB-GEOM-ALIGN */
      s->slots[LG1XX_SLOT_MISC49] = ((height & 0xffffu) << 16) | (width & 0xffffu); /* T-CB-GEOM-ALIGN */
   } /* T-CB-GEOM-ALIGN */

   /* T-PITCH-UNIFY: slot38（GPU 写行距）与 BO stride / CPU 去瓦片取**同一** lg1xx_pitch_uni_el，
    * 否则每 4 行分带错位 16*(pow2-align) 字节（结构化花屏，见 REPORT-detile-pitch-consistency）。 */
   if (lg1xx_pitch_unify_enabled())                               /* T-PITCH-UNIFY */
      s->slots[LG1XX_SLOT_MISC38] = lg1xx_pitch_uni_el(width, cb->pitch) << 16; /* T-PITCH-UNIFY */
   /* T-SIZE-DERIVE: 闭源 slot38 = next_pow2(width)<<16（见 lg1xx_next_pow2_16）。 */
   else if (lg1xx_size_derive_enabled())                          /* T-SIZE-DERIVE */
      s->slots[LG1XX_SLOT_MISC38] = lg1xx_next_pow2_16(width) << 16; /* T-SIZE-DERIVE */

   /* T-FBO（S1）MISC24/25 = 绑定渲染面的 {宽:高}（各 <<16）。证据：全仓 591 个
    * 几何 DRAW 包中 590 个满足 slot24=W<<16、slot25=H<<16（800×600 →
    * 0x03200000/0x02580000；210×210 → 0x00d20000）；clear 包不更新这两槽。
    * 我方此前由 set_x11_patches 恒写 0x01000000×2（= 256<<16×2），**只对 256²
    * 正确** —— 256² 是全部既有真机绿路径的尺寸。
    * `LG1XX_CB_GEOM_DERIVE=1` 打开（默认关 → 256² 逐字节不变）。 */
   if (lg1xx_test_env("LG1XX_CB_GEOM_DERIVE") ||   /* T-SIZE-DERIVE */
       lg1xx_size_derive_enabled()) {               /* T-SIZE-DERIVE */
      s->slots[LG1XX_SLOT_MISC24] = (width & 0xffffu) << 16;
      s->slots[LG1XX_SLOT_MISC25] = (height & 0xffffu) << 16;
   }

   /* T-VIEWPORT-DERIVE: 视口/guardband 的尺寸派生（默认关）。闭源 800x600 几何包
    * （tools/drm/capture 下的 ib_000004.bin）实测：slot31=-H/2=-300.0(0xc3960000)、
    * slot122=2/W(0x3b23d70a)、slot123=2/H(0x3b5a740d)、slot24/25=W<<16/H<<16；
    * 256x256 时三组与既有写死值重合（-128 / 1/128）⇒ 既有绿路径从未暴露。 */
   if (lg1xx_test_env("LG1XX_VIEWPORT_DERIVE") ||                    /* T-SIZE-DERIVE */
       lg1xx_size_derive_enabled()) { /* T-VIEWPORT-DERIVE T-SIZE-DERIVE */
      s->slots[LG1XX_SLOT_MISC24] = (width & 0xffffu) << 16; /* T-VIEWPORT-DERIVE */
      s->slots[LG1XX_SLOT_MISC25] = (height & 0xffffu) << 16; /* T-VIEWPORT-DERIVE */
      s->slots[LG1XX_SLOT_MISC31] = f32_bits(-0.5f * (float)height); /* T-VIEWPORT-DERIVE */
      s->slots[120] = 0xbf800000u; /* T-VIEWPORT-DERIVE: 闭源恒 -1.0（与尺寸无关） */
      s->slots[121] = 0xbf800000u; /* T-VIEWPORT-DERIVE */
      s->slots[122] = f32_bits(lg1xx_trunc_div2(width)); /* T-VIEWPORT-DERIVE T-SLOT123-TRUNC */
      s->slots[123] = f32_bits(lg1xx_trunc_div2(height)); /* T-VIEWPORT-DERIVE T-SLOT123-TRUNC */
   } /* T-VIEWPORT-DERIVE */

   /* Fullscreen viewport (116..119) = {2·scale.x, 2·scale.y, trans.x, trans.y}
    * = {W, H, W/2, H/2} for a W×H surface (RE-D §2.6: 256×256 → 256/256/128/128). */
   s->slots[LG1XX_SLOT_VIEWPORT_0 + 0] = f32_bits(w);
   s->slots[LG1XX_SLOT_VIEWPORT_0 + 1] = f32_bits(h);
   s->slots[LG1XX_SLOT_VIEWPORT_0 + 2] = f32_bits(w * 0.5f);
   s->slots[LG1XX_SLOT_VIEWPORT_0 + 3] = f32_bits(h * 0.5f);
}

void
lg1xx_state_map_apply_clear(struct lg1xx_draw_state *out,
                            const struct lg1xx_map_input *in)
{
   unsigned x11 = (in->flags & LG1XX_MAP_X11) != 0;

   lg1xx_draw_state_init(out);

   lg1xx_draw_state_set_initiator(out,
                                  in->prim ? in->prim : LG1XX_PRIM_TRIANGLES,
                                  in->num_attrs ? in->num_attrs : 1,
                                  0 /* clear path: no varying */);
   lg1xx_draw_state_set_vertex_count(out,
                                     in->vertex_count ? in->vertex_count : 3);

   if (in->arena_va)
      apply_desc_table(out, in->arena_va, x11);

   lg1xx_draw_state_set_event_va(out, in->vs_va, in->fs_va);

   if (x11 && in->cbuf && in->cbuf->base_va) {
      lg1xx_draw_state_set_x11_patches(out, in->cbuf->base_va);
      lg1xx_state_map_cb_surface(out, in->cbuf);
      if (lg1xx_size_derive_enabled()) {                  /* T-SIZE-DERIVE */
         out->slots[LG1XX_SLOT_VIEWPORT] = 0x00000000u;   /* T-SIZE-DERIVE: 闭源清屏 = 0 */
         out->slots[LG1XX_SLOT_CB_SIZE]  = 0x00000001u;   /* T-SIZE-DERIVE: 闭源清屏恒值 */
      }                                                   /* T-SIZE-DERIVE */
   }

   /* VBO SRD pointer (slot 84/85 -> VS s[8:9]) — the clear VS still fetches
    * the fullscreen triangle from the VBO. */
   if (in->vbo_srd_va)
      lg1xx_draw_state_set_va(out, LG1XX_SLOT_DESC_C_LO, in->vbo_srd_va);

   /* Clear colour -> FS user data slots 100..103 (overwrites the desc-table
    * D/E VAs that apply_desc_table just wrote; the clear FS reads raw floats). */
   if (in->clear)
      lg1xx_state_map_set_clear_color(out, in->clear);

   /* scissor / blend / dsa / rasterizer: kept 0 (fullscreen = captured default,
    * RE-D §5.1).  slot40 保持 set_x11_patches 的 0x78000000（blend 关 + 掩码全开，
    * W-B1/W-B2 定谳）——clear 路径不消费 blend CSO。 */
}

/* ------------------------------------------------------------------ *
 * 多段 draw 分段策略（纯函数，见 lg1xx_state_map.h 的契约说明）        *
 * ------------------------------------------------------------------ */

bool
lg1xx_multidraw_enabled(const char *opt)
{
   return lg1xx_env_truthy(opt) != 0;
}

unsigned
lg1xx_draw_segment_count(unsigned num_draws, bool enabled)
{
   /* 关闭门控 / 单段 / 非法 num_draws：恒 1 → 调用方走历史单段路径，
    * 逐字节零回归。 */
   if (!enabled || num_draws <= 1)
      return 1;
   return num_draws;
}
