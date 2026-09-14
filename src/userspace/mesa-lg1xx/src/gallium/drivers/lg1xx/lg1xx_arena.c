/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 *
 * Provisional descriptor/constant arena for M0b (see lg1xx_arena.h).
 */

#include <stdio.h>   /* T-VS-SRD-SGPR-ALLATTR: 越界 clamp 的一次性告警 */
#include <stdlib.h>  /* T-VS-SRD-SGPR-ALLATTR: getenv */
#include <string.h>
#include <sys/mman.h>

#include "util/u_memory.h"

#include "lg1xx_arena.h"
#include "lg1xx_state.h"   /* G-MultiTex unit0 偏移断言（纯 stdint 头） */

/* G-MultiTex: lg1xx_state.h 的 unit0 SRD 偏移必须与 arena.h 的权威偏移同源，
 * 否则「unit0 字节不变」的回归护栏就失效。编译期强制两者相等（unit 1..N 的
 * stride 是暂定值，无样本，不在此断言）。 */
_Static_assert(LG1XX_TEX_UNIT_IMG_SRD_OFF == LG1XX_ARENA_IMG_SRD_OFFSET,
               "unit0 image SRD offset must match LG1XX_ARENA_IMG_SRD_OFFSET");
_Static_assert(LG1XX_TEX_UNIT_SAMP_SRD_OFF == LG1XX_ARENA_SAMP_SRD_OFFSET,
               "unit0 sampler SRD offset must match LG1XX_ARENA_SAMP_SRD_OFFSET");
_Static_assert(LG1XX_TEX_UNIT_IMG_SRD_DWORDS * 4 == 0x20,
               "image SRD is 8 dwords");
_Static_assert(LG1XX_TEX_UNIT_SAMP_SRD_DWORDS * 4 == 0x10,
               "sampler SRD is 4 dwords");
/* unit i 的 image+sampler 块 (0x30) 必须落在 stride 内，不得与 unit i+1 重叠。 */
_Static_assert(LG1XX_TEX_UNIT_SAMP_SRD_OFF - LG1XX_TEX_UNIT_IMG_SRD_OFF
                   + LG1XX_TEX_UNIT_SAMP_SRD_DWORDS * 4
               <= LG1XX_TEX_UNIT_SRD_STRIDE,
               "per-unit SRD block must fit in LG1XX_TEX_UNIT_SRD_STRIDE");

struct lg1xx_arena *
lg1xx_arena_create(struct lg1xx_winsys *ws, uint64_t size)
{
   struct lg1xx_arena *arena = CALLOC_STRUCT(lg1xx_arena);

   if (!arena)
      return NULL;

   arena->ws = ws;
   arena->size = size;

   arena->bo = lg1xx_bo_create(ws, size, 0, LG1XX_GEM_DOMAIN_GTT, 0);
   if (!arena->bo)
      goto fail;

   arena->map = lg1xx_bo_map(arena->bo);
   if (arena->map == MAP_FAILED)
      goto fail;

   memset(arena->map, 0, size);

   arena->va = lg1xx_bo_va_map(arena->bo,
                               lg1xx_winsys_va_alloc(ws, size),
                               0, size,
                               LG1XX_VM_PAGE_READABLE |
                               LG1XX_VM_PAGE_EXECUTABLE);
   if (!arena->va)
      goto fail;

   return arena;

fail:
   lg1xx_arena_destroy(arena);
   return NULL;
}

void
lg1xx_arena_destroy(struct lg1xx_arena *arena)
{
   if (!arena)
      return;

   if (arena->bo) {
      if (arena->va)
         lg1xx_bo_va_unmap(arena->bo, arena->va);
      if (arena->map && arena->map != MAP_FAILED)
         lg1xx_bo_unmap(arena->bo);
      lg1xx_bo_destroy(arena->bo);
   }

   FREE(arena);
}

uint64_t
lg1xx_arena_va(struct lg1xx_arena *arena)
{
   return arena->va;
}

struct lg1xx_bo *
lg1xx_arena_bo(struct lg1xx_arena *arena)
{
   return arena->bo;
}

uint64_t
lg1xx_arena_write_shader(struct lg1xx_arena *arena, uint64_t offset,
                         const struct lg1xx_shader *sh)
{
   uint32_t *dst = (uint32_t *)((uint8_t *)arena->map + offset);

   memcpy(dst, sh->code, sh->code_size);

   return arena->va + offset;
}

void
lg1xx_arena_write_shader_desc(struct lg1xx_arena *arena, uint64_t offset,
                              uint64_t target_va,
                              const struct lg1xx_shader *sh)
{
   uint32_t *dst = (uint32_t *)((uint8_t *)arena->map + offset);

   /* Shader resource descriptor (GCN SPI_SHADER_PGM_* register order), 4 dw:
    *   [0] = .text base VA low 32  (SPI_SHADER_PGM_LO)
    *   [1] = .text base VA high 32 (SPI_SHADER_PGM_HI)
    *   [2] = RSRC1 = config[1]     (VGPRS[5:0] / SGPRS[9:6] / FLOAT_MODE ...)
    *   [3] = RSRC2 = config[3]     (SCRATCH_EN / USER_SGPR / baseline bit7)
    * SGPR/VGPR/scratch counts come from sh->config[10] (the .LoongGPU.config,
    * 逆向/参考/ISA参考.md §5). */
   dst[0] = (uint32_t)(target_va & 0xffffffffu);
   dst[1] = (uint32_t)(target_va >> 32);
   dst[2] = sh->config[1];   /* RSRC1 (SGPR/VGPR counts) */
   dst[3] = sh->config[3];   /* RSRC2 */
}

void
lg1xx_arena_rebase_imported(struct lg1xx_arena *arena)
{
   const uint64_t closed_base = 0x1010c0000ull;      /* 闭源 arena VA base */
   const uint64_t closed_end  = closed_base + (16ull << 20); /* +16 MB */
   uint32_t *m = (uint32_t *)arena->map;
   uint64_t num = arena->size / 4;
   uint64_t i;

   if (!arena || !arena->map || arena->map == MAP_FAILED || !arena->va)
      return;

   /* 逐 dword 扫 (lo,hi) 对：base_hi==1 且 base 落在闭源 arena 16MB 窗口内的
    * 是 arena 内部绝对 VA（观测到的唯一一例 = +0xe0 的 shader desc，指向
    * +0x3c00），重定位到本 builder arena 基址 + 同偏移。VBO SRD 的 base
    * (0x102110000，独立 BO) 在窗口外，本函数不动，交由 draw 路径的
    * lg1xx_arena_write_vbo_desc 打补丁。 */
   for (i = 0; i + 1 < num; i++) {
      uint32_t hi = m[i + 1];
      uint64_t base = ((uint64_t)(hi & 0xffu) << 32) | m[i];

      if ((hi & 0xffu) == 1 && base >= closed_base && base < closed_end) {
         uint64_t off = base - closed_base;
         m[i] = (uint32_t)((arena->va + off) & 0xffffffffu);
      }
   }
}

void
lg1xx_arena_write_vbo_desc(struct lg1xx_arena *arena, uint64_t vbo_va,
                           uint32_t stride, uint32_t num_records,
                           uint32_t format)
{
   lg1xx_arena_write_vbo_descs(arena, &vbo_va, &stride, &num_records, &format, 1);
}

/* T-VS-SRD-SGPR-ALLATTR（候选 #24 引入；候选 #25 起**默认开**）：属性描述符链的槽位上限。
 * 取 8 是"留余量"而非拍脑袋到 4：闭源 4 属性档的 arena 链样本缺失
 * （RESULT-4ATTR-ROOTCAUSE.md §5 `CLOSED_4ATTR_ARENA_TRACE = NO_SAMPLE`），
 * 只能由 shader 期望（4 条 s_load，off 0/0x10/0x20/0x30）反推下限 = 4。 */
#define LG1XX_ARENA_VBO_DESC_MAX 8u

/* T-VS-SRD-SGPR-ALLATTR: 三个 env 的语义与优先级（写死，见 RESULT-CAND25.md §2）：
 *   on_a = LG1XX_VS_SRD_SGPR_ALLATTR        **#25 起默认开**：未设/空/其它 ⇒ 真；
 *                                           仅显式 "0"（首字符 '0'）⇒ 假（逃生阀）
 *   on_c = LG1XX_VS_SRD_ALLATTR_CHAIN_ONLY  只开"表侧"（抑制 isel 侧）；默认关
 *   on_g = LG1XX_VS_SRD_ALLATTR_SGPR_ONLY   只开"isel 侧"（抑制表侧）；默认关
 *   chain = (on_a && !on_g) || on_c ;  sgpr = (on_a && !on_c) || on_g
 * ⇒ 全未设 ⇒ 两侧都开（落地态）；ALLATTR=0 ⇒ 两侧都关（回退 #23）；
 *   CHAIN_ONLY 与 SGPR_ONLY 同设且 ALLATTR=0 ⇒ 两侧都开，**不报错**。
 * 真值表（穷举 6^3 组合）见 evidence/gate-truth-table.txt。 */
static bool /* T-VS-SRD-SGPR-ALLATTR */
lg1xx_vs_srd_allattr_chain(void) /* T-VS-SRD-SGPR-ALLATTR */
{ /* T-VS-SRD-SGPR-ALLATTR */
   const char *a = getenv("LG1XX_VS_SRD_SGPR_ALLATTR");         /* T-VS-SRD-SGPR-ALLATTR */
   const char *c = getenv("LG1XX_VS_SRD_ALLATTR_CHAIN_ONLY");   /* T-VS-SRD-SGPR-ALLATTR */
   const char *g = getenv("LG1XX_VS_SRD_ALLATTR_SGPR_ONLY");    /* T-VS-SRD-SGPR-ALLATTR */
   /* on_a 默认开（口径同 #21 的 lg1xx_depth_rb_32bit：唯显式 "0" 关）。 */
   const bool on_a = !(a && a[0] && a[0] == '0'); /* T-VS-SRD-SGPR-ALLATTR */
   const bool on_c = c && c[0] && c[0] != '0'; /* T-VS-SRD-SGPR-ALLATTR */
   const bool on_g = g && g[0] && g[0] != '0'; /* T-VS-SRD-SGPR-ALLATTR */
   return (on_a && !on_g) || on_c; /* T-VS-SRD-SGPR-ALLATTR */
} /* T-VS-SRD-SGPR-ALLATTR */

void
lg1xx_arena_write_vbo_descs(struct lg1xx_arena *arena,
                            const uint64_t *attr_base_va,
                            const uint32_t *attr_stride,
                            const uint32_t *attr_num_records,
                            const uint32_t *attr_format,
                            unsigned count)
{
   uint32_t srd[4];
   uint32_t *dst;
   unsigned i;

   if (!count)
      return;

   /* Captured buffer SRD (§20-validated): {base_lo, base_hi | stride<<16,
    * num_records(=byte size), format}.  num_records is per-attribute
    * (attr_num_records[i] = BO_size − attr base offset, 闭源逐属性递减). */
#define BUILD_SRD(base, stride, nrec, fmt)                                 \
   do {                                                                    \
      srd[0] = (uint32_t)((base) & 0xffffffffu);                           \
      /* T-INDEXED-DRAW (a): base_hi 只占 word1[7:0]（8 位）。原式不掩码，
       * 若 base 带脏高位（资源无 VA/垃圾 VA）会把非地址位写进地址字段。 */ \
      srd[1] = ((uint32_t)((base) >> 32) & 0xffu) | ((stride) << 16);      \
      srd[2] = (nrec);                                                     \
      srd[3] = (fmt);                                                      \
   } while (0)

   /* attr0 -> DESC_C locations (slot 84/85 -> VS s[8:9]):
    *   0x1700 (headless) / 0x1900 (alt) / 0x2b00 (X11).
    * attr1 -> single-chain C+0x10 (方案 C, 与闭源「单链 + 2 SRD 基址区分属性」同构):
    *   0x1710 (headless) / 0x2b10 (X11).
    * DESC_B locations 0x1800 (headless) / 0x2c00 (X11) are left ALL-ZERO
    * (closed-source 2attr semantics: that slot 82/83 area is unused).
    * count==1 writes attr0 to all five legacy offsets (byte-identical). */
   {
      const unsigned offs_c[3] = {
         LG1XX_ARENA_VBO_DESC_OFFSET,  LG1XX_ARENA_VBO_DESC_OFFSET2,
         LG1XX_ARENA_VBO_DESC_OFFSET4,
      };
      const unsigned offs_b[2] = {
         LG1XX_ARENA_VBO_DESC_OFFSET3, LG1XX_ARENA_VBO_DESC_OFFSET5,
      };
      /* attr1 单链落位: DESC_C 基址 + 0x10 (headless 0x1710 / X11 0x2b10). */
      const unsigned offs_c1[2] = {
         LG1XX_ARENA_VBO_DESC_OFFSET  + 0x10,
         LG1XX_ARENA_VBO_DESC_OFFSET4 + 0x10,
      };

      /* attr0 */
      BUILD_SRD(attr_base_va[0], attr_stride[0], attr_num_records[0], attr_format[0]);
      for (i = 0; i < 3; i++) {
         dst = (uint32_t *)((uint8_t *)arena->map + offs_c[i]);
         memcpy(dst, srd, sizeof(srd));
      }
      if (count == 1) {
         /* legacy: also cover the DESC_B locations with the single SRD */
         for (i = 0; i < 2; i++) {
            dst = (uint32_t *)((uint8_t *)arena->map + offs_b[i]);
            memcpy(dst, srd, sizeof(srd));
         }
         return;
      }

      /* DESC_B (0x1800/0x2c00) 在 2attr 下必须保持全零 (闭源空置语义)。 */
      {
         const uint32_t zero[4] = { 0, 0, 0, 0 };
         for (i = 0; i < 2; i++) {
            dst = (uint32_t *)((uint8_t *)arena->map + offs_b[i]);
            memcpy(dst, zero, sizeof(zero));
         }
      }

      /* attr1: 单链落位 (0x1710/0x2b10), base 含 src_offset, num_records 逐属性递减 */
      BUILD_SRD(attr_base_va[1], attr_stride[1], attr_num_records[1], attr_format[1]);
      for (i = 0; i < 2; i++) {
         dst = (uint32_t *)((uint8_t *)arena->map + offs_c1[i]);
         memcpy(dst, srd, sizeof(srd));
      }

      /* attr2: 单链落位 C+0x20 (0x1720/0x2b20)。count>2 时逐份写 (3attr vec3/uv)。 */
      if (count > 2) {
         BUILD_SRD(attr_base_va[2], attr_stride[2], attr_num_records[2], attr_format[2]);
         dst = (uint32_t *)((uint8_t *)arena->map + LG1XX_ARENA_VBO_DESC_OFFSET  + 0x20);
         memcpy(dst, srd, sizeof(srd));
         dst = (uint32_t *)((uint8_t *)arena->map + LG1XX_ARENA_VBO_DESC_OFFSET4 + 0x20);
         memcpy(dst, srd, sizeof(srd));
      }

      /* T-VS-SRD-SGPR-ALLATTR（候选 #24，默认**关**）：把上面 attr2 的写法泛化为
       * attr2..count-1，逐条写单链落位 C+0x10*a（与 attr1/attr2 的"双写"同构）。
       * 依据：4 属性档 shader 在 sbase=8 / off=0x30 读第 4 条 SRD，而本函数原先
       * 在 attr2 之后即结束 ⇒ C+0x30 恒为初始零 ⇒ 取指解出 VA 0 ⇒ 146 real=0x0。
       * ⛔ 门关 ⇒ 本块整体不执行 ⇒ 与 #23 逐字节相同（上面三条 if 原样保留，
       *    不用循环替换默认路径，避免改动 3 属性语义）。 */
      if (lg1xx_vs_srd_allattr_chain() && count > 2) { /* T-VS-SRD-SGPR-ALLATTR */
         unsigned n = count; /* T-VS-SRD-SGPR-ALLATTR */
         if (n > LG1XX_ARENA_VBO_DESC_MAX) { /* T-VS-SRD-SGPR-ALLATTR */
            static bool warned = false; /* T-VS-SRD-SGPR-ALLATTR */
            if (!warned) { /* T-VS-SRD-SGPR-ALLATTR */
               warned = true; /* T-VS-SRD-SGPR-ALLATTR */
               fprintf(stderr, "[lg1xx-reject] vbo-desc-count: count=%u > "
                               "LG1XX_ARENA_VBO_DESC_MAX=%u, clamped\n",
                       count, (unsigned)LG1XX_ARENA_VBO_DESC_MAX); /* T-VS-SRD-SGPR-ALLATTR */
            } /* T-VS-SRD-SGPR-ALLATTR */
            n = LG1XX_ARENA_VBO_DESC_MAX; /* T-VS-SRD-SGPR-ALLATTR */
         } /* T-VS-SRD-SGPR-ALLATTR */
         for (unsigned a = 2; a < n; a++) { /* T-VS-SRD-SGPR-ALLATTR */
            BUILD_SRD(attr_base_va[a], attr_stride[a], attr_num_records[a],
                      attr_format[a]); /* T-VS-SRD-SGPR-ALLATTR */
            dst = (uint32_t *)((uint8_t *)arena->map +
                               LG1XX_ARENA_VBO_DESC_OFFSET + 0x10u * a); /* T-VS-SRD-SGPR-ALLATTR */
            memcpy(dst, srd, sizeof(srd)); /* T-VS-SRD-SGPR-ALLATTR */
            dst = (uint32_t *)((uint8_t *)arena->map +
                               LG1XX_ARENA_VBO_DESC_OFFSET4 + 0x10u * a); /* T-VS-SRD-SGPR-ALLATTR */
            memcpy(dst, srd, sizeof(srd)); /* T-VS-SRD-SGPR-ALLATTR */
         } /* T-VS-SRD-SGPR-ALLATTR */
      } /* T-VS-SRD-SGPR-ALLATTR */
   }
#undef BUILD_SRD
}
