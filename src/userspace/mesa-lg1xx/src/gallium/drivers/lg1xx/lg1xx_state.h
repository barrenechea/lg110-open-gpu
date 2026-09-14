/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 *
 * DRAW 0x89 state-block builder (pure C, no gallium/winsys dependency so it
 * can be unit-tested standalone against tools/drm/capture/ib_000001.bin).
 *
 * Command layout (docs/命令流捕获分析.md §3/§4/§9):
 *
 *   gfx IB (144 dwords) =
 *      [0]   0x00010088           GSPKT(0x88, n=1)   preamble (state setup)
 *      [1]   0x00000003
 *      [2]   0x00810089           GSPKT(0x89, n=129) DRAW
 *      [3]   0x0000000f           draw sub-command/mode constant
 *      [4..131] 128-dword state block (slots[0..127])
 *      [132] 0x00010088           GSPKT(0x88, n=1)   trailer (flush)
 *      [133] 0x00000003
 *      [134..143] 0x00000080       NOP x10
 *
 * The slot indices below were verified field-by-field against
 * tools/drm/capture/ib_000001.bin (state-block slot = IB dword - 4). Note the
 * research doc's §9.1 table has a systematic -3 off-by-one in the descriptor
 * region; the numbers here follow the raw dump, not that table.
 */

#ifndef LG1XX_STATE_H
#define LG1XX_STATE_H

#include <stdbool.h>
#include <stdint.h>

/* T-FBO AB1: 深度面参数（定义在 lg1xx_state_map.h）；DRAW#1 只持指针，避免循环包含。 */
struct lg1xx_pipe_fb_zbuf;

#define LG1XX_STATE_SLOTS 128
#define LG1XX_IB_DWORDS   144
#define LG1XX_IB_DWORDS_DUAL 272   /* §50: [0x88][DRAW#1][DRAW#2][0x88][NOP×8] */
#define LG1XX_DRAW_PKG_DWORDS 130   /* header + 0x0f + 128 slots */

/* GSPKT opcodes (include/loonggpu.h). */
#define LG1XX_GSPKT_NOP      0x80
#define LG1XX_GSPKT_EVENT    0x88   /* undocumented "frame/segment sync" */
#define LG1XX_GSPKT_DRAW     0x89   /* 3D draw, payload 129 dwords */
#define LG1XX_GSPKT(OP, N)   (((OP) & 0xFF) | (((N) & 0xFFFF) << 16))

/* State-block slot indices (slot = IB dword - 4), verified vs ib_000001.bin. */
#define LG1XX_SLOT_INITIATOR        0
#define LG1XX_SLOT_VERTEX_COUNT     2
#define LG1XX_SLOT_CB_BASE_LO       20   /* CB base/光栅控制混合槽（低 32）— 亦承载
                                           * cull 位 bit7/bit8（见 LG1XX_SLOT_RAST_CULL_BITS）*/
#define LG1XX_SLOT_CB_BASE_HI       21   /* T-PACK-HW-WH: 命名遗留 —— 该 dword 实为
                                          * T-PACK-HW-WH: **scissor 范围** (max<<16)|min（slot21=min_x|min_y 打包、
                                          * T-PACK-HW-WH: slot22 同族；T-SLOT-PARITY 写入点），
                                          * T-PACK-HW-WH: **不是** CB base VA 高 32 位。仅注释更正，行为不变。 */
#define LG1XX_SLOT_CB_SLICE         22   /* CB slice/array = 0 */
#define LG1XX_SLOT_VIEWPORT         23   /* CB pitch/format = 0x0400ffff */
#define LG1XX_SLOT_CB_SIZE          39   /* CB size = 0x40000 (256 KB) */
#define LG1XX_SLOT_EVENT1_HEAD      68
#define LG1XX_SLOT_EVENT1_PARAM     69
#define LG1XX_SLOT_EVENT1_VA_LO     70
#define LG1XX_SLOT_EVENT1_VA_HI     71
#define LG1XX_SLOT_EVENT1_VALUE     73
#define LG1XX_SLOT_DESC_BASE_LO     76   /* descriptor-table base (arena +0x0000) */
#define LG1XX_SLOT_DESC_BASE_HI     77
#define LG1XX_SLOT_DESC_A_LO        78   /* arena +0x0100 */
#define LG1XX_SLOT_DESC_A_HI        79
#define LG1XX_SLOT_DESC_B_LO        82   /* arena +0x1800 (per-frame, VBO/const) */
#define LG1XX_SLOT_DESC_B_HI        83
#define LG1XX_SLOT_DESC_C_LO        84   /* arena +0x1700 (per-frame) */
#define LG1XX_SLOT_DESC_C_HI        85
#define LG1XX_SLOT_DESC_S45_LO      80   /* s[4:5] 用户数据槽 (2attr 闭源 = arena+0x2880 矩阵/常量区) */
#define LG1XX_SLOT_DESC_S45_HI      81
#define LG1XX_SLOT_EVENT2_HEAD      92
#define LG1XX_SLOT_EVENT2_PARAM     93
#define LG1XX_SLOT_EVENT2_VA_LO     94
#define LG1XX_SLOT_EVENT2_VA_HI     95
#define LG1XX_SLOT_EVENT2_EXTRA     96
#define LG1XX_SLOT_EVENT2_VALUE     97
#define LG1XX_SLOT_DESC_D_LO        100  /* arena +0x0080 */
#define LG1XX_SLOT_DESC_D_HI        101
#define LG1XX_SLOT_DESC_E_LO        102  /* arena +0x0200 */
#define LG1XX_SLOT_DESC_E_HI        103
#define LG1XX_SLOT_DESC_F_LO        106  /* arena +0x2000 (per-frame) */
#define LG1XX_SLOT_DESC_F_HI        107
#define LG1XX_SLOT_GUARDBAND       120  /* 8 floats: slots 120..127 */

/* ------------------------------------------------------------------ *
 * G-MultiTex: 多纹理单元（unit 0..N）描述符落位                        *
 *                                                                     *
 * 证据（unit 0 = 唯一有样本的形态，闭源 textured_closed / texquad_x11  *
 * / attr3_closed_3attr 三份捕获逐字节一致）：                            *
 *   - image SRD   8 dw @ arena+0x3400  (LG1XX_ARENA_IMG_SRD_OFFSET)     *
 *   - sampler SRD 4 dw @ arena+0x3430  (= +0x30)                        *
 *   - FS s[6:7] <- slot 106/107 = arena+0x3400（表基址）                 *
 *   - FS 指令链：s_load_dwordx8 s[8:15],s[6:7],0x00 +                  *
 *                s_load_dwordx4 s[0:3],s[6:7],0x30；                    *
 *     MIMG srsrc=s8, ssamp=s0。                                          *
 *                                                                     *
 * unit 1..N 的**没有任何捕获样本**（工作区 78 个 capture 目录、全部     *
 * image SRD 均为 dfmt=0x0A 8_8_8_8，且无一份 FS 含 ≥2 个不同 srsrc 的   *
 * image_sample）。故下面的 stride/偏移是**暂定打包布局**，仅用于结构、   *
 * 断言与「定向捕获」占位；**不得**当作已定谳位域使用，且 FS 侧 s_load   *
 * 链在 lg1xx_aco（本子代理禁改）里，未接线前该布局不产生任何渲染效果。  *
 * 真机/闭源定谳后按新样本改此一处即可。                                 *
 * ------------------------------------------------------------------ */
#define LG1XX_TEX_UNIT_MAX           8      /* 与 lg1xx_screen.c caps
                                            * max_texture_samplers(FS)=8 一致 */
#define LG1XX_TEX_UNIT_IMG_SRD_OFF   0x3400 /* == LG1XX_ARENA_IMG_SRD_OFFSET */
#define LG1XX_TEX_UNIT_SAMP_SRD_OFF  0x3430 /* == LG1XX_ARENA_SAMP_SRD_OFFSET */
#define LG1XX_TEX_UNIT_IMG_SRD_DWORDS  8
#define LG1XX_TEX_UNIT_SAMP_SRD_DWORDS 4
/* unit 间距 = 0x40、image→sampler = +0x30 —— **2026-09-09 phase9 闭源定谳**
 * （`closed_multitex_mt2_both`：image#0 @base+0x200、sampler#0 @+0x230、
 *  image#1 @+0x240、sampler#1 @+0x270 ⇒ stride 0x40 / delta 0x30，与我方暂定值
 *  逐位一致）。unit i: image @ base+0x40*i, sampler @ base+0x40*i+0x30。 */
#define LG1XX_TEX_UNIT_SRD_STRIDE    0x40
#define LG1XX_TEX_UNIT_SAMP_DELTA    0x30

static inline uint32_t
lg1xx_tex_unit_image_off(unsigned unit)
{
   return LG1XX_TEX_UNIT_IMG_SRD_OFF + unit * LG1XX_TEX_UNIT_SRD_STRIDE;
}

static inline uint32_t
lg1xx_tex_unit_sampler_off(unsigned unit)
{
   return LG1XX_TEX_UNIT_SAMP_SRD_OFF + unit * LG1XX_TEX_UNIT_SRD_STRIDE;
}

/* 相对某个表基址的 unit 落位（VS 侧用；FS 侧基址 = LG1XX_TEX_UNIT_IMG_SRD_OFF）。
 * 与闭源相对布局一致：image @ base+0x40i、sampler @ base+0x40i+0x30。 */
static inline uint32_t
lg1xx_tex_unit_image_off_at(uint32_t base, unsigned unit)
{
   return base + unit * LG1XX_TEX_UNIT_SRD_STRIDE;
}

static inline uint32_t
lg1xx_tex_unit_sampler_off_at(uint32_t base, unsigned unit)
{
   return base + unit * LG1XX_TEX_UNIT_SRD_STRIDE + LG1XX_TEX_UNIT_SAMP_DELTA;
}

/* G-VTF: VS 侧纹理表基址 = slot 82/83（VS s[6:7]）。闭源 `closed_vtf_on` 定谳
 * 表内布局：+0x100 = VBO SRD（我方同址，lg1xx_arena_write_vbo_descs 候选偏移
 * 0x1900/0x2c00 覆盖）→ **image @ base+0x200、sampler @ base+0x230**（与闭源
 * 逐字节同址）。headless 基址 0x1800 / X11 基址 0x2c00（§70）。
 * ⚠ V1/V6（VS .text 的 MIMG srsrc/ssamp 编号）**未取证** → 本偏移只做供给侧。 */
#define LG1XX_VS_SRD_BASE_HL         0x1800u   /* slot 82/83 headless */
#define LG1XX_VS_SRD_BASE_X11        0x2c00u   /* slot 82/83 X11（§70） */
#define LG1XX_VS_TEX_SRD_DELTA       0x200u    /* 表基址 → image SRD */
#define LG1XX_VS_SAMP_SRD_DELTA      0x230u    /* 表基址 → sampler SRD */

/* DB (depth buffer) + rasterizer-cull 槽（深度槽位-离线解码 定谳）。
 * 深度控制字 slot 34（非 32）、深度面 VA slot 66/67（非 34/35），均已从
 * glmark2_closed_vec3 shading 样本逐槽解码；禁用时这些槽必须保持 0（回归护栏）。 */
#define LG1XX_SLOT_DB_CONTROL         34   /* DB 控制字：bit0=Z_ENABLE|bit1=Z_WRITE|bit[4:2]=Z_FUNC */
#define LG1XX_SLOT_DB_STENCIL         33   /* 观测恒 0，本缺口不接 */
#define LG1XX_SLOT_DB_DEPTH_VA_LO     66   /* 深度面 VA 低 32 位（2-dword 内联描述符） */
#define LG1XX_SLOT_DB_DEPTH_VA_HI     67   /* (surface_info<<16)|base_hi，D24 定谳 */

/* Rasterizer cull 位 —— **真机 W2 三档定谳**（tools/drm/capture/cull_AB/，
 * 主代理 + 本子代理均独立逐 dword 复核）：
 *   几何 DRAW slot20：nocull 0x30800000 / cull 0x30800100 / cullfront 0x30800080
 *   → bit8 = CULL_BACK、bit7 = CULL_FRONT，无独立 enable 位（0 = 不剔除）。
 *   clear/present DRAW（initiator 0x41010f00）三档恒 0x00c01001，slot26/28 三档
 *   恒 0、slot40 三档恒 0x78000000。
 * ⚠ **slot 20 就是 LG1XX_SLOT_CB_BASE_LO**（CB 基址/光栅控制混合 dword）：
 *   基值由 lg1xx_state.c 设置（几何 DRAW set_x11_patches=0x30800000、
 *   headless init=0x20800000、clear build_draw1=0x00c01001），剔除位必须
 *   **OR 进已有基值**，绝不能覆盖（否则打飞 CB 基址 → 野 VA）。
 * 交叉印证：既有 glmark2_closed_vec3 mesh DRAW slot20=0x30800100（当年 shading
 *   确实开了背面剔除）、glmark2_closed_2attr 亦见 0x20801100/0x30800100。
 * 旧假说槽 26/28 已被三档证伪（`深度槽位-离线解码.md §2` 的 cull 结论作废）。
 * front_ccw：三档均为默认 CCW(TRUE)；**CW 组合未真机验证**（glCullFace 直接指定
 *   剔除面、与绕序无关，故先按 face 直编码，待补捕获）。 */
#define LG1XX_SLOT_RAST_CULL_BITS     20   /* == LG1XX_SLOT_CB_BASE_LO（同一 dword，勿覆盖） */
#define LG1XX_SLOT20_CULL_BACK        (1u << 8)   /* 0x00000100 */
#define LG1XX_SLOT20_CULL_FRONT       (1u << 7)   /* 0x00000080 */
#define LG1XX_SLOT_RAST_CULL          26   /* [已证伪] 旧假说槽：W2 三档恒 0，勿用 */

/* CB 混合控制 + 颜色写掩码 = **slot 40**（真机 W-B1/W-B2 五档定谳，**推翻旧假说
 * 36/37**；证据 tools/drm/capture/blend_AB/，本子代理逐 dword 独立复核）：
 *   noblend 0x78000000 / blendalpha 0x7cc62631 / blendone 0x78420211 /
 *   blendmask 0x44c62631（blendmask = blendalpha + glColorMask(F,F,F,T)）。
 *   → slot40 **不是**「X11 misc / 1920 宽度编码」，而是 CB blend 控制字 + 颜色写掩码；
 *     0x78000000 = blend 关 + 颜色掩码 A,R,G,B 全开。
 * 位域（五档定谳）：
 *   bit0 = BLEND_ENABLE；bits[3:1] = COLOR_COMB_FCN（ADD=0）；
 *   bits[8:4] / bits[13:9] = COLOR_SRCBLEND / COLOR_DESTBLEND；
 *   bits[16:14] = ALPHA_COMB_FCN；bits[21:17] / bits[26:22] = ALPHA_SRC/DESTBLEND
 *   （alpha 组与 color 组同构，整体平移 13 位）；
 *   bit30 = 颜色掩码 A；bits[29:27] = 颜色掩码 R/G/B
 *   （⚠ **RGB 在 [29:27] 内的位序待捕获确认**——blendmask 档只区分了 A vs RGB）。
 * factor 编码（定谳子集）：ZERO=0、ONE=1、SRC_ALPHA=3；ONE_MINUS_* = 16|基码
 *   （字段内 bit4 = ONE_MINUS 标志）→ ONE_MINUS_SRC_ALPHA = 19。
 * 未捕获组合（DST_ALPHA / DST_COLOR / SRC_COLOR / SRC_ALPHA_SATURATE / CONST_x /
 *   SRC1_x、SUBTRACT / REVERSE_SUBTRACT / MIN / MAX）一律按「该组恒等」回落
 *   （comb=ADD、src=ONE、dst=ZERO，即不混合），**不臆造**；待捕获清单见
 *   docs/50-历史/glmark2战役/blend接线-离线实现报告.md §B.5。
 * 旧假说槽 36/37 已被五档证伪（全档恒 0），仅保留常量作历史标注。 */
#define LG1XX_SLOT_CB_BLEND_CTRL      40   /* == LG1XX_SLOT_MISC40 / DRAW1_MISC40（同一 dword） */
#define LG1XX_SLOT40_BLEND_ENABLE     (1u << 0)
#define LG1XX_SLOT40_COMB(f)          (((uint32_t)(f) & 0x7u) << 1)
#define LG1XX_SLOT40_CSRC(f)          (((uint32_t)(f) & 0x1fu) << 4)
#define LG1XX_SLOT40_CDST(f)          (((uint32_t)(f) & 0x1fu) << 9)
#define LG1XX_SLOT40_ACOMB(f)         (((uint32_t)(f) & 0x7u) << 14)
#define LG1XX_SLOT40_ASRC(f)          (((uint32_t)(f) & 0x1fu) << 17)
#define LG1XX_SLOT40_ADST(f)          (((uint32_t)(f) & 0x1fu) << 22)
#define LG1XX_SLOT40_MASK_B           (1u << 27)   /* [29:27]=R,G,B 的组内位序待捕获确认 */
#define LG1XX_SLOT40_MASK_G           (1u << 28)
#define LG1XX_SLOT40_MASK_R           (1u << 29)
#define LG1XX_SLOT40_MASK_A           (1u << 30)
#define LG1XX_SLOT40_MASK_RGB         (0x7u << 27)
#define LG1XX_SLOT40_MASK_ALL         (0xFu << 27)   /* A|R|G|B 全开 = 0x78000000 */
#define LG1XX_SLOT40_BLEND_ALL        (LG1XX_SLOT40_BLEND_ENABLE \
                                       | (0x7u << 1) | (0x1fu << 4) | (0x1fu << 9) \
                                       | (0x7u << 14) | (0x1fu << 17) | (0x1fu << 22))
/* 硬件 factor 码（定谳子集；未列出的 gallium factor 未捕获 → 回落恒等）
 * ⚠ ZERO 的硬件码 = 0x11（= PIPE_BLENDFACTOR_ZERO），**不是 0**：
 *   capture-20260911T185116Z 定谳闭源 slot40 = 原始 pipe_rt_blend_state.rt[0]
 *   （FUN_ram_00277530 create_blend_state 逐字节拷贝 + 0x17f3a8:401 直取 blob+4）。
 *   同逻辑 draw（initiator 0x41010500 签名词）alpha_src=GL_ZERO 的闭源字
 *   = 0x78622631（asrc=0x11），我方 = 0x78402631（asrc=0）。
 *   ONE=0x1 / SRC_ALPHA=0x3 / INV_SRC_ALPHA=0x13 已同。 */
#define LG1XX_SLOT40_FACTOR_ZERO      0x11u
#define LG1XX_SLOT40_FACTOR_ONE       1u
#define LG1XX_SLOT40_FACTOR_SRC_ALPHA 3u
#define LG1XX_SLOT40_FACTOR_ONE_MINUS_BIT 0x10u
#define LG1XX_SLOT40_COMB_ADD         0u

/* [已证伪] 旧假说 blend 槽（128槽位留白语义假说 §2.2 的 36/37；W-B1/W-B2 五档
 * 全档恒 0）。保留常量仅供 grep 历史，**勿用**。 */
#define LG1XX_SLOT_CB_BLEND_CONTROL   36
#define LG1XX_SLOT_CB_BLEND_FUNC      37
#define LG1XX_SLOT_CB_BLEND_ALT32     32
#define LG1XX_SLOT_CB_BLEND_ALT35     35

/* DB 控制字 (slot 34) 位域。Z_FUNC 枚举 = gallium PIPE_FUNC_x 直接对应：
 *   NEVER=0 LESS=1 EQUAL=2 LEQUAL=3 GREATER=4 NOTEQUAL=5 GEQUAL=6 ALWAYS=7。
 * LEQUAL+写+测 = 0x0f（闭源权威字节，勿用 AMD DB_DEPTH_CONTROL 0x36）。 */
#define LG1XX_DB_CTRL_Z_ENABLE   (1u << 0)
#define LG1XX_DB_CTRL_Z_WRITE    (1u << 1)
#define LG1XX_DB_CTRL_ZFUNC(f)   (((uint32_t)(f) & 0x7u) << 2)

/* 深度面 2-dword 内联描述符 (slot 66/67) 的 dword1 surface-info 高位。
 * D24 = 0x2500（闭源权威字节 0x25000001）。Z16/Z32F 码待格式矩阵捕获。 */
#define LG1XX_ZBUF_SRD_FORMAT_D24    (0x2500u << 16)
#define LG1XX_ZBUF_SRD_BASEHI_MASK   0x0000ffffu

/* draw initiator (slot 0) encoding.
 *   bit30 = 1 (fixed), bits[8:15] = primitive type (GL enum, == MESA_PRIM_*),
 *   bit24 = VS exports a varying (0x01000000).
 *   attr/varying pack (闭源捕获逐字):
 *     1 attr, 0 varying  -> +0x00000000   (0x40000400, m0b_invivo_b const 三角形)
 *     1 attr, 1 varying  -> +bit24|bit16  (0x41010400, texquad_x11 纹理 quad)
 *     2 attr, 1 varying  -> +bit24|bit16  (0x41010400, glmark2 desktop / attr3 cube)
 *   (bit22 = IA/上下文级第2属性隐式取指触发位，勿设；2attr 基 = bit24|bit16) */
#define LG1XX_INITIATOR_BIT30     (1u << 30)
#define LG1XX_INITIATOR_PRIM_SHIFT 8
#define LG1XX_INITIATOR_2ATTR     (0x01010000u)   /* 2 attr: bit24 (varying) | bit16 (闭源 2attr/3attr 通用基) */
#define LG1XX_INITIATOR_IA_BIT22  (0x00400000u)   /* 第2属性隐式取指触发位 (IA/上下文级) */
#define LG1XX_INITIATOR_1ATTR_VARYING (0x01010000u) /* 1 attr + 1 varying: bit24 | bit16 */

/* CB surface base VA (slot 20/21), fixed hardware surface < 4 GB. The 128x128
 * size-diff experiment (§11.3) proved the driver ignores the requested size and
 * uses a fixed 256x256 internal render target; the surface is NOT a GEM BO. */
#define LG1XX_CB_BASE_VA          0x20800000u
#define LG1XX_CB_PITCH_FORMAT     0x0400ffffu   /* slot 23: pitch=0x400 (256*4) */
#define LG1XX_CB_SIZE             0x00040000u   /* slot 39: 256 KB (256*256*4) */

/* ------------------------------------------------------------------ *
 * DRAW#1 (clear / frame-start) vs DRAW#2 (real draw) semantics.      *
 *                                                                     *
 * The 272-dword dual DRAW = [0x88][DRAW#1][DRAW#2][0x88][NOP] (§50,   *
 * SGPR映射与DRAW语义.md §3, M0b §66).  DRAW#1 is a *real* draw, not a *
 * setup-only dummy — it is the glClear-equivalent fullscreen rect;    *
 * DRAW#2 is the actual glDrawArrays geometry.  Responsibilities:      *
 *                                                                     *
 *   DRAW#1 (slots of the first 0x89 package)                          *
 *     - initiator 0x41010f00: prim 15 (RECTLIST fullscreen rect),     *
 *       bit24 = 1 inline varying, bit16 = clear-rect flag, bit30 = 1  *
 *     - VS(h13) reads the inline clear colour + rect position from    *
 *       the VS user-data slots 80..87 (s4..s11) and emits POS0 +      *
 *       PARAM0 (clear colour as a varying); FS(h14) interpolates      *
 *       PARAM0 and writes MRT0.  No arena, no VBO fetch.              *
 *     - event1 head 0x810 (0x410 | bit11) = "flush shader I-cache"    *
 *       (DRAW#2 uses 0x410) — why the closed driver emits DRAW#1 in a *
 *       separate frame/CS from DRAW#2 (§50.2).                        *
 *     - raster target slot20 = 0x00c01001 (unmapped clear surface,    *
 *       size=1), viewport = 0, guardband = NaN (degenerate).          *
 *                                                                     *
 *   DRAW#2 (second 0x89 package)                                      *
 *     - prim 4 (TRIANGLES), vertices fetched via the arena VBO        *
 *       descriptor (slot84/85 -> VS s[8:9], SGPR doc §2.3), real CB   *
 *       (slot20=0x30800000) + viewport (256/128) + guardband.         *
 *                                                                     *
 * The DRAW#1 block is byte-verified against                            *
 * tools/drm/capture/m0b_invivo_b/ib_000001.bin dw[4..131].            *
 * ------------------------------------------------------------------ */
#define LG1XX_DRAW1_INITIATOR        0x41010f00u  /* slot 0 */
#define LG1XX_DRAW1_CLEAR_SURFACE    0x00c01001u  /* slot 20 */
#define LG1XX_DRAW1_CLEAR_SIZE       0x00000001u  /* slot 39 (bytes = 1) */
/* slot 68 = byte0 round16(num_sgprs) | byte1 round4(num_vgprs)。
 * ⛔ 旧注释「(0x410|bit11)」数值错误：0x410|0x800 = 0xC10，绝非 0x810。
 * 0x810 的正确读法 = byte0 0x10 (=16) + byte1 0x08 (=round4；其 bit3 即项目所说的 bit11)。 */
#define LG1XX_DRAW1_EVENT1_HEAD      0x00000810u  /* slot 68 (CLEAR: sgprs=16, round4=8) */
#define LG1XX_DRAW1_EVENT1_PARAM     0x008c0401u  /* slot 69 */
#define LG1XX_DRAW1_EVENT2_PARAM     0x00340202u  /* slot 93 */

/* DRAW#1 inline varying (VS user data s4..s11 <- slots 80..87, §2.2). */
#define LG1XX_SLOT_DRAW1_POS_S4      80
#define LG1XX_SLOT_DRAW1_POS_S5      81
#define LG1XX_SLOT_DRAW1_POS_S6      82
#define LG1XX_SLOT_DRAW1_CLEAR_R     83
#define LG1XX_SLOT_DRAW1_CLEAR_G     84
#define LG1XX_SLOT_DRAW1_CLEAR_B     85
#define LG1XX_SLOT_DRAW1_CLEAR_A     86
#define LG1XX_SLOT_DRAW1_INLINE_S11  87

/* DRAW#1 fixed inline values (§2.2: s5's high 16 bits = x=256 via >>16). */
#define LG1XX_DRAW1_POS_S4_VALUE     0x00000000u
#define LG1XX_DRAW1_POS_S5_VALUE     0x01000100u
#define LG1XX_DRAW1_POS_S6_VALUE     0x3f800000u  /* POS.w = 1.0 */
#define LG1XX_DRAW1_INLINE_S11_VALUE 0x7f800000u  /* +inf */

/* DRAW#1 misc slots (38/40/49) — shared values with the X11 draw layout
 * (§20); see lg1xx_draw_state_set_x11_patches(). */
#define LG1XX_SLOT_DRAW1_MISC38      38
#define LG1XX_SLOT_DRAW1_MISC40      40
#define LG1XX_SLOT_DRAW1_MISC49      49
#define LG1XX_DRAW1_MISC38_VALUE     0x01000000u
#define LG1XX_DRAW1_MISC40_VALUE     0x78000000u   /* slot40 = blend 关 + 掩码全开
                                                      * (W-B1/W-B2 定谳；非宽度编码) */
#define LG1XX_DRAW1_MISC49_VALUE     0x01000100u

/* Fixed draw-control / float slots shared by both DRAW layouts (value 定论,
 * semantics 待验证 — A3 §3.1 "slot 4/5/8/27/30/31"). */
#define LG1XX_SLOT_DRAWCTRL          4    /* 0x00000001 */
#define LG1XX_SLOT_FLOAT27           27   /* 1.0 */
#define LG1XX_SLOT_FLOAT30           30   /* 1.0 */
#define LG1XX_SLOT_FLOAT31           31   /* -0.0 (headless / DRAW#1) */

/* SPI PS-input map (GOV-0166/B, env gate LG1XX_SPI_INPUT_MAP, default off).
 * Closed authority: FUN_ram_0026f5a8 (the si_get_ps_input_cntl analogue) packs a
 * per-FS-input control word from (semantic, index, interpolate); FUN_ram_00271a60
 * walks the FS input list and writes one byte per input into ctx+0x1759;
 * gsgpu_drawcall_set_draw_info (0x17ed58) copies bytes 0..7 -> slots 10/11 and
 * bytes 8..31 -> slots 14..19 (decomp :58-82).  Slot10/11/14-19 carry the packed
 * map, max 32 FS inputs (the closed 32-byte array == 32 SPI_PS_INPUT_CNTL_n). */
#define LG1XX_MAX_FS_INPUTS 32
struct lg1xx_fs_input {
   uint8_t  semantic_name;   /* FS input semantic name (0 = not carried) */
   uint8_t  semantic_index;  /* FS input semantic index / NIR location */
   uint8_t  interpolate;     /* enum glsl_interp_mode */
   uint8_t  flags;           /* bit0 = flat shade, bit1 = pt/sprite tex */
   uint16_t param_offset;    /* VS-output parameter offset (OFFSET field) */
   uint16_t default_val;     /* 0..3, valid when param_offset == 0x20 */
};

struct lg1xx_draw_state {
   uint32_t slots[LG1XX_STATE_SLOTS];
};

/* DRAW#1 clear-state parameters — the parts of DRAW#1 that are genuinely
 * "state" rather than fixed clear-rect plumbing.  clear_rgba flows from
 * glClearColor; the VAs are resolved by the caller (winsys/arena) exactly
 * like lg1xx_map_input does for DRAW#2. */
struct lg1xx_draw1_params {
   float    clear_r, clear_g, clear_b, clear_a; /* -> slots 83..86 (VS s7..s10) */
   uint64_t cb_va;      /* shared render surface (slot 50/51) */
   uint64_t vs_va;      /* h13 clear VS (slot 70/71) */
   uint64_t fs_va;      /* h14 interpolation FS (slot 94/95) */
   uint64_t arena_va;   /* desc base (76/77), +0x80 (100/101), +0x2000 (106/107) */
   uint32_t cb_width;   /* clear rect width  (slot 81 POS_S5 high 16) */
   uint32_t cb_height;  /* clear rect height (slot 81 POS_S5 low  16) */
   /* T-PITCH-UNIFY: CB 面**真实行距**（字节；0 = 未提供 ⇒ 回退 lg1xx_pitch_uni_el 的 width 口径）。
    * 清屏 slot38 必须与 DRAW#2 / CPU 去瓦片 / BO stride 同源，否则清屏与几何各写一套布局。 */
   uint32_t cb_pitch;   /* T-PITCH-UNIFY */
   /* T-FBO AB1：CB 面角色 → slot51 格式码。0 = 上屏/窗口面（0x00c6）；
    * 1 = 离屏附件（FBO 纹理，0x00e4）。默认由调用方按绑定旗标判定。 */
   uint32_t is_offscreen;
   /* T-FBO AB1：深度附件（NULL/base_va=0 = 不发射深度 SRD）。闭源离屏 clear 包
    * 带 slot66/67 = {base, 0x25000001}（"SRD 随深度附件绑定出现"）。 */
   const struct lg1xx_pipe_fb_zbuf *zbuf;
   /* T-SCISSOR-CLEAR (env gate LG1XX_SCISSOR_CLEAR, default off).
    * Closed authority: gsgpu_drawcall_set_pipe_state (ELF 0x17f3a8) writes
    *   slot21 = min_x | (max_x << 16),  slot22 = min_y | (max_y << 16)
    * from ctx+1244/1248/1246/1250 (its own labels scissor_min_x/max_x/y),
    * each clamped to 0x4000, and gates consumption on slot20 bit10
    * (scissor_en; GFX8 S_028A48_VPORT_SCISSOR_ENABLE analogue).
    * The rect is already in the render orientation: st_Clear Y-flips before
    * calling pipe->clear (mesa state_tracker/st_cb_clear.c:505-509), so it
    * MUST NOT be flipped a second time here.  scissor_enable == 0 keeps the
    * previous full-window behaviour byte-for-byte. */
   uint16_t scissor_min_x, scissor_max_x;
   uint16_t scissor_min_y, scissor_max_y;
   uint8_t  scissor_enable;
   /* GOV-0200 + GOV-0467 (**LG1XX_RB_SWAP_FIX 默认开 = 1**): CB SRD channel-order code for
    * the clear target, derived by the caller from pres->format via
    * lg1xx_cb_srd_format().  0 = unset => legacy BGRA8 code (byte-identical). */
   uint32_t cb_srd_format;
};

/* Build the DRAW#1 (clear/frame-start) 128-slot state block.  This is the
 * state-generated counterpart of DRAW#2's lg1xx_state_map_apply(): the clear
 * colour + resolved VAs are the inputs, every other slot is a byte-verified
 * clear-rect constant (named above).  Output is byte-identical to
 * m0b_invivo_b/ib_000001.bin dw[4..131] when the inputs match the capture
 * (clear 0.2/0.4/0.6/1.0, base_hi=1 VAs). */
void lg1xx_draw_state_build_draw1(struct lg1xx_draw_state *s,
                                  const struct lg1xx_draw1_params *p);

/* Fill fixed slots with the captured defaults; all VA/VBO slots remain 0
 * (待填). Guarantees a byte-for-byte match with ib_000001.bin on every
 * non-VA slot. */
void lg1xx_draw_state_init(struct lg1xx_draw_state *s);

void lg1xx_draw_state_set_initiator(struct lg1xx_draw_state *s,
                                    unsigned prim, unsigned num_attrs,
                                    unsigned varying);
void lg1xx_draw_state_set_vertex_count(struct lg1xx_draw_state *s, unsigned n);
/* CB surface base VA (slot 20/21); fixed at 0x20800000 for the internal 256x256
 * render target, but kept as a setter for future surface-layout work. */
void lg1xx_draw_state_set_cb_base_va(struct lg1xx_draw_state *s, uint64_t va);
void lg1xx_draw_state_set_viewport(struct lg1xx_draw_state *s, uint32_t v);

/* Write a 64-bit GPU VA into a (lo,hi) slot pair. */
void lg1xx_draw_state_set_va(struct lg1xx_draw_state *s,
                             unsigned lo_slot, uint64_t va);

/* Set the descriptor-table base VA (slot 76/77) and the fixed descriptor
 * entries (78/79, 100/101, 102/103) to arena_va + their captured offsets. */
void lg1xx_draw_state_set_desc_table(struct lg1xx_draw_state *s, uint64_t arena_va);

/* Event writeback VA pairs. The capture uses TWO separate 16 KB BOs:
 * block 1 (slots 70/71, header 0x410 = cache-flush/inv) and block 2
 * (slots 94/95, header 0x1810 = EOP/fence). Pass 0 to leave unset. */
void lg1xx_draw_state_set_event_va(struct lg1xx_draw_state *s, uint64_t va1,
                                   uint64_t va2);

/* §20-validated X11 render-surface patches: viewport 256/128 (slot116-119),
 * guard band -1/0.0078125 (slot120-123), slot31=0xc3000000, slot20=0x30800000,
 * slot24/25/38/40/49 misc, and render-surface descriptor slot50/51 → cb_va
 * (base_hi=1, format 0x00c60001).  slot21/22 (CB 高 32/slice 数组 = 0x01000000)
 * are textured-quad (1 attr + 1 varying) specific and are backfilled by
 * lg1xx_state_map_apply() via in->textured, NOT here (non-textured draws keep 0).
 * cb_va must be a base_hi=1 (high) VA. */
void lg1xx_draw_state_set_x11_patches(struct lg1xx_draw_state *s, uint64_t cb_va);

/* Emit the DRAW package ([header][0x0f][128 slots] = 130 dwords) into out. */
unsigned lg1xx_draw_state_emit(const struct lg1xx_draw_state *s,
                               uint32_t *out, unsigned max_dw);

/* Emit the full 144-dword gfx IB (preamble + DRAW + trailer + NOP). */
unsigned lg1xx_draw_state_emit_ib(const struct lg1xx_draw_state *s,
                                  uint32_t *out, unsigned max_dw);

/* Emit the 272-dword dual-DRAW IB = [0x88][DRAW#1][DRAW#2][0x88][NOP×8].
 * DRAW#1 is *state-generated* by lg1xx_draw_state_build_draw1() (clear/frame-
 * start rect, default clear colour 0.2/0.4/0.6/1.0); DRAW#2 is the `draw2`
 * block the caller built with lg1xx_state_map_apply().  event1_va/event2_va are
 * DRAW#1's VS/FS program VAs (h13/h14); cb_va is the shared render surface. */
unsigned lg1xx_draw_state_emit_ib_dual(const struct lg1xx_draw_state *draw2,
                                       uint64_t arena_va, uint64_t event1_va,
                                       uint64_t event2_va, uint64_t cb_va,
                                       uint32_t *out, unsigned max_dw);

/* A/B-3 双 DRAW 同 IB 判别（闭源 272dw 布局逐字）。与 emit_ib_dual 的区别：
 *  1) DRAW#1 由调用方传入的 lg1xx_draw1_params 生成（真实 clear 色 + VAs），
 *     而非内置 lg1xx_draw1_defaults；
 *  2) DRAW#2 前补上闭源的第二个 0x00010088 前导（dw[132..135]），使 DRAW#2
 *     头落在 dw[134]、128 槽落在 dw[136..263]，与 ib_000000.bin 逐槽对齐。
 * 布局: [0..3]前导+DRAW#1头 [4..131]DRAW#1 槽 [132..135]前导+DRAW#2头
 *       [136..263]DRAW#2 槽 [264..265]尾 0x88 [266..271]NOP×6（共 272 dw）。 */
unsigned lg1xx_draw_state_emit_ib_dual_tex(const struct lg1xx_draw_state *draw2,
                                           const struct lg1xx_draw1_params *draw1,
                                           uint32_t *out, unsigned max_dw);

/* Fill s with the state-generated DRAW#1 (clear) slots, VA relocated
 * (50/51=cb, 70/71=event1, 76/77=arena, 94/95=event2, 100/101=arena+0x80,
 * 106/107=arena+0x2000), default clear colour 0.2/0.4/0.6/1.0.  Use with
 * emit_ib for a standalone 144-dword DRAW#1. */
void lg1xx_draw_state_set_draw1(struct lg1xx_draw_state *s,
                                uint64_t arena_va, uint64_t event1_va,
                                uint64_t event2_va, uint64_t cb_va);

/* ------------------------------------------------------------------ *
 * DRAW#2 textured-quad state block (M3Q_DRAW2=1 / LG1XX_DRAW2_TEX=1). *
 *                                                                     *
 * 真光栅化 X11 捕获 texquad_x11/ib_000001.bin DRAW#2（dw[134..261]）    *
 * 逐槽对齐的 128-slot 生成器：真实顶点取指 + MIMG 纹理采样。与          *
 * lg1xx_state_map_apply()（程序化 DRAW#2）的区别是逐槽字节对齐真 X11    *
 * 权威捕获，尤其是：initiator 0x41010400、slot8=顶点数-1、event2 头      *
 * 0x1820、event1 param 0x00640401、slot31=-128.0（视口 Y 翻转）、        *
 * slot21/22/25/38/40/49 非 0、viewport 116-119 = {256,256,128,+128}、    *
 * guardband 120-127 X11 值（slot121=-1.0）。唯一的 VA 项按运行期重定位   *
 * （cb_va / vs_va / fs_va / arena desc 表 / VBO SRD / image SRD）。      *
 * slot50/51 写 cb_va 的 GEM 渲染面 SRD（X11 真光栅化同款，base_hi=1）以  *
 * 支持 glReadPixels 读回。                                              *
 * ------------------------------------------------------------------ */
struct lg1xx_draw2_tex_params {
   uint64_t cb_va;          /* render surface (slot 50/51, GEM CB SRD) */
   uint64_t vs_va;          /* VS .text VA (slot 70/71) */
   uint64_t fs_va;          /* FS .text VA (slot 94/95) */
   uint64_t arena_va;       /* desc table base (slot 76/77) */
   unsigned vertex_count;   /* 6 (slot 2 = n, slot 8 = n-1) */
};

void lg1xx_draw_state_build_draw2_tex(struct lg1xx_draw_state *s,
                                      const struct lg1xx_draw2_tex_params *p);

/* ------------------------------------------------------------------ *
 * G-TexFmt: 纹理格式映射规格查询（定义在 lg1xx_texture.c）             *
 *                                                                     *
 * 覆盖范围与「是否有捕获证据」由 lg1xx_texture.c 的 lg1xx_tex_format_  *
 * specs[] 单一来源给出。当前语料（tools/drm/capture 全 78 个目录）中      *
 * 出现的**全部** image SRD 都是 dfmt=0x0A (8_8_8_8) / nfmt=0 (UNORM)， *
 * 故只有 8888 与 32_32/FLOAT 两条是 verified；R8G8B8_UNORM 等**无样本**， *
 * 其 dfmt/nfmt 保持 UNKNOWN（调用方默认值），**不臆造位域**。            *
 *                                                                     *
 * lg1xx_texture_format_mapped(fmt): 该 pipe_format 是否有 verified 映射 *
 *   （true = lg1xx_texture_image_format() 会改写 out 参数）。           *
 * lg1xx_texture_format_spec_note(fmt): 证据/缺口说明（永不为 NULL）。   *
 * 参数用 unsigned 承载 enum pipe_format 值，使 lg1xx_state.h 保持       *
 * stdint-only（a3 纯 C 单测可包含）。                                    *
 * ------------------------------------------------------------------ */
bool lg1xx_texture_format_mapped(unsigned pipe_fmt);
const char *lg1xx_texture_format_spec_note(unsigned pipe_fmt);

#endif /* LG1XX_STATE_H */
