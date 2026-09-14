/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 *
 * pipe_context for the LG1xx gallium driver.
 *
 * M0b scope: create_fs_state/create_vs_state return embedded minimal shader
 * objects (tools/isa/shaders), draw_vbo/clear assemble a real DRAW 0x89 IB via
 * lg1xx_state.c and **submit** the resulting CS by default (updated GOV-0466:
 * `LG1XX_NO_SUBMIT` now defaults to **0**; set `LG1XX_NO_SUBMIT=1` to revert to
 * dump-only, the old M0b behaviour). The only missing replay parameter is the CB surface
 * base (context-init state, reverse-engineered in parallel by the capture lab).
 */

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <poll.h>
#include <unistd.h>

#include "pipe/p_defines.h"
#include "pipe/p_state.h"
#include "pipe/p_context.h"
#include "pipe/p_screen.h"
#include "util/u_memory.h"
#include "util/u_inlines.h"
#include "util/u_transfer.h"
#include "util/format/u_format.h"
#include "util/u_upload_mgr.h"
#include "util/u_debug_cb.h"
#include "util/u_sample_positions.h"
#include "util/u_resource.h"
#include "util/u_surface.h"   /* util_clear_texture_sw (LG1XX_CLEAR_TEXTURE arm) */
#include "util/u_debug.h"
#include "util/os_file.h"

#include "lg1xx_screen.h"
#include "lg1xx_context.h"
#include "lg1xx_shader.h"
#include "lg1xx_compiler.h"
#include "lg1xx_oracle.h"   /* LG1XX_SHADER_ORACLE 诊断模式 (env 门控, 默认零变化) */
#include "lg1xx_state.h"
#include "lg1xx_state_map.h"
#include "lg1xx_texture.h"
#include "lg1xx_surface.h"
#include "lg1xx_readback.h"
#include "lg1xx_cpu_barrier.h"   /* 上传侧 CPU 屏障 (UMA 无硬件一致性) */
#include "drm-uapi/loonggpu_drm.h"
#include <sys/ioctl.h>
#include <errno.h>
#include "lg1xx_arena.h"

/* Provisional arena size (M0b): shader code at +0x2800/+0x2c00, descriptor
 * entries at +0xe0. The real driver uses a 16 MB arena. */
#define LG1XX_ARENA_SIZE 65536

/* struct lg1xx_context now lives in lg1xx_context.h (A1): the recorded pipe
 * state + dirty mask live there so the unit test in tools/isa/a1/ can
 * #include the header and exercise the recorders without the winsys/arena/
 * state object files. */

/* M2 multi-context fixed-VA fix: monotonic per-process context counter.
 * The layout constants (LG1XX_FIXED_VA_BASE / LG1XX_VA_CONTEXT_STRIDE /
 * LG1XX_*_VA_OFF) live in lg1xx_context.h as the single source of truth and
 * are shared with tools/isa/m2ctx (the offline multi-context self-test). */
static uint64_t lg1xx_va_context_counter;

/* Allocate a per-context fixed-VA window (0x105000000 + N × 16MB).  N starts
 * at 0 so context #0 reproduces the validated pre-fix layout exactly.
 * __sync_fetch_and_add keeps the base unique under concurrent context
 * creation (EGL may build contexts on several threads). */
static uint64_t
lg1xx_alloc_va_base(void)
{
   return lg1xx_context_va_base(
      (uint64_t)__sync_fetch_and_add(&lg1xx_va_context_counter, 1));
}

/* lg1xx_context() accessor is a static inline in lg1xx_context.h (A1). */

/* ------------------------------------------------------------------ */
/* M0b: IB dump / arena / submit helpers                              */
/* ------------------------------------------------------------------ */

static void
lg1xx_dump_ib(const char *label, const uint32_t *ib, unsigned num_dw)
{
   const char *path = os_get_option("LG1XX_IB_DUMP_FILE");
   FILE *f = NULL;
   unsigned i;

   if (path)
      f = fopen(path, "w");

   for (i = 0; i < num_dw; i++) {
      char line[64];
      snprintf(line, sizeof(line), "[%3d] 0x%08x\n", i, ib[i]);
      if (f)
         fputs(line, f);
      else
         fputs(line, stderr);
   }

   if (f)
      fclose(f);
   else
      fprintf(stderr, "lg1xx: %s: dumped %u dwords (set LG1XX_IB_DUMP_FILE to write a file)\n",
              label, num_dw);
}

/* ------------------------------------------------------------------ */
/* E-9b(a): builder 外部 IB 加载模式 helper                           */
/* ------------------------------------------------------------------ */

/* Read an entire file into a heap buffer.  Returns 0 and sets *out (malloc'd;
 * NULL for an empty file) / *out_len, or -1 on open/read failure.  Caller
 * frees *out. */
static int
lg1xx_read_file(const char *path, void **out, size_t *out_len)
{
   FILE *f;
   long n;

   *out = NULL;
   *out_len = 0;
   if (!path)
      return -1;

   f = fopen(path, "rb");
   if (!f)
      return -1;
   if (fseek(f, 0, SEEK_END) != 0 || (n = ftell(f)) < 0) {
      fclose(f);
      return -1;
   }
   rewind(f);
   if (n == 0) {
      fclose(f);
      return 0;
   }
   *out = malloc((size_t)n);
   if (!*out) {
      fclose(f);
      return -1;
   }
   if (fread(*out, 1, (size_t)n, f) != (size_t)n) {
      free(*out);
      *out = NULL;
      fclose(f);
      return -1;
   }
   fclose(f);
   *out_len = (size_t)n;
   return 0;
}

/* Import a file into a BO's CPU mapping (zero-fill then copy).  Used to load
 * the closed-source VS2/FS2 (h15/h16) shader bytes over the builder's compiled
 * output.  No-op when path is NULL or the BO is absent/unmappable. */
static void
lg1xx_bo_load_file(struct lg1xx_bo *bo, const char *path)
{
   void *img = NULL, *m;
   size_t len = 0;

   if (!bo || !path)
      return;
   if (lg1xx_read_file(path, &img, &len))
      return;
   m = lg1xx_bo_map(bo);
   if (m != MAP_FAILED) {
      uint64_t sz = lg1xx_bo_size(bo);

      memset(m, 0, sz);
      if (len)
         memcpy(m, img, len < sz ? len : (size_t)sz);
      printf("[lg1xx] BO_IMPORT: %zu bytes from %s\n", len, path);
   }
   free(img);
}

/* One semantic BO -> handle/VA/size line for the LG1XX_BO_DUMP table. */
static void
lg1xx_bo_dump_one(FILE *f, const char *name, struct lg1xx_bo *bo, uint64_t va)
{
   if (!bo)
      return;
   fprintf(f, "%-8s handle=%u va=0x%llx size=%llu\n", name,
           lg1xx_bo_handle(bo), (unsigned long long)va,
           (unsigned long long)lg1xx_bo_size(bo));
}

/* E-9b(a): LG1XX_BO_DUMP=<path> —— 提交前把语义 BO 的 handle→VA 映射 dump 成
 * 文本。reloc_ib_to_builder.py 据此把闭源 ib_000001.bin 的 SRD VA 重定位到
 * builder 的对应 BO VA（arena VA 由 vamgr 高窗分配，逐进程可能不同，以本表为
 * 权威）。 */
static void
lg1xx_context_bo_dump(struct lg1xx_context *ctx)
{
   const char *path = os_get_option("LG1XX_BO_DUMP");
   FILE *f;

   if (!path)
      return;
   f = fopen(path, "w");
   if (!f) {
      fprintf(stderr, "lg1xx: BO_DUMP open %s failed\n", path);
      return;
   }

   fprintf(f, "# lg1xx BO dump (LG1XX_BO_DUMP)\n");
   lg1xx_bo_dump_one(f, "arena", ctx->arena ? lg1xx_arena_bo(ctx->arena) : NULL,
                     ctx->arena ? lg1xx_arena_va(ctx->arena) : 0);
   lg1xx_bo_dump_one(f, "cb",      ctx->cb_bo,       ctx->cb_va);
   lg1xx_bo_dump_one(f, "vs1",     ctx->draw1_vs_bo, ctx->draw1_vs_va);
   lg1xx_bo_dump_one(f, "fs1",     ctx->draw1_fs_bo, ctx->draw1_fs_va);
   lg1xx_bo_dump_one(f, "vs1tex",  ctx->draw1_vs_tex_bo, ctx->draw1_vs_tex_va);
   lg1xx_bo_dump_one(f, "fs1tex",  ctx->draw1_fs_tex_bo, ctx->draw1_fs_tex_va);
   lg1xx_bo_dump_one(f, "vs2",     ctx->event_bo,    ctx->event_va);
   lg1xx_bo_dump_one(f, "fs2",     ctx->event_bo2,   ctx->event_va2);
   lg1xx_bo_dump_one(f, "vbo",     ctx->vbo_bo,      ctx->vbo_va);
   lg1xx_bo_dump_one(f, "staging", ctx->staging_bo,  ctx->staging_va);
   fclose(f);
}

static void
lg1xx_context_prepare_arena(struct lg1xx_context *ctx)
{
   struct lg1xx_screen *screen = lg1xx_screen(ctx->base.screen);
   const char *arena_import = os_get_option("LG1XX_ARENA_IMPORT");

   /* E-9b(a): arena 尺寸保持 64KB（与 BO_DUMP 运行一致，arena VA 逐进程稳定）。
    * 闭源 IB 引用的描述符偏移 ≤ +0x3400 且 +0xe0 的 shader desc 指向 +0x3c00，
    * 均在 64KB 内——闭源 16MB arena 的前 64KB 已覆盖全部被引用内容。 */
   if (!ctx->arena) {
      ctx->arena = lg1xx_arena_create(screen->ws, LG1XX_ARENA_SIZE);
      if (!ctx->arena)
         return;
   }

   /* E-9b(a): 闭源 arena 快照导入（一次性，取前 64KB，覆盖全部被引用描述符），
    * 并重定位其内部绝对 VA。导入后跳过 builder 自生 shader .text/desc 写入
    * （见下），闭源描述符堆逐字保留；VBO SRD 的 base 由 draw 路径的
    * lg1xx_arena_write_vbo_desc 补丁到 builder VBO。 */
   if (arena_import && !ctx->arena_imported) {
      void *img = NULL;
      size_t len = 0;

      if (lg1xx_read_file(arena_import, &img, &len) == 0) {
         size_t n = len < ctx->arena->size ? len : ctx->arena->size;

         if (img && n)
            memcpy(ctx->arena->map, img, n);
         ctx->arena_imported = true;
         printf("[lg1xx] ARENA_IMPORT: %zu bytes from %s\n", n, arena_import);
         lg1xx_arena_rebase_imported(ctx->arena);
      }
      free(img);
   }

   /* §73 实验 B：LG1XX_NO_ARENA_WRITES=1 时跳过一切 arena 内存写入，
    * arena 保持全零（含 shader/desc/VBO SRD 五处）——只保留 arena BO/VA 映射。
    * E-9b(a)：LG1XX_ARENA_IMPORT 导入后同样跳过 builder 自生 shader
    * .text/desc 写入，保留闭源描述符堆内容。 */
   if (os_get_option("LG1XX_NO_ARENA_WRITES") || ctx->arena_imported)
      return;

   /* A4: (re)write the bound shaders' .text and their shader resource
    * descriptors on every draw, so a shader (re)bound after arena creation is
    * reflected.  Layout: FS .text @0x2800 with its descriptor @0xe0, VS .text
    * @0x2c00 with its descriptor @0xf0 (docs/命令流捕获分析.md §9.2/§14/§15). */
   if (ctx->fs) {
      uint64_t fs_va = lg1xx_arena_write_shader(ctx->arena,
                                                LG1XX_ARENA_FS_OFFSET, ctx->fs);
      lg1xx_arena_write_shader_desc(ctx->arena, LG1XX_ARENA_DESC_OFFSET,
                                    fs_va, ctx->fs);
   }
   if (ctx->vs) {
      uint64_t vs_va = lg1xx_arena_write_shader(ctx->arena,
                                                LG1XX_ARENA_VS_OFFSET, ctx->vs);
      lg1xx_arena_write_shader_desc(ctx->arena, LG1XX_ARENA_DESC_OFFSET + 0x10,
                                    vs_va, ctx->vs);
   }
}

/* 16 KB event writeback BOs (first-frame success probe: the GPU writes the
 * 0x5a5a5000 poison value here if the DRAW actually executes). The capture uses
 * TWO separate BOs — block 1 (cache flush) and block 2 (EOP). */
static void
lg1xx_context_prepare_event_bo(struct lg1xx_context *ctx)
{
   struct lg1xx_screen *screen = lg1xx_screen(ctx->base.screen);
   void *map;

   if (ctx->event_bo)
      return;

   ctx->event_bo = lg1xx_bo_create(screen->ws, 16384, 0, LG1XX_GEM_DOMAIN_GTT, 0);
   if (!ctx->event_bo)
      return;
   ctx->event_va = lg1xx_bo_va_map(ctx->event_bo,
                                   ctx->va_base + LG1XX_VS_PROG_VA_OFF,
                                   0, 16384,
                                   LG1XX_VM_PAGE_READABLE |
                                   LG1XX_VM_PAGE_EXECUTABLE);
   if (!ctx->event_va)
      return;
   map = lg1xx_bo_map(ctx->event_bo);
   if (map != MAP_FAILED)
      memset(map, 0, 16384);

   ctx->event_bo2 = lg1xx_bo_create(screen->ws, 16384, 0, LG1XX_GEM_DOMAIN_GTT, 0);
   if (!ctx->event_bo2)
      return;
   ctx->event_va2 = lg1xx_bo_va_map(ctx->event_bo2,
                                    ctx->va_base + LG1XX_FS_PROG_VA_OFF,
                                    0, 16384,
                                    LG1XX_VM_PAGE_READABLE |
                                    LG1XX_VM_PAGE_EXECUTABLE);
   if (!ctx->event_va2)
      return;
   map = lg1xx_bo_map(ctx->event_bo2);
   if (map != MAP_FAILED)
      memset(map, 0, 16384);
}

/* 256KB render-surface GEM BO at base_hi=1 high VA (§20: slot50/51 target).
 * This is the GEM surface pixels land in — the "headless 空跑" fix. */
static void
lg1xx_context_prepare_cb(struct lg1xx_context *ctx)
{
   struct lg1xx_screen *screen = lg1xx_screen(ctx->base.screen);
   void *map;

   if (ctx->cb_bo)
      return;

   ctx->cb_bo = lg1xx_bo_create(screen->ws, 262144, 0, LG1XX_GEM_DOMAIN_GTT, 0);
   if (!ctx->cb_bo)
      return;
   ctx->cb_va = lg1xx_bo_va_map(ctx->cb_bo,
                                ctx->va_base + LG1XX_CB_SURFACE_VA_OFF,
                                0, 262144,
                                LG1XX_VM_PAGE_READABLE | LG1XX_VM_PAGE_WRITEABLE |
                                LG1XX_VM_PAGE_EXECUTABLE);
   if (!ctx->cb_va)
      return;
   /* 闭源对 CB 发 GEM_METADATA tiling=0x601002（我们此前完全缺失的 ioctl）。
    * §73 实验 A 已证该值非根因（去掉仍零）——保持闭源同款。 */
   lg1xx_bo_set_metadata(ctx->cb_bo, 0x601002ull);
   map = lg1xx_bo_map(ctx->cb_bo);
   if (map != MAP_FAILED)
      memset(map, 0, 262144);
   ctx->cb_surface_va = ctx->va_base + LG1XX_CB_SURFACE_VA_OFF;
}

/* §63: surface_bo (0x30800000 low-range map) 已移除——§51 证明低段映射破坏取指，
 * 且 prepare_surface 自 §52.1 起已无调用点（死代码）。 */

/* §42: VBO vertex-data BO (24B triangle: (-1,-1)(1,-1)(0,1) as 6 floats).
 * The VBO vertex-fetch descriptor at arena+0x1700 points here. */
static void
lg1xx_context_prepare_vbo(struct lg1xx_context *ctx)
{
   struct lg1xx_screen *screen = lg1xx_screen(ctx->base.screen);
   static const uint32_t vbo_data[6] = {
      0xbf800000, 0xbf800000,  /* -1.0f, -1.0f */
      0x3f800000, 0xbf800000,  /*  1.0f, -1.0f */
      0x00000000, 0x3f800000,  /*  0.0f,  1.0f */
   };
   void *m;

   if (ctx->vbo_bo)
      return;

   ctx->vbo_bo = lg1xx_bo_create(screen->ws, 16384, 0, LG1XX_GEM_DOMAIN_GTT, 0);
   if (!ctx->vbo_bo)
      return;
   ctx->vbo_va = lg1xx_bo_va_map(ctx->vbo_bo, ctx->va_base + LG1XX_VBO_VA_OFF,
                                 0, 16384,
                                 LG1XX_VM_PAGE_READABLE | LG1XX_VM_PAGE_WRITEABLE |
                                 LG1XX_VM_PAGE_EXECUTABLE);
   if (!ctx->vbo_va)
      return;
   m = lg1xx_bo_map(ctx->vbo_bo);
   if (m != MAP_FAILED) {
      memset(m, 0, 16384);
      /* §65: VBO 顶点数据改由 XDMA(staging→VBO) 上传，不再 CPU 直写 VBO。 */
   }
}


/* T-V0-PROBE: 主开关（未设 / "" / "0" ⇒ 关，零行为）。 */
static bool /* T-V0-PROBE */
lg1xx_v0_probe_on(void) /* T-V0-PROBE */
{ /* T-V0-PROBE */
   const char *v = os_get_option("LG1XX_V0_PROBE"); /* T-V0-PROBE */
   return v && v[0] && strcmp(v, "0") != 0; /* T-V0-PROBE */
} /* T-V0-PROBE */

/* T-V0-PROBE: V2 掩码模式（仅字面量 "mask"）。 */
static bool /* T-V0-PROBE */
lg1xx_v0_probe_mode_mask(void) /* T-V0-PROBE */
{ /* T-V0-PROBE */
   const char *v = os_get_option("LG1XX_V0_PROBE_MODE"); /* T-V0-PROBE */
   return v && strcmp(v, "mask") == 0; /* T-V0-PROBE */
} /* T-V0-PROBE */

/* T-V0-PROBE: 探针落在**预设 vbo BO 的最后 4 KiB**（[0x2000,0x3000)）——
 * T-V0-PROBE: 复用已映射且 GPU 可写（READ|WRITE|EXEC）的 ctx->vbo_va，
 * T-V0-PROBE: 不新建 BO、不自行 va_map（自发 va_map(0) 会得 VA=0 → 写 VA 0 → fault）。
 * T-V0-PROBE: 返回 0 ⇒ 探针不可用（调用方**必须**打印 DISABLED 且不写 SRD）。 */
static uint64_t /* T-V0-PROBE */
lg1xx_v0_probe_target_va(struct lg1xx_context *ctx) /* T-V0-PROBE */
{ /* T-V0-PROBE */
   lg1xx_context_prepare_vbo(ctx); /* 幂等: 已建则立即返回 */ /* T-V0-PROBE */
   if (!ctx->vbo_bo || !ctx->vbo_va) /* T-V0-PROBE */
      return 0; /* T-V0-PROBE */
   return ctx->vbo_va + 0x2000u; /* T-V0-PROBE */
} /* T-V0-PROBE */

/* T-V0-PROBE: 启动时打印目标与自检（VA 必须非 0）。 */
static void /* T-V0-PROBE */
lg1xx_context_prepare_v0_probe(struct lg1xx_context *ctx) /* T-V0-PROBE */
{ /* T-V0-PROBE */
   static bool announced = false; /* 只打印一次 */ /* T-V0-PROBE */
   const uint64_t va = lg1xx_v0_probe_target_va(ctx); /* T-V0-PROBE */
   if (!va) { /* T-V0-PROBE */
      fprintf(stderr, "[dbg-v0] DISABLED: no vbo VA (bo=%p vbo_va=0x%llx)\n", /* T-V0-PROBE */
              (void *)ctx->vbo_bo, (unsigned long long)ctx->vbo_va); /* T-V0-PROBE */
      return; /* T-V0-PROBE */
   } /* T-V0-PROBE */
   if (announced) /* T-V0-PROBE */
      return; /* T-V0-PROBE */
   announced = true; /* T-V0-PROBE */
   fprintf(stderr, "[dbg-v0] probe target = vbo_va(0x%llx) + 0x2000 = 0x%llx " /* T-V0-PROBE */
                   "mode=%s slots=%u\n", /* T-V0-PROBE */
           (unsigned long long)ctx->vbo_va, (unsigned long long)va, /* T-V0-PROBE */
           lg1xx_v0_probe_mode_mask() ? "mask" : "scalar", /* T-V0-PROBE */
           lg1xx_v0_probe_mode_mask() ? 1024u : 1u); /* T-V0-PROBE */
} /* T-V0-PROBE */

/* T-V0-PROBE: 打印上一 draw 捕获值（分布）并清零本 draw 的区间。 */
static void /* T-V0-PROBE */
lg1xx_context_dump_v0_probe(struct lg1xx_context *ctx) /* T-V0-PROBE */
{ /* T-V0-PROBE */
   const char *oe = os_get_option("LG1XX_V0_PROBE_OFF"); /* T-V0-PROBE */
   const unsigned off = (oe && oe[0]) ? (unsigned)(strtoul(oe, NULL, 0) & 0xffu) : 0u; /* T-V0-PROBE */
   const uint64_t va = lg1xx_v0_probe_target_va(ctx); /* T-V0-PROBE */
   uint8_t *base; /* T-V0-PROBE */
   uint32_t *m; /* T-V0-PROBE */
   if (!va) /* T-V0-PROBE */
      return; /* T-V0-PROBE */
   base = (uint8_t *)lg1xx_bo_map(ctx->vbo_bo); /* T-V0-PROBE */
   if (!base || base == MAP_FAILED) /* T-V0-PROBE */
      return; /* T-V0-PROBE */
   m = (uint32_t *)(base + 0x2000u); /* T-V0-PROBE */
   if (lg1xx_v0_probe_mode_mask()) { /* T-V0-PROBE */
      unsigned i, n = 0, shown = 0, ramp = 1, same = 1, maxi = 0; /* T-V0-PROBE */
      uint32_t first = 0; /* T-V0-PROBE */
      for (i = 0; i < 1024; i++) { /* T-V0-PROBE */
         if (m[i] == 0) /* T-V0-PROBE */
            continue; /* T-V0-PROBE */
         if (n == 0) first = m[i]; else if (m[i] != first) same = 0; /* T-V0-PROBE */
         if ((m[i] & 0x3ffu) != i) ramp = 0; /* 值 ≡ 位置 ⇒ 索引位型 */ /* T-V0-PROBE */
         if (i > maxi) maxi = i; /* T-V0-PROBE */
         if (shown < 8) { /* T-V0-PROBE */
            fprintf(stderr, "[dbg-v0] map[%u] = 0x%08x\n", i, m[i]); /* T-V0-PROBE */
            shown++; /* T-V0-PROBE */
         } /* T-V0-PROBE */
         n++; /* T-V0-PROBE */
      } /* T-V0-PROBE */
      fprintf(stderr, "[dbg-v0] mask map: nonzero=%u/1024 maxidx=%u first=0x%08x class=%s\n", /* T-V0-PROBE */
              n, maxi, first, /* T-V0-PROBE */
              n == 0 ? "empty" : same ? (first == 0x3f800000u ? "constant-1.0f" : "constant")
                                     : ramp ? "ramp-value==index" : "sparse/other"); /* T-V0-PROBE */
      memset(m, 0, 4096); /* 清空本 draw 区间 [0x2000,0x3000) */ /* T-V0-PROBE */
   } else { /* T-V0-PROBE */
      uint32_t *p = (uint32_t *)((uint8_t *)m + off); /* T-V0-PROBE */
      fprintf(stderr, "[dbg-v0] prev draw v0[0..3] = %08x %08x %08x %08x " /* T-V0-PROBE */
                      "(off=%u %s)\n", /* T-V0-PROBE */
              p[0], p[1], p[2], p[3], off, /* T-V0-PROBE */
              p[0] == 0x3f800000u ? "== 1.0f(float)" : /* T-V0-PROBE */
              (p[0] < 0x100000u ? "< 1Mi (index-like)" : "other")); /* T-V0-PROBE */
      memset(m, 0, 256); /* 清空 [0x3000,0x3100) */ /* T-V0-PROBE */
   } /* T-V0-PROBE */
   fflush(stderr); /* T-V0-PROBE */
} /* T-V0-PROBE */

/* T-V0-PROBE: 探针 SRD {base=vbo_va+0x2000, stride=(mask?4:0), nrec=(mask?1024:64),
 * T-V0-PROBE: fmt=R32G32_FLOAT}，落在 arena 三个 VBO-SRD 候选基址 +0x30。
 * T-V0-PROBE: **base 为 0 时直接返回**（绝不让 shader 往 VA 0 写）。 */
static void /* T-V0-PROBE */
lg1xx_context_write_v0_probe_srd(struct lg1xx_context *ctx) /* T-V0-PROBE */
{ /* T-V0-PROBE */
   static const unsigned offs[3] = { /* T-V0-PROBE */
      LG1XX_ARENA_VBO_DESC_OFFSET, LG1XX_ARENA_VBO_DESC_OFFSET2, /* T-V0-PROBE */
      LG1XX_ARENA_VBO_DESC_OFFSET4, /* T-V0-PROBE */
   }; /* T-V0-PROBE */
   const uint64_t va = lg1xx_v0_probe_target_va(ctx); /* T-V0-PROBE */
   uint32_t srd[4]; /* T-V0-PROBE */
   unsigned i; /* T-V0-PROBE */
   if (!ctx->arena || !va) /* T-V0-PROBE */
      return; /* T-V0-PROBE */
   srd[0] = (uint32_t)(va & 0xffffffffu); /* T-V0-PROBE */
   srd[1] = (uint32_t)(va >> 32) | /* T-V0-PROBE */
            (lg1xx_v0_probe_mode_mask() ? (4u << 16) : 0u); /* T-V0-PROBE */
   srd[2] = lg1xx_v0_probe_mode_mask() ? 1024u : 64u; /* T-V0-PROBE */
   srd[3] = lg1xx_v0_probe_mode_mask() ? 0x00027204u  /* R32_FLOAT: 单 dword 访问 */
                                       : 0x0005f22c; /* R32G32_FLOAT(真机锚点) */ /* T-V0-PROBE */
   for (i = 0; i < 3; i++) /* T-V0-PROBE */
      memcpy((uint8_t *)ctx->arena->map + offs[i] + 0x30, srd, sizeof(srd)); /* T-V0-PROBE */
} /* T-V0-PROBE */

/* T-V0-PROBE: 读回时机开关（draw|flush|both；未设 / both ⇒ 两处都读）。
 * T-V0-PROBE: 单 draw 客户端（m3q/normal）没有"下一次 draw"，必须靠 flush 读回。 */
static bool /* T-V0-PROBE */
lg1xx_v0_probe_when(const char *at) /* T-V0-PROBE */
{ /* T-V0-PROBE */
   const char *v = os_get_option("LG1XX_V0_PROBE_WHEN"); /* T-V0-PROBE */
   if (!v || !v[0] || strcmp(v, "both") == 0) /* T-V0-PROBE */
      return true; /* T-V0-PROBE */
   return strcmp(v, at) == 0; /* T-V0-PROBE */
} /* T-V0-PROBE */

/* T-V0-PROBE: 统一入口（at_flush=false ⇒ draw 末；true ⇒ 提交/呈现时）。 */
static void /* T-V0-PROBE */
lg1xx_context_maybe_dump_v0_probe(struct lg1xx_context *ctx, bool at_flush) /* T-V0-PROBE */
{ /* T-V0-PROBE */
   if (!lg1xx_v0_probe_on()) /* T-V0-PROBE */
      return; /* T-V0-PROBE */
   lg1xx_context_prepare_v0_probe(ctx); /* T-V0-PROBE */
   if (!lg1xx_v0_probe_when(at_flush ? "flush" : "draw")) /* T-V0-PROBE */
      return; /* T-V0-PROBE */
   lg1xx_context_dump_v0_probe(ctx); /* T-V0-PROBE */
} /* T-V0-PROBE */

/* §48: one-time warm-up NOP DRAW (after RESERVE_VMID). The first CS triggers
 * vm_flush + pasid_mapping on the ring; do it before the real DRAW. */
static void
lg1xx_warmup(struct lg1xx_context *ctx)
{
   struct lg1xx_cs *cs;
   uint64_t seq;
   struct lg1xx_fence *f;
   bool w;

   if (ctx->warmup_done)
      return;
   ctx->warmup_done = true;

   cs = lg1xx_cs_create(lg1xx_screen(ctx->base.screen)->ws, ctx->ctx);
   if (!cs)
      return;

   lg1xx_cs_add_dword(cs, LG1XX_GSPKT(LG1XX_GSPKT_NOP, 0));
   seq = lg1xx_cs_flush(cs);
   f = lg1xx_fence_create(ctx->ctx, seq);
   w = lg1xx_fence_wait(f, os_time_get_nano() + 3000000000ull);
   printf("[lg1xx] WARMUP seq=%llu WAIT=%s fence=%llu\n",
          (unsigned long long)seq, w ? "status=0" : "超时",
          (unsigned long long)lg1xx_cs_read_fence(cs));
   lg1xx_fence_destroy(f);
   lg1xx_cs_destroy(cs);
}

/* ------------------------------------------------------------------ */
/* LG1XX_WARMUP: 第一层 miss 修复 —— warmup 首提交流程                  */
/*                                                                     */
/* builder 容器首提交 miss 定谳（builder与复刻容器差异事实表 §5）：      */
/* 第一层 = 进程/容器早期的某个提交 miss，与窗口慢变量耦合；重提交可破。 */
/* warmup = 在首次真正 DRAW 提交前，用同一提交容器（ctx->submit / ctx2，  */
/* 不新开 ctx）先发一次 sacrificial 提交吸收首提 miss，使真 DRAW 首提即中。*/
/*                                                                     */
/* 模式（LG1XX_WARMUP，默认关）：                                       */
/*   1 = 方案 A（首选）：双/单 DRAW IB 同一生成路径，CB → 丢弃 BO；      */
/*   2 = 方案 C（观测）：同 A，读回结果判 warmup 是否 miss（真机观测）； */
/*   3 = 方案 B（最小）：16dw NOP/0x88 段 IB + fence 等待。              */
/*                                                                     */
/* 交互：NO_SUBMIT 下不调用（warmup 也跳过）；EXTERNAL_IB 下仍发（吸收   */
/* miss），但用 builder 自生 IB 而非外部 IB（外部 IB 才是要保护的真提交）。*/
/* ------------------------------------------------------------------ */

/* 丢弃 CB：尺寸 = 真 CB 同款 256KB（§69 红线：RB 越界写会挂死 gfx ring；
 * warmup IB 与真 IB 同 viewport/表面几何，写范围 = 256×256×4 = 256KB，丢弃
 * CB 必须 ≥256KB）。固定 VA 0x105060000（在 DRAW1_FS 0x105058000 之后，与
 * 0x1050xxxx 固定族不冲突）。闭源 CB 同款 tiling metadata + R|W|E 映射。 */
static void
lg1xx_context_prepare_warmup_cb(struct lg1xx_context *ctx)
{
   struct lg1xx_screen *screen = lg1xx_screen(ctx->base.screen);
   void *map;

   if (ctx->warmup_cb_bo)
      return;

   ctx->warmup_cb_bo = lg1xx_bo_create(screen->ws, 262144, 0, LG1XX_GEM_DOMAIN_GTT, 0);
   if (!ctx->warmup_cb_bo)
      return;
   ctx->warmup_cb_va = lg1xx_bo_va_map(ctx->warmup_cb_bo,
                                       ctx->va_base + LG1XX_WARMUP_CB_VA_OFF,
                                       0, 262144,
                                       LG1XX_VM_PAGE_READABLE | LG1XX_VM_PAGE_WRITEABLE |
                                       LG1XX_VM_PAGE_EXECUTABLE);
   if (!ctx->warmup_cb_va)
      return;
   lg1xx_bo_set_metadata(ctx->warmup_cb_bo, 0x601002ull);
   map = lg1xx_bo_map(ctx->warmup_cb_bo);
   if (map != MAP_FAILED)
      memset(map, 0, 262144);
}

/* 方案 B：最小 16dw NOP/0x88 段 IB —— [0x88][payload 0x3] + NOP×14。 */
static unsigned
lg1xx_warmup_fill_nop_ib(uint32_t ib[16])
{
   unsigned i;

   ib[0] = LG1XX_GSPKT(LG1XX_GSPKT_EVENT, 1);   /* 0x00010088 段边界 */
   ib[1] = 0x00000003;
   for (i = 2; i < 16; i++)
      ib[i] = LG1XX_GSPKT(LG1XX_GSPKT_NOP, 0);   /* 0x00000080 */
   return 16;
}

/* warmup 静默读回：fence 等待（绝对 deadline 3s）+ dbar + msync + 扫丢弃 CB，
 * 打 [warmup] 前缀行（不打 [cb-read]，避免污染真 DRAW 的 runbook grep 目标）。
 * cb_bo==NULL（方案 B）时只报 fence 状态。返回 fence 是否 status=0。 */
static bool
lg1xx_warmup_readback(struct lg1xx_bo *cb_bo, struct lg1xx_fence *fence,
                      const char *what)
{
   uint64_t abs_deadline = os_time_get_nano() + 3000000000ull;
   bool fence_ok = lg1xx_fence_wait(fence, abs_deadline);
   unsigned nonzero = 0, i;
   uint32_t *p;

   if (cb_bo) {
      __builtin_loongarch_dbar(0);
      p = (uint32_t *)lg1xx_bo_map(cb_bo);
      if (p != MAP_FAILED) {
         msync(p, LG1XX_CB_BYTES, MS_SYNC | MS_INVALIDATE);
         for (i = 0; i < LG1XX_CB_DWORDS; i++)
            if (p[i])
               nonzero++;
      }
      printf("[warmup] %s fence=%s discard-CB 非零=%u/65536 %s\n",
             what, fence_ok ? "status=0" : "超时", nonzero,
             nonzero == LG1XX_CB_DWORDS ? "HIT" : "MISS/吸收");
   } else {
      printf("[warmup] %s fence=%s\n", what, fence_ok ? "status=0" : "超时");
   }
   return fence_ok;
}

/* 发一次 sacrificial warmup 提交。warmup_mode: 1=方案A / 2=方案C / 3=方案B。
 * `state` = 真 DRAW 的 DRAW#2 状态块（方案 A/C 复用它重生成 warmup IB）；dual =
 * LG1XX_WITH_DUAL 是否开启（决定用双 DRAW 还是单 DRAW 生成路径）。 */
static void
lg1xx_warmup_first_layer(struct lg1xx_context *ctx, unsigned warmup_mode,
                         const struct lg1xx_draw_state *state, int dual)
{
   uint32_t warmup_ib[LG1XX_IB_DWORDS_DUAL];
   unsigned num_dw = 0;
   struct lg1xx_bo *bos[7];
   unsigned n = 0;
   uint64_t seq;
   struct lg1xx_fence *f;

   if (!ctx->submit || !ctx->warmup_cb_bo || !ctx->warmup_cb_va)
      return;

   if (warmup_mode == 3) {
      /* 方案 B：最小 NOP/0x88 段 IB，不写 CB。 */
      num_dw = lg1xx_warmup_fill_nop_ib(warmup_ib);
   } else {
      /* 方案 A/C：同一 IB 生成路径，仅 CB SRD（slot 50/51）→ 丢弃 BO。 */
      struct lg1xx_draw_state s = *state;
      struct lg1xx_pipe_fb_cbuf wcb;
      uint32_t srd[2];

      memset(&wcb, 0, sizeof(wcb));
      wcb.base_va = ctx->warmup_cb_va;
      wcb.srd_format = LG1XX_CB_SRD_FORMAT_BGRA8;
      lg1xx_state_map_cb_srd(&wcb, srd);
      s.slots[LG1XX_SLOT_CB_SRD_LO] = srd[0];
      s.slots[LG1XX_SLOT_CB_SRD_HI] = srd[1];

      if (dual)
         num_dw = lg1xx_draw_state_emit_ib_dual(&s, lg1xx_arena_va(ctx->arena),
                                                ctx->draw1_vs_va, ctx->draw1_fs_va,
                                                ctx->warmup_cb_va,
                                                warmup_ib, LG1XX_IB_DWORDS_DUAL);
      else
         num_dw = lg1xx_draw_state_emit_ib(&s, warmup_ib, LG1XX_IB_DWORDS);
   }

   if (!num_dw)
      return;

   /* residency：丢弃 CB 替换真 cb_bo（其余 BO 与真 DRAW 一致）。 */
   if (ctx->arena)        bos[n++] = lg1xx_arena_bo(ctx->arena);
   if (ctx->event_bo)     bos[n++] = ctx->event_bo;
   if (ctx->event_bo2)    bos[n++] = ctx->event_bo2;
   if (ctx->vbo_bo)       bos[n++] = ctx->vbo_bo;
   if (ctx->warmup_cb_bo) bos[n++] = ctx->warmup_cb_bo;
   if (ctx->draw1_vs_bo)  bos[n++] = ctx->draw1_vs_bo;
   if (ctx->draw1_fs_bo)  bos[n++] = ctx->draw1_fs_bo;

   seq = lg1xx_submit_gfx(ctx->submit, warmup_ib, num_dw, bos, n);
   f = lg1xx_fence_create(ctx->ctx, seq);
   lg1xx_warmup_readback(warmup_mode == 3 ? NULL : ctx->warmup_cb_bo, f,
                         warmup_mode == 1 ? "WARMUP=A(吸收)" :
                         warmup_mode == 2 ? "WARMUP=C(观测)" :
                         "WARMUP=B(NOP)");
   lg1xx_fence_destroy(f);
}

/* §65: XDMA copy IB = 闭源 FUN_ram_0027e020 (ELF 0x17e020) 逐字包。
 * 闭源包头/尺寸二选一 (decomp FUN_ram_0027e020@ram_0027e020.c:56-64):
 *   dword 模式 (size、src VA、dst VA 全 4B 对齐): [0]=0x010800c0, [1]=size/4
 *   字节  模式 (否则):                            [0]=0x010814c0, [1]=size
 *   [2-3]=src VA(u64) [4-5]=dst VA(u64); 闭源高 32 位仅保留 20 位。
 *   [6..8]=0 (单包小拷贝, 闭源仅 chunked 路径非 0)；[9..15]=0x80×7。
 * src=staging BO (CPU 写顶点数据), dst=VBO。闭源捕获 m0b_invivo_b/ib_000000.bin
 * 实证: dw[2..3]=staging VA 0x102114000, dw[4..5]=VBO VA 0x102110000。 */
static void
lg1xx_fill_xdma_ib(uint32_t ib[16], uint64_t src_va, uint64_t dst_va,
                   uint32_t size_bytes)
{
   unsigned i;
   bool aligned = ((src_va | dst_va | (uint64_t)size_bytes) & 3u) == 0;

   ib[0] = aligned ? 0x010800c0u : 0x010814c0u;
   ib[1] = aligned ? (size_bytes >> 2) : size_bytes;
   ib[2] = (uint32_t)(src_va & 0xffffffffu);
   ib[3] = (uint32_t)(src_va >> 32) & 0xfffffu;
   ib[4] = (uint32_t)(dst_va & 0xffffffffu);
   ib[5] = (uint32_t)(dst_va >> 32) & 0xfffffu;
   ib[6] = 0;
   ib[7] = 0;
   ib[8] = 0;
   for (i = 9; i < 16; i++)
      ib[i] = 0x00000080;
}

/* §66: 闭源 DRAW#1 原装 shader 字节（m0b_invivo_b init_swap bo_h13/h14）。 */
/* ★ T-V0-CLEAR-FIX：清屏 VS 原把位置 **y**（s5 高 16 位 = rect 高度）算进 **v0**
 * （硬件顶点索引寄存器），draw 结束后 v0=位置值残留 ⇒ 下一次几何 draw 取指用野
 * VADDR（实测 VADDR=1.0f）。位置链的落点由 v0 改为 v4；exp pos0 的 f1 源同步 v0→v4。
 * 读 v0 作顶点 id 不变。
 * ⛔ T-CLEAR-VS-YFIX（2026-09-12）：上述 v0→v4 改名**漏了两处源字段** ——
 * dw11（v_ashrrev_i32）的 src1 与 dw17（v_cvt_f32_i32）的 src0 仍指向 v0。于是
 * y = cvt(v0=顶点索引)=0/1/2，而不是 cvt(ashr(选中 rect 值,16))=600/0/600；
 * 清屏 rect 高度由 600 塌成 ~1 行（真机 EXP2 Arm R 实测：800×600 面 clear 只写
 * TILED4 行 y=0 的 800 dword）。修法：把这两处源字段也改成 v4（dw11→0x04000490、
 * dw17→0x04000004），改名即完整 —— v0 全程只读不写，既恢复满屏 rect 又根除 v0 残留。 */
static const uint32_t lg1xx_draw1_vs[] = {
   0xd8010501, 0xd8010402, 0xe80c9001, 0x00008200, 0xe8100009, 0x03000201,
   0xe80ca001, 0x00008100, 0xe8100009, 0x04000102, 0xe8111008, 0x04000490,
   0xe81c9001, 0x03908003, 0xe8145001, 0x01000003, 0xe8145001, 0x04000004,
   0xd801f202, 0xd8010603, 0xf00008cf, 0x02030401, 0xe000000c, 0xd8010704,
   0xd8010805, 0xd8010906, 0xd8010a07, 0xf000020f, 0x07060504, 0xe0000001,
   /* ★ T-V0-CLOBBER-FIX：尾部四条原为 0xd8010700/0xd8010801/0xd8010902/0xd8010a03
    * （目标 v0..v3），把清屏色写进 **v0**（硬件顶点索引寄存器）⇒ 下一次 draw 取指用
    * v0=清屏色 R ⇒ 野地址 fault。改为写 v4..v7 并同步 exp param0 的源 nibble
    * （0x03020100 → 0x07060504）。语义不变（PARAM0 仍导出清屏色 RGBA）。 */
};
static const uint32_t lg1xx_draw1_fs[] = {
   0xd400097c, 0xde000200, 0xde010201, 0xde020202, 0xde030203, 0xf000180f,
   0x03020100, 0xe0000001,
};

static void
lg1xx_context_prepare_draw1(struct lg1xx_context *ctx)
{
   struct lg1xx_screen *screen = lg1xx_screen(ctx->base.screen);
   void *m;

   if (ctx->draw1_vs_bo && ctx->draw1_fs_bo)
      return;

   ctx->draw1_vs_bo = lg1xx_bo_create(screen->ws, 16384, 0, LG1XX_GEM_DOMAIN_GTT, 0);
   if (ctx->draw1_vs_bo) {
      ctx->draw1_vs_va = lg1xx_bo_va_map(ctx->draw1_vs_bo,
                                         ctx->va_base + LG1XX_DRAW1_VS_VA_OFF, 0,
                                         16384, LG1XX_VM_PAGE_READABLE |
                                         LG1XX_VM_PAGE_EXECUTABLE);
      m = lg1xx_bo_map(ctx->draw1_vs_bo);
      if (m != MAP_FAILED) {
         memset(m, 0, 16384);
         memcpy(m, lg1xx_draw1_vs, sizeof(lg1xx_draw1_vs));
      }
   }
   ctx->draw1_fs_bo = lg1xx_bo_create(screen->ws, 16384, 0, LG1XX_GEM_DOMAIN_GTT, 0);
   if (ctx->draw1_fs_bo) {
      ctx->draw1_fs_va = lg1xx_bo_va_map(ctx->draw1_fs_bo,
                                         ctx->va_base + LG1XX_DRAW1_FS_VA_OFF, 0,
                                         16384, LG1XX_VM_PAGE_READABLE |
                                         LG1XX_VM_PAGE_EXECUTABLE);
      m = lg1xx_bo_map(ctx->draw1_fs_bo);
      if (m != MAP_FAILED) {
         memset(m, 0, 16384);
         memcpy(m, lg1xx_draw1_fs, sizeof(lg1xx_draw1_fs));
      }
   }
   printf("[lg1xx] DRAW1 shaders @VS=0x%llx FS=0x%llx\n",
          (unsigned long long)ctx->draw1_vs_va,
          (unsigned long long)ctx->draw1_fs_va);
}

/* DRAW#1 inline textured-quad shaders (M3Q_DRAW1 / LG1XX_DRAW1_TEX).  Parallel
 * to lg1xx_context_prepare_draw1: separate BOs so the byte-verified clear
 * shaders (h13/h14) are never touched. */
static void
lg1xx_context_prepare_draw1_tex(struct lg1xx_context *ctx)
{
   struct lg1xx_screen *screen = lg1xx_screen(ctx->base.screen);
   const uint32_t *fs_bytes;
   size_t fs_sz;
   void *m;

   if (ctx->draw1_vs_tex_bo && ctx->draw1_fs_tex_bo)
      return;

   /* MUBUF-format sampling (LG1XX_DRAW1_TEX_MUBUF=1) swaps the FS bytes: same
    * VS (inline UV quad), only the FS sampling instruction + SRD differ. */
   if (os_get_option("LG1XX_DRAW1_TEX_MUBUF")) {
      fs_bytes = lg1xx_draw1_fs_tex_mubuf;
      fs_sz    = sizeof(lg1xx_draw1_fs_tex_mubuf);
   } else {
      fs_bytes = lg1xx_draw1_fs_tex;
      fs_sz    = sizeof(lg1xx_draw1_fs_tex);
   }

   ctx->draw1_vs_tex_bo = lg1xx_bo_create(screen->ws, 16384, 0, LG1XX_GEM_DOMAIN_GTT, 0);
   if (ctx->draw1_vs_tex_bo) {
      ctx->draw1_vs_tex_va = lg1xx_bo_va_map(ctx->draw1_vs_tex_bo,
                                             ctx->va_base + LG1XX_DRAW1_VS_TEX_VA_OFF,
                                             0, 16384, LG1XX_VM_PAGE_READABLE |
                                             LG1XX_VM_PAGE_EXECUTABLE);
      m = lg1xx_bo_map(ctx->draw1_vs_tex_bo);
      if (m != MAP_FAILED) {
         memset(m, 0, 16384);
         memcpy(m, lg1xx_draw1_vs_tex, sizeof(lg1xx_draw1_vs_tex));
      }
   }
   ctx->draw1_fs_tex_bo = lg1xx_bo_create(screen->ws, 16384, 0, LG1XX_GEM_DOMAIN_GTT, 0);
   if (ctx->draw1_fs_tex_bo) {
      ctx->draw1_fs_tex_va = lg1xx_bo_va_map(ctx->draw1_fs_tex_bo,
                                             ctx->va_base + LG1XX_DRAW1_FS_TEX_VA_OFF,
                                             0, 16384, LG1XX_VM_PAGE_READABLE |
                                             LG1XX_VM_PAGE_EXECUTABLE);
      m = lg1xx_bo_map(ctx->draw1_fs_tex_bo);
      if (m != MAP_FAILED) {
         memset(m, 0, 16384);
         memcpy(m, fs_bytes, fs_sz);
      }
   }
   printf("[lg1xx] DRAW1-tex shaders @VS=0x%llx FS=0x%llx (%s)\n",
          (unsigned long long)ctx->draw1_vs_tex_va,
          (unsigned long long)ctx->draw1_fs_tex_va,
          os_get_option("LG1XX_DRAW1_TEX_MUBUF") ? "MUBUF" : "MIMG");
}

/* DRAW#2 textured-quad shaders (M3Q_DRAW2 / LG1XX_DRAW2_TEX).  VS = 闭源
 * vs_text.bin 逐字（真实顶点取指 buffer_load），FS = fs_text.bin 逐字（与
 * DRAW#1 内联 FS 相同）。独立 BO，不触碰 clear/h13/h14/DRAW#1 内联 shader。 */
static void
lg1xx_context_prepare_draw2_tex(struct lg1xx_context *ctx)
{
   struct lg1xx_screen *screen = lg1xx_screen(ctx->base.screen);
   void *m;

   if (ctx->draw2_vs_tex_bo && ctx->draw2_fs_tex_bo)
      return;

   ctx->draw2_vs_tex_bo = lg1xx_bo_create(screen->ws, 16384, 0, LG1XX_GEM_DOMAIN_GTT, 0);
   if (ctx->draw2_vs_tex_bo) {
      ctx->draw2_vs_tex_va = lg1xx_bo_va_map(ctx->draw2_vs_tex_bo,
                                             ctx->va_base + LG1XX_DRAW2_VS_TEX_VA_OFF,
                                             0, 16384, LG1XX_VM_PAGE_READABLE |
                                             LG1XX_VM_PAGE_EXECUTABLE);
      m = lg1xx_bo_map(ctx->draw2_vs_tex_bo);
      if (m != MAP_FAILED) {
         const uint32_t *vs_src;
         size_t vs_sz;
         /* A/B-1：LG1XX_DRAW2_VS_FIXED=1 时用固定位置导出 VS（无 buffer_load
          * 顶点取指），判别「顶点取指」是否为 DRAW#2 0 片元根因。 */
         if (os_get_option("LG1XX_DRAW2_VS_FIXED")) {
            vs_src = lg1xx_draw2_vs_fixed;
            vs_sz  = sizeof(lg1xx_draw2_vs_fixed);
         } else {
            vs_src = lg1xx_draw2_vs_tex;
            vs_sz  = sizeof(lg1xx_draw2_vs_tex);
         }
         memset(m, 0, 16384);
         memcpy(m, vs_src, vs_sz);
      }
   }
   ctx->draw2_fs_tex_bo = lg1xx_bo_create(screen->ws, 16384, 0, LG1XX_GEM_DOMAIN_GTT, 0);
   if (ctx->draw2_fs_tex_bo) {
      ctx->draw2_fs_tex_va = lg1xx_bo_va_map(ctx->draw2_fs_tex_bo,
                                             ctx->va_base + LG1XX_DRAW2_FS_TEX_VA_OFF,
                                             0, 16384, LG1XX_VM_PAGE_READABLE |
                                             LG1XX_VM_PAGE_EXECUTABLE);
      m = lg1xx_bo_map(ctx->draw2_fs_tex_bo);
      if (m != MAP_FAILED) {
         const uint32_t *fs_src;
         size_t fs_sz;
         /* 判别①：LG1XX_DRAW2_FS_H14=1 时把 DRAW#2 的 FS 换成 clear 的平凡 h14
          * （lg1xx_draw1_fs[]，v_interp_mov + exp mrt0，无 MIMG/s_load/interp_p1p2），
          * 判别 DRAW#2 TRIANGLES 是否光栅化（FS 是否被执行）。状态块（event2
          * 0x1820/0x00a40202/0x00020002）保持闭源逐字不动，只换 FS 字节。 */
         if (os_get_option("LG1XX_DRAW2_FS_H14")) {
            fs_src = lg1xx_draw1_fs;
            fs_sz  = sizeof(lg1xx_draw1_fs);
         } else {
            fs_src = lg1xx_draw2_fs_tex;
            fs_sz  = sizeof(lg1xx_draw2_fs_tex);
         }
         memset(m, 0, 16384);
         memcpy(m, fs_src, fs_sz);
      }
   }
   printf("[lg1xx] DRAW2-tex shaders @VS=0x%llx FS=0x%llx%s\n",
          (unsigned long long)ctx->draw2_vs_tex_va,
          (unsigned long long)ctx->draw2_fs_tex_va,
          os_get_option("LG1XX_DRAW2_FS_H14") ? " (FS=h14)" : "");
}

/* §65: XDMA src staging BO: CPU 写顶点数据，XDMA 拷贝到 VBO（闭源同款）。 */
static void
lg1xx_context_prepare_staging(struct lg1xx_context *ctx)
{
   struct lg1xx_screen *screen = lg1xx_screen(ctx->base.screen);
   static const uint32_t vbo_data[6] = {
      0xbf800000, 0xbf800000,  /* -1.0f, -1.0f */
      0x3f800000, 0xbf800000,  /*  1.0f, -1.0f */
      0x00000000, 0x3f800000,  /*  0.0f,  1.0f */
   };
   void *m;

   if (ctx->staging_bo)
      return;

   ctx->staging_bo = lg1xx_bo_create(screen->ws, 16384, 0, LG1XX_GEM_DOMAIN_GTT, 0);
   if (!ctx->staging_bo)
      return;
   ctx->staging_va = lg1xx_bo_va_map(ctx->staging_bo,
                                     ctx->va_base + LG1XX_STAGING_VA_OFF, 0, 16384,
                                     LG1XX_VM_PAGE_READABLE | LG1XX_VM_PAGE_WRITEABLE);
   if (!ctx->staging_va)
      return;
   m = lg1xx_bo_map(ctx->staging_bo);
   if (m != MAP_FAILED) {
      memset(m, 0, 16384);
      memcpy(m, vbo_data, sizeof(vbo_data));
   }
   printf("[lg1xx] STAGING@0x%llx 已写顶点数据\n",
          (unsigned long long)ctx->staging_va);
}

/* §56 E-B: submit a DMA (ip_type=2) CS with the XDMA copy IB, before the DRAW. */
static void
lg1xx_m0b_submit_xdma(struct lg1xx_context *ctx)
{
   uint64_t seq;
   struct lg1xx_fence *f;
   bool w;
   struct lg1xx_bo *bos[2];
   unsigned n = 0;
   uint32_t xib[16];

   /* C1b: XDMA 走共享提交容器（ip=DMA, fence off16, 复用 DMA ring BO）。 */
   if (!ctx->submit)
      return;

   /* 24 B = vbo_data[6] (lg1xx_context_prepare_staging) 的 6 dword 顶点数据。 */
   lg1xx_fill_xdma_ib(xib, ctx->staging_va, ctx->vbo_va, 6u * 4u);
   if (ctx->staging_bo)
      bos[n++] = ctx->staging_bo;
   if (ctx->vbo_bo)
      bos[n++] = ctx->vbo_bo;

   seq = lg1xx_submit_xdma(ctx->submit, xib, 16, bos, n);
   f = lg1xx_fence_create(ctx->ctx, seq);
   lg1xx_fence_set_ip_type(f, 2 /* LOONGGPU_HW_IP_DMA */);
   w = lg1xx_fence_wait(f, os_time_get_nano() + 3000000000ull);
   printf("[lg1xx] XDMA seq=%llu WAIT=%s fence=%llu\n",
          (unsigned long long)seq, w ? "status=0" : "超时",
          (unsigned long long)lg1xx_submit_read_fence(ctx->submit,
                                                      2 /* LOONGGPU_HW_IP_DMA */));
   lg1xx_fence_destroy(f);
}

/* §68: 逐字复刻模式（LG1XX_REPLICA=1）——在自研进程里重放闭源客户端的完整帧：
 * 相同 VA 布局 + 原装 arena/shader/IB 字节 + 相同 CS 结构（双 CTX/共享 bo_list/
 * XDMA(ip2,fence off16)+GFX 双 DRAW(ip0,fence off0)）。CB@0x1020d0000 读回。
 * 数据源目录 = LG1XX_REPLICA_DIR（默认 capture/m0b_invivo_b）。 */
struct lg1xx_replica {
   bool ready;
   int fd;
   uint32_t h_fence;
   void *cb_cpu;
};

static int
lg1xx_replica_ioctl(int fd, unsigned long req, void *arg)
{
   int r = ioctl(fd, req, arg);

   if (r)
      fprintf(stderr, "[lg1xx] replica ioctl 0x%lx: %s\n", req, strerror(errno));
   return r;
}

static uint32_t
lg1xx_replica_gem_create(int fd, uint64_t size)
{
   union drm_loonggpu_gem_create cr = {0};

   cr.in.bo_size = size;
   cr.in.alignment = 16384;
   cr.in.domains = LOONGGPU_GEM_DOMAIN_GTT;
   cr.in.domain_flags = 0;
   if (lg1xx_replica_ioctl(fd, DRM_IOCTL_LOONGGPU_GEM_CREATE, &cr))
      return 0;
   return cr.out.handle;
}

static void *
lg1xx_replica_mmap(int fd, uint32_t handle, uint64_t size)
{
   union drm_loonggpu_gem_mmap mm = {0};
   void *p;

   mm.in.handle = handle;
   if (lg1xx_replica_ioctl(fd, DRM_IOCTL_LOONGGPU_GEM_MMAP, &mm))
      return MAP_FAILED;
   p = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd,
            (off_t)mm.out.addr_ptr);
   return p;
}

static int
lg1xx_replica_va_map(int fd, uint32_t handle, uint64_t va, uint64_t size,
                     uint64_t flags)
{
   struct drm_loonggpu_gem_va gv = {0};

   gv.handle = handle;
   gv.operation = LOONGGPU_VA_OP_MAP;
   gv.flags = flags;
   gv.va_address = va;
   gv.offset_in_bo = 0;
   gv.map_size = size;
   return lg1xx_replica_ioctl(fd, DRM_IOCTL_LOONGGPU_GEM_VA, &gv);
}

static int
lg1xx_replica_read_file(const char *path, void **out, size_t *out_len)
{
   FILE *f = fopen(path, "rb");
   long n;

   if (!f)
      return -1;
   fseek(f, 0, SEEK_END);
   n = ftell(f);
   fseek(f, 0, SEEK_SET);
   *out = malloc(n > 0 ? (size_t)n : 1);
   if (fread(*out, 1, (size_t)n, f) != (size_t)n) {
      fclose(f);
      return -1;
   }
   fclose(f);
   *out_len = (size_t)n;
   return 0;
}

static void
lg1xx_context_run_replica(struct lg1xx_context *ctx)
{
   struct lg1xx_screen *screen = lg1xx_screen(ctx->base.screen);
   int fd = lg1xx_winsys_fd(screen->ws);
   const char *dir = os_get_option("LG1XX_REPLICA_DIR");
   char path[1024];
   void *ib_xdma = NULL, *ib_dual = NULL, *arena_img = NULL;
   size_t ib_xdma_len = 0, ib_dual_len = 0, arena_len = 0;
   uint32_t h[13];
   int ctx1, ctx2;
   struct drm_loonggpu_bo_list_entry boes[13];
   union drm_loonggpu_bo_list bl = {0};
   uint32_t list_handle;
   unsigned i;

   if (fd < 0) {
      fprintf(stderr, "[lg1xx] replica: 无 DRM fd\n");
      return;
   }
   if (dir == NULL)
      dir = "/home/lionude/tmp/7a2000/tools/drm/capture/m0b_invivo_b";

   snprintf(path, sizeof(path), "%s/ib_000000.bin", dir);
   if (lg1xx_replica_read_file(path, &ib_xdma, &ib_xdma_len)) return;
   snprintf(path, sizeof(path), "%s/ib_000001.bin", dir);
   if (lg1xx_replica_read_file(path, &ib_dual, &ib_dual_len)) return;
   snprintf(path, sizeof(path), "%s/init/bo_h8_off124388000.bin", dir);
   if (lg1xx_replica_read_file(path, &arena_img, &arena_len)) return;
   if (ib_xdma_len != 64 || ib_dual_len != 1088) {
      fprintf(stderr, "[lg1xx] replica: IB 尺寸错 (%zu/%zu)\n",
              ib_xdma_len, ib_dual_len);
      return;
   }

   /* 双 CTX（闭源同款：ctx1 弃用、ctx2 提交）——已在 context create 建过一对。 */
   ctx1 = ctx->ctx1_dummy ? 1 : -1;
   ctx2 = 2;
   (void)ctx1;

   {
      const uint64_t va[12] = { 0x101060000ull, 0x101090000ull, 0x1010c0000ull,
                                0x1020c0000ull, 0x1020d0000ull, 0x102110000ull,
                                0x102114000ull, 0x103114000ull, 0x103118000ull,
                                0x10311c000ull, 0x103120000ull, 0x103124000ull };
      const uint64_t sz[12] = { 196608, 196608, 16777216, 65536, 262144, 16384,
                                16777216, 16384, 16384, 16384, 16384, 262144 };
      const uint32_t fl[12] = { 0xa, 0xa, 0xa, 0xe, 0xe, 0xe, 0xa, 0xa, 0xa, 0xa, 0xa, 0xe };
      const void *init[12] = { ib_dual, ib_xdma, arena_img, NULL, NULL, NULL,
                               NULL, NULL, NULL, NULL, NULL, NULL };
      const size_t initlen[12] = { ib_dual_len, ib_xdma_len, arena_len, 0, 0, 0,
                                   0, 0, 0, 0, 0, 0 };

      for (i = 0; i < 12; i++) {
         void *m = NULL;

         h[i] = lg1xx_replica_gem_create(fd, sz[i]);
         if (!h[i])
            return;
         if (lg1xx_replica_va_map(fd, h[i], va[i], sz[i],
                                  fl[i] == 0xa
                                     ? (LOONGGPU_VM_PAGE_READABLE |
                                        LOONGGPU_VM_PAGE_EXECUTABLE)
                                     : (LOONGGPU_VM_PAGE_READABLE |
                                        LOONGGPU_VM_PAGE_WRITEABLE)))
            return;
         if (init[i] || i == 4) {
            m = lg1xx_replica_mmap(fd, h[i], sz[i]);
            if (m == MAP_FAILED)
               return;
            memset(m, 0, sz[i]);
            if (init[i])
               memcpy(m, init[i], initlen[i]);
            if (i == 4)
               ctx->replica_cb_cpu = m;
         }
      }

      /* shader BO 内容 */
      {
         static const char *shf[4] = {
            "init/bo_h13_off125edc000.bin",
            "init/bo_h14_off125ee0000.bin",
            "init/bo_h15_off12572c000.bin",
            "init/bo_h16_off125730000.bin",
         };
         for (i = 0; i < 4; i++) {
            void *img;
            size_t len;
            void *m;

            snprintf(path, sizeof(path), "%s/%s", dir, shf[i]);
            if (lg1xx_replica_read_file(path, &img, &len))
               return;
            m = lg1xx_replica_mmap(fd, h[7 + i], 16384);
            if (m == MAP_FAILED)
               return;
            memset(m, 0, 16384);
            memcpy(m, img, len < 16384 ? len : 16384);
            free(img);
         }
      }

      /* fence BO（无 VA，仅 handle 引用） */
      h[12] = lg1xx_replica_gem_create(fd, 16384);
      if (!h[12])
         return;
      ctx->replica_fence_handle = h[12];
   }

   /* 单一 bo_list（闭源同款：CREATE 一次复用） */
   for (i = 0; i < 13; i++) {
      boes[i].bo_handle = h[i];
      boes[i].bo_priority = 0;
   }
   bl.in.operation = LOONGGPU_BO_LIST_OP_CREATE;
   bl.in.bo_number = 13;
   bl.in.bo_info_size = sizeof(boes[0]);
   bl.in.bo_info_ptr = (uintptr_t)boes;
   if (lg1xx_replica_ioctl(fd, DRM_IOCTL_LOONGGPU_BO_LIST, &bl))
      return;
   list_handle = bl.out.list_handle;

   /* CS#1 XDMA（ring2）fence off16；CS#2 GFX 双 DRAW（ring1）fence off0 */
   {
      struct drm_loonggpu_cs_chunk_ib cib = {0};
      struct drm_loonggpu_cs_chunk_fence cf = {0};
      struct drm_loonggpu_cs_chunk ch[2] = {0};
      uintptr_t ptrs[2];
      union drm_loonggpu_cs cs = {0};
      union drm_loonggpu_wait_cs w = {0};

      ch[0].chunk_id = LOONGGPU_CHUNK_ID_IB;
      ch[0].length_dw = sizeof(cib) / 4;
      ch[0].chunk_data = (uintptr_t)&cib;
      ch[1].chunk_id = LOONGGPU_CHUNK_ID_FENCE;
      ch[1].length_dw = sizeof(cf) / 4;
      ch[1].chunk_data = (uintptr_t)&cf;
      ptrs[0] = (uintptr_t)&ch[0];
      ptrs[1] = (uintptr_t)&ch[1];
      cs.in.ctx_id = ctx2;
      cs.in.bo_list_handle = list_handle;
      cs.in.num_chunks = 2;
      cs.in.chunks = (uintptr_t)ptrs;

      /* CS#1: DMA */
      cib.va_start = 0x101090000ull;
      cib.ib_bytes = 64;
      cib.ip_type = LOONGGPU_HW_IP_DMA;
      cf.handle = h[12];
      cf.offset = 16;
      if (lg1xx_replica_ioctl(fd, DRM_IOCTL_LOONGGPU_CS, &cs))
         return;
      w.in.ctx_id = ctx2;
      w.in.handle = cs.out.handle;
      w.in.timeout = 3000000000ull;
      w.in.ip_type = LOONGGPU_HW_IP_DMA;
      lg1xx_replica_ioctl(fd, DRM_IOCTL_LOONGGPU_WAIT_CS, &w);

      /* CS#2: GFX */
      cib.va_start = 0x101060000ull;
      cib.ib_bytes = 1088;
      cib.ip_type = LOONGGPU_HW_IP_GFX;
      cf.handle = h[12];
      cf.offset = 0;
      if (lg1xx_replica_ioctl(fd, DRM_IOCTL_LOONGGPU_CS, &cs))
         return;
      w.in.handle = cs.out.handle;
      w.in.ip_type = LOONGGPU_HW_IP_GFX;
      lg1xx_replica_ioctl(fd, DRM_IOCTL_LOONGGPU_WAIT_CS, &w);
   }

   /* settle：渲染异步完成，轮询 fence + 固定延时后再读回 */
   {
      void *fm = lg1xx_replica_mmap(fd, h[12], 16384);
      volatile uint32_t *fw = fm == MAP_FAILED ? NULL : (volatile uint32_t *)fm;

      for (i = 0; i < 3000 && fw && fw[0] == 0; i++)
         usleep(1000);
      usleep(300000);
      if (fw)
         printf("[lg1xx] replica fence gfx=%u dma=%u（%u ms）\n", fw[0], fw[16], i);
   }

   __sync_synchronize();
   if (ctx->replica_cb_cpu) {
      uint32_t *p = (uint32_t *)ctx->replica_cb_cpu;
      unsigned nonzero = 0;

      for (i = 0; i < 262144 / 4; i++)
         if (p[i] != 0)
            nonzero++;
      printf("[lg1xx] REPLICA CB@0x1020d0000: %u/%u nonzero 首4px=%08x %08x %08x %08x\n",
             nonzero, 262144 / 4, p[0], p[1], p[2], p[3]);
   }
}

/* ------------------------------------------------------------------ */
/* A2: recorded pipe state -> lg1xx_map_input builders                 */
/* ------------------------------------------------------------------ */

/* Map a vertex element's src_format to the VBO buffer-SRD data/num-format
 * dword (GCN buffer SRD dword3, §15.3/§11.2). Only R32G32_FLOAT — the format
 * the captured minimal VS fetches — is validated; anything else falls back to
 * it until a targeted capture maps more formats. [待验证] */
static uint32_t
lg1xx_vbo_srd_format(enum pipe_format fmt)
{
   switch (fmt) {
   case PIPE_FORMAT_R32G32_FLOAT:
      return 0x0005f22c;   /* §15.3 capture-validated */
   case PIPE_FORMAT_R32G32B32_FLOAT:
      return 0x0006f3ac;   /* R32G32B32_FLOAT: data_format=0xD(32_32_32),
                            * num_format=0x7(FLOAT), dst_sel W->1.0
                            * (shading/attr3_cube 定谳) */
   default:
      return 0x0005f22c;   /* [待验证] no other vertex format captured yet */
   }
}

/* Map a color-buffer format to the render-surface SRD data/num-format
 * (slot 51 bits[31:16]). BGRA8/RGBA8 x8888 are the §20-validated cases. */
/* T-CB-SRD-FORMAT: 严格档（fail-closed）开关。 */
static bool /* T-CB-SRD-FORMAT */
lg1xx_cb_srd_strict(void) /* T-CB-SRD-FORMAT */
{ /* T-CB-SRD-FORMAT */
   const char *e = os_get_option("LG1XX_CB_SRD_FORMAT"); /* T-CB-SRD-FORMAT */
   return e && e[0] && e[0] != '0'; /* T-CB-SRD-FORMAT */
} /* T-CB-SRD-FORMAT */

/* T-CB-SRD-FORMAT: 格式 → CB 面 SRD 码（slot51[31:16]）。0 = 无闭源样本。 */
/* GOV-0200 + GOV-0466 (**LG1XX_RB_SWAP_FIX 默认开 = 1**；显式 0/off/no/false = legacy): 0 = legacy (every x8888 -> 0x00c6);
 * 1 = channel order follows pipe_format, anchored on the byte-proven window
 *     result (window = B8G8R8A8, code 0x00c6, readback all correct):
 *       BGRA8/B8G8R8X8 -> 0x00c6,  RGBA8/R8G8B8X8 -> 0x00e4
 * 2 = deliberately reversed mapping (negative control only).
 * radeonsi's authority for the same distinction is CB_COLOR0_INFO.COMP_SWAP
 * (SWAP_STD=0 for RGBA8 / SWAP_STD_REV=2 for BGRA8,
 *  si_translate_colorswap si_texture.c:2027-2080, si_state.c:2403/2432;
 *  field mask gfx_8_0_sh_mask.h:295-296). */
uint32_t /* GOV-0200 */ /* GOV-0467: 非 static —— state_map.c 亦调用（单一权威） */
lg1xx_rb_swap_fix(void) /* GOV-0200 */
{ /* GOV-0200 */
   const char *e = os_get_option("LG1XX_RB_SWAP_FIX"); /* GOV-0200 */
   /* GOV-0466: **默认开（未设 ⇒ 1）**。旧默认 0 = legacy（B8G8R8A8 → 0x00c6 的 legacy 口径）；
    * 审计 `defaults-audit` 要求落到 1（按 pipe_format）。逃生（**旧行为可复现**）：
    *   显式 `0`/`off`/`no`/`false` ⇒ 0 = legacy；显式 `2` ⇒ 2 = 负控（原样保留）；
    *   其它（含 `1`/`on`/垃圾）⇒ 1。 */
   if (!e || !e[0])
      return 1u; /* GOV-0466: 默认开 */
   if (e[0] == '0' && !e[1])
      return 0u; /* GOV-0466: 显式 0 = legacy（旧行为） */
   if ((e[0] | 0x20) == 'o' && (e[1] | 0x20) == 'f' && (e[2] | 0x20) == 'f' && !e[3])
      return 0u; /* GOV-0466: off = legacy */
   if ((e[0] | 0x20) == 'n' && (e[1] | 0x20) == 'o' && !e[2])
      return 0u; /* GOV-0466: no = legacy */
   if ((e[0] | 0x20) == 'f' && (e[1] | 0x20) == 'a' && (e[2] | 0x20) == 'l' && (e[3] | 0x20) == 's' && (e[4] | 0x20) == 'e' && !e[5])
      return 0u; /* GOV-0466: false = legacy */
   if (e[0] == '2' && !e[1])
      return 2u; /* GOV-0466: 显式 2 = 负控 */
   return 1u;    /* GOV-0466: 其它 ⇒ 1（新默认） */
} /* GOV-0200 */
uint32_t /* T-CB-SRD-FORMAT */
lg1xx_cb_srd_format_code(enum pipe_format fmt) /* T-CB-SRD-FORMAT */
{ /* T-CB-SRD-FORMAT */
   uint32_t fix = lg1xx_rb_swap_fix(); /* GOV-0200 */
   switch (fmt) { /* T-CB-SRD-FORMAT */
   case PIPE_FORMAT_B8G8R8A8_UNORM: /* T-CB-SRD-FORMAT */
   case PIPE_FORMAT_B8G8R8X8_UNORM: /* T-CB-SRD-FORMAT */
      if (!fix) /* GOV-0200 */
         return LG1XX_CB_SRD_FORMAT_BGRA8;   /* 0x00c60000, 闭源 2746 份样本 */ /* T-CB-SRD-FORMAT */
      return (fix == 1u) ? LG1XX_CB_SRD_FORMAT_BGRA8 /* GOV-0200 */
                         : LG1XX_CB_SRD_FORMAT_RGBA8; /* GOV-0200 */
   case PIPE_FORMAT_R8G8B8A8_UNORM: /* T-CB-SRD-FORMAT */
   case PIPE_FORMAT_R8G8B8X8_UNORM: /* T-CB-SRD-FORMAT */
      if (!fix) /* GOV-0200 */
         return LG1XX_CB_SRD_FORMAT_BGRA8;   /* legacy: 0x00c60000 */ /* GOV-0200 */
      return (fix == 1u) ? LG1XX_CB_SRD_FORMAT_RGBA8 /* GOV-0200 */
                         : LG1XX_CB_SRD_FORMAT_BGRA8; /* GOV-0200 */
   default: /* T-CB-SRD-FORMAT */
      /* RGB565 / RGBA4444 / RGB8 / sRGB / SNORM / 10_10_10_2 / 半精度 / float…
       * 全语料无 CB 面样本（T-FMT §2.3 只有 0x00c6/0x00e4/0x2500）⇒ 不给码。 */
      return 0; /* T-CB-SRD-FORMAT */
   } /* T-CB-SRD-FORMAT */
} /* T-CB-SRD-FORMAT */

bool /* T-CB-SRD-FORMAT */
lg1xx_cb_rt_format_supported(enum pipe_format fmt) /* T-CB-SRD-FORMAT */
{ /* T-CB-SRD-FORMAT */
   if (!lg1xx_cb_srd_strict()) /* T-CB-SRD-FORMAT */
      return true;   /* 默认关：不改变任何格式判定（零回归） */ /* T-CB-SRD-FORMAT */
   return lg1xx_cb_srd_format_code(fmt) != 0; /* T-CB-SRD-FORMAT */
} /* T-CB-SRD-FORMAT */

static uint32_t
lg1xx_cb_srd_format(enum pipe_format fmt)
{
   uint32_t code = lg1xx_cb_srd_format_code(fmt); /* T-CB-SRD-FORMAT */
   if (code) /* T-CB-SRD-FORMAT */
      return code; /* T-CB-SRD-FORMAT */
   if (lg1xx_cb_srd_strict()) /* T-CB-SRD-FORMAT */
      return 0;   /* fail-closed：调用方拒绝该附件（不静默按 BGRA8 写） */ /* T-CB-SRD-FORMAT */
   return LG1XX_CB_SRD_FORMAT_BGRA8;   /* 默认关：回落 BGRA8（零回归） */ /* T-CB-SRD-FORMAT */
}

/* Fill lg1xx_pipe_vbo from the A1-recorded vertex_buffers[] +
 * vertex_elements. stride comes from elements[0].src_stride (this Mesa keeps
 * no stride in pipe_vertex_buffer); num_records = vertex_count * stride. */

/* T-VBO-OFFSET（层 A 修复门 `LG1XX_VBO_OFFSET_FIX` + 可数 trace `LG1XX_VBO_TRACE`，
 * 两者默认关）。层 A = `attr_num_records[0]` 把 buffer_offset 减了两次：
 *   vbo->num_records        = bo_size − offset                （:1525，一次）
 *   attr_num_records[a]     = num_records − (aoff + src_off)  （:1593，又一次；aoff==offset）
 * ⇒ BO 用过半后容量归 0 ⇒ 下面的 T-INDEXED-DRAW (d)② 把 vertex_count 钳成 0
 * （静默丢绘制，无报错、无 fault）。修复形态逐位对照 18.3.6 radeonsi
 * `si_descriptors.c:1140-1155`（闭源 gsgpu 的直系祖先）：
 *   int64_t offset = (int64_t)((int)vb->buffer_offset) + velems->src_offset[i];
 *   uint64_t va = rbuffer->gpu_address + offset;
 *   int64_t num_records = (int64_t)rbuffer->b.b.width0 - offset;
 * 即**只从该属性自己 BO 的 width0 里减一次 (buffer_offset + src_offset)**；
 * LG110 = GFX8.1（VI 分支）故 num_records 保持**字节**单位、不做 ÷stride 换算。
 * 饱和减法与 T-INDEXED-DRAW 的 `num_records==0` 硬拒绝优先均不变。 */
static bool
lg1xx_vbo_offset_fix(void) /* T-VBO-OFFSET */
{
   return debug_get_bool_option("LG1XX_VBO_OFFSET_FIX", false); /* T-VBO-OFFSET */
}

static bool
lg1xx_vbo_trace(void) /* T-VBO-OFFSET */
{
   return debug_get_bool_option("LG1XX_VBO_TRACE", false); /* T-VBO-OFFSET */
}

/* T-VBO-OFFSET: 每次 fill_vbo 记录 clamp 判据需要的两个量（只写内存，不输出）。
 * 仅诊断用；多线程下可能交错，故 trace 行只用于**计数**翻转点，不用于逐 draw 归因。 */
static uint64_t lg1xx_vbo_dbg_offset;  /* T-VBO-OFFSET */
static uint64_t lg1xx_vbo_dbg_bo_size; /* T-VBO-OFFSET */

static void
lg1xx_fill_vbo(struct lg1xx_context *ctx, unsigned vertex_count,
               struct lg1xx_pipe_vbo *vbo)
{
   const struct pipe_vertex_element *el = NULL;
   unsigned stride = 8, buffer_index = 0;
   enum pipe_format fmt = PIPE_FORMAT_R32G32_FLOAT;
   struct pipe_resource *pres = NULL;
   uint64_t offset = 0;
   uint64_t base_va = 0;
   unsigned nattrs = 0;
   unsigned a;
   /* T-VBO-ATTR-SLOT (P1): 无 VA 小 BO 的预设区分槽状态。默认关 ⇒ 全零、
    * 不参与任何表达式。 T-VBO-ATTR-SLOT */
   struct pipe_resource *slot_res[LG1XX_MAX_VERTEX_ATTRS];  /* T-VBO-ATTR-SLOT */
   uint64_t slot_off[LG1XX_MAX_VERTEX_ATTRS];  /* T-VBO-ATTR-SLOT */
   unsigned nslots = 0;  /* T-VBO-ATTR-SLOT */
   bool slots_on = false;  /* T-VBO-ATTR-SLOT */
   bool no_va_large = false; /* T-INDEXED-DRAW (c): 大 VBO 无 VA（回退预设小 BO） */

   if (ctx->vertex_elements && ctx->vertex_elements->count) {
      el = &ctx->vertex_elements->elements[0];
      stride = el->src_stride;
      buffer_index = el->vertex_buffer_index;
      fmt = (enum pipe_format)el->src_format;
      nattrs = ctx->vertex_elements->count;
   }

   if (buffer_index < ctx->num_vertex_buffers) {
      pres   = ctx->vertex_buffers[buffer_index].buffer.resource;
      offset = ctx->vertex_buffers[buffer_index].buffer_offset;
   }

   /* T-VBO-ATTR-SLOT (P1 修法 b): 为每个“无 VA 的 distinct 顶点 BO”在预设
    * ctx->vbo_bo 的 16 KiB 区分配一段 64B 对齐槽位, 并把该 BO 整块拷入。 T-VBO-ATTR-SLOT
    * 旧路径把所有这类小 BO 塌缩到同一 vbo_va (attr 描述符 Δ=0), 且只拷 T-VBO-ATTR-SLOT
    * elements[0] 的 BO; separate 布局下 attr1..n 因此取到 attr0 的数据。 T-VBO-ATTR-SLOT
    * LG1XX_VBO_ATTR_SLOTS=1 开, 默认关; 开启且仅 1 个 distinct 小 BO 时 T-VBO-ATTR-SLOT
    * slot=0 ⇒ 与旧路径逐字节相同。总需求 > 16 KiB 或槽位不足 ⇒ 整体退回。 T-VBO-ATTR-SLOT */
   slots_on = debug_get_bool_option("LG1XX_VBO_ATTR_SLOTS", false);  /* T-VBO-ATTR-SLOT */
   if (slots_on && nattrs && ctx->vbo_bo) {  /* T-VBO-ATTR-SLOT */
      uint64_t next = 0;  /* T-VBO-ATTR-SLOT */
      unsigned a2;  /* T-VBO-ATTR-SLOT */
      bool fit = true;  /* T-VBO-ATTR-SLOT */
  /* T-VBO-ATTR-SLOT */
      for (a2 = 0; a2 < nattrs && a2 < LG1XX_MAX_VERTEX_ATTRS; a2++) {  /* T-VBO-ATTR-SLOT */
         const struct pipe_vertex_element *e2 = &ctx->vertex_elements->elements[a2];  /* T-VBO-ATTR-SLOT */
         unsigned bfi2 = e2->vertex_buffer_index;  /* T-VBO-ATTR-SLOT */
         struct pipe_resource *r2;  /* T-VBO-ATTR-SLOT */
         uint64_t sz;  /* T-VBO-ATTR-SLOT */
         unsigned j;  /* T-VBO-ATTR-SLOT */
         bool dup = false;  /* T-VBO-ATTR-SLOT */
  /* T-VBO-ATTR-SLOT */
         if (bfi2 >= ctx->num_vertex_buffers)  /* T-VBO-ATTR-SLOT */
            continue;  /* T-VBO-ATTR-SLOT */
         r2 = ctx->vertex_buffers[bfi2].buffer.resource;  /* T-VBO-ATTR-SLOT */
         if (!r2 || !lg1xx_resource(r2)->bo || lg1xx_resource_va(r2))  /* T-VBO-ATTR-SLOT */
            continue;                     /* 有真 VA 的属性走真 VA */  /* T-VBO-ATTR-SLOT */
         for (j = 0; j < nslots; j++)  /* T-VBO-ATTR-SLOT */
            if (slot_res[j] == r2) { dup = true; break; }  /* T-VBO-ATTR-SLOT */
         if (dup)  /* T-VBO-ATTR-SLOT */
            continue;                     /* 同一 BO 的多属性共享一槽 */  /* T-VBO-ATTR-SLOT */
         /* T-INDEXED-DRAW 互斥：≥16 KiB 的无 VA VBO 属 #08 的 no_va_large T-VBO-ATTR-SLOT
          * 硬拒绝档（num_records=0），不由本槽位路径接管。 T-VBO-ATTR-SLOT */
         if ((uint64_t)lg1xx_bo_size(lg1xx_resource(r2)->bo) >= 16384)  /* T-VBO-ATTR-SLOT */
            continue;  /* T-VBO-ATTR-SLOT */
         sz = align64((uint64_t)lg1xx_bo_size(lg1xx_resource(r2)->bo), 64);  /* T-VBO-ATTR-SLOT */
         if (nslots >= LG1XX_MAX_VERTEX_ATTRS || next + sz > 16384) {  /* T-VBO-ATTR-SLOT */
            fit = false;  /* T-VBO-ATTR-SLOT */
            break;  /* T-VBO-ATTR-SLOT */
         }  /* T-VBO-ATTR-SLOT */
         slot_res[nslots] = r2;  /* T-VBO-ATTR-SLOT */
         slot_off[nslots] = next;  /* T-VBO-ATTR-SLOT */
         nslots++;  /* T-VBO-ATTR-SLOT */
         next += sz;  /* T-VBO-ATTR-SLOT */
      }  /* T-VBO-ATTR-SLOT */
      if (!fit) {  /* T-VBO-ATTR-SLOT */
         fprintf(stderr, "lg1xx: VBO attr slots exceed 16 KiB preset; "  /* T-VBO-ATTR-SLOT */
                 "falling back to single-base path\n");  /* T-VBO-ATTR-SLOT */
         slots_on = false;  /* T-VBO-ATTR-SLOT */
         nslots = 0;  /* T-VBO-ATTR-SLOT */
      } else if (!nslots) {  /* T-VBO-ATTR-SLOT */
         slots_on = false;                /* 无小 BO, 无需槽位 */  /* T-VBO-ATTR-SLOT */
      } else {  /* T-VBO-ATTR-SLOT */
         unsigned j;  /* T-VBO-ATTR-SLOT */
  /* T-VBO-ATTR-SLOT */
         lg1xx_vbo_preset_zero(ctx->vbo_bo);  /* T-VBO-ATTR-SLOT */
         for (j = 0; j < nslots; j++)  /* T-VBO-ATTR-SLOT */
            lg1xx_vbo_fallback_copy_at(ctx->vbo_bo,  /* T-VBO-ATTR-SLOT */
                                       lg1xx_resource(slot_res[j])->bo,  /* T-VBO-ATTR-SLOT */
                                       slot_off[j]);  /* T-VBO-ATTR-SLOT */
      }  /* T-VBO-ATTR-SLOT */
   }  /* T-VBO-ATTR-SLOT */
  /* T-VBO-ATTR-SLOT */
   /* C3b: prefer the recorded vertex-buffer resource's own BO VA
    * (resource→bo→VA, cached at lg1xx_resource_create). When that resource is
    * absent or carries no VA yet (imported / map failed), fall back to the
    * M0b-prepared VBO BO — byte-compatible with the A2 path — and warn once. */
   if (pres) {
      if (!lg1xx_resource_va(pres)) {
         static bool warned = false;

         if (!warned) {
            warned = true;
            fprintf(stderr, "lg1xx: VBO resource has no cached VA; "
                    "using M0b preset vbo_va\n");
         }
         /* 方案 A: 小资源(<16KB)无 VA, 回退前把真实顶点数据从资源 BO 拷进预设
          * ctx->vbo_bo, 使预设成为真实数据的顶点取指源 (而非 prepare_vbo 的全零)。
          * 数据由 lg1xx_buffer_subdata 写进 pres->bo; 每 draw 拷贝, 后续
          * glBufferSubData 更新在下一次 draw 自然取到最新。lg1xx_vbo_fallback_copy
          * 校验 size<16384/映射失败并整 BO 拷贝 (详见 lg1xx_screen.h)。 */
         /* T-VBO-ATTR-SLOT: 开槽位时由上面的逐槽位循环统一拷贝; 仅旧路径
          * 在此处拷 elements[0] 的 BO (保持原语义)。 T-VBO-ATTR-SLOT */
         if (!slots_on)  /* T-VBO-ATTR-SLOT */
            lg1xx_vbo_fallback_copy(ctx->vbo_bo, lg1xx_resource(pres)->bo);  /* T-VBO-ATTR-SLOT */
         /* T-INDEXED-DRAW (c): ≥16 KiB 的 VBO 无 VA 时 fallback 不拷数据（阈值
          * 见 lg1xx_screen.h），预设 BO 远小于真实 VBO ⇒ 取指必越界。默认只 T-INDEXED-DRAW
          * 告警一次（唯一标签）；LG1XX_VBO_VA_REQUIRED=1 时把 num_records 置 0 T-INDEXED-DRAW
          * ⇒ 配合 (d)② clamp 把本次 draw 顶点数压到 0（硬拒绝，不静默错值）。 T-INDEXED-DRAW */
         { /* T-INDEXED-DRAW */
            struct lg1xx_bo *dbo = lg1xx_resource(pres)->bo; /* T-INDEXED-DRAW */
            uint64_t bsz = dbo ? lg1xx_bo_size(dbo) : 0; /* T-INDEXED-DRAW */
 /* T-INDEXED-DRAW */
            if (bsz >= 16384) { /* T-INDEXED-DRAW */
               no_va_large = true; /* T-INDEXED-DRAW */
               fprintf(stderr, "[lg1xx-reject] vbo-no-va-large: VBO BO %llu B " /* T-INDEXED-DRAW */
                       "has no cached VA -> fallback to preset vbo_bo " /* T-INDEXED-DRAW */
                       "(size %llu B); fetch would run past the preset BO " /* T-INDEXED-DRAW */
                       "(T-INDEXED-DRAW)\n",
                       (unsigned long long)bsz, /* T-INDEXED-DRAW */
                       (unsigned long long)(ctx->vbo_bo ? lg1xx_bo_size(ctx->vbo_bo) : 0)); /* T-INDEXED-DRAW */
            } /* T-INDEXED-DRAW */
         } /* T-INDEXED-DRAW */
      }
      base_va = lg1xx_resource_base_va(pres, offset,
                                       ctx->vbo_bo ? ctx->vbo_va : 0);
   } else if (ctx->vbo_bo) {
      base_va = ctx->vbo_va;
   }

   vbo->base_va     = base_va;
   vbo->stride      = stride ? stride : 8;
   /* num_records = SRD 基址到 BO 末尾的剩余长度 (闭源语义, c3bf921 定谳), 而非
    * 顶点数据字节数 (vertex_count*stride=48 曾是闭源对拍唯一语义差)。取 VBO BO
    * 实际大小 (resource BO 或预设 vbo_bo) 减 buffer_offset。 */
   {
      struct lg1xx_bo *dbo = pres ? lg1xx_resource(pres)->bo : ctx->vbo_bo;
      uint64_t bo_size = dbo ? lg1xx_bo_size(dbo) : 0;
      vbo->num_records = (uint32_t)(bo_size > offset ? bo_size - offset : bo_size);
      /* T-VBO-OFFSET: 供 `[lg1xx-vbo]` trace 计数层 A 翻转点（只写内存）。 */
      lg1xx_vbo_dbg_offset = offset; /* T-VBO-OFFSET */
      lg1xx_vbo_dbg_bo_size = bo_size; /* T-VBO-OFFSET */
      if (!vbo->num_records)
         vbo->num_records = vertex_count * vbo->stride;
      /* T-INDEXED-DRAW (c) 硬拒绝档：大 VBO 无 VA 时把 SRD 上界置 0 ⇒
       * (d)② clamp 会把顶点数压到 0（不画），杜绝「预设小 BO 越界取指」。 T-INDEXED-DRAW */
      if (no_va_large && os_get_option("LG1XX_VBO_VA_REQUIRED") && os_get_option("LG1XX_VBO_VA_REQUIRED")[0] != '0') /* T-INDEXED-DRAW */
         vbo->num_records = 0; /* T-INDEXED-DRAW */
   }
   vbo->srd_format  = lg1xx_vbo_srd_format(fmt);

   /* 多属性取指 (2attr vec2 第一阶段): 每属性一份 SRD 描述符, base = 统一 base
    * (资源 VA 或预设 vbo_va) + buffer_offset + src_offset; num_records 逐属性
    * = BO_size − attr base 偏移 (闭源语义, Q3/P2 定谳: attr1 = num_records −
    * src_offset)。stride/format 逐属性 (交错 vec2 时统一, vec3 阶段分化)。
    * 单属性时 nattrs==0 → 退化为 legacy 单份 SRD。 */
   vbo->num_attrs = nattrs ? nattrs : 1;
   if (!nattrs) {
      vbo->attr_base_va[0] = base_va;
      vbo->attr_stride[0]  = vbo->stride;
      vbo->attr_format[0]  = vbo->srd_format;
      vbo->attr_num_records[0] = vbo->num_records;
   } else {
      for (a = 0; a < nattrs && a < LG1XX_MAX_VERTEX_ATTRS; a++) {
         const struct pipe_vertex_element *e = &ctx->vertex_elements->elements[a];
         unsigned bfi = e->vertex_buffer_index;
         struct pipe_resource *apres = NULL;
         uint64_t aoff = 0;

         if (bfi < ctx->num_vertex_buffers) {
            apres = ctx->vertex_buffers[bfi].buffer.resource;
            aoff  = ctx->vertex_buffers[bfi].buffer_offset;
         }
         /* T-VBO-ATTR-SLOT: 开槽位且该属性是无 VA 小 BO 时, base 指向自己
          * 的槽位 (而非塌缩到统一 vbo_va); 未开/非槽位属性走原表达式。 T-VBO-ATTR-SLOT */
         if (slots_on && apres && lg1xx_resource(apres)->bo &&  /* T-VBO-ATTR-SLOT */
             !lg1xx_resource_va(apres)) {  /* T-VBO-ATTR-SLOT */
            uint64_t soff = 0;  /* T-VBO-ATTR-SLOT */
            unsigned j;  /* T-VBO-ATTR-SLOT */
  /* T-VBO-ATTR-SLOT */
            for (j = 0; j < nslots; j++)  /* T-VBO-ATTR-SLOT */
               if (slot_res[j] == apres) { soff = slot_off[j]; break; }  /* T-VBO-ATTR-SLOT */
            vbo->attr_base_va[a] = ctx->vbo_va + soff + aoff + e->src_offset;  /* T-VBO-ATTR-SLOT */
         } else {  /* T-VBO-ATTR-SLOT */
            vbo->attr_base_va[a] =  /* T-VBO-ATTR-SLOT */
               lg1xx_resource_base_va(apres, aoff,  /* T-VBO-ATTR-SLOT */
                                      ctx->vbo_bo ? ctx->vbo_va : 0) + e->src_offset;  /* T-VBO-ATTR-SLOT */
         }  /* T-VBO-ATTR-SLOT */
         /* num_records 逐属性递减 (闭源: BO_size − attr base 偏移)。st/mesa 把
          * 交错 VBO 拆成逐属性 buffer (vbi 递增) 时, 交错偏移落在 buffer_offset
          * (aoff), e->src_offset 恒 0 —— 故须减 (aoff + src_offset), 否则运行时
          * 三份 num_records 统一 = bo_size (不递减, 与闭源 1152/1140/1128 不符)。
          * 仅对 elements[0] buffer_offset==0 (交错 VBO 基址) 精确, 当前客户端恒
          * 满足。num_records 是越界上界, 不减不影响 fault (fault VA 由索引 VGPR
          * 被覆盖产生, 非 num_records)。 */
         /* T-INDEXED-DRAW: 饱和减法 —— 原式在 (aoff+src_offset) > num_records 时
          * 下溢成巨大上界（等于没有上界）。正常样本两式同值（零回归）。 T-INDEXED-DRAW */
         /* T-VBO-ATTR-SLOT: ≥2 个 distinct 小 BO 时, num_records 用该属性
          * 自己 BO 的剩余字节 (闭源: BO_size − attr base 偏移); 其余情形保持 T-VBO-ATTR-SLOT
          * 原表达式逐字节不变。T-INDEXED-DRAW 的 num_records==0 硬拒绝优先 T-VBO-ATTR-SLOT
          * (不得被本覆盖复活)。 T-VBO-ATTR-SLOT */
         /* T-VBO-OFFSET（层 A，默认关）：18.3.6 radeonsi
          * `si_descriptors.c:1140-1155` 的逐属性形式 —— 只从**该属性自己 BO 的
          * width0** 里减一次 `(aoff + src_offset)`，而不是从已经扣过一次 offset 的
          * `vbo->num_records` 里再扣一次。饱和减法与 T-INDEXED-DRAW 的
          * `num_records==0` 硬拒绝优先均保持不变（门开也不得把硬拒绝复活）。 */
         if (lg1xx_vbo_offset_fix() && vbo->num_records != 0) { /* T-VBO-OFFSET */
            struct lg1xx_bo *ab = /* T-VBO-OFFSET */
               (apres && lg1xx_resource(apres)->bo) ? lg1xx_resource(apres)->bo /* T-VBO-OFFSET */
               : (pres ? lg1xx_resource(pres)->bo : ctx->vbo_bo); /* T-VBO-OFFSET */
            int64_t absz = ab ? (int64_t)lg1xx_bo_size(ab) : 0; /* T-VBO-OFFSET */
            int64_t poff = (int64_t)aoff + (int64_t)e->src_offset; /* T-VBO-OFFSET */
 /* T-VBO-OFFSET */
            vbo->attr_num_records[a] = /* T-VBO-OFFSET */
               (uint32_t)(absz - poff > 0 ? (uint64_t)(absz - poff) : 0u); /* T-VBO-OFFSET */
         } else if (slots_on && nslots >= 2 && vbo->num_records != 0 && apres &&  /* T-VBO-ATTR-SLOT */
             lg1xx_resource(apres)->bo && !lg1xx_resource_va(apres)) {  /* T-VBO-ATTR-SLOT */
            uint64_t bsz = (uint64_t)lg1xx_bo_size(lg1xx_resource(apres)->bo);  /* T-VBO-ATTR-SLOT */
            uint64_t poff = aoff + e->src_offset;  /* T-VBO-ATTR-SLOT */
  /* T-VBO-ATTR-SLOT */
            vbo->attr_num_records[a] =  /* T-VBO-ATTR-SLOT */
               (uint32_t)(bsz > poff ? bsz - poff : 0);  /* T-VBO-ATTR-SLOT */
         } else {  /* T-VBO-ATTR-SLOT */
            vbo->attr_num_records[a] = /* T-INDEXED-DRAW */  /* T-VBO-ATTR-SLOT */
               (vbo->num_records > (uint32_t)(aoff + e->src_offset)) /* T-INDEXED-DRAW */  /* T-VBO-ATTR-SLOT */
                  ? vbo->num_records - (uint32_t)(aoff + e->src_offset) : 0u; /* T-INDEXED-DRAW */  /* T-VBO-ATTR-SLOT */
         }  /* T-VBO-ATTR-SLOT */
         vbo->attr_stride[a] = e->src_stride ? e->src_stride : 8;
         vbo->attr_format[a] = lg1xx_vbo_srd_format((enum pipe_format)e->src_format);
      }
   }

   /* [test-srd] env 门控 VBO SRD 字段覆盖 (诊断旋钮, 取证后可撤销):
    * 未设任何 LG1XX_TEST_SRD_* 字段 env 时, 发射字节与现路径逐字节相同。
    * 用于取证「vec3 首属性 + 多属性取指」读野 VA (0x0008e833b340) 的
    * format/num_records/stride/src_offset 分叉点 (dump-only, 零真提交)。
    *   LG1XX_TEST_SRD_ATTR=<n>   只覆盖第 n 个属性 (未设 = 覆盖全部)
    *   LG1XX_TEST_SRD_FMT        SRD dword3 整值 (= attr_format)
    *   LG1XX_TEST_SRD_NUMREC     num_records 整值 (字节)
    *   LG1XX_TEST_SRD_STRIDE     stride 整值 (字节)
    *   LG1XX_TEST_SRD_OFF        该属性 base 的 src_offset (字节; base_va+off)
    * 各字段独立 env, 未设 = 保持原值; 仅当任一字段 env 生效时打印一行
    * [test-srd] 供 dump-only 核对。 */
   {
      const char *v_fmt    = os_get_option("LG1XX_TEST_SRD_FMT");
      const char *v_numrec = os_get_option("LG1XX_TEST_SRD_NUMREC");
      const char *v_stride = os_get_option("LG1XX_TEST_SRD_STRIDE");
      const char *v_off    = os_get_option("LG1XX_TEST_SRD_OFF");
      const char *v_attr   = os_get_option("LG1XX_TEST_SRD_ATTR");

      if (v_fmt || v_numrec || v_stride || v_off) {
         const int attr_gate = v_attr ? (int)strtol(v_attr, NULL, 0) : -1;
         unsigned a;

         for (a = 0; a < vbo->num_attrs && a < LG1XX_MAX_VERTEX_ATTRS; a++) {
            if (attr_gate >= 0 && (unsigned)attr_gate != a)
               continue;
            if (v_fmt)
               vbo->attr_format[a] = (uint32_t)strtoul(v_fmt, NULL, 0);
            if (v_numrec)
               vbo->attr_num_records[a] = (uint32_t)strtoul(v_numrec, NULL, 0);
            if (v_stride)
               vbo->attr_stride[a] = (uint32_t)strtoul(v_stride, NULL, 0);
            if (v_off)
               vbo->attr_base_va[a] =
                  vbo->base_va + (uint64_t)strtoull(v_off, NULL, 0);
            fprintf(stderr,
                    "[test-srd] attr=%u fmt=%08x numrec=%u stride=%u off=%u\n",
                    a, vbo->attr_format[a], vbo->attr_num_records[a],
                    vbo->attr_stride[a],
                    (unsigned)(vbo->attr_base_va[a] - vbo->base_va));
         }
      }
   }

   /* [dbg-vbo] 顶点数据诊断 (LG1XX_DUMP_VBO=1): 判 VBO BO 是否真载入了顶点数据。 */
   if (os_get_option("LG1XX_DUMP_VBO")) {
      struct lg1xx_resource *r = pres ? lg1xx_resource(pres) : NULL;
      struct lg1xx_bo *dbo = r ? r->bo : ctx->vbo_bo;
      fprintf(stderr, "[dbg-vbo] pres=%p base_va=0x%llx stride=%u nrec=%u fmt=0x%x bo_size=%zu\n",
              (void *)pres, (unsigned long long)base_va, vbo->stride,
              vbo->num_records, vbo->srd_format,
              dbo ? lg1xx_bo_size(dbo) : 0);
      if (dbo) {
         void *mp = lg1xx_bo_map(dbo);
         if (mp && mp != MAP_FAILED) {
            uint32_t *w = (uint32_t *)mp;
            unsigned i;
            fprintf(stderr, "[dbg-vbo] dwords[0..15]:");
            for (i = 0; i < 16; i++)
               fprintf(stderr, " %08x", w[i]);
            fprintf(stderr, "\n");
         } else {
            fprintf(stderr, "[dbg-vbo] map FAILED\n");
         }
      } else {
         fprintf(stderr, "[dbg-vbo] no BO (pres-resource or ctx->vbo_bo)\n");
      }
   }
}

/* Resolve the CB render-target BO the current framebuffer actually references.
 * It must agree with lg1xx_fill_cbuf()'s VA resolution: the bound surface's BO
 * when it carries a GPU VA (GBM/DRI3-created render target), else the M0b
 * preset ctx->cb_bo (headless empty run / imported surface without a cached
 * VA).  The submit residency (bo_list / cs_add_bo) and the internal readback
 * (lg1xx_cb_read) both use this so the GPU write and the CPU read land in the
 * same BO. */
/* T-RT-CLEAR-SLOTS (env gate LG1XX_CLEAR_RT_SLOTS, default off): the target BO
 * for colour attachment `idx`.  idx == 0 is the historical expression verbatim;
 * idx > 0 is only ever requested by the gated per-RT clear loop in
 * lg1xx_clear().  Keeping the SRD VA and the submit residency on the same
 * attachment is what makes the per-RT clear land in the right BO. */
static struct lg1xx_bo *
lg1xx_cb_target_bo_idx(struct lg1xx_context *ctx, unsigned idx) /* T-RT-CLEAR-SLOTS */
{
   struct pipe_resource *pres = (idx < ctx->framebuffer.nr_cbufs &&
                                 ctx->framebuffer.cbufs[idx].texture)
      ? ctx->framebuffer.cbufs[idx].texture : NULL;

   if (pres) {
      struct lg1xx_resource *res = lg1xx_resource(pres);

      if (res->bo && lg1xx_resource_va(pres))
         return res->bo;
   }
   return ctx->cb_bo;
}

static struct lg1xx_bo *
lg1xx_cb_target_bo(struct lg1xx_context *ctx)
{
   return lg1xx_cb_target_bo_idx(ctx, 0); /* T-RT-CLEAR-SLOTS */
}

/* DB SRD surface-info 高位映射（slot 67 bits[31:16]）—— T-FMT（2026-09-10）
 * 证据表化。闭源捕获样本（全语料 16.2k 份 .bin 穷尽扫描，见报告 §2）：
 *   depth_AB/{nodepth,depth,depthnowrite}（D24 附件）  slot67 = 0x25000001
 *   phase9 closed_depthtex_dt_z16（**Z16 附件**）       slot67 = 0x25000001
 *   → 闭源对 Z16 深度附件与 D24 **同码 0x2500**，不按 Z 位数区分。
 * 故：
 *   - Z24_UNORM_S8_UINT / Z24X8_UNORM / X8Z24_UNORM / S8_UINT_Z24_UNORM：
 *     显式 0x2500（定谳；深度按 depth[31:8] 打包，见 LG110必要参数表 §…）。
 *   - Z16_UNORM：**同为 0x2500**（phase9 定谳）——注意与「可采样深度纹理」
 *     的 dfmt=0x15 是两条不同的路径（纹理侧走 image SRD，见 lg1xx_texture.c）。
 *   - 其余（Z32_FLOAT 等）：**无闭源样本**，保持既有回落 0x2500 不动
 *     （行为零变化；LG1XX_TRACE=1 时打印 [dbg-zbuf] ZBUF-UNMAPPED 提示）。
 *     捕获规格见 docs/30-专题/纹理与资源/T-FMT-格式映射-报告.md §4。
 * 真实用例中只有 Z24X8/Z24S8 可达（glmark2/场景均用 GL_DEPTH_COMPONENT24）。 */
static uint32_t
lg1xx_zbuf_srd_format(enum pipe_format fmt)
{
   switch (fmt) {
   case PIPE_FORMAT_Z24_UNORM_S8_UINT:
   case PIPE_FORMAT_Z24X8_UNORM:
   case PIPE_FORMAT_X8Z24_UNORM:
   case PIPE_FORMAT_S8_UINT_Z24_UNORM:
      return LG1XX_ZBUF_SRD_FORMAT_D24;   /* 0x25000000, D24 定谳 */
   case PIPE_FORMAT_Z16_UNORM:
      return LG1XX_ZBUF_SRD_FORMAT_D24;   /* phase9 定谳：Z16 附件同码 0x2500 */
   default:
      return LG1XX_ZBUF_SRD_FORMAT_D24;   /* [无样本] 回落保持现状（零行为变化） */
   }
}

/* T-FMT: 无样本深度格式的取证提示（LG1XX_TRACE=1 时打印；默认零行为）。
 * 与纹理侧 lg1xx_texfmt_trace_unmapped 同款：把「回落 D24」显式暴露而非静默。 */
static void
lg1xx_zbuf_trace_unmapped(enum pipe_format fmt)
{
   if (!debug_get_bool_option("LG1XX_TRACE", false))
      return;
   switch (fmt) {
   case PIPE_FORMAT_Z24_UNORM_S8_UINT:
   case PIPE_FORMAT_Z24X8_UNORM:
   case PIPE_FORMAT_X8Z24_UNORM:
   case PIPE_FORMAT_S8_UINT_Z24_UNORM:
   case PIPE_FORMAT_Z16_UNORM:
      return;   /* 已定谳，无需提示 */
   default:
      fprintf(stderr, "[dbg-zbuf] ZBUF-UNMAPPED format=%s -> 回落 D24 码 0x2500"
                      "（无闭源样本；捕获规格见 T-FMT 报告 §4）\n",
              util_format_name(fmt));
      return;
   }
}

/* 把 VS 常量缓冲 (UBO) 数据拷进 arena 常量区 +0x2880，返回其 VA 供 slot 80/81
 * 发射。小 UBO (<16KB) 无 res->va (lg1xx_resource_map_va 返回 0)，故走 arena 拷贝。
 * uniform 数据原样字节序铺在 +0x2880，shader 侧 byte_off = base*16 与
 * cb->buffer_offset 之和（本最小规格直接拷整段 const buffer 到 +0x2880，
 * buffer_offset 计入拷贝源偏移，故 shader 偏移只用 base*16）。
 * 默认 uniform 块 (uniform vec3 u_light) 常以 cb->user_buffer 送达 (cb->buffer
 * == NULL)，而非 pipe_resource —— 故回退 user_buffer 拷贝 (根因: 3attr双态验收
 * 报告 §3.2 slot80/81 恒 0)。 */
static void
lg1xx_fill_const(struct lg1xx_context *ctx, struct lg1xx_pipe_const *out)
{
   const struct pipe_constant_buffer *cb = &ctx->constant_buffer[MESA_SHADER_VERTEX][0];
   struct lg1xx_const_src src;

   memset(out, 0, sizeof(*out));
   if (!ctx->arena)
      return;

   memset(&src, 0, sizeof(src));
   if (cb->buffer) {
      struct lg1xx_resource *res = lg1xx_resource(cb->buffer);
      void *m = res->bo ? lg1xx_bo_map(res->bo) : NULL;
      if (m && m != MAP_FAILED)
         src.buffer = m;         /* 资源映射失败 → 留 NULL (无源) */
   } else if (cb->user_buffer) {
      src.user_buffer = cb->user_buffer;
   }
   src.buffer_offset = cb->buffer_offset;
   src.buffer_size   = cb->buffer_size;

   lg1xx_state_map_fill_const(out,
                              (uint8_t *)ctx->arena->map + LG1XX_ARENA_DESC_OFF_S45,
                              lg1xx_arena_va(ctx->arena) + LG1XX_ARENA_DESC_OFF_S45,
                              &src);
}

/* T-FS-CONSTBUF: FS 常量缓冲（B3/H13 前置）。与 VS 版同源，但：
 *   · 源 = constant_buffer[MESA_SHADER_FRAGMENT][0]（st 把 state 常量—— T-FS-CONSTBUF
 *     含 gl_FbWposYTransform——合进这个 buffer）； T-FS-CONSTBUF
 *   · 目标 = arena 0x4000（避开 IMG/SAMP SRD 0x3400/0x3430 与导入快照 T-FS-CONSTBUF
 *     +0x3c00；常量 LG1XX_ARENA_DESC_OFF_FS45=0x4000u）； T-FS-CONSTBUF
 *   · shader=1 ⇒ set_user_data 写 FS 用户数据槽 104/105（= FS s[4:5]）， T-FS-CONSTBUF
 *     与 ACO 的 load_uniform 读取口径一致（lg1xx_aco_isel.cpp:1317）。 T-FS-CONSTBUF
 * 旋钮 LG1XX_FS_USERDATA=1 才接线（默认关 ⇒ consts[1]=NULL ⇒ 逐字节同基线）。 T-FS-CONSTBUF
 *
 * T-FS-UBO-FIX（**默认开** = GOV-0438 ③(b) 授权；G18/G19 四臂窗 C 臂已真机验证）：
 *   env 未设、或为 `1`/`on`/其它 ⇒ **ON**；显式 `0`/`off`/`no`/`false` ⇒ **OFF**。
 *   ON 时本函数**无条件**接线（= LG1XX_FS_USERDATA=1 的接线面），并且 ACO 侧
 *   （lg1xx_aco_isel.cpp 的 lg1xx_fs_ubo_fix —— **同一 env、同步默认开**，否则该门
 *   只开一半）保证 WQM prologue 不再把 FS s[4:5] 写成 exec ⇒
 *   「FS 从 UBO 0 取清屏/状态常量」默认成立。OFF = 旧行为（源码级逐字节等价）。 */
/* GOV-0438③(b): 三态 env 解析（默认开族）：仅整串 `0`/`off`/`no`/`false`
 * （大小写不敏感）为 OFF；未设/空/其它 ⇒ ON。 */
static bool /* T-FS-UBO-FIX */
lg1xx_fs_ubo_env_off(const char *ev) /* T-FS-UBO-FIX */
{ /* T-FS-UBO-FIX */
   if (!ev || !ev[0]) return false; /* T-FS-UBO-FIX */
   if (ev[0] == '0' && !ev[1]) return true; /* T-FS-UBO-FIX */
   if ((ev[0] | 0x20) == 'o' && (ev[1] | 0x20) == 'f' && (ev[2] | 0x20) == 'f' && !ev[3]) return true; /* T-FS-UBO-FIX */
   if ((ev[0] | 0x20) == 'n' && (ev[1] | 0x20) == 'o' && !ev[2]) return true; /* T-FS-UBO-FIX */
   if ((ev[0] | 0x20) == 'f' && (ev[1] | 0x20) == 'a' && (ev[2] | 0x20) == 'l' && (ev[3] | 0x20) == 's' && (ev[4] | 0x20) == 'e' && !ev[5]) return true; /* T-FS-UBO-FIX */
   return false; /* T-FS-UBO-FIX */
} /* T-FS-UBO-FIX */
static bool /* T-FS-UBO-FIX */
lg1xx_fs_ubo_fix(void) /* T-FS-UBO-FIX */
{ /* T-FS-UBO-FIX */
   return !lg1xx_fs_ubo_env_off(os_get_option("LG1XX_FS_UBO_FIX")); /* T-FS-UBO-FIX: 默认开 */ /* T-FS-UBO-FIX */
} /* T-FS-UBO-FIX */
static void /* T-FS-CONSTBUF */
lg1xx_fill_const_fs(struct lg1xx_context *ctx, struct lg1xx_pipe_const *out) /* T-FS-CONSTBUF */
{ /* T-FS-CONSTBUF */
   const struct pipe_constant_buffer *cb = /* T-FS-CONSTBUF */
      &ctx->constant_buffer[MESA_SHADER_FRAGMENT][0]; /* T-FS-CONSTBUF */
   struct lg1xx_const_src src; /* T-FS-CONSTBUF */
 /* T-FS-CONSTBUF */
   memset(out, 0, sizeof(*out)); /* T-FS-CONSTBUF */
   if (!ctx->arena) /* T-FS-CONSTBUF */
      return; /* T-FS-CONSTBUF */
 /* T-FS-CONSTBUF */
   memset(&src, 0, sizeof(src)); /* T-FS-CONSTBUF */
   if (cb->buffer) { /* T-FS-CONSTBUF */
      struct lg1xx_resource *res = lg1xx_resource(cb->buffer); /* T-FS-CONSTBUF */
      void *m = res->bo ? lg1xx_bo_map(res->bo) : NULL; /* T-FS-CONSTBUF */
      if (m && m != MAP_FAILED) /* T-FS-CONSTBUF */
         src.buffer = m; /* T-FS-CONSTBUF */
   } else if (cb->user_buffer) { /* T-FS-CONSTBUF */
      src.user_buffer = cb->user_buffer; /* T-FS-CONSTBUF */
   } /* T-FS-CONSTBUF */
   src.buffer_offset = cb->buffer_offset; /* T-FS-CONSTBUF */
   src.buffer_size   = cb->buffer_size; /* T-FS-CONSTBUF */
 /* T-FS-CONSTBUF */
   lg1xx_state_map_fill_const_stage(out, /* T-FS-CONSTBUF */
                                    (uint8_t *)ctx->arena->map + LG1XX_ARENA_DESC_OFF_FS45, /* T-FS-CONSTBUF */
                                    lg1xx_arena_va(ctx->arena) + LG1XX_ARENA_DESC_OFF_FS45, /* T-FS-CONSTBUF */
                                    &src, 1 /* FS */); /* T-FS-CONSTBUF */
} /* T-FS-CONSTBUF */
 /* T-FS-CONSTBUF */
/* Fill lg1xx_pipe_fb_zbuf from the A1-recorded framebuffer.zsbuf（镜像
 * lg1xx_fill_cbuf）。zsbuf 未绑定 / 无 GPU VA 时 base_va=0（apply_dsa 跳过
 * 深度 SRD 发射）。无预设 zbuf BO：仅真实资源（res→bo→VA），与 CB 的 cb_target
 * 驻留判据同源（红线：深度面 BO 必须与 fill_zbuf 的 base_va 同源进 bo_list）。 */
static void
lg1xx_fill_zbuf(struct lg1xx_context *ctx, struct lg1xx_pipe_fb_zbuf *zb)
{
   const struct pipe_framebuffer_state *fb = &ctx->framebuffer;
   struct pipe_resource *pres = fb->zsbuf.texture;
   enum pipe_format fmt = fb->zsbuf.texture ? fb->zsbuf.format
                                            : PIPE_FORMAT_Z24_UNORM_S8_UINT;
   uint32_t width  = fb->width  ? fb->width  : 256;
   uint32_t height = fb->height ? fb->height : 256;

   memset(zb, 0, sizeof(*zb));
   zb->base_va    = lg1xx_resource_base_va(pres, 0, 0 /* 仅真实资源, 无预设 */);
   zb->width      = width;
   zb->height     = height;
   zb->pitch      = (pres && (os_get_option("LG1XX_STRIDE_TRUTH") || /* T-PITCH-UNIFY */
                              lg1xx_pitch_unify_enabled())) /* T-STRIDE-TRUTH T-PITCH-UNIFY */
                        ? lg1xx_resource(pres)->stride /* T-STRIDE-TRUTH */
                        : lg1xx_pad256_stride(fmt, width); /* T-STRIDE-TRUTH */
   if (lg1xx_pitch_unify_enabled() && !zb->pitch)          /* T-PITCH-UNIFY */
      zb->pitch = lg1xx_pad256_stride(fmt, width);         /* T-PITCH-UNIFY */
   zb->srd_format = lg1xx_zbuf_srd_format(fmt);
   zb->size       = zb->pitch * height;
   lg1xx_zbuf_trace_unmapped(fmt);

   if (debug_get_bool_option("LG1XX_TRACE", false)) {
      /* T-FBO（S4/S11）：深度面 2-dword SRD 没有 pitch/尺寸字段，硬件只能按 CB
       * 几何槽寻址 ⇒ 深度附件的实际 stride 必须 == CB pitch，否则越界。 */
      uint32_t cb_pitch = 0;

      if (fb->nr_cbufs && fb->cbufs[0].texture)
         cb_pitch = lg1xx_pad256_stride(fb->cbufs[0].format, /* T-PAD-256 */
                                        fb->width ? fb->width : 256); /* T-PAD-256 */
      fprintf(stderr, "[dbg-zbuf] pres=%p base_va=0x%llx fmt=%s %ux%u "
              "srd_format=0x%x pitch=%u cb_pitch=%u%s\n",
              (void *)pres, (unsigned long long)zb->base_va,
              util_format_name(fmt), width, height, zb->srd_format,
              zb->pitch, cb_pitch,
              (cb_pitch && zb->pitch != cb_pitch)
                 ? " [WARN 深度 stride != CB pitch: 非 D24 附件按 D24 寻址, "
                   "可能越界/串行]" : "");
   }
}

/* T-PITCH-UNIFY: DRAW#1（清屏）用的 CB 行距（字节）—— 必须与 lg1xx_fill_cbuf 的
 * cb->pitch / DRAW#2 slot38 / CPU 去瓦片 / BO stride **同源**；否则清屏与几何各写一套
 * 瓦片布局（分带互相覆盖）。返回 0 = 无面（slot38 由 state.c 的旧逻辑兜底）。 */
static uint32_t /* T-PITCH-UNIFY */
lg1xx_draw1_cb_pitch(struct pipe_resource *pres, uint32_t width) /* T-PITCH-UNIFY */
{ /* T-PITCH-UNIFY */
   if (!pres) /* T-PITCH-UNIFY */
      return 0; /* T-PITCH-UNIFY */
   if (lg1xx_pitch_unify_enabled() && lg1xx_resource(pres)->stride) /* T-PITCH-UNIFY */
      return lg1xx_resource(pres)->stride; /* T-PITCH-UNIFY */
   return lg1xx_pad256_stride(pres->format, width ? width : 256); /* T-PITCH-UNIFY */
} /* T-PITCH-UNIFY */

/* Convert gallium pipe_depth_stencil_alpha_state (bitfields) -> the pure-C
 * lg1xx_pipe_depth_stencil the standalone state_map consumes（字段名平铺,
 * PIPE_FUNC_x == Z_FUNC 0..7 直接对应）。 */
static void
lg1xx_fill_dsa(struct lg1xx_context *ctx, struct lg1xx_pipe_depth_stencil *dsa)
{
   const struct pipe_depth_stencil_alpha_state *src = &ctx->dsa;

   memset(dsa, 0, sizeof(*dsa));
   dsa->depth_enabled    = src->depth_enabled;
   dsa->depth_writemask  = src->depth_writemask;
   dsa->depth_func       = src->depth_func;
   dsa->stencil_enabled  = src->stencil[0].enabled;
}

/* Convert gallium pipe_rasterizer_state -> lg1xx_pipe_rasterizer（cull/fill
 * 子集; PIPE_FACE_x == enum lg1xx_face 0..3 直接对应）。 */
static void
lg1xx_fill_rast(struct lg1xx_context *ctx, struct lg1xx_pipe_rasterizer *rast)
{
   const struct pipe_rasterizer_state *src = &ctx->rasterizer;

   memset(rast, 0, sizeof(*rast));
   rast->front_ccw  = src->front_ccw;
   rast->cull_face  = src->cull_face;
   rast->fill_front = src->fill_front;
   rast->fill_back  = src->fill_back;
   rast->scissor    = src->scissor;
   /* depth_clip (简化占位字段) 本缺口不消费, 保持 0; gallium 无同名单字段
    * (depth_clip_near/far + depth_clamp), cull 编码待捕获时再定映射。 */
}

/* Convert gallium pipe_blend_state (bitfields) -> lg1xx_pipe_blend（rt[0] 子集,
 * 镜像 fill_dsa/fill_rast）。字段名实测本树 p_state.h:364-394：per-RT 字段在
 * pipe_rt_blend_state 里（rt[0]），顶层字段 logicop/independent_blend_enable/
 * max_rt/alpha_to_coverage/alpha_to_one 单独取。枚举值来自 src/util/blend.h
 * （PIPE_BLEND_ADD=0、PIPE_BLENDFACTOR_ONE=1、PIPE_BLENDFACTOR_ZERO=0x11），与
 * lg1xx_state_map.h 的 LG1XX_BLEND_* / LG1XX_BLENDFACTOR_* 镜像逐值相同。
 *
 * 本函数只做记录/搬运：是否写槽由 lg1xx_state_map_apply_blend 的护栏决定
 * （blend_enable==0 或逻辑恒等 → 一个槽都不写）。 */
static void
lg1xx_fill_blend(struct lg1xx_context *ctx, struct lg1xx_pipe_blend *bl)
{
   const struct pipe_blend_state *src = &ctx->blend;

   memset(bl, 0, sizeof(*bl));
   bl->blend_enable     = src->rt[0].blend_enable;
   bl->rgb_func         = src->rt[0].rgb_func;
   bl->rgb_src_factor   = src->rt[0].rgb_src_factor;
   bl->rgb_dst_factor   = src->rt[0].rgb_dst_factor;
   bl->alpha_func       = src->rt[0].alpha_func;
   bl->alpha_src_factor = src->rt[0].alpha_src_factor;
   bl->alpha_dst_factor = src->rt[0].alpha_dst_factor;
   bl->colormask        = src->rt[0].colormask;

   bl->logicop_enable   = src->logicop_enable;
   bl->logicop_func     = src->logicop_func;
   bl->independent_blend_enable = src->independent_blend_enable;
   bl->max_rt           = src->max_rt;
   bl->alpha_to_coverage = src->alpha_to_coverage;
   bl->alpha_to_one      = src->alpha_to_one;

   /* GOV-0363 (#3 per-RT blend, default off): per-RT state for closed slots
    * 41..47.  num_rts = nr_cbufs (the closed driver reads *(u8*)(fb+0x627));
    * rt[0] mirrors the scalar fields above.  This is a PURE DATA FILL — no
    * slot is written unless LG1XX_RT_BLEND_SLOTS is on, so the default path
    * is byte-identical.  lg1xx_fill_blend() already memset() the struct, so
    * rt[1..7] are defined zeros when nr_cbufs == 1. */
   { /* GOV-0363 */
      unsigned i, n = ctx->framebuffer.nr_cbufs; /* GOV-0363 */
      if (n > LG1XX_MAX_RT) /* GOV-0363 */
         n = LG1XX_MAX_RT; /* GOV-0363 */
      bl->num_rts = n; /* GOV-0363 */
      for (i = 0; i < n; i++) { /* GOV-0363 */
         bl->rt[i].blend_enable     = src->rt[i].blend_enable; /* GOV-0363 */
         bl->rt[i].rgb_func         = src->rt[i].rgb_func; /* GOV-0363 */
         bl->rt[i].rgb_src_factor   = src->rt[i].rgb_src_factor; /* GOV-0363 */
         bl->rt[i].rgb_dst_factor   = src->rt[i].rgb_dst_factor; /* GOV-0363 */
         bl->rt[i].alpha_func       = src->rt[i].alpha_func; /* GOV-0363 */
         bl->rt[i].alpha_src_factor = src->rt[i].alpha_src_factor; /* GOV-0363 */
         bl->rt[i].alpha_dst_factor = src->rt[i].alpha_dst_factor; /* GOV-0363 */
         bl->rt[i].colormask        = src->rt[i].colormask; /* GOV-0363 */
      } /* GOV-0363 */

      /* T-RT-BLEND-NONINDEP (env gate LG1XX_RT_BLEND_NONINDEP, default off).
       *
       * Gallium only guarantees pipe_blend_state.rt[0] when
       * independent_blend_enable is 0: the state tracker memsets the struct and
       * fills exactly `num_state` entries, where
       *   mesa/state_tracker/st_atom_blend.c:232  unsigned num_state = 1;
       *   :244-252  num_state = num_cb ONLY IF need_independent_blend
       *             (per-RT blend or per-RT colormask is actually used);
       *   :255      for (i = 0; i < num_state; i++) rt[i].colormask = ...;
       * So for a plain 2-attachment FBO with a single glColorMask, rt[1] stays
       * 0 (memset) and the loop above copies that 0 into bl->rt[1].  The per-RT
       * writer then emits an RT1 word whose colour mask has every channel off
       * (observed S5b DRAW IB: slot41 = 0x00000000 where RT0 has 0x78000000),
       * i.e. all RT1 writes are dropped -- matching ATT1 = (0,0,0,0).
       *
       * Gate on => when independent blend is off every RT uses rt[0], which is
       * the documented pipe_blend_state semantics.  Gate off => the statement
       * below does not run and every byte is unchanged. */
      if (!src->independent_blend_enable && /* T-RT-BLEND-NONINDEP */
          /* T-RT-BLEND-NONINDEP-FIX: the delivered patch called lg1xx_test_env(),
           * which is not declared in this TU (-Werror=implicit-function-
           * declaration).  Same gate name, same default OFF; context.c already
           * uses debug_get_bool_option, so no new include is needed. */
          debug_get_bool_option("LG1XX_RT_BLEND_NONINDEP", false)) { /* T-RT-BLEND-NONINDEP */
         for (i = 1; i < n; i++) /* T-RT-BLEND-NONINDEP */
            bl->rt[i] = bl->rt[0]; /* T-RT-BLEND-NONINDEP */
      } /* T-RT-BLEND-NONINDEP */
   } /* GOV-0363 */
}

/* T-FBO AB1：CB 面角色判据（离屏附件 vs 上屏窗口面）→ slot51 格式码 0x00e4 / 0x00c6。
 * 判据 = 绑定旗标：窗口/scanout 面带 SCANOUT|DISPLAY_TARGET|SHARED，FBO 纹理只有
 * RT|SAMPLER（bind=0xa）→ 保守地要求三者全无且带 SAMPLER_VIEW 才算离屏。
 * `LG1XX_CB_SRD_OFFSCREEN=0|1` 可强制 A/B（T6 旋钮语义不变）。 */
static uint32_t
lg1xx_cbuf_is_offscreen(const struct pipe_resource *pres)
{
   const char *ov = os_get_option("LG1XX_CB_SRD_OFFSCREEN");

   if (ov && ov[0] == '0')
      return 0;
   if (ov && ov[0] == '1')
      return 1;
   return (pres && (pres->bind & PIPE_BIND_SAMPLER_VIEW) &&
           !(pres->bind & (PIPE_BIND_SCANOUT |
                           PIPE_BIND_DISPLAY_TARGET |
                           PIPE_BIND_SHARED))) ? 1u : 0u;
}

/* GOV-0364 (#4 per-RT CB SRD, default off): the original framebuffer -> CB
 * descriptor builder, generalized to cbufs[idx].  idx == 0 is the previous
 * body verbatim (only the literal 0 became idx), so the RT0 path is unchanged;
 * idx >= 1 is used only to pre-fill the per-RT descriptors, and nothing is
 * emitted from them unless LG1XX_RT_CB_SRD_SLOTS is on. */
static void
lg1xx_fill_cbuf_idx(struct lg1xx_context *ctx, struct lg1xx_pipe_fb_cbuf *cb,
                    unsigned idx)
{
   const struct pipe_framebuffer_state *fb = &ctx->framebuffer;
   enum pipe_format fmt = PIPE_FORMAT_B8G8R8A8_UNORM;
   struct pipe_resource *pres = NULL;
   uint32_t width  = fb->width  ? fb->width  : 256;
   uint32_t height = fb->height ? fb->height : 256;

   if (idx < fb->nr_cbufs && fb->cbufs[idx].texture) {
      pres = fb->cbufs[idx].texture;
      fmt = fb->cbufs[idx].format;
   }

   /* C3b: prefer the render target's own BO VA (resource→bo→VA). When the
    * target is absent or carries no VA yet (imported / map failed), fall back
    * to the M0b-prepared CB BO (ctx->cb_va) — byte-compatible with A2 — and
    * warn once. */
   if (pres && !lg1xx_resource_va(pres)) {
      static bool warned = false;

      if (!warned) {
         warned = true;
         fprintf(stderr, "lg1xx: CB resource has no cached VA; "
                 "using M0b preset cb_va\n");
      }
   }
   /* GBM-surface 根因修复（2026-09-07）：CB SRD 必须引用**当前绑定的真实渲染面**
    * （cbufs[0].texture → res->bo → res->va，vamgr 动态 base_hi=1 VA），而非 M0b
    * 预设的内部 ctx->cb_bo。否则 clear/draw 写进内部预设 BO，而 glReadPixels /
    * gbm_bo_map 读的是 GBM back buffer（res->bo）→ 读回全零 / 乱码。
    * 无真实渲染面（headless 空跑）或导入面无缓存 VA（X11/DRI3 resource_from_handle
    * 不 map，res->va==0）时回退 ctx->cb_va —— 与 build_draw1 / lg1xx_cb_read 的
    * M0b 语义一致，builder(X11 导入面) 行为不变。 */
   cb->base_va    = lg1xx_resource_base_va(pres, 0, ctx->cb_va);
   cb->width      = width;
   cb->height     = height;
   cb->pitch      = (pres && (os_get_option("LG1XX_STRIDE_TRUTH") || /* T-PITCH-UNIFY */
                              lg1xx_pitch_unify_enabled())) /* T-STRIDE-TRUTH T-PITCH-UNIFY */
                        ? lg1xx_resource(pres)->stride /* T-STRIDE-TRUTH */
                        : lg1xx_pad256_stride(fmt, width); /* T-STRIDE-TRUTH */
   /* T-PITCH-UNIFY: 导入/自有 BO 若未带 stride（0），显式回填宽度口径，禁止 0 进 slot38。 */
   if (lg1xx_pitch_unify_enabled() && !cb->pitch)          /* T-PITCH-UNIFY */
      cb->pitch = lg1xx_pad256_stride(fmt, width);         /* T-PITCH-UNIFY */
   cb->srd_format = lg1xx_cb_srd_format(fmt);
   /* T-CB-SRD-FORMAT: 旋钮开且无验证码 ⇒ fail-closed：不发射 CB 面（base_va=0），
    * 并打唯一标签（不静默按 BGRA8 写别的格式）。 */
   if (cb->srd_format == 0) { /* T-CB-SRD-FORMAT */
      static bool warned_cbfmt = false; /* T-CB-SRD-FORMAT */
      if (!warned_cbfmt) { /* T-CB-SRD-FORMAT */
         warned_cbfmt = true; /* T-CB-SRD-FORMAT */
         fprintf(stderr, "[lg1xx-reject] cb-srd-format: RT format %s has no " /* T-CB-SRD-FORMAT */
                 "validated CB SRD code -> surface rejected (fail-closed)\n", /* T-CB-SRD-FORMAT */
                 util_format_name(fmt)); /* T-CB-SRD-FORMAT */
      } /* T-CB-SRD-FORMAT */
      cb->base_va = 0; /* T-CB-SRD-FORMAT */
   } /* T-CB-SRD-FORMAT */
   cb->size       = cb->pitch * height;
   /* T6（phase10 `closed_fbo_wt_fbo_on` 定谳）：闭源对**离屏附件**用 CB 格式码
    * 0x00e4、对**上屏窗口面**用 0x00c6。判据 = 绑定旗标：窗口/scanout 面带
    * SCANOUT|SHARED（实测 GBM 面 bind=0x18000a = RT|SAMPLER|SCANOUT|SHARED），
    * FBO 纹理只有 RT|SAMPLER（bind=0xa）→ 保守地要求**三者全无**才算离屏，
    * 避免误判 X11/DRI3 导入面。`LG1XX_CB_SRD_OFFSCREEN=0|1` 可强制 A/B。 */
   cb->is_offscreen = lg1xx_cbuf_is_offscreen(pres);

   if (debug_get_bool_option("LG1XX_TRACE", false))
      fprintf(stderr, "[dbg-cbuf] pres=%p res_va=0x%llx preset_cb_va=0x%llx "
              "base_va=0x%llx fmt=%s %ux%u srd_format=0x%x offscreen=%u\n",
              (void *)pres,
              (unsigned long long)(pres ? lg1xx_resource_va(pres) : 0),
              (unsigned long long)ctx->cb_va,
              (unsigned long long)cb->base_va,
              util_format_name(fmt), width, height, cb->srd_format,
              cb->is_offscreen);
}

/* GOV-0364: RT0 wrapper — the pre-existing call shape, byte-for-byte the old
 * lg1xx_fill_cbuf() body at idx 0. */
static void
lg1xx_fill_cbuf(struct lg1xx_context *ctx, struct lg1xx_pipe_fb_cbuf *cb)
{
   lg1xx_fill_cbuf_idx(ctx, cb, 0);
}

/* Fill lg1xx_pipe_viewport from the A1-recorded viewport[0]. Note the field
 * order differs from pipe_viewport_state (translate comes first here). */
static void
lg1xx_fill_viewport(struct lg1xx_context *ctx, struct lg1xx_pipe_viewport *vp)
{
   const struct pipe_viewport_state *src = &ctx->viewport[0];

   vp->scale[0]     = src->scale[0];
   vp->scale[1]     = src->scale[1];
   vp->scale[2]     = src->scale[2];
   vp->translate[0] = src->translate[0];
   vp->translate[1] = src->translate[1];
   vp->translate[2] = src->translate[2];
}

/* ------------------------------------------------------------------ */
/* G8: pending syncobj submit (SYNCOBJ_IN / SYNCOBJ_OUT)              */
/* ------------------------------------------------------------------ */

/* Carry the pending fence_server_sync / fence_server_signal syncobjs into the
 * C1b submit container. With no pending syncobjs the submit_sync pointer is
 * NULL and the call is byte-for-byte identical to the previous
 * lg1xx_submit_gfx (which itself is lg1xx_submit_gfx_sync(..., NULL)). After a
 * successful CS ioctl the kernel has taken its own references to the syncobjs
 * (drm_syncobj_find / drm_syncobj_find_fence inside loonggpu_cs_dependencies),
 * so our file-private handles are released and the pending flags cleared. */
static uint64_t
lg1xx_submit_gfx_pending(struct lg1xx_context *ctx,
                         const uint32_t *ib, unsigned num_dw,
                         struct lg1xx_bo *const *bos, unsigned num_bos)
{
   struct lg1xx_submit_sync sync;
   uint32_t in_handle = ctx->has_pending_syncobj ? ctx->pending_syncobj : 0;
   uint32_t out_handle = ctx->has_pending_signal ? ctx->pending_signal_syncobj : 0;
   uint64_t seq;

   /* 遗留④ 上传屏障兜底: emit_draw 直接 memcpy 写 arena/VBO/uniform (不经
    * transfer 接口), 故在唯一提交汇聚点再放一次 dbar(0) —— 保证本提交之前
    * 所有 CPU 写对 GPU 可见。纯 CPU 指令, 不改 IB 字节, 不影响绿路径产物。 */
   lg1xx_cpu_dbar();

   memset(&sync, 0, sizeof(sync));
   if (in_handle) {
      sync.syncobj_in = &in_handle;
      sync.num_syncobj_in = 1;
   }
   if (out_handle) {
      sync.syncobj_out = &out_handle;
      sync.num_syncobj_out = 1;
   }

   seq = lg1xx_submit_gfx_sync(ctx->submit, ib, num_dw, bos, num_bos,
                               (in_handle || out_handle) ? &sync : NULL);

   if (in_handle || out_handle) {
      struct lg1xx_winsys *ws = lg1xx_ctx_winsys(ctx->ctx);

      if (in_handle)
         lg1xx_syncobj_destroy(ws, in_handle);
      if (out_handle)
         lg1xx_syncobj_destroy(ws, out_handle);
   }
   ctx->pending_syncobj = 0;
   ctx->has_pending_syncobj = false;
   ctx->pending_signal_syncobj = 0;
   ctx->has_pending_signal = false;

   return seq;
}

/* G-TexFmt: 未映射格式的取证提示（LG1XX_TRACE=1 时打印；默认零行为，不改字节）。
 * 无样本格式（如 R8G8B8_UNORM）落调用方默认 8_8_8_8/UNORM，采样结果可能错位，
 * 此处显式暴露而非静默。 */
static void
lg1xx_texfmt_trace_unmapped(struct pipe_resource *tex)
{
   if (!tex)
      return;
   if (debug_get_bool_option("LG1XX_TRACE", false) &&
       !lg1xx_texture_format_mapped((unsigned)tex->format))
      fprintf(stderr, "[dbg-tex] UNMAPPED format=%s -> caller default 8_8_8_8/UNORM"
                      " (%s)\n", util_format_name(tex->format),
              lg1xx_texture_format_spec_note((unsigned)tex->format));
}

/* T-MIP（G-Mipmap 审计）门控。默认**全部关闭** = 既有字节，零回归。
 *   LG1XX_SAMP_FILTER=1      → 采样器 filter 走闭源口径：
 *                              word0[30:29]=0（闭源 719 个样本恒 0），
 *                              filter 放 word2[21:20]/[23:22]（证据见
 *                              lg1xx_texture_xy_filter_word2() 注释）。
 *   LG1XX_SRD_POW2PAD=derive → image SRD word3[25] = (资源 last_level > 0)
 *                              （闭源 8 档单层=0 / 3 档满链=1 + GCN 公式）；
 *                              =0 / =1 为强制值；未设 = 既有恒 1。 */
static bool
lg1xx_samp_filter_closed(void)
{
   /* DIVERGE-1: 闭源口径现为默认（word0[30:29] 恒 0，708/708 个闭源 sampler
    * 样本；MAG/MIN 放 word2[21:20]/[23:22]，见 gfx7 SQ_IMG_SAMP_WORD2）。
    * LG1XX_SAMP_FILTER=0 逐字节回退旧行为。 */
   return debug_get_bool_option("LG1XX_SAMP_FILTER", true);
}

static unsigned
lg1xx_srd_pow2pad_mode(void)
{
   const char *o = os_get_option("LG1XX_SRD_POW2PAD");

   if (!o || !o[0])
      return 2u;          /* DIVERGE-2: 默认 = 闭源口径（资源有 mip 链才置位） */
   if (o[0] == '0')
      return 0u;          /* 强制 0 */
   if (o[0] == '1')
      return 1u;          /* 强制 1（逐字节回退旧默认） */
   return 2u;             /* derive / auto = 闭源口径 */
}

/* 采样器两个 dword 的 filter 位一次算清（三处供给共用，避免漂移）。 */
static void
lg1xx_tex_filter_bits(struct lg1xx_sampler_state *sampler,
                      uint32_t *word0_flt, uint32_t *word2_xy)
{
   const struct pipe_sampler_state *s = sampler ? &sampler->state : NULL;

   if (lg1xx_samp_filter_closed()) {
      *word0_flt = 0u;
      *word2_xy  = lg1xx_texture_xy_filter_word2(
                      s ? s->mag_img_filter : PIPE_TEX_FILTER_NEAREST,
                      s ? s->min_img_filter : PIPE_TEX_FILTER_NEAREST);
   } else {
      *word0_flt = lg1xx_texture_filter(s);
      *word2_xy  = 0u;
   }
}

/* image SRD word3[25] POW2_PAD（默认模式不改字节；=0/derive 才改写）。 */
static void
lg1xx_img_srd_apply_pow2pad(uint32_t srd[8], const struct pipe_resource *tex)
{
   unsigned mode = lg1xx_srd_pow2pad_mode();

   if (mode == 1u)
      return;
   lg1xx_state_map_image_srd_pow2pad(
      srd, mode == 2u ? lg1xx_texture_pow2_pad(tex) : 0u);
}

/* TEX-LEVEL-DIAG (B2, LG1XX_TEX_FORCE_FIRST_LEVEL=N, default unset):
 * forces the *view level* consumed by the SRD build (base offset + pitch +
 * BASE/LAST level) so the existing ES2 instrument can exercise
 * LG1XX_TEX_LEVEL_STRIDE without GLES3's GL_TEXTURE_BASE_LEVEL.
 * N<=0 / unset => the real view level. */
static unsigned
lg1xx_tex_forced_first_level(const struct pipe_sampler_view *view)
{
   const char *v = os_get_option("LG1XX_TEX_FORCE_FIRST_LEVEL");

   if (v && v[0]) {
      unsigned long n = strtoul(v, NULL, 0);
      if (n > 0)
         return (unsigned)n;
   }
   return view ? view->u.tex.first_level : 0u;
}

/* TEX-LEVEL-DIAG (B1, LG1XX_DUMP_SRD=1): dump the FINAL 8-dword image SRD.
 * ⚠ tag `[dump-srd-img]` is deliberately DISTINCT from the pre-existing
 * 4-dword VBO dump `[dump-srd] off=0x%04x: ...` (lg1xx_context.c:3684). */
static void
lg1xx_img_srd_dump8(const uint32_t srd[8], const char *where)
{
   if (!os_get_option("LG1XX_DUMP_SRD"))
      return;
   fprintf(stderr, "[dump-srd-img] %s: %08x %08x %08x %08x %08x %08x %08x %08x"
                   " (pitch_el=%u base_level=%u last_level=%u tiling=%u pow2pad=%u)\n",
           where ? where : "?",
           srd[0], srd[1], srd[2], srd[3], srd[4], srd[5], srd[6], srd[7],
           (srd[4] >> 13) & 0x3fffu, (srd[3] >> 12) & 0xfu,
           (srd[3] >> 16) & 0xfu, (srd[3] >> 20) & 0x1fu, (srd[3] >> 25) & 0x1u);
}

/* P-SRD-LEVEL：门关时立即返回（默认 OFF ⇒ 逐字节不变）。 */
static void
lg1xx_img_srd_apply_level(uint32_t srd[8], const struct pipe_sampler_view *view)
{
   if (!view)
      return;
   lg1xx_state_map_image_srd_level(srd, lg1xx_tex_forced_first_level(view),
                                   view->u.tex.last_level);
}

/* SRD-ALIGN: image SRD 的行距（元素）与布局的唯一取值点。行距取 BO 真实
 * 行距（res->stride / blocksize），不再由 width 派生 —— 否则导入/短行距
 * BO 的 SRD 会声明一个 BO 并不具备的 pitch（QST-0304 / QST-0307）。
 *
 * R1（审计 pitch-pow2/RESULT.md）：`LG1XX_STRIDE_KERNEL_ALIGN=1` 时 **图像 SRD 必须与
 * BO/KMS/瓦片 pitch 解耦** —— 门把 `res->stride` 从 8192 改成 7680（1920 宽），若 SRD 仍
 * 取 `res->stride/bs` 就会变成 1920，既与门自述「SRD 不在本门内」矛盾，也与闭源锚点
 * 1920→**2048**（`state_map.c:182`）冲突。⇒ 门开时 SRD 固定走 `pitch_pow2_el`（经
 * `lg1xx_pitch_uni_el(W, 0)`），**而** `res->stride`/CB pitch/slot38/去瓦/导出仍是 7680。 */
static uint32_t
lg1xx_tex_pitch_el(const struct pipe_resource *tex)
{
   const struct lg1xx_resource *r = lg1xx_resource((struct pipe_resource *)tex);
   unsigned bs = util_format_get_blocksize(tex->format);

   if (lg1xx_stride_kernel_align()) /* T-STRIDE-KERNEL R1 */
      return lg1xx_pitch_uni_el(tex->width0, 0); /* T-STRIDE-KERNEL R1: 闭源锚点口径 */
   if (r && r->stride && bs)
      return r->stride / bs;
   return tex->width0;
}

/* TEX-LEVEL-STRIDE (env-gated arm, default OFF = byte-identical):
 * `lg1xx_tex_pitch_el()` is level-agnostic — it always returns the level-0
 * padded row pitch (`res->stride / blocksize`).  But the mip chain is packed
 * with `lg1xx_pad256_stride_level()`, which returns the COMPACT
 * `util_format_get_stride()` for `level != 0` (see lg1xx_resource_level_offset
 * in lg1xx_surface.h and the texture_subdata / generate_mipmap callers).
 * For a view with `first_level >= 1` the SRD therefore declares a pitch larger
 * than that level's packed row pitch.  This gate routes the SRD pitch through
 * the SAME function the packing uses, so declaration and upload agree.
 * `0`/unset => original value.  `LG1XX_TEX_PITCH_LEVEL` kept as an alias. */
static uint32_t
lg1xx_tex_pitch_el_level(const struct pipe_resource *tex, unsigned level)
{
   if (level &&
       (debug_get_bool_option("LG1XX_TEX_LEVEL_STRIDE", false) ||
        debug_get_bool_option("LG1XX_TEX_PITCH_LEVEL", false))) {
      unsigned bs = util_format_get_blocksize(tex->format);
      unsigned s = lg1xx_pad256_stride_level(tex->format,
                                             u_minify(tex->width0, level), level);
      if (bs)
         return s / bs;
   }
   return lg1xx_tex_pitch_el(tex);
}

static uint32_t
lg1xx_tex_srd_tiled(const struct pipe_resource *tex)
{
   const struct lg1xx_resource *r = lg1xx_resource((struct pipe_resource *)tex);

   return (r && (r->layout == LG1XX_SURF_MODE_TILED4 ||
                 r->layout == LG1XX_SURF_MODE_TILED8)) ? 1u : 0u;
}

/* ------------------------------------------------------------------ *
 * P-SRD: 闭源 SRD 移植臂（LG1XX_CLOSED_SRD，默认关）。
 * 开启后 image/sampler SRD 由 lg1xx_state_map_{image,sampler}_srd_closed()
 * 生成（闭源 FUN_ram_0027a040 / FUN_ram_00278050 逐位移植，见 state_map.c）。
 * ------------------------------------------------------------------ */
static bool
lg1xx_closed_srd_enabled(void)
{
   return debug_get_bool_option("LG1XX_CLOSED_SRD", false);
}

/* ------------------------------------------------------------------ *
 * GOV-0189: sample-channel swizzle (env gate LG1XX_CAP_TEXTURE_SWIZZLE,
 * default OFF; the cap and the mapping are switched by the SAME gate, so we
 * never advertise a capability we do not implement).
 *
 * GFX8 authority: IMG_RSRC_WORD3 DST_SEL_{X,Y,Z,W} = 3 bits each at
 * [2:0]/[5:3]/[8:6]/[11:9]
 *   (refs/amdgpu-kernel/gfx_8_0_sh_mask.h:14147-14154)
 * Mapping authority = radeonsi si_map_swizzle()
 *   (refs/upstream-pinned/mesa-18.3.6/src/gallium/drivers/radeonsi/si_state.c:37-52):
 *     PIPE_SWIZZLE_Y -> SQ_SEL_Y(5), Z -> 6, W -> 7, 0 -> 0, 1 -> 1,
 *     default (X, and NONE) -> SQ_SEL_X(4)
 * composed into word3 exactly as si_make_texture_descriptor() does
 *   (si_state.c:3839-3842: DST_SEL_X(map(s0))|Y(map(s1))|Z(map(s2))|W(map(s3))).
 *
 * lg1xx_state_map_dst_sel_closed() (lg1xx_state_map.c:525-544) already
 * implements the identical table ({5,6,7,0,1} indexed by sel-1, default 4), so
 * this is pure wiring, not a re-derivation.  Gate off => identity 0xFAC =>
 * byte-identical SRDs.
 * ------------------------------------------------------------------ */
static bool
lg1xx_tex_swizzle_enabled(void)
{
   return debug_get_bool_option("LG1XX_CAP_TEXTURE_SWIZZLE", false);
}

/* T-DST-SEL-DEPTH（`#23` 引入；`#26` **收窄判据 + 默认开**）。
 * 默认**开**：未设/空/其它 => true；**仅显式 `0`**（亦接受 Mesa token `no`/`n`/`f`/`false`）=> 关
 * （口径同 `#21` 的 `lg1xx_depth_rb_32bit()`）。⚠ `off` 不是 Mesa 已识别 token ⇒ 要关写 `0`/`false`。
 * 病灶（`cap_depthtex dt_z16`，AB 席位 a473cab2）：我方深度视图恒得颜色恒等
 * 0xFAC，而闭源深度 SRD 的 dst_sel **随该 SRD 的 data_format 变**：
 *   dfmt=0x0a（4 B/texel 深度态；我方 Z24X8 走 spec 表 default 即得 0x0a）
 *       -> 0xF2E（闭源 passA 样本 word3=0x90000f2e）
 *   dfmt=0x15（2 B/texel 深度态；我方 Z16 由 verified 行 LG1XX_TEX_DFMT_Z16 得）
 *       -> 0x324（闭源 ib_0003 样本 word3=0x90000324）
 * 其它 dfmt / 颜色视图 => 原样落回下面的既有派生（不动）。
 * ⭐ `#26` 判据收窄（依据 GOV-0761 闭源并列表 + GOV-0762 纠错后的真机三臂）：
 *   `dfmt==0x0a` 这一格**并非同质** —— 它同时覆盖
 *     ① Z16 升格而来的 Z24X8（`PIPE_FORMAT_Z24X8_UNORM`，**无 stencil**）
 *     ② 客户端本就要的打包深度模板（`PIPE_FORMAT_S8_UINT_Z24_UNORM`，**有 stencil**）
 *   二者在我方 spec 表里**都未收录** ⇒ `lg1xx_texture_image_format()` 都不改写 ⇒ 都落到 0x0a
 *   ⇒ `dfmt` **区分不了**它们，必须回看 `view->texture->format`。
 *   收窄为 `dfmt==0x0a ∧ !util_format_is_depth_and_stencil(fmt)`：
 *   只砍掉 ②（打包 S8）那一格（退回 0xFAC），① 仍取 0xF2E。
 *   ⚠ 历史更正：`GOV-0755` 曾据"`dt_z24s8` +1 fault"判本门有害 ⇒ 那是**仪器混杂**
 *   （客户端臂缺 `MESA_LOADER_DRIVER_OVERRIDE=gsgpu` + fault 未在车道锁内计数）；
 *   `GOV-0762` 带 override、锁内重跑：`dt_z24s8` 门开/门关**都是 0 fault** ⇒ 本门**无害**。 */
static bool
lg1xx_img_dst_sel_depth(void)
{
   return debug_get_bool_option("LG1XX_IMG_DST_SEL_DEPTH", true);
}

/* Image-SRD word3 DST_SEL for a sampler view (identity while the gate is off).
 * T-DST-SEL-DEPTH：本函数是 dst_sel 的**唯一产出点**（三个 image-SRD 调用点
 * context.c:2619/2802/2897 都只调它），故新门只需改这一处；调用点保持原样。 */
static uint32_t
lg1xx_view_dst_sel(const struct pipe_sampler_view *view)
{
   if (lg1xx_img_dst_sel_depth() && view && view->texture &&
       util_format_is_depth_or_stencil(view->texture->format)) {
      uint32_t dfmt = LG1XX_TEX_DFMT_8_8_8_8, nfmt = LG1XX_TEX_NFMT_UNORM;

      /* 与三个调用点同默认（8888/UNORM）：格式不在 spec 表内则保持默认，
       * 例如 Z24X8_UNORM 不在表内 => dfmt 停在 0x0a = 闭源"4 B/texel 深度态"。 */
      lg1xx_texture_image_format(view->texture->format, &dfmt, &nfmt);
      /* T-DST-SEL-DEPTH: #26 收窄 —— dfmt==0x0a 里**排除打包深度模板**（有 stencil 的那格，
       * 如 PIPE_FORMAT_S8_UINT_Z24_UNORM）；它退回下面的 0xFAC。
       * util_format_is_depth_and_stencil() 语义（util/format/u_format.h:643）=
       * has_depth(desc) && has_stencil(desc)：S8_UINT_Z24_UNORM -> true；
       * Z24X8_UNORM / Z16_UNORM（都无 stencil）-> false ⇒ 仍走 0xF2E / 0x324。 */
      if (dfmt == LG1XX_TEX_DFMT_8_8_8_8 &&
          !util_format_is_depth_and_stencil(view->texture->format))
         return LG1XX_IMG_DST_SEL_DEPTH_4BPT;   /* 0xF2E */
      if (dfmt == LG1XX_TEX_DFMT_Z16)
         return LG1XX_IMG_DST_SEL_DEPTH;        /* 0x324 */
      /* 其它 dfmt => 原样 */
   }

   if (!lg1xx_tex_swizzle_enabled() || !view)
      return LG1XX_IMG_DST_SEL_XYZW;

   return lg1xx_state_map_dst_sel_closed(view->swizzle_r, view->swizzle_g,
                                         view->swizzle_b, view->swizzle_a);
}

/* 闭源调用方的 pitch 口径：max(64, next_pow2(W))（corpus 1x1/2x2/64x64 = 64，
 * 210/256 = 256，512 = 512，800 = 1024；ALIGN(W,256) 被 64x64 证伪）。
 * 与 lg1xx_screen.c 的 BO 行距下限（LG1XX_CLOSED_SRD 时同抬到 64）成对。 */
static uint32_t
lg1xx_closed_pitch_el(const struct pipe_resource *tex)
{
   uint32_t pe = 1u, w = tex ? tex->width0 : 0u;

   while (pe < w && pe < 0x8000u)
      pe <<= 1;
   if (pe < 64u)
      pe = 64u;
   return pe & 0x3fffu;
}

/* corpus 反解：RGBA8 (dfmt 0x0a) -> {0,1,2,3}；Z16 (dfmt 0x15) -> {0,0,0,5}。
 * 其余格式沿用 RGBA8 的 identity selector（corpus 无样本，标 UNKNOWN）。 */
static void
lg1xx_closed_swz_sel(uint32_t dfmt, uint32_t sel[4])
{
   sel[0] = 0u; sel[1] = 1u; sel[2] = 2u; sel[3] = 3u;
   if (dfmt == LG1XX_TEX_DFMT_Z16) {
      sel[1] = 0u; sel[2] = 0u; sel[3] = 5u;
   }
}

/* 闭源口径的 image+sampler SRD 供给（门开时替换既有 _ex/_swz 路径）。
 * 返回 false = 无可用资源（与 lg1xx_build_tex_srds 同约定）。 */
static bool
lg1xx_build_tex_srds_closed(struct pipe_sampler_view *view,
                            struct lg1xx_sampler_state *sampler,
                            uint32_t img_srd[8], uint32_t samp_srd[4])
{
   struct pipe_resource *tex;
   struct lg1xx_resource *tres;
   const struct pipe_sampler_state *s;
   uint64_t tex_va;
   uint32_t dfmt = LG1XX_TEX_DFMT_8_8_8_8, nfmt = LG1XX_TEX_NFMT_UNORM;
   uint32_t sel[4];

   if (!view || !view->texture)
      return false;
   tex = view->texture;
   tres = lg1xx_resource(tex);
   tex_va = lg1xx_resource_va(tex);
   if (!tex_va || !tres || !tres->bo)
      return false;

   tex_va += lg1xx_resource_level_offset(tex, lg1xx_tex_forced_first_level(view));
   lg1xx_texture_image_format(tex->format, &dfmt, &nfmt);
   if (lg1xx_tex_swizzle_enabled() && view) { /* GOV-0189 */
      sel[0] = view->swizzle_r; sel[1] = view->swizzle_g;
      sel[2] = view->swizzle_b; sel[3] = view->swizzle_a;
   } else {
      lg1xx_closed_swz_sel(dfmt, sel);
   }
   lg1xx_state_map_image_srd_closed(
      tex_va, tex->width0, tex->height0, lg1xx_closed_pitch_el(tex),
      dfmt, nfmt,
      (tex->last_level > 0) ? 1u : 0u,   /* closed_res11 = 有 mip 链 -> POW2_PAD */
      0u,                                /* closed_res12：语义未定位，取 corpus 路径 */
      1u,                                /* closed_res0xbc：语义未定位；1 = corpus 路径（dfmt 保留） */
      0u,                                /* base_level */
      lg1xx_texture_last_level(view),    /* last_level */
      sel[0], sel[1], sel[2], sel[3],
      lg1xx_tex_srd_tiled(tex) ? 2u : 0u,/* MTYPE：闭源构造器不写，selector 未定位 */
      img_srd);

   s = sampler ? &sampler->state : NULL;
   lg1xx_state_map_sampler_srd_closed(
      s ? (uint32_t)s->wrap_s : (uint32_t)PIPE_TEX_WRAP_REPEAT,
      s ? (uint32_t)s->wrap_t : (uint32_t)PIPE_TEX_WRAP_REPEAT,
      s ? (uint32_t)s->wrap_r : (uint32_t)PIPE_TEX_WRAP_REPEAT,
      s && s->min_img_filter == PIPE_TEX_FILTER_LINEAR ? 1u : 0u,
      s && s->mag_img_filter == PIPE_TEX_FILTER_LINEAR ? 1u : 0u,
      s && s->min_mip_filter != PIPE_TEX_MIPFILTER_NONE ? 1u : 0u,
      s ? s->max_anisotropy : 1u,
      (s && s->compare_mode != PIPE_TEX_COMPARE_NONE) ? ((uint32_t)s->compare_func & 7u) : 0u,
      s ? s->min_lod : 0.0f,
      s ? s->max_lod : 0.0f,
      s ? s->lod_bias : 0.0f,
      s ? s->border_color.f[0] : 0.0f,
      s ? s->border_color.f[1] : 0.0f,
      s ? s->border_color.f[2] : 0.0f,
      s ? s->border_color.f[3] : 0.0f,
      samp_srd);
   return true;
}


/* 共享：由 (sampler_view, sampler_state) 生成 image + sampler SRD。
 * FS unit0 / FS unit1..N / VS 三处供给同源，避免三份拷贝漂移。
 * 返回 false = 该 view 无可用资源/VA（调用方跳过该 unit）。
 * G-Mipmap：sampler word2 的 MIP_FILTER 由 lg1xx_texture_mip_filter_word2()
 * 派生（phase9 定谳 bit26；none → 0x20000000 零回归）。 */
static bool
lg1xx_build_tex_srds(struct pipe_sampler_view *view,
                     struct lg1xx_sampler_state *sampler,
                     uint32_t img_srd[8], uint32_t samp_srd[4])
{
   struct pipe_resource *tex;
   struct lg1xx_resource *tres;
   uint64_t tex_va;
   uint32_t dfmt = LG1XX_TEX_DFMT_8_8_8_8, nfmt = LG1XX_TEX_NFMT_UNORM;
   uint32_t w0flt, w2xy;

   if (!view || !view->texture)
      return false;
   tex = view->texture;
   tres = lg1xx_resource(tex);
   tex_va = lg1xx_resource_va(tex);
   if (!tex_va || !tres || !tres->bo)
      return false;
   if (lg1xx_closed_srd_enabled()) {
      lg1xx_build_tex_srds_closed(view, sampler, img_srd, samp_srd);
      return true;
   }

   tex_va += lg1xx_resource_level_offset(tex, lg1xx_tex_forced_first_level(view));
   lg1xx_texture_image_format(tex->format, &dfmt, &nfmt);
   lg1xx_state_map_image_srd_ex(tex_va, tex->width0, tex->height0, tex->depth0,
                                lg1xx_tex_pitch_el_level(tex, lg1xx_tex_forced_first_level(view)), dfmt, nfmt,
                                lg1xx_texture_last_level(view),
                                lg1xx_view_dst_sel(view), /* GOV-0189 */
                                lg1xx_tex_srd_tiled(tex), img_srd);
   lg1xx_img_srd_apply_pow2pad(img_srd, tex);
   lg1xx_img_srd_apply_level(img_srd, view);
   lg1xx_img_srd_dump8(img_srd, "build_tex_srds");
   lg1xx_tex_filter_bits(sampler, &w0flt, &w2xy);
   lg1xx_state_map_sampler_srd(
      lg1xx_texture_wrap(sampler ? sampler->state.wrap_s : PIPE_TEX_WRAP_REPEAT),
      lg1xx_texture_wrap(sampler ? sampler->state.wrap_t : PIPE_TEX_WRAP_REPEAT),
      lg1xx_texture_wrap(sampler ? sampler->state.wrap_r : PIPE_TEX_WRAP_REPEAT),
      w0flt,
      sampler ? sampler->state.min_lod : 0.0f,
      sampler ? sampler->state.max_lod : 0.0f,
      lg1xx_texture_mip_filter_word2(sampler ? sampler->state.min_mip_filter
                                             : PIPE_TEX_MIPFILTER_NONE),
      samp_srd);
   samp_srd[2] |= w2xy;
   return true;
}

/* G-MultiTex: FS unit 0..N-1 的 image/sampler SRD 供给（**默认开**，
 * `LG1XX_MULTITEX=0` 关闭）。
 * 证据（2026-09-09 phase9 `closed_multitex_mt2_both` 定谳）：
 *   - FS 表指针 slot106/107；表内 image#0 @+0x200、sampler#0 @+0x230、
 *     image#1 @+0x240、sampler#1 @+0x270 ⇒ **unit 步长 0x40、image→sampler 0x30**
 *     （与我方暂定值逐位一致，见 lg1xx_state.h）；
 *   - 闭源 image SRD 2×2 RGBA8 = `03118000 00a00001 40008002 90000fac`、
 *     sampler = `00000012 00f00000 20000000 00000000`；
 *   - 我方 base 相对偏移取 +0x00/+0x30（**我们的 FS shader 的 s_load 偏移是
 *     0x00/0x30**，见 lg1xx_state.h 段注释；闭源的 +0x200 是它自己 shader 的
 *     基址选择，属驱动内部约定，由各自 shader 的 s_load 偏移吸收）。
 * ⚠ M4（FS `.text` 的 MIMG srsrc/ssamp 编号）**未取证**（FS .text VA
 * 0x03144000 不在快照）→ 本函数只做「供给侧」：写 SRD、不改槽、不保证被采样。 */
static unsigned
lg1xx_emit_tex_units_provision(struct lg1xx_context *ctx)
{
   const char *mt = os_get_option("LG1XX_MULTITEX");
   unsigned nunits, i, n = 0;
   uint32_t used;

   if (!ctx->arena || (mt && mt[0] == '0'))
      return 0;

   nunits = ctx->num_sampler_views[MESA_SHADER_FRAGMENT];
   if (nunits > LG1XX_TEX_UNIT_MAX)
      nunits = LG1XX_TEX_UNIT_MAX;

   /* G-MultiTex: 只供给**本 FS 真正引用到**的 unit（掩码来自编译期
    * nir_tex.texture_index 普查，lg1xx_shader.tex_units_mask）。
    * 掩码为 0（oracle / LG1XX_FS_BIN 直塞 / B2 stub / 无 FS NIR）→ 退化为按
    * 绑定视图数供给（G-MultiTex 之前的旧行为，零回归）。
    * 供给只写 arena、不改任何槽：未被采样的 unit 的 SRD 多写/少写都不影响
    * 单纹理路径的发射字节（门禁逐字节断言）。 */
   used = ctx->fs ? ctx->fs->tex_units_mask : 0;

   for (i = 0; i < nunits; i++) {
      uint32_t img_srd[8], samp_srd[4];

      if (used && !(used & (1u << i)))
         continue;

      if (!lg1xx_build_tex_srds(ctx->sampler_views[MESA_SHADER_FRAGMENT][i],
                                ctx->samplers[MESA_SHADER_FRAGMENT][i],
                                img_srd, samp_srd))
         continue;

      memcpy((uint8_t *)ctx->arena->map + lg1xx_tex_unit_image_off(i),
             img_srd, sizeof(img_srd));
      memcpy((uint8_t *)ctx->arena->map + lg1xx_tex_unit_sampler_off(i),
             samp_srd, sizeof(samp_srd));
      n++;
   }

   if (n > 1)
      fprintf(stderr, "[dbg-multitex] provisioned %u FS unit SRD(s) used_mask=0x%x "
              "at arena+0x%04x/0x%04x.. (unit stride 0x%02x, image->sampler 0x%02x); "
              "table-relative image#i=+0x40i, sampler#i=+0x30+0x40i "
              "(closed MT2 = +0x200/+0x230+0x40i under closed table base, which is "
              "our slot106/107 base - 0x200 -> same absolute layout)\n",
              n, used, lg1xx_tex_unit_image_off(0), lg1xx_tex_unit_sampler_off(0),
              (unsigned)LG1XX_TEX_UNIT_SRD_STRIDE,
              (unsigned)LG1XX_TEX_UNIT_SAMP_DELTA);
   return n;
}

/* G-VTF: VS 侧纹理 SRD 供给（**默认开**，`LG1XX_VTF=0` 关闭）。
 * 证据（2026-09-09 phase9 `closed_vtf_on` 定谳）：VS 纹理表基址 = slot 82/83
 * （VS s[6:7]），表内 **+0x100 = VBO SRD**（`02120000 00080001 00000030 0005f22c`）、
 * **+0x200 = image SRD**（`02110000 00a00001 40008002 90000fac`）、
 * **+0x230 = sampler SRD**（`00000012 00f00000 20000000 00000000`）。
 * ⚠ V1/V6（VS `.text` 的 MIMG 编号）**未取证**（VS .text VA 0x0312c000 不在快照）
 * → 只供给、不改槽、不保证被采样；unit 步长沿用 FS 侧定谳的 0x40。 */
static unsigned
lg1xx_emit_vs_tex_provision(struct lg1xx_context *ctx)
{
   const char *vtf = os_get_option("LG1XX_VTF");
   unsigned nunits, i, n = 0;
   uint32_t base;

   if (!ctx->arena || (vtf && vtf[0] == '0'))
      return 0;

   nunits = ctx->num_sampler_views[MESA_SHADER_VERTEX];
   if (!nunits)
      return 0;
   if (nunits > LG1XX_TEX_UNIT_MAX)
      nunits = LG1XX_TEX_UNIT_MAX;

   base = os_get_option("LG1XX_WITH_X11") ? LG1XX_VS_SRD_BASE_X11
                                          : LG1XX_VS_SRD_BASE_HL;

   for (i = 0; i < nunits; i++) {
      uint32_t img_srd[8], samp_srd[4];
      uint32_t ioff = base + LG1XX_VS_TEX_SRD_DELTA + i * LG1XX_TEX_UNIT_SRD_STRIDE;
      uint32_t soff = base + LG1XX_VS_SAMP_SRD_DELTA + i * LG1XX_TEX_UNIT_SRD_STRIDE;

      if (!lg1xx_build_tex_srds(ctx->sampler_views[MESA_SHADER_VERTEX][i],
                                ctx->samplers[MESA_SHADER_VERTEX][i],
                                img_srd, samp_srd))
         continue;

      memcpy((uint8_t *)ctx->arena->map + ioff, img_srd, sizeof(img_srd));
      memcpy((uint8_t *)ctx->arena->map + soff, samp_srd, sizeof(samp_srd));
      n++;
   }

   if (n && debug_get_bool_option("LG1XX_VTF_TRACE", false)) /* T-VTF-DBG-SPAM */
      fprintf(stderr, "[dbg-vtf] provisioned %u VS unit SRD(s) at "
              "arena+0x%04x (image) / +0x%04x (sampler) — closed vtf_on layout; "
              "VS MIMG numbering (V1/V6) not proven -> supply only\n",
              n, base + LG1XX_VS_TEX_SRD_DELTA, base + LG1XX_VS_SAMP_SRD_DELTA);
   return n;
}

/* P0 textured-path: build the FS-bound sampler's image + sampler descriptors
 * into the arena and point the FS user-SGPR slots at them (FS s[0:1] <- slot
 * 100/101 = image SRD VA, FS s[2:3] <- slot 102/103 = sampler SRD VA; SGPR doc
 * §2.1).  Returns the texture BO (for submit residency), or NULL when there is
 * no FS-bound sampler view / a texture without a GPU VA. */
static struct lg1xx_bo *
lg1xx_emit_fs_texture(struct lg1xx_context *ctx, struct lg1xx_draw_state *state)
{
   struct pipe_sampler_view *view = ctx->sampler_views[MESA_SHADER_FRAGMENT][0];
   struct lg1xx_sampler_state *sampler = ctx->samplers[MESA_SHADER_FRAGMENT][0];
   struct pipe_resource *tex;
   struct lg1xx_resource *tres;
   uint64_t tex_va, img_va, samp_va;
   uint32_t img_srd[8], samp_srd[4];
   uint32_t dfmt = LG1XX_TEX_DFMT_8_8_8_8, nfmt = LG1XX_TEX_NFMT_UNORM;
   uint32_t w0flt, w2xy;

   if (!view || !view->texture || !ctx->arena)
      return NULL;

   tex = view->texture;
   tres = lg1xx_resource(tex);
   tex_va = lg1xx_resource_va(tex);
   if (!tex_va || !tres || !tres->bo)
      return NULL;

   /* mip 视图：base_va 指向 first_level 的 BO 偏移，LAST_LEVEL 传相对 level 数
    * (last - first)。first_level==0 时 base_va 与既有 level0 路径一致（仅
    * LAST_LEVEL 由 8 硬编码改为实际 last_level）。 */
   tex_va += lg1xx_resource_level_offset(tex, lg1xx_tex_forced_first_level(view));
   lg1xx_texture_image_format(tex->format, &dfmt, &nfmt);
   lg1xx_texfmt_trace_unmapped(tex);
   if (lg1xx_closed_srd_enabled()) {
      lg1xx_build_tex_srds_closed(view, sampler, img_srd, samp_srd);
   } else {
   lg1xx_state_map_image_srd_ex(tex_va, tex->width0, tex->height0, tex->depth0,
                                lg1xx_tex_pitch_el_level(tex, lg1xx_tex_forced_first_level(view)), dfmt, nfmt,
                                lg1xx_texture_last_level(view),
                                lg1xx_view_dst_sel(view), /* GOV-0189 */
                                lg1xx_tex_srd_tiled(tex), img_srd);
   lg1xx_img_srd_apply_pow2pad(img_srd, tex);
   lg1xx_img_srd_apply_level(img_srd, view);
   lg1xx_img_srd_dump8(img_srd, "emit_fs_texture");
   lg1xx_tex_filter_bits(sampler, &w0flt, &w2xy);
   lg1xx_state_map_sampler_srd(
      lg1xx_texture_wrap(sampler ? sampler->state.wrap_s : PIPE_TEX_WRAP_REPEAT),
      lg1xx_texture_wrap(sampler ? sampler->state.wrap_t : PIPE_TEX_WRAP_REPEAT),
      lg1xx_texture_wrap(sampler ? sampler->state.wrap_r : PIPE_TEX_WRAP_REPEAT),
      w0flt,
      sampler ? sampler->state.min_lod : 0.0f,
      sampler ? sampler->state.max_lod : 0.0f,
      lg1xx_texture_mip_filter_word2(sampler ? sampler->state.min_mip_filter
                                             : PIPE_TEX_MIPFILTER_NONE),
      samp_srd);
   samp_srd[2] |= w2xy;
   }

   img_va  = ctx->arena->va + LG1XX_ARENA_IMG_SRD_OFFSET;
   samp_va = ctx->arena->va + LG1XX_ARENA_SAMP_SRD_OFFSET;
   memcpy((uint8_t *)ctx->arena->map + LG1XX_ARENA_IMG_SRD_OFFSET,
          img_srd, sizeof(img_srd));
   memcpy((uint8_t *)ctx->arena->map + LG1XX_ARENA_SAMP_SRD_OFFSET,
          samp_srd, sizeof(samp_srd));

   /* FS user data: s[6:7] = image SRD 表基址 (slot 106/107).  FS 经 s_load 读
    * 8dw image SRD (+0x00) + 4dw sampler SRD (+0x30) 内容 (闭源 fs_text.bin 逐字,
    * 根因 A 修复) — 不再用旧的 slot 100/101/102/103 = SRD VA 指针接线。与
    * lg1xx_emit_draw1_fs_texture / lg1xx_draw_state_build_draw2_tex (已打通复刻
    * 路径) 对齐。 */
   lg1xx_draw_state_set_va(state, LG1XX_SLOT_DESC_F_LO, img_va);

   /* G-MultiTex: FS unit 0..N-1 供给（**默认开**，LG1XX_MULTITEX=0 关）。
    * 不改任何槽（slot106/107 仍指 unit0 表基址）→ 既有单纹理路径零回归。 */
   lg1xx_emit_tex_units_provision(ctx);

   if (debug_get_bool_option("LG1XX_TRACE", false))
      fprintf(stderr, "[dbg-tex] tex=%s %ux%u va=0x%llx img=0x%llx samp=0x%llx\n",
              util_format_name(tex->format), tex->width0, tex->height0,
              (unsigned long long)tex_va,
              (unsigned long long)img_va, (unsigned long long)samp_va);

   /* G-Mipmap 接线取证：view 的 first/last level → image SRD LAST_LEVEL。 */
   if (debug_get_bool_option("LG1XX_TRACE", false))
      fprintf(stderr, "[dbg-mip] view first=%u last=%u -> image-SRD LAST_LEVEL=%u"
                      " word3=0x%08x | sampler word0=0x%08x word2=0x%08x\n",
              view->u.tex.first_level, view->u.tex.last_level,
              lg1xx_texture_last_level(view), img_srd[3],
              samp_srd[0], samp_srd[2]);

   return tres->bo;
}

/* DRAW#1 inline textured-path FS descriptor emit.  Same SRD encoders/arena
 * offsets as lg1xx_emit_fs_texture (闭源权威 0x3400/0x3430), but wires the FS
 * user-data slot to the SRD *content* base the closed-source FS s_loads from:
 *   FS s[6:7] <- slot 106/107 = image SRD 表基址 (image 8dw @+0x00, sampler 4dw
 *   @+0x30; FS 的 s_load_dwordx8/x4 偏移 0/0x30 与之对齐).
 * NOT the old "slot 100/101/102/103 = SRD VA 指针" wiring (根因 A).  Returns the
 * texture BO for submit residency, or NULL when no FS sampler view / no VA. */
static struct lg1xx_bo *
lg1xx_emit_draw1_fs_texture(struct lg1xx_context *ctx,
                            struct lg1xx_draw_state *state)
{
   struct pipe_sampler_view *view = ctx->sampler_views[MESA_SHADER_FRAGMENT][0];
   struct lg1xx_sampler_state *sampler = ctx->samplers[MESA_SHADER_FRAGMENT][0];
   struct pipe_resource *tex;
   struct lg1xx_resource *tres;
   uint64_t tex_va, img_va;
   uint32_t img_srd[8], samp_srd[4];
   uint32_t dfmt = LG1XX_TEX_DFMT_8_8_8_8, nfmt = LG1XX_TEX_NFMT_UNORM;
   uint32_t w0flt, w2xy;

   if (!view || !view->texture || !ctx->arena)
      return NULL;

   tex = view->texture;
   tres = lg1xx_resource(tex);
   tex_va = lg1xx_resource_va(tex);
   if (!tex_va || !tres || !tres->bo)
      return NULL;

   /* mip 视图：base_va 指向 first_level 的 BO 偏移，LAST_LEVEL 传相对 level 数
    * (last - first)。first_level==0 时 base_va 与既有 level0 路径一致（仅
    * LAST_LEVEL 由 8 硬编码改为实际 last_level）。 */
   tex_va += lg1xx_resource_level_offset(tex, lg1xx_tex_forced_first_level(view));
   lg1xx_texture_image_format(tex->format, &dfmt, &nfmt);
   lg1xx_texfmt_trace_unmapped(tex);
   if (lg1xx_closed_srd_enabled()) {
      lg1xx_build_tex_srds_closed(view, sampler, img_srd, samp_srd);
   } else {
   lg1xx_state_map_image_srd_ex(tex_va, tex->width0, tex->height0, tex->depth0,
                                lg1xx_tex_pitch_el_level(tex, lg1xx_tex_forced_first_level(view)), dfmt, nfmt,
                                lg1xx_texture_last_level(view),
                                lg1xx_view_dst_sel(view), /* GOV-0189 */
                                lg1xx_tex_srd_tiled(tex), img_srd);
   lg1xx_img_srd_apply_pow2pad(img_srd, tex);
   lg1xx_img_srd_apply_level(img_srd, view);
   lg1xx_img_srd_dump8(img_srd, "emit_draw1_fs_texture");
   lg1xx_tex_filter_bits(sampler, &w0flt, &w2xy);
   lg1xx_state_map_sampler_srd(
      lg1xx_texture_wrap(sampler ? sampler->state.wrap_s : PIPE_TEX_WRAP_REPEAT),
      lg1xx_texture_wrap(sampler ? sampler->state.wrap_t : PIPE_TEX_WRAP_REPEAT),
      lg1xx_texture_wrap(sampler ? sampler->state.wrap_r : PIPE_TEX_WRAP_REPEAT),
      w0flt,
      sampler ? sampler->state.min_lod : 0.0f,
      sampler ? sampler->state.max_lod : 0.0f,
      lg1xx_texture_mip_filter_word2(sampler ? sampler->state.min_mip_filter
                                             : PIPE_TEX_MIPFILTER_NONE),
      samp_srd);
   samp_srd[2] |= w2xy;
   }

   img_va = ctx->arena->va + LG1XX_ARENA_IMG_SRD_OFFSET;
   memcpy((uint8_t *)ctx->arena->map + LG1XX_ARENA_IMG_SRD_OFFSET,
          img_srd, sizeof(img_srd));
   memcpy((uint8_t *)ctx->arena->map + LG1XX_ARENA_SAMP_SRD_OFFSET,
          samp_srd, sizeof(samp_srd));

   /* FS user data: s[6:7] = image SRD 表基址 (slot 106/107).  The FS then
    * s_loads the 8dw image SRD (+0x00) and 4dw sampler SRD (+0x30) contents. */
   lg1xx_draw_state_set_va(state, LG1XX_SLOT_DESC_F_LO, img_va);

   /* G-MultiTex: FS unit 0..N-1 供给（**默认开**，LG1XX_MULTITEX=0 关）。
    * 不改任何槽（slot106/107 仍指 unit0 表基址）→ 既有单纹理路径零回归。 */
   lg1xx_emit_tex_units_provision(ctx);

   if (debug_get_bool_option("LG1XX_TRACE", false))
      fprintf(stderr, "[dbg-draw1-tex] tex=%s %ux%u va=0x%llx img=0x%llx\n",
              util_format_name(tex->format), tex->width0, tex->height0,
              (unsigned long long)tex_va, (unsigned long long)img_va);

   /* G-Mipmap 接线取证：view 的 first/last level → image SRD LAST_LEVEL。 */
   if (debug_get_bool_option("LG1XX_TRACE", false))
      fprintf(stderr, "[dbg-mip] view first=%u last=%u -> image-SRD LAST_LEVEL=%u"
                      " word3=0x%08x | sampler word0=0x%08x word2=0x%08x\n",
              view->u.tex.first_level, view->u.tex.last_level,
              lg1xx_texture_last_level(view), img_srd[3],
              samp_srd[0], samp_srd[2]);

   return tres->bo;
}

/* DRAW#1 MUBUF-format textured-path FS descriptor emit (LG1XX_DRAW1_TEX_MUBUF=1).
 * 与 lg1xx_emit_draw1_fs_texture 的唯一区别：写 4-dword 纹理缓冲 SRD
 * (lg1xx_state_map_texbuf_srd, VBO SRD 同布局) 而非 image(8dw)+sampler(4dw) SRD。
 * FS 的 s_load_dwordx4 s[0:3],s[6:7],0 正好读这份缓冲 SRD 内容；slot 106/107
 * (=FS s[6:7]) 仍指 arena+0x3400。返回纹理 BO 供提交驻留。 */
static struct lg1xx_bo *
lg1xx_emit_draw1_fs_texture_mubuf(struct lg1xx_context *ctx,
                                  struct lg1xx_draw_state *state)
{
   struct pipe_sampler_view *view = ctx->sampler_views[MESA_SHADER_FRAGMENT][0];
   struct pipe_resource *tex;
   struct lg1xx_resource *tres;
   uint64_t tex_va, srd_va;
   uint32_t buf_srd[4];
   uint32_t stride, num_records, srd_format;

   if (!view || !view->texture || !ctx->arena)
      return NULL;

   tex = view->texture;
   tres = lg1xx_resource(tex);
   tex_va = lg1xx_resource_va(tex);
   if (!tex_va || !tres || !tres->bo)
      return NULL;

   /* Structured (index × stride) 1D texel addressing, same convention as the
    * byte-verified VBO vertex fetch (stride=8 bytes/vertex, index=vertex_id):
    *   stride      = bytes/texel (RGBA8 => 4)
    *   num_records = total bytes (width * height * stride)
    *   format      = buffer-SRD word3 (RGBA8 UNORM identity DST_SEL 0x00050fac)
    * FS computes texel linear index = v*256+u, buffer_load reads base + idx*4. */
   stride = util_format_get_blocksize(tex->format);
   if (!stride)
      stride = 4;
   num_records = tex->width0 * tex->height0 * stride;
   srd_format = lg1xx_texture_srd_format(tex->format);
   lg1xx_state_map_texbuf_srd(tex_va, stride, num_records, srd_format, buf_srd);

   srd_va = ctx->arena->va + LG1XX_ARENA_IMG_SRD_OFFSET;
   memcpy((uint8_t *)ctx->arena->map + LG1XX_ARENA_IMG_SRD_OFFSET,
          buf_srd, sizeof(buf_srd));

   /* FS user data: s[6:7] = buffer SRD 表基址 (slot 106/107). */
   lg1xx_draw_state_set_va(state, LG1XX_SLOT_DESC_F_LO, srd_va);

   if (debug_get_bool_option("LG1XX_TRACE", false))
      fprintf(stderr, "[dbg-draw1-mubuf] tex=%s %ux%u va=0x%llx srd=0x%llx fmt=0x%x\n",
              util_format_name(tex->format), tex->width0, tex->height0,
              (unsigned long long)tex_va, (unsigned long long)srd_va, srd_format);

   return tres->bo;
}

/* ------------------------------------------------------------------ *
 * DRAW#1 inline textured-quad path (M3Q_DRAW1=1 / LG1XX_DRAW1_TEX=1). *
 *                                                                     *
 * Mirrors lg1xx_clear_surface (the byte-verified DRAW#1 clear) but:   *
 *   - loads lg1xx_draw1_vs_tex/fs_tex instead of h13/h14,             *
 *   - writes the FS image/sampler SRD into the arena and points the    *
 *     FS user-data slots 100/101 (=image SRD VA) + 102/103 (=sampler   *
 *     SRD VA) at them via lg1xx_emit_fs_texture,                       *
 *   - adds the texture BO to submit residency.                         *
 *                                                                     *
 * This is a *parallel* path: lg1xx_clear_surface and the DRAW#2        *
 * lg1xx_emit_draw vertex-fetch path are left untouched.               *
 * ------------------------------------------------------------------ */
static void
lg1xx_emit_draw1_textured(struct lg1xx_context *ctx)
{
   struct lg1xx_draw_state state;
   struct lg1xx_draw1_params d1;
   uint32_t ib[LG1XX_IB_DWORDS];
   unsigned num_dw;
   struct lg1xx_bo *cb_target;
   struct lg1xx_bo *tex_bo;

   /* Resolve the concrete BOs/VAs (same set as clear, + textured shaders). */
   lg1xx_context_prepare_arena(ctx);
   lg1xx_context_prepare_cb(ctx);
   lg1xx_context_prepare_draw1_tex(ctx);

   memset(&d1, 0, sizeof(d1));
   d1.cb_va = lg1xx_resource_base_va(
                 (ctx->framebuffer.nr_cbufs &&
                  ctx->framebuffer.cbufs[0].texture)
                    ? ctx->framebuffer.cbufs[0].texture : NULL,
                 0, ctx->cb_va);
   /* LG1XX_CB_PRESET: 写/读同一预设 BO（与 clear 路径同判别开关）。 */
   if (os_get_option("LG1XX_CB_PRESET"))
      d1.cb_va = ctx->cb_va;
   d1.vs_va    = ctx->draw1_vs_tex_va;
   d1.fs_va    = ctx->draw1_fs_tex_va;
   d1.arena_va = ctx->arena ? lg1xx_arena_va(ctx->arena) : 0;
   if (ctx->framebuffer.nr_cbufs && ctx->framebuffer.cbufs[0].texture) {
      struct pipe_resource *pres = ctx->framebuffer.cbufs[0].texture;
      d1.cb_width  = pres->width0;
      d1.cb_height = pres->height0;
      d1.cb_pitch  = lg1xx_draw1_cb_pitch(pres, pres->width0); /* T-PITCH-UNIFY */
   }

   lg1xx_draw_state_build_draw1(&state, &d1);

   /* FS texture descriptors: image SRD (8 dw @+0x3400) + sampler SRD (4 dw
    * @+0x3430) into the arena; FS user-data slot 106/107 (=s[6:7]) points at the
    * image SRD table base (FS s_loads the SRD contents, 根因 A 修复).  Returns
    * the texture BO for submit residency (NULL when no texture).
    * LG1XX_DRAW1_TEX_MUBUF=1 swaps to a 4-dword texture-buffer SRD + MUBUF
    * buffer_load_format_xyzw FS (并行假说, MIMG image_sample 备选). */
   if (os_get_option("LG1XX_DRAW1_TEX_MUBUF"))
      tex_bo = lg1xx_emit_draw1_fs_texture_mubuf(ctx, &state);
   else
      tex_bo = lg1xx_emit_draw1_fs_texture(ctx, &state);

   num_dw = lg1xx_draw_state_emit_ib(&state, ib, LG1XX_IB_DWORDS);

   if (ctx->no_submit) {
      lg1xx_dump_ib("draw1-tex", ib, num_dw);
      return;
   }

   /* Submit path (mirrors lg1xx_clear_surface). */
   cb_target = lg1xx_cb_target_bo(ctx);
   if (os_get_option("LG1XX_CB_PRESET"))
      cb_target = ctx->cb_bo;

   if (!ctx->submit)
      return;

   {
      struct lg1xx_bo *bos[8];
      unsigned n = 0;

      if (ctx->arena)            bos[n++] = lg1xx_arena_bo(ctx->arena);
      if (ctx->draw1_vs_tex_bo)  bos[n++] = ctx->draw1_vs_tex_bo;
      if (ctx->draw1_fs_tex_bo)  bos[n++] = ctx->draw1_fs_tex_bo;
      if (cb_target)             bos[n++] = cb_target;
      if (tex_bo)                bos[n++] = tex_bo;

      {
         uint64_t seq = lg1xx_submit_gfx_pending(ctx, ib, num_dw, bos, n);
         ctx->last_seq = seq;
         fprintf(stderr, "[dbg-draw1-tex] submit seq=%llu\n",
                 (unsigned long long)ctx->last_seq);

         /* LG1XX_CLEAR_READBACK: 默认关闭；开启时同步等 fence 并读回 CB。 */
         if (os_get_option("LG1XX_CLEAR_READBACK")) {
            struct lg1xx_fence *f = lg1xx_fence_create(ctx->ctx, seq);
            struct lg1xx_cb_read_result res;

            lg1xx_cb_read(cb_target, f, LG1XX_CB_DEADLINE_MS,
                          LG1XX_CB_POLL_MS, &res);
            fprintf(stderr, "[dbg-draw1-tex-readback] nonzero=%u\n", res.nonzero);
            lg1xx_fence_destroy(f);
         }
      }
   }
}

/* ------------------------------------------------------------------ *
 * DRAW#2 textured-quad path (M3Q_DRAW2=1 / LG1XX_DRAW2_TEX=1).       *
 *                                                                     *
 * 闭源纹理 draw 的 DRAW#2（真实顶点取指 + MIMG）逐字复刻：              *
 *   - VS = lg1xx_draw2_vs_tex (vs_text.bin 逐字, buffer_load 顶点取指), *
 *   - FS = lg1xx_draw2_fs_tex (fs_text.bin 逐字, s_load SRD 内容 +      *
 *     v_interp_p1/p2 + image_sample),                                   *
 *   - 状态块 = lg1xx_draw_state_build_draw2_tex (ib_000000.bin DRAW#2   *
 *     逐槽对齐),                                                        *
 *   - VBO SRD @arena+0x2b00 (slot84/85 → VS s[8:9]), image SRD          *
 *     @arena+0x3400 + sampler @+0x3430 (slot106/107 → FS s[6:7]),       *
 *   - 6 顶点全屏 quad 直写 VBO BO。                                      *
 *                                                                     *
 * 区别于 DRAW#1 内联（lg1xx_emit_draw1_textured）：真实 VBO 顶点取指而非 *
 * 内联 varying（root cause：DRAW#1 内联 varying 与 v_interp_p1/p2 需真实  *
 * 属性的插值不兼容）。                                                  *
 * ------------------------------------------------------------------ */
static void
lg1xx_emit_draw2_textured(struct lg1xx_context *ctx, unsigned vertex_count)
{
   struct lg1xx_draw_state state;
   struct lg1xx_draw2_tex_params d2;
   uint32_t ib[LG1XX_IB_DWORDS];
   unsigned num_dw;
   struct lg1xx_bo *cb_target;
   struct lg1xx_bo *tex_bo;
   /* 全屏 quad 6 顶点 pos.xy（与 m3_textured_quad.c quad_pos 一致）；VS 的
    * v_mad uv=pos*0.5+0.5 映射到 [0,1] 纹理坐标。 */
   static const float quad[6][2] = {
      { -1.0f, -1.0f }, {  1.0f, -1.0f }, {  1.0f,  1.0f },
      { -1.0f, -1.0f }, {  1.0f,  1.0f }, { -1.0f,  1.0f },
   };
   void *m;

   /* Resolve concrete BOs/VAs。 */
   lg1xx_context_prepare_arena(ctx);
   lg1xx_context_prepare_cb(ctx);
   lg1xx_context_prepare_vbo(ctx);
   lg1xx_context_prepare_draw2_tex(ctx);

   /* 6 顶点 quad 直写 VBO（真实顶点取指源）。 */
   m = lg1xx_bo_map(ctx->vbo_bo);
   if (m != MAP_FAILED) {
      memset(m, 0, 16384);
      memcpy(m, quad, sizeof(quad));
   }

   /* VBO SRD @arena+0x2b00（slot84/85 → VS s[8:9]）：R32G32_FLOAT, stride 8。
    * num_records = VBO BO 字节数（16KB，闭源 X11 语义「SRD 基址到 BO 末尾的剩余
    * 长度」，见 texquad_x11/bo/ref_000019 VBO SRD word2=0x00ffffd0 = 16MB−0x30），
    * 而非顶点数据字节数(48)——闭源对拍发现 word2 语义非「数据字节数」。 */
   if (ctx->arena && ctx->vbo_va)
      lg1xx_arena_write_vbo_desc(ctx->arena, ctx->vbo_va, 8,
                                 LG1XX_VBO_SIZE, 0x0005f22c);

   memset(&d2, 0, sizeof(d2));
   d2.cb_va = lg1xx_resource_base_va(
                 (ctx->framebuffer.nr_cbufs &&
                  ctx->framebuffer.cbufs[0].texture)
                    ? ctx->framebuffer.cbufs[0].texture : NULL,
                 0, ctx->cb_va);
   if (os_get_option("LG1XX_CB_PRESET"))
      d2.cb_va = ctx->cb_va;
   d2.vs_va        = ctx->draw2_vs_tex_va;
   d2.fs_va        = ctx->draw2_fs_tex_va;
   d2.arena_va     = ctx->arena ? lg1xx_arena_va(ctx->arena) : 0;
   d2.vertex_count = vertex_count;

   lg1xx_draw_state_build_draw2_tex(&state, &d2);

   /* 判别实验：LG1XX_DRAW2_SLOT20（十六进制）覆盖 slot20（CB inline 面）。闭源
    * DRAW#2 权威值 0x30800000；clear 路径用 0x00c01001（+slot50/51=cb_va 已证能
    * 写回 GEM CB）。0x30800000 可能强制走 inline 面（忽略 slot50/51），此开关用于
    * 真机 A/B 判别「slot20=0x30800000 把 DRAW#2 渲染面从 cb_va 劫持到 inline 面」
    * 假说。默认 0（不动，=闭源逐字）。 */
   {
      const char *ev = os_get_option("LG1XX_DRAW2_SLOT20");
      if (ev && ev[0])
         state.slots[LG1XX_SLOT_CB_BASE_LO] = (uint32_t)strtoull(ev, NULL, 0);
   }

   /* A/B-2：LG1XX_DRAW2_EVENT1_FLUSH=1 时把 event1 head 0x410 → 0x810（与 clear
    * 的 DRAW#1 同款 I-cache flush 头）。判别「draw2 shader 因分两次提交而缺
    * I-cache flush」假说（闭源同 IB 内依赖 DRAW#1 的 0x810 flush）。 */
   if (os_get_option("LG1XX_DRAW2_EVENT1_FLUSH"))
      state.slots[LG1XX_SLOT_EVENT1_HEAD] = 0x00000810u;

   /* FS 纹理描述符：image SRD (8dw @+0x3400) + sampler SRD (4dw @+0x3430) 写
    * arena；FS 用户数据槽 106/107 (=s[6:7]) 指 image SRD 表基址（FS s_load 读
    * SRD 内容，根因 A 修复）。与 DRAW#1 内联共用同一 emit（FS 逐字相同）。 */
   /* 判别①：LG1XX_DRAW2_FS_H14=1 时 FS 是平凡 h14（无 MIMG/s_load），不需要 image/
    * sampler SRD，跳过本 emit（tex_bo=NULL，不进提交驻留）。 */
   if (os_get_option("LG1XX_DRAW2_FS_H14"))
      tex_bo = NULL;
   else
      tex_bo = lg1xx_emit_draw1_fs_texture(ctx, &state);

   /* A/B-3：LG1XX_DRAW2_DUAL=1 时，把 clear(DRAW#1) + draw2(DRAW#2) 合成同一次
    * 提交的双 DRAW IB（闭源 272dw 布局，含第二个 0x88 前导）。DRAW#1 用
    * ctx->clear_color（glClear 记录的真实 clear 色）+ h13/h14 shader；DRAW#2 用
    * 已建的 texture state。clear 的单独提交已在 lg1xx_clear_surface 里 suppress。 */
   if (os_get_option("LG1XX_DRAW2_DUAL")) {
      struct lg1xx_draw1_params d1;
      uint32_t dual_ib[LG1XX_IB_DWORDS_DUAL];
      unsigned dual_dw;
      struct lg1xx_bo *cb_target2;

      lg1xx_context_prepare_draw1(ctx);

      memset(&d1, 0, sizeof(d1));
      d1.clear_r = ctx->clear_color.f[0];
      d1.clear_g = ctx->clear_color.f[1];
      d1.clear_b = ctx->clear_color.f[2];
      d1.clear_a = ctx->clear_color.f[3];
      d1.cb_va    = d2.cb_va;
      d1.vs_va    = ctx->draw1_vs_va;
      d1.fs_va    = ctx->draw1_fs_va;
      d1.arena_va = d2.arena_va;
      if (ctx->framebuffer.nr_cbufs && ctx->framebuffer.cbufs[0].texture) {
         struct pipe_resource *pres = ctx->framebuffer.cbufs[0].texture;
         d1.cb_width  = pres->width0;
         d1.cb_height = pres->height0;
         d1.cb_pitch  = lg1xx_draw1_cb_pitch(pres, pres->width0); /* T-PITCH-UNIFY */
      }

      dual_dw = lg1xx_draw_state_emit_ib_dual_tex(&state, &d1, dual_ib,
                                                  LG1XX_IB_DWORDS_DUAL);
      fprintf(stderr, "[dbg-draw2-tex] dual-IB %u dw (DRAW#1 VS=0x%llx FS=0x%llx)\n",
              dual_dw, (unsigned long long)ctx->draw1_vs_va,
              (unsigned long long)ctx->draw1_fs_va);

      if (ctx->no_submit) {
         lg1xx_dump_ib("draw2-tex-dual", dual_ib, dual_dw);
         return;
      }

      cb_target2 = lg1xx_cb_target_bo(ctx);
      if (os_get_option("LG1XX_CB_PRESET"))
         cb_target2 = ctx->cb_bo;

      if (ctx->submit) {
         struct lg1xx_bo *bos[10];
         unsigned n = 0;

         if (ctx->arena)            bos[n++] = lg1xx_arena_bo(ctx->arena);
         if (ctx->vbo_bo)           bos[n++] = ctx->vbo_bo;
         if (ctx->draw2_vs_tex_bo)  bos[n++] = ctx->draw2_vs_tex_bo;
         if (ctx->draw2_fs_tex_bo)  bos[n++] = ctx->draw2_fs_tex_bo;
         if (ctx->draw1_vs_bo)      bos[n++] = ctx->draw1_vs_bo;
         if (ctx->draw1_fs_bo)      bos[n++] = ctx->draw1_fs_bo;
         if (cb_target2)            bos[n++] = cb_target2;
         if (tex_bo)                bos[n++] = tex_bo;

         {
            uint64_t seq = lg1xx_submit_gfx_pending(ctx, dual_ib, dual_dw, bos, n);
            ctx->last_seq = seq;
            fprintf(stderr, "[dbg-draw2-tex] dual submit seq=%llu\n",
                    (unsigned long long)ctx->last_seq);

            if (os_get_option("LG1XX_CLEAR_READBACK")) {
               struct lg1xx_fence *f = lg1xx_fence_create(ctx->ctx, seq);
               struct lg1xx_cb_read_result res;

               lg1xx_cb_read(cb_target2, f, LG1XX_CB_DEADLINE_MS,
                             LG1XX_CB_POLL_MS, &res);
               fprintf(stderr, "[dbg-draw2-tex-readback] nonzero=%u fence_ok=%d "
                       "settled=%d t=%ums\n", res.nonzero, res.fence_ok,
                       res.settled, res.elapsed_ms);
               fprintf(stderr, "[dbg-draw2-tex] fence BO seq 写回=%llu\n",
                       (unsigned long long)lg1xx_submit_read_fence(ctx->submit, 0));
               lg1xx_fence_destroy(f);
            }
         }
      }
      return;
   }

   num_dw = lg1xx_draw_state_emit_ib(&state, ib, LG1XX_IB_DWORDS);

   if (ctx->no_submit) {
      lg1xx_dump_ib("draw2-tex", ib, num_dw);
      return;
   }

   cb_target = lg1xx_cb_target_bo(ctx);
   if (os_get_option("LG1XX_CB_PRESET"))
      cb_target = ctx->cb_bo;

   if (!ctx->submit)
      return;

   {
      struct lg1xx_bo *bos[8];
      unsigned n = 0;

      if (ctx->arena)            bos[n++] = lg1xx_arena_bo(ctx->arena);
      if (ctx->vbo_bo)           bos[n++] = ctx->vbo_bo;
      if (ctx->draw2_vs_tex_bo)  bos[n++] = ctx->draw2_vs_tex_bo;
      if (ctx->draw2_fs_tex_bo)  bos[n++] = ctx->draw2_fs_tex_bo;
      if (cb_target)             bos[n++] = cb_target;
      if (tex_bo)                bos[n++] = tex_bo;

      {
         uint64_t seq = lg1xx_submit_gfx_pending(ctx, ib, num_dw, bos, n);
         ctx->last_seq = seq;
         fprintf(stderr, "[dbg-draw2-tex] submit seq=%llu\n",
                 (unsigned long long)ctx->last_seq);

         if (os_get_option("LG1XX_CLEAR_READBACK")) {
            struct lg1xx_fence *f = lg1xx_fence_create(ctx->ctx, seq);
            struct lg1xx_cb_read_result res;

            lg1xx_cb_read(cb_target, f, LG1XX_CB_DEADLINE_MS,
                          LG1XX_CB_POLL_MS, &res);
            fprintf(stderr, "[dbg-draw2-tex-readback] nonzero=%u fence_ok=%d "
                    "settled=%d t=%ums\n", res.nonzero, res.fence_ok,
                    res.settled, res.elapsed_ms);
            fprintf(stderr, "[dbg-draw2-tex] fence BO seq 写回=%llu\n",
                    (unsigned long long)lg1xx_submit_read_fence(ctx->submit, 0));
            lg1xx_fence_destroy(f);
         }
      }
   }
}

/* 3attr format 源修复: 按绑定 vertex_elements.src_format 重编 VS (定义在
 * lg1xx_shader_compile 之后; 这里提前声明供 lg1xx_emit_draw 调用)。 */
static struct lg1xx_shader *lg1xx_vs_ensure_format(struct lg1xx_context *ctx);

/* 闭源 golden 直塞 (诊断用, env 门控, 默认零变化): LG1XX_VS_BIN/LG1XX_FS_BIN 读
 * 原始 dword 文件替换 shader 的 code/num_dwords/code_size (绕开 ACO 编译), 使
 * slot69/93 码长派生自洽 (code_size 已改)。仅 DRAW#2 真实几何路径调用; 未设 env
 * 时零行为 (不读文件、不打印、不改字节)。buf 用调用方 static 缓冲 (诊断够用, 不
 * malloc 不泄漏)。取证后可撤销。 */
static bool
lg1xx_shader_bin_override(struct lg1xx_shader *sh, uint32_t *buf, size_t buf_dw,
                          const char *env, const char *what)
{
   const char *path = os_get_option(env);
   FILE *fp;
   size_t ndw = 0;
   uint32_t h;                 /* FNV-1a 简略 hash (sha8 显示用) */

   if (!sh || !path || !path[0])
      return false;

   fp = fopen(path, "rb");
   if (!fp) {
      fprintf(stderr, "[test-shader] %s override: fopen %s failed\n", what, path);
      return false;
   }
   while (ndw < buf_dw && fread(&buf[ndw], 4, 1, fp) == 1)
      ndw++;
   fclose(fp);
   if (ndw == 0) {
      fprintf(stderr, "[test-shader] %s override: empty file %s\n", what, path);
      return false;
   }

   h = lg1xx_oracle_sha8(buf, (unsigned)ndw);

   /* Install through the SAME path the shader-oracle mode uses (lg1xx_oracle.c):
    * the payload is copied into a CSO-owned buffer, so lg1xx_delete_shader_state
    * frees only what it owns (before the oracle work this path pointed sh->code
    * at the caller's static read buffer while delete called free() on it).
    * Bytes injected are unchanged. */
   lg1xx_shader_code_set(sh, buf, (unsigned)ndw, false);
   sh->code_is_bin_override = true;

   fprintf(stderr, "[test-shader] %s override: %zu dw from %s (sha8=%08x)\n",
           what, ndw, path, h);
   /* 首 8 dw 供 dump-only 逐字核对 (与 closed_golden 下 vs.bin/fs.bin 比对)。 */
   {
      size_t k, kmax = ndw < 8 ? ndw : 8;
      fprintf(stderr, "[test-shader] %s override dw[0..%zu]:", what, kmax - 1);
      for (k = 0; k < kmax; k++)
         fprintf(stderr, " %08x", buf[k]);
      fprintf(stderr, "\n");
   }
   return true;
}

/* T-FBO A/B-2：深度面 BO 的 per-submit 驻留开关（**默认关**）。
 *   未设 / "0"        → 0：基线行为（只走共享 bo_list 的 lg1xx_ctx_bo_list_add）
 *   "1" / "on"        → 1：**额外**把深度面 BO 加进 per-submit bos[]（A/B-2）
 *   "none" / "off"    → 2：两条路径都不注册（P2 的极端对照：复现「深度 BO 完全不驻留」）
 * 注：内核 bo_list 在 `lg1xx_ctx_build_bo_list()` 里按 GEM handle 去重，故模式 1 与
 * 模式 0 的**最终列表逐项相同**（no-op）；能改变行为的是模式 2。 */
static unsigned
lg1xx_fbo_pin_zsbuf(void)
{
   const char *ev = os_get_option("LG1XX_FBO_PIN_ZSBUF");

   if (!ev || !ev[0] || (ev[0] == '0' && ev[1] == '\0'))
      return 0;
   if (strcmp(ev, "none") == 0 || strcmp(ev, "off") == 0)
      return 2;
   return 1;
}

/* T-CB-READ-GATE (2026-09-10): 清屏色哨兵 = ctx->clear_color（glClearColor 记录）
 * T-CB-READ-GATE: 按 **BGRA8** 打包，与 `[cb-read] px0=0x%08x bytes=[B,G,R,A]` 的字节序同源
 * T-CB-READ-GATE: （默认 CB 格式 B8G8R8A8_UNORM，见 lg1xx_state_map_cb_srd / lg1xx_fill_cbuf）。
 * T-CB-READ-GATE: 只在 `LG1XX_CB_READ=1` + `LG1XX_CB_SENTINEL=1` 时被 lg1xx_cb_read_gated() 使用；
 * T-CB-READ-GATE: 默认路径不参与判定（纯读，无副作用）。浮点→8bit 用 round(clamp(c,0,1)*255)，
 * T-CB-READ-GATE: 与 util_pack_color 的 BGRA8 口径一致；NaN/负值归零。
 * T-CB-READ-GATE: 局限（见报告 §5）：clear 色为透明黑(0x00000000)时哨兵与「未写」不可分，此时
 * T-CB-READ-GATE: 判据退化为「非全零」。 */
static uint32_t                                                     /* T-CB-READ-GATE */
lg1xx_cb_sentinel_value(const struct lg1xx_context *ctx)            /* T-CB-READ-GATE */
{                                                                   /* T-CB-READ-GATE */
   uint32_t q[4];                                                   /* T-CB-READ-GATE */
   unsigned i;                                                      /* T-CB-READ-GATE */

   for (i = 0; i < 4; i++) {                                        /* T-CB-READ-GATE */
      float c = ctx->clear_color.f[i];                              /* T-CB-READ-GATE */

      if (!(c > 0.0f))                                             /* T-CB-READ-GATE */
         c = 0.0f;                                                  /* T-CB-READ-GATE */
      if (c > 1.0f)                                                 /* T-CB-READ-GATE */
         c = 1.0f;                                                  /* T-CB-READ-GATE */
      q[i] = (uint32_t)(c * 255.0f + 0.5f);                         /* T-CB-READ-GATE */
   }                                                                /* T-CB-READ-GATE */
   /* q = {R,G,B,A} -> BGRA8 小端 dword = (A<<24)|(R<<16)|(G<<8)|B */  /* T-CB-READ-GATE */
   return (q[3] << 24) | (q[0] << 16) | (q[1] << 8) | q[2];         /* T-CB-READ-GATE */
}                                                                   /* T-CB-READ-GATE */

/* Assemble a full DRAW IB and either dump it (default) or submit it.
 * `start` = glDrawArrays(first) 的顶点索引起点（draws[0].start）—— 旧实现丢掉它，
 * 使 (3,3) 被当成 (0,3)（真机 depth 族两三角退化成同一个，2026-09-09 定谳）。
 * start/count → slot6/7/8 的映射在 lg1xx_state_map_apply()（单点翻译）。
 *
 * `do_readback` = 提交后是否走阻塞读回/重提循环（§75 D2）。单段 draw 恒为 true
 * （行为与历史逐字节相同）；多段 draw 只有**末段**为 true —— 否则每段最多
 * max_attempts × LG1XX_CB_DEADLINE_MS(15s) 的等待会拖死多段路径。 */

/* T-CB-SETTLE: settle 单次化开关（**默认关**；`LG1XX_CB_SETTLE=1` 开）。 */ /* T-CB-SETTLE */
/* T-CB-SETTLE: 动机（REPORT-usleep-audit.md）：旧 `lg1xx_cb_read` 按 65536 dword 全非零轮询， */ /* T-CB-SETTLE */
/* T-CB-SETTLE: 每轮 `usleep(200 ms)`，判据对含 alpha=0 的真实帧必然失败 ⇒ 打满 15s + §75 重提。 */ /* T-CB-SETTLE */
/* T-CB-SETTLE: 注意：默认 env（`LG1XX_CB_READ` 未设）下 `T-CB-READ-GATE` 已跳过整段读回， */ /* T-CB-SETTLE */
/* T-CB-SETTLE: 故本开关只在"读回被启用"时才有意义。 */ /* T-CB-SETTLE */
static int /* T-CB-SETTLE */
lg1xx_cb_settle_once_enabled(void) /* T-CB-SETTLE */
{ /* T-CB-SETTLE */
   const char *v = os_get_option("LG1XX_CB_SETTLE"); /* T-CB-SETTLE */
   return v && v[0] && v[0] != '0'; /* T-CB-SETTLE */
} /* T-CB-SETTLE */

/* T-CB-SETTLE: 单次 settle —— 与 #16-T 同族的 **GPU 侧 seq** 判完成（不看 `WAIT_CS.status`）。 */ /* T-CB-SETTLE */
/* T-CB-SETTLE: 之后**只做一次** dbar + msync + 扫描，不再 `usleep(200 ms)`。 */ /* T-CB-SETTLE */
/* T-CB-SETTLE: 可选小步兜底 `LG1XX_CB_SETTLE_POLL_MS=N`（默认 0 = 关；建议真机先用 1~5）。 */ /* T-CB-SETTLE */
/* T-CB-SETTLE: 日志行与旧路径**逐字同格式**（`[cb-read] 全帧 非零=N/65536 (t=Xms)`）。 */ /* T-CB-SETTLE */
static bool /* T-CB-SETTLE */
lg1xx_cb_read_once(struct lg1xx_context *ctx, struct lg1xx_bo *cb_bo,
                   struct lg1xx_fence *fence, uint64_t seq,
                   struct lg1xx_cb_read_result *out) /* T-CB-SETTLE */
{ /* T-CB-SETTLE */
   uint64_t t0 = os_time_get_nano(); /* T-CB-SETTLE */
   bool fence_ok = lg1xx_fence_wait(fence, t0 + 3000000000ull); /* T-CB-SETTLE */
   uint32_t *p; /* T-CB-SETTLE */
   unsigned nz = 0, i; /* T-CB-SETTLE */
   unsigned poll_ms = 0; /* T-CB-SETTLE */
   const char *pv = os_get_option("LG1XX_CB_SETTLE_POLL_MS"); /* T-CB-SETTLE */

   if (pv) /* T-CB-SETTLE */
      poll_ms = (unsigned)strtoul(pv, NULL, 0); /* T-CB-SETTLE */
   if (out) { /* T-CB-SETTLE */
      memset(out, 0, sizeof(*out)); /* T-CB-SETTLE */
      out->fence_ok = fence_ok; /* T-CB-SETTLE */
   } /* T-CB-SETTLE */
   if (!cb_bo) /* T-CB-SETTLE */
      return false; /* T-CB-SETTLE */

   /* GPU 侧完成判定：CPU 读 fence BO 的 seq，只有 >= 本次提交 seq 才算 GPU 真的推进到它。 */
   if (ctx && ctx->submit && seq) { /* T-CB-SETTLE */
      uint64_t deadline = os_time_get_nano() + 3000000000ull; /* T-CB-SETTLE */
      uint64_t got = 0; /* T-CB-SETTLE */
      for (;;) { /* T-CB-SETTLE */
         got = lg1xx_submit_read_fence(ctx->submit, LOONGGPU_HW_IP_GFX); /* T-CB-SETTLE */
         if (got >= seq || os_time_get_nano() >= deadline) /* T-CB-SETTLE */
            break; /* T-CB-SETTLE */
         usleep(50); /* T-CB-SETTLE */
      } /* T-CB-SETTLE */
      if (got < seq) /* T-CB-SETTLE */
         fprintf(stderr, "[lg1xx] T-CB-SETTLE: seq timeout want=%llu got=%llu\n", /* T-CB-SETTLE */
                 (unsigned long long)seq, (unsigned long long)got); /* T-CB-SETTLE */
   } /* T-CB-SETTLE */

   __builtin_loongarch_dbar(0); /* T-CB-SETTLE */
   p = (uint32_t *)lg1xx_bo_map(cb_bo); /* T-CB-SETTLE */
   if (p == MAP_FAILED) /* T-CB-SETTLE */
      return false; /* T-CB-SETTLE */
   msync(p, LG1XX_CB_BYTES, MS_SYNC | MS_INVALIDATE); /* T-CB-SETTLE */
   for (i = 0; i < LG1XX_CB_DWORDS; i++) /* T-CB-SETTLE */
      if (p[i]) /* T-CB-SETTLE */
         nz++; /* T-CB-SETTLE */

   /* 小步兜底（仅当显式给 LG1XX_CB_SETTLE_POLL_MS>0）：把"等写回"从 200 ms 粒度降到 N ms。 */
   if (poll_ms && nz != LG1XX_CB_DWORDS) { /* T-CB-SETTLE */
      unsigned t; /* T-CB-SETTLE */
      for (t = 0; t < LG1XX_CB_DEADLINE_MS; t += poll_ms) { /* T-CB-SETTLE */
         msync(p, LG1XX_CB_BYTES, MS_SYNC | MS_INVALIDATE); /* T-CB-SETTLE */
         nz = 0; /* T-CB-SETTLE */
         for (i = 0; i < LG1XX_CB_DWORDS; i++) /* T-CB-SETTLE */
            if (p[i]) /* T-CB-SETTLE */
               nz++; /* T-CB-SETTLE */
         if (nz == LG1XX_CB_DWORDS) /* T-CB-SETTLE */
            break; /* T-CB-SETTLE */
         usleep(poll_ms * 1000); /* T-CB-SETTLE */
      } /* T-CB-SETTLE */
   } /* T-CB-SETTLE */

   { /* T-CB-SETTLE */
      unsigned el = (unsigned)((os_time_get_nano() - t0) / 1000000ull); /* T-CB-SETTLE */
      /* 真机 runbook 的命中判定 grep 这一行，格式与旧路径保持一致。 */
      printf("[cb-read] 全帧 非零=%u/65536 (t=%ums)\n", nz, el); /* T-CB-SETTLE */
      printf("[cb-read] px0=0x%08x bytes=[%u,%u,%u,%u]\n", p[0], /* T-CB-SETTLE */
             (p[0] >> 0) & 0xff, (p[0] >> 8) & 0xff, /* T-CB-SETTLE */
             (p[0] >> 16) & 0xff, (p[0] >> 24) & 0xff); /* T-CB-SETTLE */
      if (out) { /* T-CB-SETTLE */
         out->nonzero = nz; /* T-CB-SETTLE */
         out->total = LG1XX_CB_DWORDS; /* T-CB-SETTLE */
         out->elapsed_ms = el; /* T-CB-SETTLE */
         out->settled = (nz == LG1XX_CB_DWORDS); /* T-CB-SETTLE */
      } /* T-CB-SETTLE */
   } /* T-CB-SETTLE */
   return nz == LG1XX_CB_DWORDS; /* T-CB-SETTLE */
} /* T-CB-SETTLE */

static void
lg1xx_emit_draw_seg(struct lg1xx_context *ctx, unsigned prim, unsigned start,
                    unsigned vertex_count, bool do_readback)
{
   struct lg1xx_draw_state state;
   struct lg1xx_map_input in;
   struct lg1xx_pipe_vbo vbo;
   struct lg1xx_pipe_const vs_const;
   struct lg1xx_pipe_const fs_const; /* T-FS-CONSTBUF: FS 常量（旋钮开时才填） */
   struct lg1xx_pipe_fb_cbuf cbuf;
   struct lg1xx_pipe_fb_cbuf rt_cbuf[LG1XX_MAX_RT] = {0}; /* GOV-0364 */
   struct lg1xx_pipe_fb_zbuf zbuf;
   struct lg1xx_pipe_depth_stencil dsa;
   struct lg1xx_pipe_rasterizer rast;
   struct lg1xx_pipe_blend blend;
   struct lg1xx_pipe_viewport vp;
   uint32_t ib[LG1XX_IB_DWORDS_DUAL];   /* 272：兼容双 DRAW 模式 */
   unsigned num_dw;
   unsigned warmup_mode = 0;   /* LG1XX_WARMUP：0=关 1=方案A 2=方案C 3=方案B */
   struct lg1xx_bo *cb_target; /* GBM 根因修复：CB SRD/读回/驻留统一指向的渲染面 BO */
   struct lg1xx_bo *tex_bo = NULL;  /* P0：FS 采样纹理 BO（提交驻留） */
   unsigned zsbuf_pin;              /* T-FBO A/B-2：深度面 BO 驻留模式（默认 0） */

   /* DRAW#1 inline textured-quad path (M3Q_DRAW1=1 -> LG1XX_DRAW1_TEX=1) and its
    * MUBUF-format sampling variant (LG1XX_DRAW1_TEX_MUBUF=1, buffer_load_format
    * 读纹理缓冲 SRD 而非 MIMG image_sample).  Routes this draw to the inline
    * VS/FS quad (no DRAW#2 vertex fetch) when a FS sampler view is bound;
    * otherwise falls through to the normal DRAW#2.  lg1xx_emit_draw1_textured
    * branches internally on LG1XX_DRAW1_TEX_MUBUF (same VS, swapped FS+SRD).
    * Parallel to lg1xx_clear_surface — the clear path is untouched. */
   if ((os_get_option("LG1XX_DRAW1_TEX") || os_get_option("LG1XX_DRAW1_TEX_MUBUF")) &&
       ctx->sampler_views[MESA_SHADER_FRAGMENT][0]) {
      lg1xx_emit_draw1_textured(ctx);
      return;
   }

   /* DRAW#2 textured-quad path (M3Q_DRAW2=1 -> LG1XX_DRAW2_TEX=1).  Routes this
    * draw to the 闭源 DRAW#2 verbatim path (vs_text.bin 顶点取指 + fs_text.bin +
    * ib_000000.bin DRAW#2 逐槽状态块), bypassing the programmatic ACO DRAW#2.
    * Parallel to lg1xx_emit_draw1_textured; checked after DRAW1 so DRAW1 wins if
    * both are set. */
   if (os_get_option("LG1XX_DRAW2_TEX") &&
       ctx->sampler_views[MESA_SHADER_FRAGMENT][0]) {
      lg1xx_emit_draw2_textured(ctx, vertex_count);
      return;
   }

   /* §68: 逐字复刻模式（LG1XX_REPLICA=1）——重放闭源完整帧，自研进程首帧验证。 */
   if (!ctx->no_submit && os_get_option("LG1XX_REPLICA")) {
      lg1xx_context_run_replica(ctx);
      return;
   }

   /* §67: 闭源客户端没有 warm-up CS（其 CS#1 直接是 XDMA）——默认去 warm-up，
    * LG1XX_WITH_WARMUP=1 才发。 */
   if (!ctx->no_submit && os_get_option("LG1XX_WITH_WARMUP"))
      lg1xx_warmup(ctx);

   /* LG1XX_WARMUP（第一层 miss 修复 warmup 首提交流程，默认关）。与 §48 的
    * LG1XX_WITH_WARMUP（raw lg1xx_cs NOP）互斥无关：本 env 走 C1b 共享容器。 */
   {
      const char *warmup_ev = os_get_option("LG1XX_WARMUP");

      if (warmup_ev)
         warmup_mode = (unsigned)strtoul(warmup_ev, NULL, 0);
   }

   /* ---- A2: recorded pipe state -> 128-slot state block (M1 约定 3) ---- */

   /* 3attr format 源修复: 按当前绑定的 vertex_elements.src_format 重编 VS
    * (首次 create_vs_state 无 src_format)。必须在写 shader .text 到 event BO
    * 之前完成, 使取指 format 与 arena VBO SRD 同源。 */
   ctx->vs = lg1xx_vs_ensure_format(ctx);

   /* 闭源 golden 直塞 (诊断用, env 门控, 默认零变化): 读原始 dword 文件替换
    * VS/FS code, 绕开 ACO 编译。未设 env 时零行为。直塞会改写 ctx->fs->code /
    * code_size，下方 slot93 码长派生自动跟随（无需单独标志）。 */
   {
      static uint32_t vs_bin_buf[1024], fs_bin_buf[1024];

      lg1xx_shader_bin_override(ctx->vs, vs_bin_buf, 1024, "LG1XX_VS_BIN", "VS");
      (void)lg1xx_shader_bin_override(ctx->fs, fs_bin_buf, 1024,
                                      "LG1XX_FS_BIN", "FS");
   }

   /* Resolve the concrete BOs / VAs first (arena, shader .text, VBO, CB). */
   lg1xx_context_prepare_arena(ctx);
   lg1xx_context_prepare_event_bo(ctx);
   lg1xx_context_prepare_cb(ctx);
   lg1xx_context_prepare_vbo(ctx);

   /* Write the bound VS/FS .text into the event BOs (their VAs are the shader
    * program pointers, slots 70/71 and 94/95). */
   if (ctx->event_bo && ctx->vs) {
      void *m = lg1xx_bo_map(ctx->event_bo);
      if (m != MAP_FAILED) { memset(m, 0, 16384); memcpy(m, ctx->vs->code, ctx->vs->code_size); }
   }
   if (ctx->event_bo2 && ctx->fs) {
      void *m = lg1xx_bo_map(ctx->event_bo2);
      if (m != MAP_FAILED) { memset(m, 0, 16384); memcpy(m, ctx->fs->code, ctx->fs->code_size); }
   }

   /* E-9b(a): 闭源 VS2/FS2（h15/h16）逐字导入，替换 builder 自编 NIR shader。
    * 闭源 IB 的 DRAW#2 VS/FS 槽（slot 70/71、94/95）重定位后指向
    * event_bo/event_bo2（0x105000000/0x105004000）；导入保证这两槽读到闭源
    * h15/h16 而非 builder 产物（E-9b(a) DRAW#2 全保真）。对 CB_A 判读非必需
    * （CB_A 由 DRAW#1 驱动），但对「闭源 IB 整体走 builder 容器」的定谳必需。 */
   lg1xx_bo_load_file(ctx->event_bo,  os_get_option("LG1XX_VS2_IMPORT"));
   lg1xx_bo_load_file(ctx->event_bo2, os_get_option("LG1XX_FS2_IMPORT"));

   /* Build the mapper input entirely from recorded state; draw_vbo scatters
    * no slot numbers — the translation is single-sourced in
    * lg1xx_state_map_apply(). */
   memset(&in, 0, sizeof(in));
   in.prim         = prim;
   in.num_attrs    = ctx->vertex_elements ? ctx->vertex_elements->count : 1;
   in.vertex_count = vertex_count;
   in.start        = start;

   in.arena_va = ctx->arena ? lg1xx_arena_va(ctx->arena) : 0;
   in.vs_va    = ctx->event_va;
   in.vs_code_size = ctx->vs ? ctx->vs->code_size : 0;
   /* CR-A-002: slot68 byte1 = round4(该 VS 的 num_vgprs)（O3b/O3c 字段语义）。
    * 只采信我方编译器产物且签名重编已成功的 VS（num_attr_formats>0）；
    * oracle / BIN 直塞 / stub 回退无真值 ⇒ 0（回落 num_attrs 代理条件）。 */
   in.vs_vgpr_decl = (ctx->vs && !ctx->vs->code_is_oracle &&
                      !ctx->vs->code_is_bin_override &&
                      ctx->vs->num_attr_formats > 0 && ctx->vs->num_vgprs)
                         ? ((ctx->vs->num_vgprs + 3u) & ~3u) : 0u;
   /* slot68 byte1 = round4(num_vgprs)。闭源唯一写点 FUN_ram_0027eb60
    * （ELF 0x17eb60）只做 `(u32[VS+0xdc] + 3) & 0xfc`，**无属性数输入**：
    * bit11 = round4 的 bit3、bit10 = bit2，是 VGPR 计数位，不是
    * 属性数旗标。旧「A2 下限」（num_attrs>=2 且 round4<12 时抬到 12=0xC10）
    * 会把真机闭源 2attr 的多数值 0x810（85/96）错写成 0xC10，且
    * 闭源 3attr 亦可 0x410 —— 与闭源写点/真机分布直接矛盾，移除。 */
   /* CR-A-003: slot68 byte0 = round16(该 VS 的 num_sgprs)（闭源写入侧
    * `(u32@VS+0xd8 + 0x0F) & 0xF0`，PROVEN）。与 CR-A-002 同源守卫；
    * oracle / BIN 直塞 / stub 回退无真值 ⇒ 0（保持 init byte0=0x10）。 */
   in.vs_sgpr_decl = (ctx->vs && !ctx->vs->code_is_oracle &&
                      !ctx->vs->code_is_bin_override &&
                      ctx->vs->num_attr_formats > 0 && ctx->vs->num_sgprs)
                         ? ((ctx->vs->num_sgprs + 15u) & ~15u) : 0u;
   /* FS 码长 (slot93 = ((code_bytes+20)<<16)|0x0202) 与 VS 的 :2408 对称：
    * **恒按实际 .text 码长派生**。闭源驱动在所有可核对样本上都精确等于实际
    * FS 码长（32/44/132/144/184B 逐档命中）；我方旧代码只在 LG1XX_FS_BIN 直塞
    * 或 shader oracle 时给值，其余走 lg1xx_state.c:68 的默认 0x003c0202(40B)，
    * 而我方 FS 已长到 16dw(64B)（cull/depth 族）乃至 40dw(160B)（m3q 纹理 quad）
    * → 声明值与实际码长失配（全库审计 136 样本：闭源 0 失配 / 我方 15 失配）。
    * 证据与判据见 docs/50-历史/glmark2战役/深度清屏与cull-VS诊断-报告.md §3。 */
   in.fs_code_size = ctx->fs ? ctx->fs->code_size : 0;
   in.fs_va    = ctx->event_va2;
   /* slot92 byte0/byte1 and slot93 byte1: closed FUN_ram_0027eb60 (ELF
    * 0x17eb60) reads round16(num_sgprs) / round4(num_vgprs) / info.num_input_vgprs
    * from the compiled FS.  Same provenance guard as CR-A-003: oracle / BIN
    * override / B2 stub have no real counts => 0 (legacy constants kept). */
   in.fs_sgpr_decl = (ctx->fs && !ctx->fs->code_is_oracle &&
                      !ctx->fs->code_is_bin_override && ctx->fs->num_sgprs)
                         ? ((ctx->fs->num_sgprs + 15u) & ~15u) : 0u;
   in.fs_vgpr_decl = (ctx->fs && !ctx->fs->code_is_oracle &&
                      !ctx->fs->code_is_bin_override && ctx->fs->num_vgprs)
                         ? ((ctx->fs->num_vgprs + 3u) & ~3u) : 0u;
   /* slot96 = ADDR | ENA<<16 and slot93 byte1 = weight(ADDR); ADDR := ENA
    * (monolithic NIR, attr == 0). */
   in.fs_input_ena = (ctx->fs && !ctx->fs->code_is_oracle &&
                      !ctx->fs->code_is_bin_override) ? ctx->fs->ps_input_ena : 0u;
   in.fs_input_vgprs = (ctx->fs && !ctx->fs->code_is_oracle &&
                        !ctx->fs->code_is_bin_override)
                           ? ctx->fs->ps_input_vgprs : 0u;
   /* GOV-0166/B: hand the per-FS-input SPI map to the state mapper.  Oracle /
    * BIN / stub shaders carry no map (num_fs_inputs == 0) => NULL/0 and the
    * (default-off) consumer writes nothing. */
   in.fs_inputs = NULL;
   in.num_fs_inputs = 0;
   if (ctx->fs && !ctx->fs->code_is_oracle && !ctx->fs->code_is_bin_override &&
       ctx->fs->num_fs_inputs) {
      in.fs_inputs = ctx->fs->fs_inputs;
      in.num_fs_inputs = ctx->fs->num_fs_inputs;
   }
   /* GOV-0154 (option A): oracle / LG1XX_FS_BIN only.  The injected closed FS
    * body can reference up to v102, but that path skips the ACO derivation
    * (provenance guard above) and would keep the hardcoded byte1=0x18 => under
    * declaration.  Request the true ceiling round4(kMaxRegs=103)=0x68.
    * Two-fold gate (env default off + oracle/BIN provenance) => the ACO path
    * is byte-identical. */
   {
      const char *om = getenv("LG1XX_FS_HEAD_ORACLE_MAX");
      in.fs_vgpr_floor = (om && om[0] && om[0] != '0' && ctx->fs &&
                          (ctx->fs->code_is_oracle ||
                           ctx->fs->code_is_bin_override)) ? 0x68u : 0u;
   }
   /* CONSUMER DRAFT (env-gated, default off): slot96 low half = ADDR carrier
    * (spi_ps_input_addr) instead of assuming ADDR := ENA.  Unset => field 0
    * and the emission block keeps the historical single-value form. */
   {
      const char *ca = getenv("LG1XX_FS_HEAD_FROM_CARRIERS");
      in.fs_input_addr = (ca && ca[0] && ca[0] != '0' && ctx->fs &&
                          !ctx->fs->code_is_oracle && !ctx->fs->code_is_bin_override)
                             ? ctx->fs->spi_ps_input_addr : 0u;
   }

   lg1xx_context_maybe_dump_v0_probe(ctx, false); /* T-V0-PROBE: draw 时机 */
   lg1xx_fill_vbo(ctx, vertex_count, &vbo);
   in.vbo = &vbo;
   /* T-INDEXED-DRAW (d)② 止血：把发射的顶点数 clamp 到**真实 VBO SRD 的容量**
    * `num_records / stride`（顶点索引 v0 的取指上界），而不是客户端的 count T-INDEXED-DRAW
    * （索引绘制时 = 索引条数，可远大于顶点数 ⇒ v0 越界 ⇒ PAGE_INV ⇒ 零片元）。 T-INDEXED-DRAW
    * 取 attr0 的 num_records/stride（交错 VBO 下即整 BO 容量）；正常样本 T-INDEXED-DRAW
    * `start+count <= avail` ⇒ 逐字节零回归。 T-INDEXED-DRAW */
   { /* T-INDEXED-DRAW */
      uint32_t st = vbo.attr_stride[0] ? vbo.attr_stride[0] : vbo.stride; /* T-INDEXED-DRAW */
      uint64_t avail = st ? (uint64_t)vbo.attr_num_records[0] / st : 0; /* T-INDEXED-DRAW */
      uint64_t want_end = (uint64_t)start + (uint64_t)vertex_count; /* T-INDEXED-DRAW */
      const bool vbo_clamp = st && want_end > avail; /* T-VBO-OFFSET */
 /* T-INDEXED-DRAW */
      /* T-VBO-OFFSET（`LG1XX_VBO_TRACE=1`，默认零输出）：每 draw 一行，可直接数出
       * 层 A 的翻转点——offset 过半后 `clamped=1`（门关）或恒 `clamped=0`（门开）。
       * ⚠ 合成器每帧上千 draw ⇒ 日志量大；live 判据里只 `grep -c`，别整段落盘。 */
      if (lg1xx_vbo_trace()) /* T-VBO-OFFSET */
         fprintf(stderr, "[lg1xx-vbo] offset=%llu bo_size=%llu num_records=%u " /* T-VBO-OFFSET */
                 "attr0=%u stride=%u count=%u avail=%llu clamped=%u\n", /* T-VBO-OFFSET */
                 (unsigned long long)lg1xx_vbo_dbg_offset, /* T-VBO-OFFSET */
                 (unsigned long long)lg1xx_vbo_dbg_bo_size, /* T-VBO-OFFSET */
                 vbo.num_records, vbo.attr_num_records[0], st, vertex_count, /* T-VBO-OFFSET */
                 (unsigned long long)avail, vbo_clamp ? 1u : 0u); /* T-VBO-OFFSET */
      if (vbo_clamp) { /* T-INDEXED-DRAW */
         static bool warned_clamp = false; /* T-INDEXED-DRAW */
         unsigned clamped = (start < avail) ? (unsigned)(avail - start) : 0u; /* T-INDEXED-DRAW */
 /* T-INDEXED-DRAW */
         if (!warned_clamp) { /* T-INDEXED-DRAW */
            warned_clamp = true; /* T-INDEXED-DRAW */
            fprintf(stderr, "[lg1xx-reject] indexed-draw-clamp: start=%u " /* T-INDEXED-DRAW */
                    "count=%u -> clamp to %u (VBO SRD avail=%llu vertices, " /* T-INDEXED-DRAW */
                    "num_records=%u stride=%u) (T-INDEXED-DRAW)\n",
                    start, vertex_count, clamped, /* T-INDEXED-DRAW */
                    (unsigned long long)avail, vbo.attr_num_records[0], st); /* T-INDEXED-DRAW */
         } /* T-INDEXED-DRAW */
         vertex_count = clamped; /* T-INDEXED-DRAW */
         in.vertex_count = clamped; /* T-INDEXED-DRAW */
      } /* T-INDEXED-DRAW */
   } /* T-INDEXED-DRAW */
   lg1xx_fill_const(ctx, &vs_const);
   if (vs_const.base_va)
      in.consts[0] = &vs_const;   /* 触发 state_map :325-332 写 slot 80/81 = s[4:5] */
   /* T-FS-CONSTBUF: FS 常量缓冲接线（默认关）。关 ⇒ consts[1]=NULL ⇒
    * apply 的 consts 循环不写 FS 槽 104/105 ⇒ 发射字节逐字节同基线。
    * T-FS-UBO-FIX: 本门（默认关）单独即可打开接线，与 LG1XX_FS_USERDATA
    * 是并列的两个开闸条件（关 ⇒ 与基线逐字节相同）。 T-FS-CONSTBUF */
   { /* T-FS-CONSTBUF */
      const char *u = os_get_option("LG1XX_FS_USERDATA"); /* T-FS-CONSTBUF */
      const bool ubo_fix = lg1xx_fs_ubo_fix(); /* T-FS-UBO-FIX */
      if (ubo_fix || (u && u[0] && u[0] != '0')) { /* T-FS-CONSTBUF: =0 也关（默认关；关 ⇒ 逐字节同基线） */
         lg1xx_fill_const_fs(ctx, &fs_const); /* T-FS-CONSTBUF */
         if (fs_const.base_va) /* T-FS-CONSTBUF */
            in.consts[1] = &fs_const; /* T-FS-CONSTBUF */
      } /* T-FS-CONSTBUF */
   } /* T-FS-CONSTBUF */
   lg1xx_fill_viewport(ctx, &vp);
   in.viewport = &vp;
   lg1xx_fill_cbuf(ctx, &cbuf);
   in.cbuf = &cbuf;
   /* GOV-0364 (#4 per-RT CB SRD, default off): pre-fill RT1..RT7 descriptors
    * for closed slots 52..65.  PURE DATA FILL — nothing is emitted unless
    * LG1XX_RT_CB_SRD_SLOTS is on (early return in
    * lg1xx_state_map_apply_rt_cb_srd).  An unbound RT is left base_va == 0 and
    * is skipped, matching the closed `cbufs[i] == NULL` arm. */
   { /* GOV-0364 */
      unsigned nrt = ctx->framebuffer.nr_cbufs; /* GOV-0364 */
      unsigned i; /* GOV-0364 */
      if (nrt > LG1XX_MAX_RT) /* GOV-0364 */
         nrt = LG1XX_MAX_RT; /* GOV-0364 */
      for (i = 1; i < nrt; i++) { /* GOV-0364 */
         if (!ctx->framebuffer.cbufs[i].texture) /* GOV-0364 */
            continue; /* GOV-0364 */
         lg1xx_fill_cbuf_idx(ctx, &rt_cbuf[i], i); /* GOV-0364 */
      } /* GOV-0364 */
      in.rt_cbufs = rt_cbuf; /* GOV-0364 */
      in.rt_num   = nrt; /* GOV-0364 */
   } /* GOV-0364 */
   lg1xx_fill_zbuf(ctx, &zbuf);
   in.zbuf = (zbuf.base_va || ctx->framebuffer.zsbuf.texture) ? &zbuf : NULL;
   lg1xx_fill_dsa(ctx, &dsa);
   in.dsa  = &dsa;                      /* gallium -> lg1xx_pipe_depth_stencil */
   lg1xx_fill_rast(ctx, &rast);
   in.rast = &rast;                     /* gallium -> lg1xx_pipe_rasterizer */
   lg1xx_fill_blend(ctx, &blend);
   in.blend = &blend;                   /* gallium -> lg1xx_pipe_blend (护栏: 未启用不写槽) */

   /* Render-surface mode is a debug switch: default = headless empty-run
    * layout (byte-matches tools/drm/capture/ib_000001.bin, FS culled); set
    * LG1XX_WITH_X11=1 for the §20-validated real render-surface layout. */
   if (os_get_option("LG1XX_WITH_X11"))
      in.flags |= LG1XX_MAP_X11;

   /* 纹理 quad (FS 绑定 sampler view, 1 attr + 1 varying): 回灌 slot21/22 =
    * 0x01000000 (CB 高 32/slice 数组, 与 lg1xx_emit_fs_texture 同判据)。 */
   in.textured = (ctx->sampler_views[MESA_SHADER_FRAGMENT][0] != NULL);

   lg1xx_state_map_apply(&state, &in);

   /* P0 textured-path: build the FS sampler descriptors (image SRD + sampler
    * SRD) into the arena, point the FS user-SGPR slots at them, and capture the
    * texture BO for submit residency. */
   tex_bo = lg1xx_emit_fs_texture(ctx, &state);

   /* G-VTF: VS 侧纹理 SRD 供给（默认开，LG1XX_VTF=0 关）。与 FS 供给同源；
    * 只写 arena 的 slot82/83 表内 +0x200/+0x230，不改任何槽（V1/V6 未取证）。 */
   lg1xx_emit_vs_tex_provision(ctx);

   /* VBO SRD into the arena at the desc-table C-offset (slot 84/85 points
    * there; lg1xx_arena_write_vbo_desc covers every candidate offset).
    * 多属性时逐属性一份 SRD (方案 C 单链: attr0->C 偏移 0x1700/0x1900/0x2b00,
    * attr1->C+0x10 0x1710/0x2b10, base 含 src_offset; DESC_B 0x1800/0x2c00 空置
    * 全零)。§73 实验 B：LG1XX_NO_ARENA_WRITES=1 时跳过（arena 保持全零）。 */
   if (ctx->arena && vbo.base_va && !os_get_option("LG1XX_NO_ARENA_WRITES"))
      lg1xx_arena_write_vbo_descs(ctx->arena, vbo.attr_base_va,
                                  vbo.attr_stride, vbo.attr_num_records,
                                  vbo.attr_format, vbo.num_attrs);

   /* T-V0-PROBE: 探针 SRD 落 arena C 基址 +0x30（默认关 ⇒ 不执行）。 */
   if (lg1xx_v0_probe_on()) /* T-V0-PROBE */
      lg1xx_context_write_v0_probe_srd(ctx); /* T-V0-PROBE */

   /* 取证钩子 (V1, LG1XX_DUMP_SRD=1): dump VBO SRD 落位字节, 核对方案 C 单链
    * (0x1700/0x2b00 = attr0, 0x1710/0x2b10 = attr1, 0x1720/0x2b20 = attr2,
    * 0x1800/0x2c00 全零)。不再硬编码 2attr，覆盖 3attr vec3/uv 的 attr2 落位。
    * 无 env 时零行为 (不打印、不读 arena)。取证后可撤销。 */
   if (ctx->arena && os_get_option("LG1XX_DUMP_SRD")) {
      static const unsigned offs[] = { 0x1700, 0x1710, 0x1720, 0x1730, 0x1800, 0x1900,
                                       0x2b00, 0x2b10, 0x2b20, 0x2b30, 0x2c00,
                                       /* FS image SRD (8dw @0x3400) + sampler SRD
                                        * (4dw @0x3430) — 3attr 纹理采样取证。 */
                                       0x3400, 0x3410, 0x3420, 0x3430 };
      for (unsigned i = 0; i < sizeof(offs) / sizeof(offs[0]); i++) {
         const uint32_t *p =
            (const uint32_t *)((const uint8_t *)ctx->arena->map + offs[i]);
         fprintf(stderr, "[dump-srd] off=0x%04x: %08x %08x %08x %08x\n",
                 offs[i], p[0], p[1], p[2], p[3]);
      }
   }

   /* §71: 所有 BO 在任何 flush 前就绪——先建 DRAW#1 shader（dual）与 staging（XDMA）。 */
   if (os_get_option("LG1XX_WITH_DUAL"))
      lg1xx_context_prepare_draw1(ctx);
   if (os_get_option("LG1XX_WITH_XDMA"))
      lg1xx_context_prepare_staging(ctx);

   /* LG1XX_WARMUP：先备好丢弃 CB（须在 bo_list CREATE 之前分配并注册）。 */
   if (!ctx->no_submit && warmup_mode)
      lg1xx_context_prepare_warmup_cb(ctx);

   /* §71: 把所有 BO 注册进 ctx 的共享 bo_list（一次 CREATE，复用全部 CS）。
    * GBM 根因修复：CB 驻留项改用 cb_target（真实渲染面 BO，未绑定时=预设 cb_bo），
    * 与 fill_cbuf 的 CB SRD VA 保持一致，否则 GPU 写到 res->va 时内核未 pin 该 BO。 */
   cb_target = lg1xx_cb_target_bo(ctx);
   zsbuf_pin = lg1xx_fbo_pin_zsbuf();
   if (!ctx->no_submit) {
      struct lg1xx_ctx *wctx = ctx->ctx;
      if (ctx->arena)       lg1xx_ctx_bo_list_add(wctx, lg1xx_arena_bo(ctx->arena));
      if (ctx->event_bo)    lg1xx_ctx_bo_list_add(wctx, ctx->event_bo);
      if (ctx->event_bo2)   lg1xx_ctx_bo_list_add(wctx, ctx->event_bo2);
      if (ctx->vbo_bo)      lg1xx_ctx_bo_list_add(wctx, ctx->vbo_bo);
      /* VS 顶点取指层修复: fill_vbo 的 SRD 指向 u_vbuf 用户缓冲 resource BO 的 VA
       * (真实顶点数据), 但 §71 bo_list 只加了零填充的预设 ctx->vbo_bo, 未把该
       * resource BO 驻留 → GPU buffer_load 读未 pin 的 VA → 退化顶点 → 0 片元。 */
      {
         unsigned bfi = (ctx->vertex_elements && ctx->vertex_elements->count)
                           ? ctx->vertex_elements->elements[0].vertex_buffer_index
                           : 0;
         if (bfi < ctx->num_vertex_buffers) {
            struct pipe_resource *vpres =
               ctx->vertex_buffers[bfi].buffer.resource;
            if (vpres && lg1xx_resource(vpres)->bo)
               lg1xx_ctx_bo_list_add(wctx, lg1xx_resource(vpres)->bo);
         }
      }
      if (cb_target)        lg1xx_ctx_bo_list_add(wctx, cb_target);
      /* 深度面 BO 驻留（红线：与 fill_zbuf 的 base_va 同源）。zbuf.base_va 非零
       * 且 zsbuf.texture 有 BO 时 pin，否则 GPU 深度读写野 VA。 */
      if (zsbuf_pin != 2 && zbuf.base_va) {
         struct pipe_resource *zpres = ctx->framebuffer.zsbuf.texture;
         if (zpres && lg1xx_resource(zpres)->bo)
            lg1xx_ctx_bo_list_add(wctx, lg1xx_resource(zpres)->bo);
      }
      if (ctx->staging_bo)  lg1xx_ctx_bo_list_add(wctx, ctx->staging_bo);
      if (ctx->draw1_vs_bo) lg1xx_ctx_bo_list_add(wctx, ctx->draw1_vs_bo);
      if (ctx->draw1_fs_bo) lg1xx_ctx_bo_list_add(wctx, ctx->draw1_fs_bo);
      if (ctx->warmup_cb_bo) lg1xx_ctx_bo_list_add(wctx, ctx->warmup_cb_bo);
      if (tex_bo)           lg1xx_ctx_bo_list_add(wctx, tex_bo);
      lg1xx_ctx_bo_list_create(wctx);
   }

   /* §65: XDMA copy CS before the DRAW（共享 bo_list 已建好）。
    * src=staging(顶点数据) → dst=VBO，闭源逐字包；LG1XX_WITH_XDMA=1 开启。 */
   if (!ctx->no_submit && os_get_option("LG1XX_WITH_XDMA"))
      lg1xx_m0b_submit_xdma(ctx);

   /* 实验（2026-09-07）：全部命中样本均带 LD_PRELOAD shim（其 ioctl 拦截开销改变
    * XDMA→DRAW 提交时序），无 shim 样本 15 连零 → 疑提交时序竞态。env 控制的
    * XDMA→DRAW 间距（微秒），默认 0=不改行为。 */
   {
      const char *ev = os_get_option("LG1XX_XDMA_DELAY_US");
      if (ev)
         usleep((unsigned)strtoul(ev, NULL, 0));
   }

   /* §66: 双 DRAW 复刻（闭源逐字 DRAW#1 + 我们的 DRAW#2），LG1XX_WITH_DUAL=1。 */
   {
      static uint32_t dual_ib[LG1XX_IB_DWORDS_DUAL];
      int dual = os_get_option("LG1XX_WITH_DUAL") != NULL;

      if (dual) {
         num_dw = lg1xx_draw_state_emit_ib_dual(&state, lg1xx_arena_va(ctx->arena),
                                                ctx->draw1_vs_va, ctx->draw1_fs_va,
                                                ctx->cb_va,
                                                dual_ib, LG1XX_IB_DWORDS_DUAL);
         memcpy(ib, dual_ib, num_dw * 4);
         printf("[lg1xx] dual-IB %u dwords (DRAW#1 VS=0x%llx FS=0x%llx)\n",
                num_dw, (unsigned long long)ctx->draw1_vs_va,
                (unsigned long long)ctx->draw1_fs_va);
      } else {
         num_dw = lg1xx_draw_state_emit_ib(&state, ib, LG1XX_IB_DWORDS);
      }
   }

   if (ctx->no_submit) {
      lg1xx_dump_ib("draw", ib, num_dw);
      return;
   }

   /* Submit path: **默认路径**（GOV-0466 起 LG1XX_NO_SUBMIT 默认 0）。
    * §75 D2: 可靠读回 = 提交 → lg1xx_cb_read（fence 等待绝对 deadline → dbar
    * → msync → 读现有 mmap）→ 真丢帧（fence 写回但 CB 恒零，实测 ~10% 概率）
    * 则重提交同一 IB 一次（兜底留在本 attempt 循环，不塞进 flush/fence）。 */
   {
      /* LG1XX_WARMUP：首次真正 DRAW 提交前发一次 sacrificial 提交吸收首提 miss
       * （每进程一次）。用 builder 自生 IB（`ib`/`num_dw` 与 `state`），CB → 丢弃
       * BO；外部 IB（EXTERNAL_IB）的替换在下方、是本 warmup 要保护的真提交。
       * NO_SUBMIT 已在上面 return，故此处 warmup 不会在 NO_SUBMIT 下发。 */
      if (!ctx->first_layer_warmup_done && warmup_mode) {
         ctx->first_layer_warmup_done = true;
         lg1xx_warmup_first_layer(ctx, warmup_mode, &state,
                                  os_get_option("LG1XX_WITH_DUAL") != NULL);
      }

      /* E-9b(a): 提交前替换 IB 字节（LG1XX_EXTERNAL_IB）并 dump 语义 BO 表
       * （LG1XX_BO_DUMP）。ext_ib 存活到本块结束，提交后统一释放；submit_ib /
       * submit_dw 是真正提交给 lg1xx_submit_gfx_pending 的 IB。 */
      const uint32_t *submit_ib = ib;
      unsigned submit_dw = num_dw;
      uint32_t *ext_ib = NULL;

      {
         const char *ext = os_get_option("LG1XX_EXTERNAL_IB");
         size_t ext_len = 0;

         if (ext && lg1xx_read_file(ext, (void **)&ext_ib, &ext_len) == 0) {
            if ((ext_len & 3) != 0 || ext_len == 0) {
               fprintf(stderr, "lg1xx: EXTERNAL_IB %s 长度 %zu 非法，忽略\n",
                       ext, ext_len);
               free(ext_ib);
               ext_ib = NULL;
            } else {
               submit_ib = ext_ib;
               submit_dw = (unsigned)(ext_len / 4);
               printf("[lg1xx] EXTERNAL_IB: %u dw from %s\n", submit_dw, ext);
            }
         }
      }

      lg1xx_context_bo_dump(ctx);

      int attempt;
      int max_attempts;
      int retry_count;
      unsigned cb_full_nz = 0;
      unsigned poll_ms = LG1XX_CB_POLL_MS, deadline_ms = LG1XX_CB_DEADLINE_MS;
      const char *ev;

      ev = os_get_option("LG1XX_CB_POLL_MS");
      if (ev) poll_ms = (unsigned)strtoul(ev, NULL, 0);
      ev = os_get_option("LG1XX_CB_DEADLINE_MS");
      if (ev) deadline_ms = (unsigned)strtoul(ev, NULL, 0);

      /* LG1XX_CB_RETRY：0=单 attempt（E-5 判别载体）；1/未设置=重提交一次（默认）；
       * N≥2=重提交 N 次（M3 E2「连续重绘」载体）。打印区分便于真机判读。 */
      max_attempts = lg1xx_cb_retry_max_attempts(os_get_option("LG1XX_CB_RETRY"));
      retry_count = max_attempts - 1;
      if (retry_count == 0)
         printf("[lg1xx] CB_RETRY=0 单 attempt 模式（E-5 判别实验载体）\n");
      else if (retry_count >= 2)
         printf("[lg1xx] CB_RETRY=%d 连续重绘模式（M3 E2 载体，重提交 %d 次）\n",
                retry_count, retry_count);

      for (attempt = 1; attempt <= max_attempts && cb_full_nz < 65536; attempt++) {
         /* C1b: DRAW 走共享提交容器（ip=GFX, fence off0, 复用 GFX ring BO）。
          * render BO 列表 = IB 引用的 residency（共享 ring/fence BO 容器自加）。 */
         struct lg1xx_bo *bos[10];   /* T-FBO AB2：+1 深度面 BO（原 8 已满） */
         unsigned n = 0;

         if (!ctx->submit)
            return;

         if (ctx->arena)
            bos[n++] = lg1xx_arena_bo(ctx->arena);
         if (ctx->event_bo)
            bos[n++] = ctx->event_bo;
         if (ctx->event_bo2)
            bos[n++] = ctx->event_bo2;
         if (ctx->vbo_bo)
            bos[n++] = ctx->vbo_bo;
         if (cb_target)
            bos[n++] = cb_target;
         if (ctx->draw1_vs_bo)
            bos[n++] = ctx->draw1_vs_bo;
         if (ctx->draw1_fs_bo)
            bos[n++] = ctx->draw1_fs_bo;
         if (tex_bo)
            bos[n++] = tex_bo;
         /* T-FBO A/B-2：`LG1XX_FBO_PIN_ZSBUF=1` 时把深度面 BO 也加进
          * **per-submit bos[]**（默认关 = 只走共享 bo_list，字节与基线相同）。
          * 内核列表按 handle 去重 ⇒ 本模式与基线最终列表逐项相同（no-op 论证
          * 见报告 §2.5）；`=none` 则两条路径都不注册（P2 极端对照）。 */
         if (zsbuf_pin == 1 && zbuf.base_va) {
            struct pipe_resource *zpres = ctx->framebuffer.zsbuf.texture;

            if (zpres && lg1xx_resource(zpres)->bo)
               bos[n++] = lg1xx_resource(zpres)->bo;
         }

         {
            uint64_t seq = lg1xx_submit_gfx_pending(ctx, submit_ib, submit_dw, bos, n);
            struct lg1xx_fence *f;
            struct lg1xx_cb_read_result res;

            ctx->last_seq = seq;   /* D1: flush 据此返回真实 fence */

            /* 多段 draw 的非末段（do_readback=false）：**只等本段 fence**，不做
             * CB 读回/settle 轮询 —— 每段都跑完整读回会在 CB 未全非零时白等
             * LG1XX_CB_DEADLINE_MS(15s)×max_attempts，拖死多段路径。
             * 等 fence 同时把提交串行化（ring BO 复用前必须确保上一段已被 GPU
             * 消费）。末段仍走完整读回/重提，帧级同步语义不变。 */
            if (!do_readback) {
               bool fence_ok;

               f = lg1xx_fence_create(ctx->ctx, seq);
               fence_ok = lg1xx_fence_wait(f, (uint64_t)os_time_get_nano() +
                                              (uint64_t)deadline_ms * 1000000ull);
               lg1xx_fence_destroy(f);
               printf("[lg1xx] DRAW seq=%llu WAIT=%s (多段非末段：只等 fence，不读回)\n",
                      (unsigned long long)seq, fence_ok ? "status=0" : "超时");
               break;
            }

            f = lg1xx_fence_create(ctx->ctx, seq);

            /* D2: 读回/settle 收敛 —— 单一可靠路径（fence 等待绝对 deadline →
             * dbar → msync → 读现有 mmap）+ [cb-read] 全帧 行都在 lg1xx_cb_read
             * 内；seq==0 未提交由其内 lg1xx_fence_wait 短路（不发 WAIT_CS）。
             * GBM 根因修复：读回改用 cb_target（与 CB SRD 同一 BO），未绑定渲染面
             * 时=预设 cb_bo，行为不变。 */
            /* T-CB-READ-GATE: 改走门控入口 —— 未设 LG1XX_CB_READ（或 =0）时
             * T-CB-READ-GATE: 只等 fence（提交串行化语义不变），跳过 dbar/msync/全帧扫描/15 s
             * T-CB-READ-GATE: 轮询，且 res.settled=true ⇒ 下面的 §75 重提交分支不触发；
             * T-CB-READ-GATE: LG1XX_CB_READ=1 时与历史逐字节相同（含哨兵/重提交）。
             * T-CB-READ-GATE: 等价性：legacy 判据下 res.settled ⇔ (res.nonzero == 65536)，故
             * T-CB-READ-GATE: 下一行 `settled ? 65536 : 0` 与旧 `cb_full_nz = res.nonzero`
             * T-CB-READ-GATE: 逐字节等价（哨兵判据下才是新语义，见 lg1xx_readback.h）。 */
            /* T-CB-SETTLE: 读回一旦启用（本模式或 LG1XX_CB_READ=1），旧路径用 200 ms 粒度轮询。 */ /* T-CB-SETTLE */
            /* T-CB-SETTLE: 本模式把"等完成"换成 GPU 侧 seq + **一次** dbar/msync/扫描。 */ /* T-CB-SETTLE */
            /* T-CB-SETTLE: 判据不变；默认关 ⇒ 走原门控入口，零行为变化。 */ /* T-CB-SETTLE */
            if (lg1xx_cb_settle_once_enabled()) {                          /* T-CB-SETTLE */
               lg1xx_cb_read_once(ctx, cb_target, f, seq, &res);           /* T-CB-SETTLE */
            } else {                                                       /* T-CB-SETTLE */
            lg1xx_cb_read_gated(cb_target, f, deadline_ms, poll_ms,        /* T-CB-READ-GATE */
                                os_get_option("LG1XX_CB_READ"),           /* T-CB-READ-GATE */
                                os_get_option("LG1XX_CB_SENTINEL"),       /* T-CB-READ-GATE */
                                lg1xx_cb_sentinel_value(ctx), &res);      /* T-CB-READ-GATE */
            }                                                              /* T-CB-SETTLE */
            cb_full_nz = res.settled ? LG1XX_CB_DWORDS : 0u;              /* T-CB-READ-GATE */

            printf("[lg1xx] DRAW[%d/2] seq=%llu WAIT=%s\n", attempt,
                   (unsigned long long)seq, res.fence_ok ? "status=0" : "超时");

            /* §40: fence BO 读回判 seq 写回（CP 是否真的执行了提交）。 */
            printf("[lg1xx] fence BO seq 写回=%llu\n",
                   (unsigned long long)lg1xx_submit_read_fence(ctx->submit,
                                                              0 /* LOONGGPU_HW_IP_GFX */));

            lg1xx_fence_destroy(f);
         }

         if (cb_full_nz < 65536 && attempt < max_attempts)
            printf("[lg1xx] §75 真丢帧 → 重提交同一 IB（attempt %d/%d）\n",
                   attempt, max_attempts);
      }
/* §49(第3轮) store-spy 读回：VBO@+0x1000 是否被 FS 写入 0x12345678。 */
      if (ctx->vbo_bo) {
         uint32_t *spy = (uint32_t *)lg1xx_bo_map(ctx->vbo_bo);
         uint32_t w0 = spy[0x1000 / 4];
         printf("[spy] VBO@+0x1000 = 0x%08x %s\n", w0,
                w0 == 0x12345678 ? "** FS EXECUTED (shader 在我们的 VM 跑了) **"
                                 : "→ 全零（shader 前端没取指）");
      }

      free(ext_ib);
   }
}

/* 单段 draw 的薄封装：读回/重提行为与历史逐字节相同（零回归入口）。 */
static void
lg1xx_emit_draw(struct lg1xx_context *ctx, unsigned prim, unsigned start,
                unsigned vertex_count)
{
   lg1xx_emit_draw_seg(ctx, prim, start, vertex_count, true);
}

/* ------------------------------------------------------------------ */
/* draw / launch (all no-ops in M0a)                                  */
/* ------------------------------------------------------------------ */

static void lg1xx_present_invalidate(struct lg1xx_context *ctx); /* T-PRESENT-DETILE-R2-CHAIN */

static void
lg1xx_draw_vbo(struct pipe_context *pctx, const struct pipe_draw_info *info,
               unsigned drawid_offset,
               const struct pipe_draw_indirect_info *indirect,
               const struct pipe_draw_start_count_bias *draws,
               unsigned num_draws)
{
   struct lg1xx_context *ctx = lg1xx_context(pctx);
   lg1xx_present_invalidate(ctx); /* T-PRESENT-DETILE-R2-CHAIN */
   const bool multidraw =
      lg1xx_multidraw_enabled(os_get_option("LG1XX_MULTIDRAW"));
   unsigned nseg = lg1xx_draw_segment_count(num_draws, multidraw);
   unsigned i;

   (void)drawid_offset;
   (void)indirect;      /* 间接绘制（indirect/indirect_params）未接线，见报告审计表 */

   /* A2: non-indexed draw. info->mode is the gallium primitive enum, which
    * coincides numerically with the GL enum for the classic prims
    * (PIPE_PRIM_TRIANGLES=4 == GL_TRIANGLES == initiator byte, §10.2);
    * vertex count is draws[0].count. The recorded vertex_elements/vertex_buffers/
    * viewport/framebuffer states are read inside lg1xx_emit_draw and fed to
    * lg1xx_state_map_apply() — draw_vbo itself scatters no slot numbers. */
 /* T-INDEXED-DRAW */
   /* T-INDEXED-DRAW (d)①：本驱动**没有 IBO 取指**（见下），索引绘制当前 =
    * 把索引序列当顶点序列画 ⇒ 顶点索引 v0 按 count（索引条数）推进 ⇒ 越界取指 T-INDEXED-DRAW
    * ⇒ PAGE_INV ⇒ 零片元（glmark2 黑屏）。默认行为：(d)② 在 emit 内把顶点数 T-INDEXED-DRAW
    * clamp 到 VBO SRD 容量（不再 fault、不再黑屏；几何仍不完整），此处给 T-INDEXED-DRAW
    * **唯一标签**的一次性告警（不静默）。`LG1XX_INDEXED_REJECT=1` = 严格档： T-INDEXED-DRAW
    * 直接不画（count=0），把「静默错值」变成「显式拒绝」。 T-INDEXED-DRAW */
   if (info->index_size) { /* T-INDEXED-DRAW */
      static bool warned_indexed = false; /* T-INDEXED-DRAW */
 /* T-INDEXED-DRAW */
      if (!warned_indexed) { /* T-INDEXED-DRAW */
         warned_indexed = true; /* T-INDEXED-DRAW */
         fprintf(stderr, "[lg1xx-reject] indexed-draw: index_size=%u count=%u " /* T-INDEXED-DRAW */
                 "-> IBO 取指未实现（按顶点序列发射 + clamp 到 VBO 容量）" /* T-INDEXED-DRAW */
                 " (T-INDEXED-DRAW)\n",
                 info->index_size, draws[0].count); /* T-INDEXED-DRAW */
      } /* T-INDEXED-DRAW */
      if (os_get_option("LG1XX_INDEXED_REJECT") && os_get_option("LG1XX_INDEXED_REJECT")[0] != '0') { /* T-INDEXED-DRAW */
         lg1xx_emit_draw(ctx, (unsigned)info->mode, draws[0].start, 0); /* T-INDEXED-DRAW */
         return; /* T-INDEXED-DRAW */
      } /* T-INDEXED-DRAW */
   } /* T-INDEXED-DRAW */

   /* 多段 + 索引绘制（glMultiDrawElements / glDrawElements + num_draws>1）：
    * 本驱动没有 IBO 取指路径（VS 侧 buffer_load_format 按 vertex id 索引 VBO
    * SRD，从不读 index buffer），历史行为 = 把索引序列当顶点序列画。多段开启时
    * 逐段发射会放大该错误，故**显式拒绝**：回落单段（draws[0]）并打唯一标签，
    * 不静默。唯一标签：`[lg1xx-reject] multidraw-indexed`。 */
   if (nseg > 1 && info->index_size) {
      if (!ctx->warned_indexed_multidraw) {
         ctx->warned_indexed_multidraw = true;
         fprintf(stderr, "[lg1xx-reject] multidraw-indexed: num_draws=%u "
                 "index_size=%u -> 只发射 draws[0]（IBO 取指未实现）\n",
                 num_draws, info->index_size);
      }
      nseg = 1;
   }

   /* 单段（默认；或门控关闭 / 索引绘制回落）：与历史逐字节相同的路径。 */
   if (nseg <= 1) {
      lg1xx_emit_draw(ctx, (unsigned)info->mode, draws[0].start, draws[0].count);
      return;
   }

   /* 多段 draw（LG1XX_MULTIDRAW=1）：按 draws[] 顺序逐段发射独立 DRAW IB。
    * 每段各自走 lg1xx_state_map_apply()，slot6/7/8 = (start, start,
    * start+count-1) —— 与 D-1 定谳的 (0,0,2)/(3,3,5) 同源（多段时第三段
    * (6,3) → 6/6/8，见 tools/isa/a3 的 test_multidraw_segments 逐槽断言）。
    * 只有末段做阻塞读回（非末段跳过，否则每段 15s×重试 的 deadline 拖死路径）。
    * count==0 的段合法且不产生片元，跳过以免把 init 默认当成绘制范围。 */
   for (i = 0; i < nseg; i++) {
      if (draws[i].count == 0)
         continue;
      lg1xx_emit_draw_seg(ctx, (unsigned)info->mode, draws[i].start,
                          draws[i].count, i + 1 == nseg);
   }
}

static void
lg1xx_draw_vertex_state(struct pipe_context *pctx,
                        struct pipe_vertex_state *state,
                        uint32_t partial_velem_mask,
                        struct pipe_draw_vertex_state_info info,
                        const struct pipe_draw_start_count_bias *draws,
                        unsigned num_draws)
{
   struct lg1xx_context *ctx = lg1xx_context(pctx);

   /* 显式拒绝，禁止静默丢弃（唯一标签：`[lg1xx-reject] draw_vertex_state`）。
    *
    * 本驱动不实现 pipe_context::draw_vertex_state（预烘焙 pipe_vertex_state 的
    * 顶点取指路径；需要「VAO 快照 → VBO SRD/format 直接映射」的接线，M0a 起
    * 一直是空函数）。当前**不可达**：核心只在 ctx->Const.HasDrawVertexState
    * （= screen->caps.draw_vertex_state，我方恒 false）为真时才经显示列表路径
    * 调用它（mesa src/mesa/vbo/vbo_save_draw.c:196/297），否则回落 draw_vbo
    * 慢路径；u_primconvert 的对应入口无调用方。但 pctx->draw_vertex_state 已
    * 安装，一旦该 cap 被置真或核心改路径，几何会被**静默**丢弃 —— 故在此
    * 每 context 打一次唯一标签，真机判据可 `grep '\[lg1xx-reject\]'`。
    *
    * 客户端路径结论（VBO=false 档不受影响）：glVertexAttribPointer 传客户端指针
    * 时，is_user_buffer 由 cso_context 内的 u_vbuf 上传成驱动缓冲
    * （u_vbuf.c:1062 `!caps.user_vertex_buffers && vb->is_user_buffer`），随后仍
    * 走 draw_vbo；glmark2 `build:use-vbo=false` 因此**不经过本函数**。 */
   if (!ctx->warned_vertex_state) {
      ctx->warned_vertex_state = true;
      fprintf(stderr, "[lg1xx-reject] draw_vertex_state: 未实现，丢弃 %u 段绘制 "
              "(mode=%u partial_velem_mask=0x%x)\n",
              num_draws, (unsigned)info.mode, partial_velem_mask);
   }

   (void)state;
   (void)draws;
}

static void
lg1xx_launch_grid(struct pipe_context *pctx, const struct pipe_grid_info *info)
{
}

/* ------------------------------------------------------------------ */
/* flush / fence                                                      */
/* ------------------------------------------------------------------ */

/* T-PRESENT-DETILE-R2-CHAIN: present 前去瓦片（默认关；未设 env 零路径可达）。
 * // T-PRESENT-DETILE-R2-CHAIN
 * 病灶：对 X/DDX 声明 LINEAR + stride=width*4，CB 按 TILED4 写（GEM_METADATA 0x601002） // T-PRESENT-DETILE-R2-CHAIN
 * ⇒ 消费者按线性读 ⇒ 上屏呈 TILED4 置换（R8 定谳）。 // T-PRESENT-DETILE-R2-CHAIN
 * 适用：仅 DRI3/PRIME 上屏（DRI3 分配期导出 BO fd 一次并复用 ⇒ 只能原地线性化）。 // T-PRESENT-DETILE-R2-CHAIN
 * 禁止组合：LG1XX_PRESENT_DETILE=1 与 LG1XX_GEM_METADATA=1（DC 也靠 metadata 去瓦片） // T-PRESENT-DETILE-R2-CHAIN
 * 以及 LG1XX_EXPORT_METADATA=1（导出面已声明 tiling ⇒ 消费者自己去瓦片）。 // T-PRESENT-DETILE-R2-CHAIN
 * 触发：仅 SCANOUT|DISPLAY_TARGET（不含 SHARED）。 // T-PRESENT-DETILE-R2-CHAIN
 * 布局同步：置 res->present_linear；transfer_map 去瓦片条件与 image SRD 的 // T-PRESENT-DETILE-R2-CHAIN
 * render-bound 位（word1 bit31 / word3 bit25）均按该标记短路；FB 绑定时清标记。 // T-PRESENT-DETILE-R2-CHAIN
 * 代价：每帧一次 fence 等待 + 全屏 CPU 读 + 全屏 CPU 写。 // T-PRESENT-DETILE-R2-CHAIN
 */ // T-PRESENT-DETILE-R2-CHAIN
/* v4: GPU 写入该 BO 后立即失效 present_linear（clear/draw 入口调用）。 */ // T-PRESENT-DETILE-R2-CHAIN
static void /* T-PRESENT-DETILE-R2-CHAIN */
lg1xx_present_invalidate(struct lg1xx_context *ctx) /* T-PRESENT-DETILE-R2-CHAIN */
{ /* T-PRESENT-DETILE-R2-CHAIN */
   struct lg1xx_resource *r; /* T-PRESENT-DETILE-R2-CHAIN */
   if (!ctx->framebuffer.nr_cbufs || !ctx->framebuffer.cbufs[0].texture) /* T-PRESENT-DETILE-R2-CHAIN */
      return; /* T-PRESENT-DETILE-R2-CHAIN */
   r = lg1xx_resource(ctx->framebuffer.cbufs[0].texture); /* T-PRESENT-DETILE-R2-CHAIN */
   if (r) /* T-PRESENT-DETILE-R2-CHAIN */
      r->present_linear = false; /* T-PRESENT-DETILE-R2-CHAIN */
} /* T-PRESENT-DETILE-R2-CHAIN */

/* T-WAIT-FENCE-SEQ: 去瓦片前按 GPU 侧 seq 严格确认完成（默认关；防"超时/被打断也当成功"竞态）。 */ /* T-WAIT-FENCE-SEQ */
static int /* T-WAIT-FENCE-SEQ */
lg1xx_wait_fence_seq_enabled(void) /* T-WAIT-FENCE-SEQ */
{ /* T-WAIT-FENCE-SEQ */
   const char *v = os_get_option("LG1XX_WAIT_FENCE_SEQ"); /* T-WAIT-FENCE-SEQ */
   return v && v[0] && v[0] != '0'; /* T-WAIT-FENCE-SEQ */
} /* T-WAIT-FENCE-SEQ */

/* GOV-0457: 三态 env 解析（**默认开**族专用）：只有整串等于 `0` / `off` / `no` /
 * `false`（大小写不敏感）才算"关"；未设、空串、`1`、`on`、其它值一律"开"。
 * 与既有的 `ev[0] != '0'` 惯例的差别：多认 `off`/`no`/`false`，且**未设 = 开**
 * （既有惯例未设 = 关）。只用于本补丁新增的两个门。 */
static bool /* T-PRESENT-DETILE-AUTO */
lg1xx_present_env_off(const char *ev) /* T-PRESENT-DETILE-AUTO */
{ /* T-PRESENT-DETILE-AUTO */
   if (!ev || !ev[0]) /* T-PRESENT-DETILE-AUTO */
      return false; /* T-PRESENT-DETILE-AUTO */
   if (ev[0] == '0' && !ev[1]) /* T-PRESENT-DETILE-AUTO */
      return true; /* T-PRESENT-DETILE-AUTO */
   if ((ev[0] | 0x20) == 'o' && (ev[1] | 0x20) == 'f' && (ev[2] | 0x20) == 'f' && /* T-PRESENT-DETILE-AUTO */
       !ev[3]) /* T-PRESENT-DETILE-AUTO */
      return true; /* T-PRESENT-DETILE-AUTO */
   if ((ev[0] | 0x20) == 'n' && (ev[1] | 0x20) == 'o' && !ev[2]) /* T-PRESENT-DETILE-AUTO */
      return true; /* T-PRESENT-DETILE-AUTO */
   if ((ev[0] | 0x20) == 'f' && (ev[1] | 0x20) == 'a' && (ev[2] | 0x20) == 'l' && /* T-PRESENT-DETILE-AUTO */
       (ev[3] | 0x20) == 's' && (ev[4] | 0x20) == 'e' && !ev[5]) /* T-PRESENT-DETILE-AUTO */
      return true; /* T-PRESENT-DETILE-AUTO */
   return false; /* T-PRESENT-DETILE-AUTO */
} /* T-PRESENT-DETILE-AUTO */

static bool /* T-PRESENT-DETILE-R2-CHAIN */
lg1xx_present_detile_enabled(void) /* T-PRESENT-DETILE-R2-CHAIN */
{ /* T-PRESENT-DETILE-R2-CHAIN */
   /* GOV-0457: **默认开** —— "要不要去瓦"由面的实际布局/绑定决定（下方 bind 门 +
    * lg1xx_present_detile_skip_linear()），不再要求用户先设 env 才生效。
    * 显式 `0`/`off`/`no`/`false` ⇒ 关：早退点与今天**同一处**（见下方
    * `if (!lg1xx_present_detile_enabled())`），⇒ 关断时与今天**逐字节相同**。 */
   return !lg1xx_present_env_off(os_get_option("LG1XX_PRESENT_DETILE")); /* T-PRESENT-DETILE-AUTO */
} /* T-PRESENT-DETILE-R2-CHAIN */

/* 源 pitch（元素）：PAD_256 或 SRD_PITCH_ALIGN 任一为真 ⇒ align(width,256)， // T-PRESENT-DETILE-R2-CHAIN
 * 与链内 lg1xx_image_srd_pitch() 同口径。 */ // T-PRESENT-DETILE-R2-CHAIN
static uint32_t /* T-PRESENT-DETILE-R2-CHAIN */
lg1xx_present_src_pitch_el(unsigned width, uint32_t stride_bytes) /* T-PITCH-UNIFY */
{ /* T-PRESENT-DETILE-R2-CHAIN */
   /* T-PITCH-UNIFY: 默认（开）⇒ 与 DRAW#2 slot38 / 清屏 slot38 / BO stride 同一权威：
    * 真实 stride 优先，否则 image_srd_pitch 口径。这是修正"分带错位花屏"的正式行为。 */
   if (lg1xx_pitch_unify_enabled()) /* T-PITCH-UNIFY */
      return lg1xx_pitch_uni_el(width, stride_bytes); /* T-PITCH-UNIFY */
   { /* T-PRESENT-DETILE-R2-CHAIN */
   const char *pad = os_get_option("LG1XX_PAD_256"); /* T-PRESENT-DETILE-R2-CHAIN */
   const char *srd = os_get_option("LG1XX_SRD_PITCH_ALIGN"); /* T-PRESENT-DETILE-R2-CHAIN */
   uint32_t pe = width & 0x3fffu; /* T-PRESENT-DETILE-R2-CHAIN */
   /* v3/P3-2: 与消费者导出口径同源（lg1xx_pad256_stride 只认 PAD_256）。 */ /* T-PRESENT-DETILE-R2-CHAIN */
   if (pad && pad[0] && pad[0] != '0') /* T-PRESENT-DETILE-R2-CHAIN */
      pe = (pe + 255u) & ~255u; /* T-PRESENT-DETILE-R2-CHAIN */
   /* SRD_PITCH_ALIGN 单独开会使 SRD pitch 与 CB/导出 stride 脱钩；开一次告警。 */ /* T-PRESENT-DETILE-R2-CHAIN */
   if (srd && srd[0] && srd[0] != '0') { /* T-PRESENT-DETILE-R2-CHAIN */
      static bool warned_srd = false; /* T-PRESENT-DETILE-R2-CHAIN */
      if (!warned_srd) { /* T-PRESENT-DETILE-R2-CHAIN */
         warned_srd = true; /* T-PRESENT-DETILE-R2-CHAIN */
         fprintf(stderr, "[lg1xx-present-detile] LG1XX_SRD_PITCH_ALIGN set;" /* T-PRESENT-DETILE-R2-CHAIN */
                 " SRD pitch decouples from CB/export stride; write-back follows PAD_256\n"); /* T-PRESENT-DETILE-R2-CHAIN */
      } /* T-PRESENT-DETILE-R2-CHAIN */
   } /* T-PRESENT-DETILE-R2-CHAIN */
   return pe; /* T-PRESENT-DETILE-R2-CHAIN */
   } /* T-PITCH-UNIFY */
} /* T-PRESENT-DETILE-R2-CHAIN */

/* T-PRESENT-DETILE-ONCE → GOV-0457「布局驱动幂等」，**默认开**：
 * present 去瓦的幂等早退。曾经的问题（本块的原始记录，保留为病史）：
 *   `lg1xx_flush` 每次 present 会调用本函数两次 ⇒ entry#1 `linear=0` → DETILE，
 *   entry#2 `linear=1` → **DETILE**（重复！）；第二次把**已线性化**的像素再按 TILED4
 *   读一遍 ⇒ 精确产生 `x_source = 4*(x_display mod 256)`（square ncomp=4@周期 256、
 *   vbar ncomp=3）—— 即真机看到的**横向 4 段、周期 256 的横纹**。
 *
 * GOV-0457 的改法（选项乙：**纯布局驱动**）：幂等早退**不再依赖第二个 env**，
 * 判据就是面的实际布局标志 `res->present_linear`（`lg1xx_screen.h:55`
 * 「BO 已被 present 线性化」）：
 *   · 置位点 = 本文件去瓦成功处 `:4412`（紧随 `:4413 set_layout(LINEAR)`）；
 *   · 失效点 = `lg1xx_present_invalidate()`（draw/clear 入口，`:4085-4094`）
 *     与 FB 绑定 `:6499`（「将按 TILED 重写」）⇒ **下一帧照旧去瓦**，
 *     只有「同一 present 内、自上次 GPU 写入以来已线性化」的那一次被跳过。
 * ⇒ 与真机 S1 臂（`PRESENT_DETILE=1`+`PRESENT_DETILE_ONCE=1`，逐像素精确）**同一判据、
 *   同一行为**，但默认即生效、无需任何 env。
 *
 * `LG1XX_PRESENT_DETILE_ONCE` 保留为**单向诊断逃逸**：显式 `0`/`off`/`no`/`false`
 * ⇒ 关掉幂等早退（复现旧 S3 缺陷，供 A/B）；未设/其余值 ⇒ 早退生效。
 * ⛔ 它**不是**打开本功能的第二把锁（旧结构下"只开 ONCE"因 `!enabled()` 先早退而是空臂）。 */
static bool /* T-PRESENT-DETILE-ONCE T-PRESENT-DETILE-AUTO */
lg1xx_present_detile_once(void) /* T-PRESENT-DETILE-ONCE */
{ /* T-PRESENT-DETILE-ONCE */
   return !lg1xx_present_env_off(os_get_option("LG1XX_PRESENT_DETILE_ONCE")); /* T-PRESENT-DETILE-AUTO */
} /* T-PRESENT-DETILE-ONCE */

/* GOV-0457: 幂等早退 = **纯布局驱动**。判据 = `res->present_linear`
 * （`lg1xx_screen.h:55`；置位 `:4412`，失效 `:4093` 与 `:6499`）。
 * 未显式关 `LG1XX_PRESENT_DETILE_ONCE` 时生效。 */
static bool /* T-PRESENT-DETILE-AUTO */
lg1xx_present_detile_skip_linear(const struct lg1xx_resource *res) /* T-PRESENT-DETILE-AUTO */
{ /* T-PRESENT-DETILE-AUTO */
   return res->present_linear && lg1xx_present_detile_once(); /* T-PRESENT-DETILE-AUTO */
} /* T-PRESENT-DETILE-AUTO */
/* T-PRESENT-DETILE-ONCE: 入口计数，**仅 `LG1XX_TRACE=1` 时自增/打印**（默认关 ⇒ 零输出、
 * 零语义、零发射包变化）。可数判据：同一 present 内 `detile_seq` 只应递增 1 次。 */
static unsigned lg1xx_present_detile_seq; /* T-PRESENT-DETILE-ONCE */

/* T-DUMP-CB（`LG1XX_DUMP_CB=<path>`，默认未设 = 零行为）：**窗口 RT 的原始 CB 落盘点**。
 * 回答"写侧到底是瓦片还是线性"——`LG1XX_DUMP_TEX` 只在 `transfer_unmap(PIPE_MAP_WRITE)`
 * 与 `texture_subdata` 上落盘，**窗口 RT 不走这两条**（席位 `a014fb32` 只读核实）。
 *
 * 时机：`lg1xx_flush` → `lg1xx_present_detile_surface()` **最入口**（在 LCB/元数据/
 *       `LG1XX_PRESENT_DETILE` 等一切早退**之前**）⇒ A 臂（不设 D）与 C 臂
 *       （`PRESENT_LINEAR_CB=1`）都能落，且必然在**任何 CPU 去瓦之前**。
 * 形状：追加、**header-free 整块 raw**（字节数 = `stride*h`；800×800/pitch 4096 ⇒
 *       3,276,800 B），可直接 `dd bs=3276800 skip=k count=1` 切片。
 * 预算：`LG1XX_DUMP_CB_N`（默认 4，上限 64）= 本进程最多落 n 块（防 GB 级文件）。
 * 可数：每次落盘向 stderr 打一行 `[dump-cb] seq=… off=… bytes=… sha256=…`（仅门开时）。
 * 与 `LG1XX_DUMP_TEX` **分文件、可并存、语义独立**（本门不复用其文本头+前 N dword 形态，
 * 也不改 `lg1xx_tex_dump_bytes` 的签名——`tools/isa/texdump/test_texdump.c` 以 7 参形式
 * 直接调用它）。 */
static void lg1xx_dump_cb_raw(struct lg1xx_context *ctx); /* T-DUMP-CB */

static bool /* T-PRESENT-DETILE-R2-CHAIN */
lg1xx_present_detile_surface(struct lg1xx_context *ctx) /* T-PRESENT-DETILE-R2-CHAIN */
{ /* T-PRESENT-DETILE-R2-CHAIN */
   struct pipe_resource *pres; /* T-PRESENT-DETILE-R2-CHAIN */
   struct lg1xx_resource *res; /* T-PRESENT-DETILE-R2-CHAIN */
   struct lg1xx_fence *f; /* T-PRESENT-DETILE-R2-CHAIN */
   unsigned w, h, x, y; /* T-PRESENT-DETILE-R2-CHAIN */
   uint32_t pitch_el, P; /* T-PRESENT-DETILE-R2-CHAIN */
   uint64_t bytes, a; /* T-PRESENT-DETILE-R2-CHAIN */
   uint8_t *src, *tmp, *d; /* T-PRESENT-DETILE-R2-CHAIN */
   const uint8_t *s; /* T-PRESENT-DETILE-R2-CHAIN */

   /* T-DUMP-CB: 在一切早退与**任何 CPU 去瓦之前**落一份原始 CB/RT（默认关 ⇒ 立即返回、
    * 不 map、不分配、不写一个字节）。放在函数最顶部是刻意的：A 臂不设 PRESENT_DETILE、
    * C 臂设 PRESENT_LINEAR_CB —— 两者都会在下面的 env/LCB 早退处返回，落点若在其后就永远
    * 落不到。 */
   lg1xx_dump_cb_raw(ctx); /* T-DUMP-CB */

   /* T-STRIDE-TRUTH: 入口**无条件**诊断一行（不依赖 TRACE / detile 开关 / cbuf 是否存在）。
    * T-STRIDE-TRUTH: imported = 记录的 res->stride（FD 导入即 handle->stride）;
    * T-STRIDE-TRUTH: assumed = pad256 假设值; cb_pitch/export/pitch_el = 当前模式实际采用值。 */
   { /* T-STRIDE-TRUTH */
      const bool st = os_get_option("LG1XX_STRIDE_TRUTH") != NULL; /* T-STRIDE-TRUTH */
      struct pipe_resource *p0 = (ctx->framebuffer.nr_cbufs && /* T-STRIDE-TRUTH */
                                  ctx->framebuffer.cbufs[0].texture) /* T-STRIDE-TRUTH */
                                    ? ctx->framebuffer.cbufs[0].texture : NULL; /* T-STRIDE-TRUTH */
      struct lg1xx_resource *r0 = p0 ? lg1xx_resource(p0) : NULL; /* T-STRIDE-TRUTH */
      uint32_t assumed = p0 ? lg1xx_pad256_stride(p0->format, p0->width0) : 0u; /* T-STRIDE-TRUTH */
      uint32_t real = r0 ? r0->stride : 0u; /* T-STRIDE-TRUTH */
      uint32_t used = (st && real) ? real : assumed; /* T-STRIDE-TRUTH */
      /* T-PITCH-UNIFY: 诊断行报告**统一权威**实际采用的行距（不再是 PAD_256 假设）。 */
      uint32_t uni = p0 ? lg1xx_pitch_uni_el(p0->width0, real) : 0u; /* T-PITCH-UNIFY */
      fprintf(stderr, "[dbg-present] imported=%u assumed=%u cb_pitch=%u export=%u " /* T-STRIDE-TRUTH */
              "pitch_el=%u linear=%d\n", /* T-STRIDE-TRUTH */
              real, assumed, used, used, /* T-STRIDE-TRUTH */
              (st && real) ? (real / 4u) : uni, /* T-STRIDE-TRUTH T-PITCH-UNIFY */
              (r0 && r0->present_linear) ? 1 : 0); /* T-STRIDE-TRUTH */
   } /* T-STRIDE-TRUTH */
   /* T-PRESENT-DETILE-ONCE: 入口可数 trace（仅 TRACE=1 时自增/输出；默认关 ⇒ 零输出、
    * 零语义、零发射包变化）。判据：同一 present 内本行应只出现一次，且门开时第二次
    * 入口的 `gate=1 linear=1` 后面**不应**再跟 `DETILE w=…`。 */
   if (debug_get_bool_option("LG1XX_TRACE", false)) { /* T-PRESENT-DETILE-ONCE */
      struct pipe_resource *p1 = (ctx->framebuffer.nr_cbufs && /* T-PRESENT-DETILE-ONCE */
                                  ctx->framebuffer.cbufs[0].texture) /* T-PRESENT-DETILE-ONCE */
                                     ? ctx->framebuffer.cbufs[0].texture : NULL; /* T-PRESENT-DETILE-ONCE */
      struct lg1xx_resource *r1 = p1 ? lg1xx_resource(p1) : NULL; /* T-PRESENT-DETILE-ONCE */
      lg1xx_present_detile_seq++; /* T-PRESENT-DETILE-ONCE */
      fprintf(stderr, "[dbg-present] detile_seq=%u enter linear=%d gate=%d\n", /* T-PRESENT-DETILE-ONCE */
              lg1xx_present_detile_seq, /* T-PRESENT-DETILE-ONCE */
              (r1 && r1->present_linear) ? 1 : 0, /* T-PRESENT-DETILE-ONCE */
              lg1xx_present_detile_once() ? 1 : 0); /* T-PRESENT-DETILE-ONCE */
   } /* T-PRESENT-DETILE-ONCE */
   /* T-STRIDE-TRUTH: LCB 与 DETILE 互斥 —— LCB 时**强制跳过** detile（h6-review 建议④）。 */
   /* T-PRESENT-DETILE-STRIDE-TRUTH: GEM_METADATA 与 PRESENT_DETILE 互斥（DC 也靠 metadata 去瓦片，
    * T-PRESENT-DETILE-STRIDE-TRUTH: 二者同开 = 双重去瓦片）——由告警升级为**强制跳过**，与 LCB 同款。 */
   if (os_get_option("LG1XX_GEM_METADATA") || /* EXPMETA */
       lg1xx_export_metadata_enabled()) { /* T-PRESENT-DETILE-STRIDE-TRUTH EXPMETA */
      static bool warned_meta; /* T-PRESENT-DETILE-STRIDE-TRUTH */
      if (!warned_meta) { /* T-PRESENT-DETILE-STRIDE-TRUTH */
         warned_meta = true; /* T-PRESENT-DETILE-STRIDE-TRUTH */
         fprintf(stderr, "[lg1xx-warn] GEM_METADATA/EXPORT_TILING on -> skip present detile\n"); /* T-PRESENT-DETILE-STRIDE-TRUTH EXPMETA PORT-META */
      } /* T-PRESENT-DETILE-STRIDE-TRUTH */
      return false; /* T-PRESENT-DETILE-STRIDE-TRUTH */
   } /* T-PRESENT-DETILE-STRIDE-TRUTH */
   if (os_get_option("LG1XX_PRESENT_LINEAR_CB")) { /* T-STRIDE-TRUTH */
      static bool warned_skip; /* T-STRIDE-TRUTH */
      if (!warned_skip) { /* T-STRIDE-TRUTH */
         warned_skip = true; /* T-STRIDE-TRUTH */
         fprintf(stderr, "[lg1xx-warn] PRESENT_LINEAR_CB on -> skip present detile\n"); /* T-STRIDE-TRUTH */
      } /* T-STRIDE-TRUTH */
      return false; /* T-STRIDE-TRUTH */
   } /* T-STRIDE-TRUTH */
   if (!lg1xx_present_detile_enabled()) { /* T-PRESENT-DETILE-DIAG */
      if (debug_get_bool_option("LG1XX_TRACE", false)) /* T-PRESENT-DETILE-DIAG */
         fprintf(stderr, "[dbg-present] skip: env off\n"); /* T-PRESENT-DETILE-DIAG */
      return false; /* T-PRESENT-DETILE-R2-CHAIN */
   } /* T-PRESENT-DETILE-DIAG */
   if (!ctx->framebuffer.nr_cbufs || !ctx->framebuffer.cbufs[0].texture) { /* T-PRESENT-DETILE-DIAG */
      if (debug_get_bool_option("LG1XX_TRACE", false)) /* T-PRESENT-DETILE-DIAG */
         fprintf(stderr, "[dbg-present] skip: no cbuf\n"); /* T-PRESENT-DETILE-DIAG */
      return false; /* T-PRESENT-DETILE-R2-CHAIN */
   } /* T-PRESENT-DETILE-DIAG */
   pres = ctx->framebuffer.cbufs[0].texture; /* T-PRESENT-DETILE-R2-CHAIN */
   { /* T-PRESENT-DETILE-DIAG: 诊断 + 可选绕过 bind 门 */
      const char *b_ev = os_get_option("LG1XX_PRESENT_DETILE_BIND"); /* T-PRESENT-DETILE-DIAG */
      const bool bypass = b_ev && b_ev[0] && b_ev[0] != '0'; /* T-PRESENT-DETILE-DIAG */
      if (!bypass && !(pres->bind & (PIPE_BIND_SCANOUT | PIPE_BIND_DISPLAY_TARGET))) { /* T-PRESENT-DETILE-DIAG */
         if (debug_get_bool_option("LG1XX_TRACE", false)) /* T-PRESENT-DETILE-DIAG */
            fprintf(stderr, "[dbg-present] skip: bind=0x%x lacks SCANOUT|DISPLAY_TARGET\n", /* T-PRESENT-DETILE-DIAG */
                    pres->bind); /* T-PRESENT-DETILE-DIAG */
         return false; /* T-PRESENT-DETILE-R2-CHAIN */
      } /* T-PRESENT-DETILE-DIAG */
   } /* T-PRESENT-DETILE-DIAG */
   res = lg1xx_resource(pres); /* T-PRESENT-DETILE-R2-CHAIN */
   if (!res || !res->bo) /* T-PRESENT-DETILE-R2-CHAIN */
      return false; /* T-PRESENT-DETILE-R2-CHAIN */
   /* v4（**已被 GOV-0457 取代，保留为病史**）：当时取消了幂等早退，理由是"GPU 每帧重写
    * 该 BO，若跳过则后续帧上屏为 TILED4 置换"；该理由**只在"失效点不齐备"时成立** ——
    * 实测失效点齐备（draw/clear 入口 + FB 绑定都会清 `present_linear`）⇒ 幂等早退只跳过
    * 同一 present 内重复的那一次，不会影响后续帧。 // T-PRESENT-DETILE-R2-CHAIN */
   /* GOV-0457: 幂等早退 = 纯布局驱动（判据见 lg1xx_present_detile_skip_linear 的定义
    * 与 T-PRESENT-DETILE-ONCE 病史块）。默认生效；只有显式关
    * `LG1XX_PRESENT_DETILE_ONCE=0/off` 时才恢复"对已线性面再去一次瓦"。 */
   if (lg1xx_present_detile_skip_linear(res)) { /* T-PRESENT-DETILE-AUTO */
      if (debug_get_bool_option("LG1XX_TRACE", false)) /* T-PRESENT-DETILE-ONCE */
         fprintf(stderr, "[dbg-present] DETILE skip: already linear " /* T-PRESENT-DETILE-ONCE */
                 "(seq=%u)\n", lg1xx_present_detile_seq); /* T-PRESENT-DETILE-ONCE */
      return false; /* T-PRESENT-DETILE-ONCE */
   } /* T-PRESENT-DETILE-ONCE */
   if (util_format_get_blocksize(pres->format) != 4) /* T-PRESENT-DETILE-R2-CHAIN */
      return false; /* T-PRESENT-DETILE-R2-CHAIN */
   w = pres->width0; /* T-PRESENT-DETILE-R2-CHAIN */
   h = pres->height0; /* T-PRESENT-DETILE-R2-CHAIN */
   if (!w || !h || (w & 3u) || (h & 3u)) /* T-PRESENT-DETILE-R2-CHAIN */
      return false; /* T-PRESENT-DETILE-R2-CHAIN */
   /* T-STRIDE-TRUTH: 行距单一真值 = res->stride（不再用 lg1xx_present_src_pitch_el 假设）。 */
   /* T-PITCH-UNIFY: 统一权威 —— 真实 stride 优先，否则 image_srd_pitch 口径；
    * `LG1XX_STRIDE_TRUTH` 保留为其别名（开 = 同一行为）。 */
   pitch_el = (lg1xx_pitch_unify_enabled() || os_get_option("LG1XX_STRIDE_TRUTH")) /* T-PITCH-UNIFY */
                 ? lg1xx_pitch_uni_el(w, res->stride) /* T-PITCH-UNIFY */
                 : lg1xx_present_src_pitch_el(w, res->stride); /* T-PITCH-UNIFY */
   /* R4（审计 pitch-pow2/RESULT.md）：`res->stride == 0`（导入面无 stride）时，
    * `lg1xx_pitch_uni_el(w, 0)` 会回退到 next_pow2 口径（1920⇒2048）而 BO 可能是内核口径
    * （7680）⇒ 门开时改用 `lg1xx_pad256_stride()`（同一门控内核规则）。 */
   if (lg1xx_stride_kernel_align() && !res->stride && pres->format) { /* T-STRIDE-KERNEL R4 */
      unsigned bs4 = util_format_get_blocksize(pres->format); /* T-STRIDE-KERNEL R4 */
      if (bs4) /* T-STRIDE-KERNEL R4 */
         pitch_el = lg1xx_pad256_stride(pres->format, w) / bs4; /* T-STRIDE-KERNEL R4 */
   } /* T-STRIDE-KERNEL R4 */
   P = 16u * pitch_el; /* T-PRESENT-DETILE-R2-CHAIN */
   bytes = (uint64_t)pitch_el * 4u * (uint64_t)h; /* T-PRESENT-DETILE-R2-CHAIN: 与消费者同 stride（PAD 时为 padded 尺寸） */
   /* T-PITCH-UNIFY 守卫①: 旧式边界检查拿 **CPU 自己的 P** 与 BO 比 ⇒ P 偏小时恒过（花屏主因之一）。
    * 现在 P 已与 GPU slot38 同源；再把"P 与真实 stride 脱钩"显式判死（fail-closed）。 */
   if (lg1xx_pitch_unify_enabled() && res->stride &&       /* T-PITCH-UNIFY */
       pitch_el * 4u != res->stride) {                     /* T-PITCH-UNIFY */
      static bool warned_pu;                               /* T-PITCH-UNIFY */
      if (!warned_pu) {                                    /* T-PITCH-UNIFY */
         warned_pu = true;                                 /* T-PITCH-UNIFY */
         fprintf(stderr, "[lg1xx-reject] pitch-unify: pitch_el*4=%u != res->stride=%u " /* T-PITCH-UNIFY */
                 "-> skip detile (fail-closed)\n", pitch_el * 4u, res->stride); /* T-PITCH-UNIFY */
      }                                                    /* T-PITCH-UNIFY */
      return false;                                        /* T-PITCH-UNIFY */
   }                                                       /* T-PITCH-UNIFY */
   if ((uint64_t)P * (uint64_t)(h >> 2) > lg1xx_bo_size(res->bo)) { /* T-PRESENT-DETILE-DIAG */
      if (debug_get_bool_option("LG1XX_TRACE", false)) /* T-PRESENT-DETILE-DIAG */
         fprintf(stderr, "[dbg-present] skip: need=%llu bo=%llu\n", /* T-PRESENT-DETILE-DIAG */
                 (unsigned long long)((uint64_t)P * (uint64_t)(h >> 2)), /* T-PRESENT-DETILE-DIAG */
                 (unsigned long long)lg1xx_bo_size(res->bo)); /* T-PRESENT-DETILE-DIAG */
      return false; /* T-PRESENT-DETILE-R2-CHAIN */
   } /* T-PRESENT-DETILE-DIAG */
   if (ctx->present_detile_bytes < bytes) { /* T-PRESENT-DETILE-R2-CHAIN */
      free(ctx->present_detile); /* T-PRESENT-DETILE-R2-CHAIN */
      ctx->present_detile = malloc((size_t)bytes); /* T-PRESENT-DETILE-R2-CHAIN */
      ctx->present_detile_bytes = ctx->present_detile ? bytes : 0; /* T-PRESENT-DETILE-R2-CHAIN */
   } /* T-PRESENT-DETILE-R2-CHAIN */
   tmp = (uint8_t *)ctx->present_detile; /* T-PRESENT-DETILE-R2-CHAIN */
   if (!tmp) /* T-PRESENT-DETILE-R2-CHAIN */
      return false; /* T-PRESENT-DETILE-R2-CHAIN */
   src = (uint8_t *)lg1xx_bo_map(res->bo); /* T-PRESENT-DETILE-R2-CHAIN */
   if (src == MAP_FAILED) /* T-PRESENT-DETILE-R2-CHAIN */
      return false; /* T-PRESENT-DETILE-R2-CHAIN */

   lg1xx_bo_wait_idle(res->bo, os_time_get_nano() + 3000000000ull); /* T-PRESENT-DETILE-R2-CHAIN */
   if (ctx->last_seq) /* T-PRESENT-DETILE-R2-CHAIN */
      f = lg1xx_fence_create(ctx->ctx, ctx->last_seq); /* T-PRESENT-DETILE-R2-CHAIN */
   else /* T-PRESENT-DETILE-R2-CHAIN */
      f = lg1xx_winsys_last_submit_fence(lg1xx_bo_winsys(res->bo)); /* T-PRESENT-DETILE-R2-CHAIN */
   if (f) { /* T-PRESENT-DETILE-R2-CHAIN */
      lg1xx_fence_wait(f, os_time_get_nano() + 3000000000ull); /* T-PRESENT-DETILE-R2-CHAIN */
      lg1xx_fence_destroy(f); /* T-PRESENT-DETILE-R2-CHAIN */
   } /* T-PRESENT-DETILE-R2-CHAIN */
   if (lg1xx_wait_fence_seq_enabled() && ctx->submit && ctx->last_seq) { /* T-WAIT-FENCE-SEQ */
      uint64_t want = ctx->last_seq; /* T-WAIT-FENCE-SEQ */
      uint64_t deadline = os_time_get_nano() + 3000000000ull; /* T-WAIT-FENCE-SEQ */
      for (;;) { /* T-WAIT-FENCE-SEQ */
         uint64_t got = lg1xx_submit_read_fence(ctx->submit, LOONGGPU_HW_IP_GFX); /* T-WAIT-FENCE-SEQ */
         if (got >= want) /* T-WAIT-FENCE-SEQ */
            break; /* T-WAIT-FENCE-SEQ */
         if (os_time_get_nano() >= deadline) { /* T-WAIT-FENCE-SEQ */
            fprintf(stderr, "[lg1xx] T-WAIT-FENCE-SEQ: timeout want=%llu got=%llu\n", /* T-WAIT-FENCE-SEQ */
                    (unsigned long long)want, (unsigned long long)got); /* T-WAIT-FENCE-SEQ */
            break; /* T-WAIT-FENCE-SEQ */
         } /* T-WAIT-FENCE-SEQ */
         usleep(50); /* T-WAIT-FENCE-SEQ */
      } /* T-WAIT-FENCE-SEQ */
   } /* T-WAIT-FENCE-SEQ */
   __builtin_loongarch_dbar(0); /* T-PRESENT-DETILE-R2-CHAIN */
   msync(src, (size_t)lg1xx_bo_size(res->bo), MS_SYNC | MS_INVALIDATE); /* T-PRESENT-DETILE-R2-CHAIN */

   s = (const uint8_t *)src; /* T-PRESENT-DETILE-R2-CHAIN */
   d = tmp; /* T-PRESENT-DETILE-R2-CHAIN */
   for (y = 0; y < h; y++) { /* T-PRESENT-DETILE-R2-CHAIN */
      for (x = 0; x < w; x++) { /* T-PRESENT-DETILE-R2-CHAIN */
         a = lg1xx_tile_addr(x, y, P, false); /* T-TILE-PERM-SWAP: 置换序（默认=原式，与 lsx 同序） */
         memcpy(d + (uint64_t)y * pitch_el * 4u + (uint64_t)x * 4u, s + a, 4); /* T-PRESENT-DETILE-R2-CHAIN: 消费者 stride */
      } /* T-PRESENT-DETILE-R2-CHAIN */
   } /* T-PRESENT-DETILE-R2-CHAIN */
   /* v3/P3-3: 只写可见列（w*4），不把未初始化的 [w,pitch_el) padding 落进 BO。 */ /* T-PRESENT-DETILE-R2-CHAIN */
   for (y = 0; y < h; y++) /* T-PRESENT-DETILE-R2-CHAIN */
      memcpy(src + (uint64_t)y * pitch_el * 4u, d + (uint64_t)y * pitch_el * 4u, /* T-PRESENT-DETILE-R2-CHAIN */
             (size_t)w * 4u); /* T-PRESENT-DETILE-R2-CHAIN */
   __builtin_loongarch_dbar(0); /* T-PRESENT-DETILE-R2-CHAIN */
   if (debug_get_bool_option("LG1XX_TRACE", false)) /* T-PRESENT-DETILE-DIAG */
      fprintf(stderr, "[dbg-present] DETILE w=%u h=%u pitch_el=%u bytes=%llu bind=0x%x\n", /* T-PRESENT-DETILE-DIAG */
              w, h, pitch_el, (unsigned long long)bytes, pres->bind); /* T-PRESENT-DETILE-DIAG */
   /* T-PRESENT-DETILE-STRIDE-TRUTH: 回读/写回行距单一真值的不变式自检 —— 线性化写回用的是
    * T-PRESENT-DETILE-STRIDE-TRUTH: `pitch_el*4`，transfer_map 回读用的必须同值
    * T-PRESENT-DETILE-STRIDE-TRUTH: （TRUTH=res->stride，否则 lg1xx_pad256_stride）。
    * T-PRESENT-DETILE-STRIDE-TRUTH: 旧 T-PRESENT-DETILE-R2-STRIDE-FIX 的「紧凑 w*4」分支已于
    * T-PRESENT-DETILE-STRIDE-TRUTH: candidate#8 撤回（见该补丁 .SUPERSEDED.md），当前链不存在；
    * T-PRESENT-DETILE-STRIDE-TRUTH: 此处把它做成显式不变式，防未来编辑再次引入 4096/3200 错位。 */
   { /* T-PRESENT-DETILE-STRIDE-TRUTH */
      uint32_t wb = pitch_el * 4u; /* T-PRESENT-DETILE-STRIDE-TRUTH */
      /* T-PITCH-UNIFY 守卫②: 旧式 cons 也由 PAD_256 假设导出 ⇒ wb==cons 永真（瞎的）。
       * 现在先比 **真实 stride**（可检出），再比分配口径（兜底）。 */
      uint32_t real = res->stride; /* T-PITCH-UNIFY */
      uint32_t cons = (os_get_option("LG1XX_STRIDE_TRUTH") && res->stride) /* T-PRESENT-DETILE-STRIDE-TRUTH */
                        ? res->stride : lg1xx_pad256_stride(pres->format, w); /* T-PRESENT-DETILE-STRIDE-TRUTH */
      if (lg1xx_pitch_unify_enabled() && real && wb != real) {              /* T-PITCH-UNIFY */
         static bool warned_real;                                           /* T-PITCH-UNIFY */
         if (!warned_real) {                                                /* T-PITCH-UNIFY */
            warned_real = true;                                             /* T-PITCH-UNIFY */
            fprintf(stderr, "[lg1xx-reject] pitch-unify: write-back pitch=%u != " /* T-PITCH-UNIFY */
                    "real BO stride=%u (自检②: 与 res->stride 脱钩)\n", wb, real); /* T-PITCH-UNIFY */
         }                                                                  /* T-PITCH-UNIFY */
      }                                                                     /* T-PITCH-UNIFY */
      if (wb != cons) { /* T-PRESENT-DETILE-STRIDE-TRUTH */
         static bool warned_wb; /* T-PRESENT-DETILE-STRIDE-TRUTH */
         if (!warned_wb) { /* T-PRESENT-DETILE-STRIDE-TRUTH */
            warned_wb = true; /* T-PRESENT-DETILE-STRIDE-TRUTH */
            fprintf(stderr, "[lg1xx-warn] present linearize write-back pitch=%u != " /* T-PRESENT-DETILE-STRIDE-TRUTH */
                    "readback stride=%u (PAD_256/STRIDE_TRUTH 组合错位)\n", wb, cons); /* T-PRESENT-DETILE-STRIDE-TRUTH */
         } /* T-PRESENT-DETILE-STRIDE-TRUTH */
      } /* T-PRESENT-DETILE-STRIDE-TRUTH */
   } /* T-PRESENT-DETILE-STRIDE-TRUTH */
   res->present_linear = true; /* T-PRESENT-DETILE-R2-CHAIN */
   lg1xx_resource_set_layout(res, LG1XX_SURF_MODE_LINEAR); /* SRD-ALIGN: BO 已线性化 */
   return true; /* T-PRESENT-DETILE-R2-CHAIN */
} /* T-PRESENT-DETILE-R2-CHAIN */

static void
lg1xx_flush(struct pipe_context *pctx, struct pipe_fence_handle **fence,
            unsigned flags)
{
   struct lg1xx_context *ctx = lg1xx_context(pctx);

   /* T-PRESENT-DETILE-R2-CHAIN: detile 先于 fence 创建（fence 覆盖 CPU 线性化）。 */
   (void)lg1xx_present_detile_surface(ctx); /* T-PRESENT-DETILE-R2-CHAIN */

   lg1xx_context_maybe_dump_v0_probe(ctx, true); /* T-V0-PROBE: 提交/呈现时机 */

   /* D1: 返回封装最近一次提交 seq 的 fence。DRAW 在 lg1xx_emit_draw 里 eager 提交并
    * 记录 ctx->last_seq，故「等该 fence」==「等最近那次提交」。从未提交时 last_seq==0，
    * lg1xx_fence_wait 对 seq==0 短路返回已 signal（不触发 WAIT_CS ioctl）。 */
   if (fence)
      *fence = (struct pipe_fence_handle *)
               lg1xx_fence_create(ctx->ctx, ctx->last_seq);

   /* T-FLUSH-WAIT: 旋钮开时 flush 在返回前等待最近一次提交落地（默认关 = 只建
    * fence 不等待，与今日逐字节一致）。对 Present/读回的影响见 REPORT-R34 §3。 */
   { /* T-FLUSH-WAIT */
      const char *fw = os_get_option("LG1XX_FLUSH_WAIT"); /* T-FLUSH-WAIT */
      if (fw && fw[0] && fw[0] != '0') { /* T-FLUSH-WAIT */
         struct lg1xx_fence *w = lg1xx_fence_create(ctx->ctx, ctx->last_seq); /* T-FLUSH-WAIT */
         if (w) { /* T-FLUSH-WAIT */
            lg1xx_fence_wait(w, os_time_get_nano() + 3000000000ull); /* T-FLUSH-WAIT */
            lg1xx_fence_destroy(w); /* T-FLUSH-WAIT */
         } /* T-FLUSH-WAIT */
      } /* T-FLUSH-WAIT */
   } /* T-FLUSH-WAIT */

   /* D3: PIPE_FLUSH_FENCE_FD 时 *fence 仍是 fence handle（不是 fd）——按现代 gallium
    * 约定，sync_file fd 由调用方随后经 pipe_screen::fence_get_fd 取得
    * （lg1xx_pipe_fence_get_fd → lg1xx_fence_export_sync_file，seq==0 时导出已 signal
    * 的 eventfd）。本驱动无 deferred fence，FENCE_FD 无需在此多做任何事。 */
   (void)flags;
}

/* ------------------------------------------------------------------ */
/* clear / copy                                                       */
/*                                                                     */
/* A5 slow-path clear = 字节级验证过的闭源 DRAW#1（RECTLIST 全屏      */
/* clear + h13/h14 闭源 shader），而非程序化 vs_triangle。clear 色    */
/* 走 DRAW#1 的 VS user data slots 83..86（s7..s10），CB 渲染面走      */
/* slot 50/51 SRD（真实面 res->va）。单 IB（144 dw）等价于 builder 双  */
/* IB 的 DRAW#1（§66/§DRAW#1）。                                      */
/* ------------------------------------------------------------------ */

/* T-SCISSOR-CLEAR: env gate (default off).  Unset / empty / leading '0' =>
 * disabled (zero behaviour change); any other value => enabled.  Same truthy
 * convention as lg1xx_test_env / lg1xx_cb_gate_on. */
static bool
lg1xx_scissor_clear_enabled(void) /* T-SCISSOR-CLEAR */
{
   const char *v = os_get_option("LG1XX_SCISSOR_CLEAR"); /* T-SCISSOR-CLEAR */
   return v && v[0] && v[0] != '0'; /* T-SCISSOR-CLEAR */
}

/* Shared slow-path clear body: resolve BOs/VAs, build the DRAW#1 state
 * block, emit the single IB, and dump (default) or submit it.
 * `scissor` (T-SCISSOR-CLEAR, NULL = full surface) is a sub-rect clear rect:
 * st_Clear already Y-flipped it into the render orientation
 * (mesa state_tracker/st_cb_clear.c:505-509), so it is used as-is. */
static void
lg1xx_clear_surface(struct lg1xx_context *ctx, const union pipe_color_union *color,
                    const struct pipe_scissor_state *scissor, /* T-SCISSOR-CLEAR */
                    unsigned cbuf_idx) /* T-RT-CLEAR-SLOTS */
{
   /* T-RT-CLEAR-SLOTS: cbuf_idx selects which framebuffer colour attachment this
    * clear targets.  It is always 0 unless the LG1XX_CLEAR_RT_SLOTS gate is on
    * and lg1xx_clear() is walking the PIPE_CLEAR_COLOR0+i bits; idx == 0 keeps
    * every expression in this function byte-for-byte as before. */
   /* T-PRESENT-DETILE-STRIDE-TRUTH: GPU 清屏重写 CB ⇒ 线性化结果作废（clear_render_target 走此路径）。 */
   lg1xx_present_invalidate(ctx); /* T-PRESENT-DETILE-STRIDE-TRUTH */
   struct lg1xx_draw_state state;
   struct lg1xx_draw1_params d1;
   struct lg1xx_pipe_fb_zbuf zb;   /* T-FBO AB1：d1.zbuf 指向它，须活到提交 */
   uint32_t ib[LG1XX_IB_DWORDS];
   unsigned num_dw;
   struct lg1xx_bo *cb_target; /* GBM 根因修复：clear 的 CB 驻留/写目标 BO */

   memset(&zb, 0, sizeof(zb));

   /* Resolve the concrete BOs / VAs (reused from the draw path). */
   lg1xx_context_prepare_arena(ctx);
   lg1xx_context_prepare_cb(ctx);
   lg1xx_context_prepare_draw1(ctx);

   /* §66/§DRAW#1: clear = 字节级验证过的闭源 RECTLIST clear（h13/h14），
    * 非程序化 vs_triangle。h13 的 exp pos0 是 done=1（0xf00008cf），且
    * RECTLIST 覆盖全屏，一并修掉「done=0 → 0 片元」与「半屏三角形」两处。 */
   memset(&d1, 0, sizeof(d1));
   d1.clear_r = color ? color->f[0] : 0.0f;
   d1.clear_g = color ? color->f[1] : 0.0f;
   d1.clear_b = color ? color->f[2] : 0.0f;
   d1.clear_a = color ? color->f[3] : 1.0f;
   d1.cb_va = lg1xx_resource_base_va(
                 (cbuf_idx < ctx->framebuffer.nr_cbufs &&
                  ctx->framebuffer.cbufs[cbuf_idx].texture)
                    ? ctx->framebuffer.cbufs[cbuf_idx].texture : NULL,
                 0, ctx->cb_va);
   /* T-CB-SRD-FORMAT: clear 路径同判据——旋钮开且格式无验证码 ⇒ 不发射 CB 面。 */
   { /* T-CB-SRD-FORMAT */
      struct pipe_resource *cres = (cbuf_idx < ctx->framebuffer.nr_cbufs && /* T-CB-SRD-FORMAT */
                                    ctx->framebuffer.cbufs[cbuf_idx].texture) /* T-CB-SRD-FORMAT */
                                       ? ctx->framebuffer.cbufs[cbuf_idx].texture : NULL; /* T-CB-SRD-FORMAT */
      if (cres && !lg1xx_cb_rt_format_supported(cres->format)) /* T-CB-SRD-FORMAT */
         d1.cb_va = 0; /* T-CB-SRD-FORMAT */
   } /* T-CB-SRD-FORMAT */
   /* LG1XX_CB_PRESET：强制 CB SRD 指向预设 BO VA（0x105010000 高 VA 空间，绕过
    * 真实面 res->va），与下方 cb_target=ctx->cb_bo 配对，写/读同一预设 BO。判别：
    * 预设 VA 能写而 res->va 不能写 → VA 范围问题；两者都不能写 → 提交/时序/其它。 */
   if (os_get_option("LG1XX_CB_PRESET"))
      d1.cb_va = ctx->cb_va;
   d1.vs_va    = ctx->draw1_vs_va;
   d1.fs_va    = ctx->draw1_fs_va;
   d1.arena_va = ctx->arena ? lg1xx_arena_va(ctx->arena) : 0;
   /* CB 尺寸（CB size fix）：clear rect 尺寸 = 绑定渲染面的 width0/height0，
    * 让 DRAW#1 的 POS_S5 (slot 81) 编码全屏矩形尺寸，而非硬编码 256x256。
    * T-RT-CLEAR-SLOTS: 尺寸取**本次清的那个附件**的 width0/height0/pitch。 */
   if (cbuf_idx < ctx->framebuffer.nr_cbufs &&
       ctx->framebuffer.cbufs[cbuf_idx].texture) { /* T-RT-CLEAR-SLOTS */
      struct pipe_resource *pres = ctx->framebuffer.cbufs[cbuf_idx].texture; /* T-RT-CLEAR-SLOTS */
      d1.cb_width  = pres->width0;
      d1.cb_height = pres->height0;
      d1.cb_pitch  = lg1xx_draw1_cb_pitch(pres, pres->width0); /* T-PITCH-UNIFY */
      /* T-FBO-CLEAR-OFFSCREEN-DEFAULT: **默认开** = 窗口14 的
       * `LG1XX_FBO_CLEAR_OFFSCREEN=1` 语义：
       * ① clear(DRAW#1) 的 CB 格式码与 DRAW#2 同判据（离屏 → 0x00e4）；
       * ② clear 也发射深度面 SRD（slot66/67）。
       * `LG1XX_FBO_CLEAR_OFFSCREEN=0`（或别名 `LG1XX_CB_CLEAR_OFFSCREEN=0`，
       * 仅该字面量）逐字节回退旧行为（`s51=0x00c6`、`s66/67=0`）。 */
      { /* T-FBO-CLEAR-OFFSCREEN-DEFAULT */
         const char *fo = os_get_option("LG1XX_FBO_CLEAR_OFFSCREEN"); /* T-FBO-CLEAR-OFFSCREEN-DEFAULT */
         const char *co = os_get_option("LG1XX_CB_CLEAR_OFFSCREEN"); /* T-FBO-CLEAR-OFFSCREEN-DEFAULT */
         const bool off0 = ((fo && fo[0] == '0' && !fo[1]) || /* T-FBO-CLEAR-OFFSCREEN-DEFAULT */
                            (co && co[0] == '0' && !co[1])); /* T-FBO-CLEAR-OFFSCREEN-DEFAULT */
         if (!off0) { /* T-FBO-CLEAR-OFFSCREEN-DEFAULT */
            d1.is_offscreen = lg1xx_cbuf_is_offscreen(pres); /* T-FBO-CLEAR-OFFSCREEN-DEFAULT */
            /* GOV-0200: hand the clear target's pipe_format to the CB-code
             * selector so DRAW#1 uses the same channel order as DRAW#2. */
            d1.cb_srd_format = lg1xx_cb_srd_format(pres->format); /* GOV-0200 */
            lg1xx_fill_zbuf(ctx, &zb); /* T-FBO-CLEAR-OFFSCREEN-DEFAULT */
            if (zb.base_va) /* T-FBO-CLEAR-OFFSCREEN-DEFAULT */
               d1.zbuf = &zb; /* T-FBO-CLEAR-OFFSCREEN-DEFAULT */
         } /* T-FBO-CLEAR-OFFSCREEN-DEFAULT */
      } /* T-FBO-CLEAR-OFFSCREEN-DEFAULT */
   }

   /* T-SCISSOR-CLEAR: a non-NULL scissor rect (only ever passed when the
    * gate is on) becomes slot21/22 + slot20 bit10 inside build_draw1.
    * No Y flip here: st_Clear already flipped it (st_cb_clear.c:505-509). */
   if (scissor) { /* T-SCISSOR-CLEAR */
      d1.scissor_enable = 1; /* T-SCISSOR-CLEAR */
      d1.scissor_min_x  = (uint16_t)scissor->minx; /* T-SCISSOR-CLEAR */
      d1.scissor_max_x  = (uint16_t)scissor->maxx; /* T-SCISSOR-CLEAR */
      d1.scissor_min_y  = (uint16_t)scissor->miny; /* T-SCISSOR-CLEAR */
      d1.scissor_max_y  = (uint16_t)scissor->maxy; /* T-SCISSOR-CLEAR */
   } /* T-SCISSOR-CLEAR */

   lg1xx_draw_state_build_draw1(&state, &d1);

   /* 清屏色落地取证（LG1XX_TRACE=1）：DRAW#1 状态块 slot83..86 = 清屏色 R/G/B/A
    * 的 float 位型（VS h13 的 s7..s10 → exp PARAM0 → FS h14 → exp MRT0）。
    * 与上行 [dbg-clear] 的入参 rgba 配对，即可把「入参 → 槽位 → CB 读回」三段
    * 一次判死：入参非黑而本行是黑 → 丢失在 build_draw1 之前；本行非黑而 CB
    * 读回 0xff000000 → 丢失在 VS/FS/RB 之间。默认零输出。 */
   if (debug_get_bool_option("LG1XX_TRACE", false))
      fprintf(stderr, "[dbg-clear] DRAW#1 clear slots83..86 = %08x %08x %08x %08x\n",
              state.slots[LG1XX_SLOT_DRAW1_CLEAR_R],
              state.slots[LG1XX_SLOT_DRAW1_CLEAR_G],
              state.slots[LG1XX_SLOT_DRAW1_CLEAR_B],
              state.slots[LG1XX_SLOT_DRAW1_CLEAR_A]);
   if (debug_get_bool_option("LG1XX_TRACE", false)) { /* T-FBO-CLEAR-DIRECT */
      const char *dfo = os_get_option("LG1XX_FBO_CLEAR_OFFSCREEN"); /* T-FBO-CLEAR-DIRECT */
      const char *dco = os_get_option("LG1XX_CB_CLEAR_OFFSCREEN"); /* T-FBO-CLEAR-DIRECT */
      const int d0 = ((dfo && dfo[0] == '0' && !dfo[1]) || (dco && dco[0] == '0' && !dco[1])) ? 1 : 0; /* T-FBO-CLEAR-DIRECT */
      fprintf(stderr, "[dbg-fboclear] off0=%d slot51=0x%08x slot66=0x%08x slot67=0x%08x (off0 src=fo||co)\n", /* T-FBO-CLEAR-DIRECT */
              d0, state.slots[LG1XX_SLOT_CB_SRD_HI], /* T-FBO-CLEAR-DIRECT */
              state.slots[LG1XX_SLOT_DB_DEPTH_VA_LO], state.slots[LG1XX_SLOT_DB_DEPTH_VA_HI]); /* T-FBO-CLEAR-DIRECT */
   } /* T-FBO-CLEAR-DIRECT */

   num_dw = lg1xx_draw_state_emit_ib(&state, ib, LG1XX_IB_DWORDS);

   if (ctx->no_submit) {
      lg1xx_dump_ib("clear", ib, num_dw);
      return;
   }

   /* E-9b(a): LG1XX_EXTERNAL_IB 时 suppress builder 自身的 clear 提交——闭源双
    * DRAW IB（EXTERNAL_IB 载体）已含 DRAW#1 clear，builder 的 glClear clear IB
    * 会先提交并成为干扰（且其自身可能 miss/hang 混淆判别）。arena/bo_list 等
    * prepare 副作用仍按原样执行（EXTERNAL_IB 的 DRAW#1 依赖同一容器资源）。 */
   if (os_get_option("LG1XX_EXTERNAL_IB"))
      return;

   /* A/B-3：LG1XX_DRAW2_DUAL=1 时 suppress 本 clear 的单独提交——clear(DRAW#1)
    * 与 DRAW#2 纹理将合成同一次双 DRAW IB（见 lg1xx_emit_draw2_textured 的
    * dual 分支），此处只保留 prepare 副作用（arena/cb/draw1 shader 已就绪）。 */
   if (os_get_option("LG1XX_DRAW2_DUAL"))
      return;

   /* Submit path (mirrors lg1xx_emit_draw's essential submit; the reliable
    * readback/polling loop is D2's lg1xx_cb_read — gated behind
    * LG1XX_CLEAR_READBACK so glClear stays async by default). */
   {
      /* C1b: clear 的 DRAW#1 走共享提交容器（ip=GFX, fence off0, 复用 GFX ring
       * BO），不再走旧 winsys lg1xx_cs 路径。render BO 列表 = IB 引用的
       * residency（共享 ring/fence BO 容器自加）。 */
      struct lg1xx_bo *bos[5];
      unsigned n = 0;

      /* GBM 根因修复：CB 驻留项用 cb_target（真实渲染面 BO，未绑定时=预设
       * cb_bo），与 fill_cbuf 的 CB SRD VA 一致，内核才会 pin 渲染面 BO。
       * T-RT-CLEAR-SLOTS: 驻留项必须跟着本次清的那个附件走，否则清了 RT1 却
       * pin 了 RT0 的 BO。 */
      cb_target = lg1xx_cb_target_bo_idx(ctx, cbuf_idx); /* T-RT-CLEAR-SLOTS */

      /* LG1XX_CB_PRESET：写/读同一预设 BO（绕过真实面 res->va/res->bo），
       * 用于判别「VA 范围问题」vs「提交/时序/其它」。 */
      if (os_get_option("LG1XX_CB_PRESET"))
         cb_target = ctx->cb_bo;

      if (!ctx->submit)
         return;

      if (ctx->arena)       bos[n++] = lg1xx_arena_bo(ctx->arena);
      if (ctx->draw1_vs_bo) bos[n++] = ctx->draw1_vs_bo;
      if (ctx->draw1_fs_bo) bos[n++] = ctx->draw1_fs_bo;
      if (cb_target)        bos[n++] = cb_target;
      /* T-FBO AB1 配套：clear IB 发射深度 SRD 时必须同步 pin 深度面 BO ——
       * 本路径的 `bos[]` 是**独立**列表（不经 lg1xx_emit_draw 的共享 bo_list）。
       * d1.zbuf==NULL（默认不发射）时一槽不加，字节与改动前相同。 */
      if (d1.zbuf) {
         struct pipe_resource *zpres = ctx->framebuffer.zsbuf.texture;

         if (zpres && lg1xx_resource(zpres)->bo)
            bos[n++] = lg1xx_resource(zpres)->bo;
      }

      if (debug_get_bool_option("LG1XX_TRACE", false))
         fprintf(stderr, "[dbg-clear-submit] cb_target=%p handle=%u bo_va=0x%llx\n",
                 (void *)cb_target,
                 cb_target ? lg1xx_bo_handle(cb_target) : 0,
                 (unsigned long long)(cb_target ? lg1xx_bo_va(cb_target) : 0));

      {
         uint64_t seq = lg1xx_submit_gfx_pending(ctx, ib, num_dw, bos, n);
         ctx->last_seq = seq;   /* D1: flush 据此返回真实 fence */
         fprintf(stderr, "[dbg-clear-submit] submit seq=%llu\n",
                 (unsigned long long)ctx->last_seq);

         /* LG1XX_CLEAR_READBACK：默认关闭（glClear 保持异步语义）；开启时
          * glClear 同步等 fence 并读回 CB（fence 轮询+settle），打印
          * nonzero，供真机判别 clear 提交是否真正写穿了 CB。 */
         if (os_get_option("LG1XX_CLEAR_READBACK")) {
            struct lg1xx_fence *f = lg1xx_fence_create(ctx->ctx, seq);
            struct lg1xx_cb_read_result res;

            lg1xx_cb_read(cb_target, f, LG1XX_CB_DEADLINE_MS,
                          LG1XX_CB_POLL_MS, &res);
            fprintf(stderr, "[dbg-clear-readback] nonzero=%u\n", res.nonzero);
            lg1xx_fence_destroy(f);
         }
      }
   }
}

static void
lg1xx_clear_depth_stencil(struct pipe_context *pctx,
                          struct pipe_surface *dst,
                          unsigned clear_flags,
                          double depth,
                          unsigned stencil,
                          unsigned dstx, unsigned dsty,
                          unsigned width, unsigned height,
                          bool render_condition_enabled);

/* T-RT-CLEAR-SLOTS (env gate LG1XX_CLEAR_RT_SLOTS, default off): when on,
 * lg1xx_clear() honours the per-attachment bits in `buffers` and clears every
 * bound colour attachment instead of only cbufs[0].  Default off => zero
 * behaviour change, i.e. still exactly one clear of cbufs[0].
 * Same shape as the existing per-feature diagnostics lg1xx_vbo_trace()
 * (LG1XX_VBO_TRACE) and LG1XX_DECL_TRACE. */
static bool
lg1xx_clear_rt_slots_enabled(void) /* T-RT-CLEAR-SLOTS */
{
   return debug_get_bool_option("LG1XX_CLEAR_RT_SLOTS", false); /* T-RT-CLEAR-SLOTS */
}

static void
lg1xx_clear(struct pipe_context *pctx, unsigned buffers,
            uint32_t color_clear_mask, uint8_t stencil_clear_mask,
            const struct pipe_scissor_state *scissor_state,
            const union pipe_color_union *color, double depth, unsigned stencil)
{
   struct lg1xx_context *ctx = lg1xx_context(pctx);
   lg1xx_present_invalidate(ctx); /* T-PRESENT-DETILE-R2-CHAIN */

   /* LG1XX_TRACE=1 时打印**入参 clear 色**（app 的 glClearColor 原值）——
    * 「清屏色偏差」真机判据的唯一直接证据：若此处非 (0,0,0,1) 而 CB 读回仍是
    * 0xff000000，则丢失在 slot83..86 → DRAW#1 VS/FS 之间；若此处已是
    * (0,0,0,1)，则偏差来自 app 自身（2026-09-10 离线定谳：闭源驱动 + glmark2
    * 的 DRAW#1 包 slot83..86 恒 {0,0,0,0x3f800000}，与我方读回一致）。
    * 默认（未设 LG1XX_TRACE）零输出、零行为。 */
   if (debug_get_bool_option("LG1XX_TRACE", false))
      fprintf(stderr, "[dbg-clear] lg1xx_clear buffers=0x%x color=%s "
              "rgba=(%.6g %.6g %.6g %.6g) ctx->vs=%p ctx->fs=%p "
              "vs_va=0x%llx fs_va=0x%llx\n", buffers,
              color ? "present" : "NULL",
              color ? (double)color->f[0] : 0.0,
              color ? (double)color->f[1] : 0.0,
              color ? (double)color->f[2] : 0.0,
              color ? (double)color->f[3] : 1.0,
              (void *)ctx->vs,
              (void *)ctx->fs, (unsigned long long)ctx->event_va,
              (unsigned long long)ctx->event_va2);

   (void)color_clear_mask;
   (void)stencil_clear_mask;

   /* A/B-3：记录 glClearColor 到 ctx->clear_color，供双 DRAW 同 IB 路径在
    * DRAW#2 提交时重建 DRAW#1（真实 clear 色，而非内置 0.2/0.4/0.6/1.0 默认）。 */
   if (color)
      ctx->clear_color = *color;

   /* T-SCISSOR-CLEAR (default off): with the gate on, a sub-rect glClear is
    * honoured by the hardware scissor in DRAW#1 (slots 21/22 + slot20 bit10)
    * instead of being ignored.  Gate off / NULL rect => the previous
    * full-surface clear, byte-for-byte.  `scissor_state` was already
    * Y-flipped by st_Clear (st_cb_clear.c:505-509) -- do not flip again. */
   if (buffers & PIPE_CLEAR_COLOR) { /* T-SCISSOR-CLEAR */
      const struct pipe_scissor_state *sc = /* T-SCISSOR-CLEAR */
         (lg1xx_scissor_clear_enabled() && scissor_state) ? scissor_state : NULL; /* T-SCISSOR-CLEAR */
      /* T-RT-CLEAR-SLOTS (env gate LG1XX_CLEAR_RT_SLOTS, default off).
       * `buffers` carries ONE BIT PER COLOUR ATTACHMENT (PIPE_CLEAR_COLOR0+i,
       * gallium/include/pipe/p_defines.h:168-178) and the state tracker sets
       * exactly those attachments it wants cleared
       * (mesa/state_tracker/st_cb_clear.c:446: clear_buffers |= PIPE_CLEAR_COLOR0 << i).
       * The historical code tested only the union PIPE_CLEAR_COLOR and always
       * cleared cbufs[0], so on a multi-attachment framebuffer RT1..RT7 were
       * silently NOT cleared while glGetError() stayed 0.
       * Gate off => exactly one call with idx 0 (today's bytes).
       * Gate on  => one clear per set bit, each with that attachment's CB
       * surface code/VA and its own width0/height0, reusing
       * lg1xx_clear_surface() unchanged.  A single-RT framebuffer behaves
       * identically in both arms. */
      if (lg1xx_clear_rt_slots_enabled()) { /* T-RT-CLEAR-SLOTS */
         unsigned nrt = ctx->framebuffer.nr_cbufs; /* T-RT-CLEAR-SLOTS */
         unsigned i; /* T-RT-CLEAR-SLOTS */

         if (nrt > PIPE_MAX_COLOR_BUFS) /* T-RT-CLEAR-SLOTS */
            nrt = PIPE_MAX_COLOR_BUFS; /* T-RT-CLEAR-SLOTS */
         for (i = 0; i < nrt; i++) { /* T-RT-CLEAR-SLOTS */
            if (!(buffers & (PIPE_CLEAR_COLOR0 << i))) /* T-RT-CLEAR-SLOTS */
               continue; /* T-RT-CLEAR-SLOTS */
            if (!ctx->framebuffer.cbufs[i].texture) /* T-RT-CLEAR-SLOTS */
               continue; /* T-RT-CLEAR-SLOTS */
            lg1xx_clear_surface(ctx, color, sc, i); /* T-RT-CLEAR-SLOTS */
         } /* T-RT-CLEAR-SLOTS */
      } else { /* T-RT-CLEAR-SLOTS */
         lg1xx_clear_surface(ctx, color, sc, 0); /* T-SCISSOR-CLEAR */
      } /* T-RT-CLEAR-SLOTS */
   } /* T-SCISSOR-CLEAR */

   /* P1 depth/stencil：CPU 写深度面（fast-clear metadata 仍是 M2，深度测试
    * 语义待真机 A/B）。st_Clear 把 depth/stencil clear 以 PIPE_CLEAR_DEPTH /
    * PIPE_CLEAR_STENCIL 一起带进 pipe->clear，这里从绑定的 zsbuf 取面并按
    * clear_depth_stencil 语义整面填充。 */
   if (buffers & (PIPE_CLEAR_DEPTH | PIPE_CLEAR_STENCIL)) {
      struct pipe_surface *zs = &ctx->framebuffer.zsbuf;

      if (zs->texture) {
         unsigned flags = 0;

         if (buffers & PIPE_CLEAR_DEPTH)
            flags |= PIPE_CLEAR_DEPTH;
         if (buffers & PIPE_CLEAR_STENCIL)
            flags |= PIPE_CLEAR_STENCIL;

         lg1xx_clear_depth_stencil(pctx, zs, flags, depth, stencil,
                                   0, 0, ctx->framebuffer.width,
                                   ctx->framebuffer.height, false);
      }
   }
}

static void
lg1xx_clear_render_target(struct pipe_context *pctx,
                          struct pipe_surface *dst,
                          const union pipe_color_union *color,
                          unsigned dstx, unsigned dsty,
                          unsigned width, unsigned height,
                          bool render_condition_enabled)
{
   struct lg1xx_context *ctx = lg1xx_context(pctx);

   (void)dst; (void)dstx; (void)dsty; (void)width; (void)height;
   (void)render_condition_enabled;
   if (dst && dst->texture) /* T-TILED-read */
      lg1xx_resource_set_layout(lg1xx_resource(dst->texture), /* SRD-ALIGN */
                                LG1XX_SURF_MODE_TILED4);

   /* Slow path: reuse lg1xx_clear_surface.  Only the bound cbufs[0] is
    * cleared; a sub-rect clear of an arbitrary dst surface (dst != cbufs[0])
    * and fast-clear metadata are M2.  T-SCISSOR-CLEAR: this path is entered
    * from glClear with an explicit rect; it keeps the full-surface behaviour
    * (NULL) -- the pipe->clear scissor path in lg1xx_clear is unaffected. */
   lg1xx_clear_surface(ctx, color, NULL, 0); /* T-SCISSOR-CLEAR T-RT-CLEAR-SLOTS */
}

static void
lg1xx_clear_depth_stencil(struct pipe_context *pctx,
                          struct pipe_surface *dst,
                          unsigned clear_flags,
                          double depth,
                          unsigned stencil,
                          unsigned dstx, unsigned dsty,
                          unsigned width, unsigned height,
                          bool render_condition_enabled)
{
   struct lg1xx_resource *res;
   void *map;

   (void)pctx;
   (void)render_condition_enabled;

   if (!dst || !dst->texture)
      return;
   res = lg1xx_resource(dst->texture);
   if (!res || !res->bo)
      return;
   lg1xx_resource_set_layout(res, LG1XX_SURF_MODE_TILED4); /* SRD-ALIGN */

   map = lg1xx_bo_map(res->bo);
   if (map == MAP_FAILED)
      return;

   /* P1 depth/stencil CPU clear：按 dst->level 的 mip 偏移 + first_layer..last_layer
    * 切片偏移定位，逐行填 packed depth/stencil 值（见 lg1xx_surface.h）。深度测试
    * 语义（是否真在光栅化阶段做 early/late Z）仍未接线，待真机 A/B 捕获深度 SRD/
    * 状态槽后补上；此处只保证「深度面分配 + clear」最小可用。 */
   /* T-PAD-256-CPU2: PAD_256 下深度 BO 按 align(W,256) 布局 ⇒ CPU clear 用同一
    * 行距（level>0 的 mip 链仍紧凑，见 lg1xx_pad256_stride_level）。PAD 关时传
    * 0/0 ⇒ _strided 紧凑推导 = 原路径逐字节不变。 */
   unsigned zs_stride = 0; /* T-PAD-256-CPU2 */
   uint64_t zs_layer_stride = 0; /* T-PAD-256-CPU2 */
   if (lg1xx_pad256_enabled()) { /* T-PAD-256-CPU2 */
      zs_stride = lg1xx_pad256_stride_level(dst->format, /* T-PAD-256-CPU2 */
         u_minify(dst->texture->width0, dst->level), dst->level); /* T-PAD-256-CPU2 */
      zs_layer_stride = util_format_get_2d_size(dst->format, /* T-PAD-256-CPU2 */
         zs_stride, u_minify(dst->texture->height0, dst->level)); /* T-PAD-256-CPU2 */
   } /* T-PAD-256-CPU2 */
   /* T-DEPTH-CLEAR-TILED: 深度面没有自己的 pitch（zbuf SRD 只写 base+0x2500），硬件按 CB 几何槽寻址。 */ /* T-DEPTH-CLEAR-TILED */
   /* T-DEPTH-CLEAR-TILED: 窗口路径 slot20 = 0x30800000 = TILED4 ⇒ GPU 瓦片读；下方 strided clear 是线性行写。 */ /* T-DEPTH-CLEAR-TILED */
   /* T-DEPTH-CLEAR-TILED: 内容错位 ⇒ LEQUAL 比到垃圾 ⇒ 绝大多数片元被拒（近乎全黑 + 少量点）。 */ /* T-DEPTH-CLEAR-TILED */
   /* T-DEPTH-CLEAR-TILED: 本档（LG1XX_DEPTH_CLEAR_TILED=1，默认关）：先用既有线性路径生成 packed 临时缓冲 */ /* T-DEPTH-CLEAR-TILED */
   /* T-DEPTH-CLEAR-TILED:（打包/RMW 语义与旧路径同源），再按与颜色去瓦片同一函数 lg1xx_tile_addr() 散射。 */ /* T-DEPTH-CLEAR-TILED */
   /* T-DEPTH-CLEAR-TILED: P = 16*pitch_el，pitch_el = lg1xx_pitch_uni_el(W, res->stride)（与 slot38 同源）。 */ /* T-DEPTH-CLEAR-TILED */
   /* T-DEPTH-CLEAR-TILED: 仅覆盖 blocksize==4、level 0、单层、整面 box；其余回落线性并告警一次。 */ /* T-DEPTH-CLEAR-TILED */
   {
      const char *dt = os_get_option("LG1XX_DEPTH_CLEAR_TILED");   /* T-DEPTH-CLEAR-TILED */
      bool dt_on = dt && dt[0] && dt[0] != '0';                    /* T-DEPTH-CLEAR-TILED */
      unsigned bw = u_minify(dst->texture->width0, dst->level);    /* T-DEPTH-CLEAR-TILED */
      unsigned bh = u_minify(dst->texture->height0, dst->level);   /* T-DEPTH-CLEAR-TILED */
      bool full = (dstx == 0 && dsty == 0 && width == bw && height == bh); /* T-DEPTH-CLEAR-TILED */

      if (dt_on && util_format_get_blocksize(dst->format) == 4 && dst->level == 0 && /* T-DEPTH-CLEAR-TILED */
          dst->first_layer == dst->last_layer && full && !(bw & 3u) && !(bh & 3u)) { /* T-DEPTH-CLEAR-TILED */
         uint32_t pe = lg1xx_pitch_uni_el(bw, res->stride);        /* T-DEPTH-CLEAR-TILED */
         uint64_t P = 16ull * (uint64_t)pe;                        /* T-DEPTH-CLEAR-TILED */
         uint64_t rowbytes = (uint64_t)pe * 4ull;                  /* T-DEPTH-CLEAR-TILED */
         uint64_t need = (uint64_t)lg1xx_resource_level_offset(dst->texture, 0) + /* T-DEPTH-CLEAR-TILED */
                         (uint64_t)dst->first_layer *
                         lg1xx_resource_level_layer_stride(dst->texture, 0) + rowbytes * (uint64_t)bh; /* T-DEPTH-CLEAR-TILED */
         uint8_t *tmp = (uint8_t *)malloc((size_t)(rowbytes * (uint64_t)bh)); /* T-DEPTH-CLEAR-TILED */

         if (pe && tmp && need <= lg1xx_bo_size(res->bo)) {        /* T-DEPTH-CLEAR-TILED */
            uint64_t base = lg1xx_resource_level_offset(dst->texture, 0) +  /* T-DEPTH-CLEAR-TILED */
                            (uint64_t)dst->first_layer *
                            lg1xx_resource_level_layer_stride(dst->texture, 0); /* T-DEPTH-CLEAR-TILED */
            unsigned x, y;                                        /* T-DEPTH-CLEAR-TILED */

            /* T-DEPTH-CLEAR-TILED: (1) 既有线性路径生成 packed 图（同源打包/RMW）。 */ /* T-DEPTH-CLEAR-TILED */
            /* T-DEPTH-CLEAR-TILED: 临时缓冲行距 = pe*4（显式 stride_override），宽度只写可见列 bw。 */ /* T-DEPTH-CLEAR-TILED */
            lg1xx_clear_zs_region_strided(tmp, dst->texture, dst->format, 0, /* T-DEPTH-CLEAR-TILED */
                                          dst->first_layer, dst->last_layer, /* T-DEPTH-CLEAR-TILED */
                                          clear_flags, depth, stencil, /* T-DEPTH-CLEAR-TILED */
                                          0, 0, bw, bh, /* T-DEPTH-CLEAR-TILED */
                                          (unsigned)rowbytes, 0); /* T-DEPTH-CLEAR-TILED */
            /* (2) 按颜色去瓦片**同一函数**散射进 TILED4 布局 */
            for (y = 0; y < bh; y++)                              /* T-DEPTH-CLEAR-TILED */
               for (x = 0; x < bw; x++) {                         /* T-DEPTH-CLEAR-TILED */
                  uint64_t a = lg1xx_tile_addr(x, y, (uint32_t)P, false); /* T-DEPTH-CLEAR-TILED */
                  memcpy(map + base + a, tmp + (uint64_t)y * rowbytes + (uint64_t)x * 4u, 4); /* T-DEPTH-CLEAR-TILED */
               }                                                  /* T-DEPTH-CLEAR-TILED */
            __builtin_loongarch_dbar(0);                          /* T-DEPTH-CLEAR-TILED */
            if (debug_get_bool_option("LG1XX_TRACE", false))      /* T-DEPTH-CLEAR-TILED */
               fprintf(stderr, "[lg1xx-depth] TILED clear W=%u H=%u pitch_el=%u P=%llu\n", /* T-DEPTH-CLEAR-TILED */
                       bw, bh, pe, (unsigned long long)P);        /* T-DEPTH-CLEAR-TILED */
            free(tmp);                                            /* T-DEPTH-CLEAR-TILED */
            return;                                               /* T-DEPTH-CLEAR-TILED */
         }                                                        /* T-DEPTH-CLEAR-TILED */
         free(tmp);                                               /* T-DEPTH-CLEAR-TILED */
         {                                                        /* T-DEPTH-CLEAR-TILED */
            static bool warned_dt;                                /* T-DEPTH-CLEAR-TILED */
            if (!warned_dt) {                                     /* T-DEPTH-CLEAR-TILED */
               warned_dt = true;                                  /* T-DEPTH-CLEAR-TILED */
               fprintf(stderr, "[lg1xx-warn] depth-clear-tiled: fallback to linear " /* T-DEPTH-CLEAR-TILED */
                       "(pe=%u tmp=%p need=%llu bo=%llu)\n", pe, (void *)tmp, /* T-DEPTH-CLEAR-TILED */
                       (unsigned long long)need, (unsigned long long)lg1xx_bo_size(res->bo)); /* T-DEPTH-CLEAR-TILED */
            }                                                     /* T-DEPTH-CLEAR-TILED */
         }                                                        /* T-DEPTH-CLEAR-TILED */
      }                                                           /* T-DEPTH-CLEAR-TILED */
   }                                                              /* T-DEPTH-CLEAR-TILED */
   lg1xx_clear_zs_region_strided(map, dst->texture, dst->format, dst->level, /* T-PAD-256-CPU2 */
                                 dst->first_layer, dst->last_layer, /* T-PAD-256-CPU2 */
                                 clear_flags, depth, stencil, /* T-PAD-256-CPU2 */
                                 dstx, dsty, width, height, /* T-PAD-256-CPU2 */
                                 zs_stride, zs_layer_stride); /* T-PAD-256-CPU2 */

   if (debug_get_bool_option("LG1XX_TRACE", false))
      fprintf(stderr, "[dbg-clear-zs] fmt=%s level=%u layer=%u..%u box=%u,%u %ux%u "
              "depth=%f stencil=%u\n",
              util_format_name(dst->format), dst->level,
              dst->first_layer, dst->last_layer, dstx, dsty, width, height,
              depth, stencil);
}

/* 读回同步三件套：等最近一次提交 fence（ctx->last_seq，seq==0 在
 * lg1xx_fence_wait 内短路）+ LoongArch dbar(0) 全屏障 +
 * msync(MS_SYNC|MS_INVALIDATE)，让 CPU 看到 GPU 的 DMA 写回。与
 * lg1xx_transfer_map 的 PIPE_MAP_READ 分支、lg1xx_cb_read 完全对齐。返回
 * lg1xx_bo_map 的映射（调用方无需再 map），MAP_FAILED 表示失败。 */
static void *
lg1xx_bo_map_for_read(struct lg1xx_context *ctx, struct lg1xx_bo *bo)
{
   void *map = lg1xx_bo_map(bo);
   unsigned t;

   if (map == MAP_FAILED)
      return MAP_FAILED;

   {
      struct lg1xx_fence *f = lg1xx_fence_create(ctx->ctx, ctx->last_seq);

      lg1xx_fence_wait(f, lg1xx_read_wait_deadline_ns());
      lg1xx_fence_destroy(f);
   }

   /* S1 修复：LG110 fence 信号（CP 直写 GTT 槽、旁路 L2）≠ CB 的 L2→DRAM
    * 写回已落地。glReadPixels 在 clear 提交后立即读，单次 msync 可能命中
    * 尚未落地的全零。对齐 lg1xx_cb_read 的 settle：轮询 msync+dbar 直到首
    * dword 非零（clear 测试判据）或 deadline。 */
   for (t = 0; t < LG1XX_CB_DEADLINE_MS; t += LG1XX_CB_POLL_MS) {
      __builtin_loongarch_dbar(0);
      msync(map, lg1xx_bo_size(bo), MS_SYNC | MS_INVALIDATE);
      if (*(volatile uint32_t *)map != 0)
         break;
      usleep((useconds_t)LG1XX_CB_POLL_MS * 1000);
   }

   return map;
}

static void
lg1xx_resource_copy_region(struct pipe_context *pctx,
                           struct pipe_resource *dst,
                           unsigned dst_level,
                           unsigned dstx, unsigned dsty, unsigned dstz,
                           struct pipe_resource *src,
                           unsigned src_level,
                           const struct pipe_box *src_box)
{
   struct lg1xx_resource *dres = lg1xx_resource(dst);
   struct lg1xx_resource *sres = lg1xx_resource(src);
   struct lg1xx_context *ctx = lg1xx_context(pctx);
   lg1xx_present_invalidate(ctx); /* T-PRESENT-DETILE-STRIDE-TRUTH: dst 可能就是被线性化的 CB */
   unsigned sw, sh, dw, dh, blocksize;
   unsigned src_stride, dst_stride;
   uint64_t src_layer_stride, dst_layer_stride;
   uint8_t *smap, *dmap;
   unsigned z, y;

   if (!sres || !dres || !sres->bo || !dres->bo)
      return;

   /* 只支持未压缩、同格式、非负 box 的 LINEAR 逐行 memcpy；其余 no-op。 */
   if (src->format != dst->format ||
       util_format_is_compressed(src->format) ||
       src_box->width <= 0 || src_box->height <= 0 || src_box->depth <= 0 ||
       src_box->x < 0 || src_box->y < 0 || src_box->z < 0)
      return;

   /* 等 src 最近一次提交落地（fence + dbar + msync，对齐 transfer_map）。 */
   smap = lg1xx_bo_map_for_read(ctx, sres->bo);
   if (smap == MAP_FAILED)
      return;

   dmap = lg1xx_bo_map(dres->bo);
   if (dmap == MAP_FAILED)
      return;

   sw = u_minify(src->width0, src_level);
   sh = u_minify(src->height0, src_level);
   dw = u_minify(dst->width0, dst_level);
   dh = u_minify(dst->height0, dst_level);

   blocksize = util_format_get_blocksize(src->format);
   src_stride = lg1xx_pad256_stride_level(src->format, sw, src_level); /* T-PAD-256-CPU */
   src_layer_stride = util_format_get_2d_size(src->format, src_stride, sh);
   dst_stride = lg1xx_pad256_stride_level(dst->format, dw, dst_level); /* T-PAD-256-CPU */
   dst_layer_stride = util_format_get_2d_size(dst->format, dst_stride, dh);

   for (z = 0; z < src_box->depth; z++) {
      const uint8_t *srow =
         smap + (uint64_t)(src_box->z + z) * src_layer_stride;
      uint8_t *drow =
         dmap + (uint64_t)(dstz + z) * dst_layer_stride;

      for (y = 0; y < src_box->height; y++) {
         memcpy(drow + (uint64_t)(dsty + y) * dst_stride +
                (uint64_t)dstx * blocksize,
                srow + (uint64_t)(src_box->y + y) * src_stride +
                (uint64_t)src_box->x * blocksize,
                (size_t)src_box->width * blocksize);
      }
   }
}

static void
lg1xx_image_copy_buffer(struct pipe_context *pctx,
                        struct pipe_resource *dst,
                        struct pipe_resource *src,
                        unsigned buffer_offset,
                        unsigned buffer_stride,
                        unsigned buffer_layer_stride,
                        unsigned level,
                        const struct pipe_box *box)
{
   struct lg1xx_context *ctx = lg1xx_context(pctx);
   /* One of src/dst is a PIPE_BUFFER, the other is the texture. */
   struct pipe_resource *tex = (src->target == PIPE_BUFFER) ? dst : src;
   struct pipe_resource *buf = (src->target == PIPE_BUFFER) ? src : dst;
   bool buf_to_tex = (src->target == PIPE_BUFFER);
   struct lg1xx_resource *tres = lg1xx_resource(tex);
   struct lg1xx_resource *bres = lg1xx_resource(buf);
   unsigned blocksize, tex_stride, tex_layer_stride, lw, lh;
   uint8_t *tmap, *bmap;
   unsigned z, y;

   if (!tres || !bres || !tres->bo || !bres->bo)
      return;
   if (util_format_is_compressed(tex->format) ||
       box->width <= 0 || box->height <= 0 || box->depth <= 0)
      return;

   /* Wait for the source to land (GPU write -> CPU read, if reading a texture;
    * a straight CPU copy needs no fence, but reuse the safe helper for both). */
   if (buf_to_tex) {
      bmap = lg1xx_bo_map(bres->bo);
      tmap = lg1xx_bo_map(tres->bo);
   } else {
      bmap = lg1xx_bo_map(bres->bo);
      tmap = lg1xx_bo_map_for_read(ctx, tres->bo);
   }
   if (bmap == MAP_FAILED || tmap == MAP_FAILED)
      return;

   blocksize = util_format_get_blocksize(tex->format);
   lw = u_minify(tex->width0, level);
   lh = u_minify(tex->height0, level);
   tex_stride = lg1xx_pad256_stride_level(tex->format, lw, level); /* T-PAD-256-CPU */
   tex_layer_stride = util_format_get_2d_size(tex->format, tex_stride, lh);

   if (!buffer_stride)
      buffer_stride = util_format_get_stride(tex->format, box->width);
   if (!buffer_layer_stride)
      buffer_layer_stride = util_format_get_2d_size(tex->format, buffer_stride,
                                                    box->height);

   for (z = 0; z < box->depth; z++) {
      uint8_t *brow = bmap + buffer_offset + (uint64_t)z * buffer_layer_stride;
      uint8_t *trow = tmap + (uint64_t)(box->z + z) * tex_layer_stride;

      for (y = 0; y < box->height; y++) {
         uint8_t *bp = brow + (uint64_t)y * buffer_stride;
         uint8_t *tp = trow + (uint64_t)(box->y + y) * tex_stride +
                       (uint64_t)box->x * blocksize;
         if (buf_to_tex)
            memcpy(tp, bp, (size_t)box->width * blocksize);
         else
            memcpy(bp, tp, (size_t)box->width * blocksize);
      }
   }
}

static void
lg1xx_blit(struct pipe_context *pctx, const struct pipe_blit_info *info)
{
   struct lg1xx_context *ctx = lg1xx_context(pctx);
   lg1xx_present_invalidate(ctx); /* T-PRESENT-DETILE-STRIDE-TRUTH: blit 目标可能被线性化 */
   struct lg1xx_resource *sres = lg1xx_resource(info->src.resource);
   struct lg1xx_resource *dres = lg1xx_resource(info->dst.resource);
   enum pipe_format sfmt = info->src.format;
   enum pipe_format dfmt = info->dst.format;
   unsigned w = info->src.box.width;
   bool flip_y = info->src.box.height < 0;
   unsigned h = flip_y ? (unsigned)(-info->src.box.height)
                       : (unsigned)info->src.box.height;
   unsigned d = info->src.box.depth;
   unsigned dst_w = info->dst.box.width;
   unsigned dst_h = info->dst.box.height < 0
                      ? (unsigned)(-info->dst.box.height)
                      : (unsigned)info->dst.box.height;
   unsigned sw, sh, dw, dh;
   unsigned src_stride, dst_stride;
   uint64_t src_layer_stride, dst_layer_stride;
   uint8_t *smap, *dmap, *row;
   unsigned z, y;

   if (debug_get_bool_option("LG1XX_TRACE", false))
      fprintf(stderr, "[dbg-blit] ENTER mask=0x%x src=%s dst=%s %ux%u -> %ux%u\n",
              info->mask, util_format_name(sfmt), util_format_name(dfmt),
              w, h, dst_w, dst_h);

   if (!sres || !dres || !sres->bo || !dres->bo)
      return;

   /* 只支持全 RGBA 通道、未压缩、非 depth/stencil、非纯整数、非负 box 的
    * 颜色格式转换；其余（Z/S、部分 mask、压缩）no-op。Y 翻转与缩放均支持。 */
   if (info->mask != PIPE_MASK_RGBA ||
       util_format_is_compressed(sfmt) || util_format_is_compressed(dfmt) ||
       util_format_is_depth_or_stencil(sfmt) ||
       util_format_is_depth_or_stencil(dfmt) ||
       util_format_is_pure_integer(sfmt) || util_format_is_pure_integer(dfmt) ||
       w <= 0 || info->src.box.height == 0 || d <= 0 ||
       dst_w <= 0 || info->dst.box.height == 0 ||
       info->src.box.x < 0 || info->src.box.z < 0 ||
       info->dst.box.x < 0 || info->dst.box.y < 0 || info->dst.box.z < 0)
      return;

   /* 等 src 最近一次提交落地（fence + dbar + msync，对齐 transfer_map）。 */
   smap = lg1xx_bo_map_for_read(ctx, sres->bo);
   if (smap == MAP_FAILED)
      return;

   dmap = lg1xx_bo_map(dres->bo);
   if (dmap == MAP_FAILED)
      return;

   if (debug_get_bool_option("LG1XX_TRACE", false))
      fprintf(stderr, "[dbg-blit] src handle=%u px0=[%u,%u,%u,%u] fmt=%s -> %s\n",
              lg1xx_bo_handle(sres->bo), smap[0], smap[1], smap[2], smap[3],
              util_format_name(sfmt), util_format_name(dfmt));

   sw = u_minify(info->src.resource->width0, info->src.level);
   sh = u_minify(info->src.resource->height0, info->src.level);
   dw = u_minify(info->dst.resource->width0, info->dst.level);
   dh = u_minify(info->dst.resource->height0, info->dst.level);

   src_stride = lg1xx_pad256_stride_level(sfmt, sw, info->src.level); /* T-PAD-256-CPU */
   src_layer_stride = util_format_get_2d_size(sfmt, src_stride, sh);
   dst_stride = lg1xx_pad256_stride_level(dfmt, dw, info->dst.level); /* T-PAD-256-CPU */
   dst_layer_stride = util_format_get_2d_size(dfmt, dst_stride, dh);

   /* CPU 回退：src ->RGBA8 staging ->dst，格式转换交给
    * util_format_read_4ub / util_format_write_4ub（BGRA8/XRGB8 src →
    * RGBA8 staging 的 glReadPixels 读回路径即由此满足）。同尺寸走整行快路径；
    * 缩放走逐像素 nearest（glBlitFramebuffer GL_NEAREST 语义）。 */
   row = MALLOC((w > dst_w ? w : dst_w) * 4);
   if (!row)
      return;

   for (z = 0; z < d; z++) {
      uint8_t *sbase =
         smap + (uint64_t)(info->src.box.z + z) * src_layer_stride;
      uint8_t *dbase =
         dmap + (uint64_t)(info->dst.box.z + z) * dst_layer_stride;

      if (w == dst_w && h == dst_h) {
         for (y = 0; y < h; y++) {
            /* 负高 = Y-flip（glReadPixels 底部向上读回）：src 行从 box.y-1 递减，
             * 否则从 box.y 递增。 */
            int src_y = flip_y ? (info->src.box.y - 1 - (int)y)
                               : (info->src.box.y + (int)y);
            util_format_read_4ub(sfmt, row, w * 4,
                                 sbase, src_stride,
                                 info->src.box.x, src_y, w, 1);
            util_format_write_4ub(dfmt, row, w * 4,
                                  dbase, dst_stride,
                                  info->dst.box.x, info->dst.box.y + y, w, 1);
         }
      } else {
         unsigned dy;

         for (dy = 0; dy < dst_h; dy++) {
            /* nearest：dst(dy) -> src(sy)，含 Y 翻转（box.y 为底部时递减）。 */
            unsigned sy_off = (unsigned)(((uint64_t)dy * h) / dst_h);
            int src_y = flip_y ? (info->src.box.y - 1 - (int)sy_off)
                               : (info->src.box.y + (int)sy_off);
            unsigned dx;

            for (dx = 0; dx < dst_w; dx++) {
               unsigned sx_off = (unsigned)(((uint64_t)dx * w) / dst_w);
               int sx = (int)(info->src.box.x + sx_off);

               util_format_read_4ub(sfmt, row, 4, sbase, src_stride,
                                    sx, src_y, 1, 1);
               util_format_write_4ub(dfmt, row, 4, dbase, dst_stride,
                                     info->dst.box.x + (int)dx,
                                     info->dst.box.y + (int)dy, 1, 1);
            }
         }
      }
   }

   FREE(row);

   if (debug_get_bool_option("LG1XX_TRACE", false))
      fprintf(stderr, "[dbg-blit] dst handle=%u px0=[%u,%u,%u,%u]\n",
              lg1xx_bo_handle(dres->bo), dmap[0], dmap[1], dmap[2], dmap[3]);
}

static bool
lg1xx_generate_mipmap(struct pipe_context *pctx,
                      struct pipe_resource *resource,
                      enum pipe_format format,
                      unsigned base_level,
                      unsigned last_level,
                      unsigned first_layer,
                      unsigned last_layer)
{
   struct lg1xx_resource *res = lg1xx_resource(resource);
   void *map;
   unsigned level, layer;

   if (!res || !res->bo)
      return true;   /* nothing to do; report success (headless safety net) */

   if (util_format_is_compressed(format) ||
       util_format_is_depth_or_stencil(format))
      return false;

   map = lg1xx_bo_map(res->bo);
   if (map == MAP_FAILED)
      return false;

   /* CPU 2x2 box downscale, one mip level at a time.  Linear packing: mip
    * levels are laid out level-by-level (cube=6 / 3D=level depth / else
    * array_size), the same packing util_resource_size() assumes.  RGBA8/BGRA8
    * go through util_format_read_4ub / write_4ub; a straight 2x2 box average.
    * Level/slice offsets and the per-layer downscale live in lg1xx_surface.h. */
   for (level = base_level + 1; level <= last_level; level++) {
      unsigned sw = u_minify(resource->width0, level - 1);
      unsigned sh = u_minify(resource->height0, level - 1);
      unsigned dw = u_minify(resource->width0, level);
      unsigned dh = u_minify(resource->height0, level);
      unsigned src_stride = lg1xx_pad256_stride_level(format, sw, level - 1); /* T-PAD-256-CPU */
      unsigned src_layer_stride =
         (unsigned)util_format_get_2d_size(format, src_stride, sh);
      unsigned dst_stride = lg1xx_pad256_stride_level(format, dw, level); /* T-PAD-256-CPU */
      uint64_t dst_level_off = lg1xx_resource_level_offset(resource, level);
      uint64_t src_level_off = lg1xx_resource_level_offset(resource, level - 1);
      uint64_t dst_layer_stride =
         lg1xx_resource_level_layer_stride(resource, level);

      for (layer = first_layer; layer <= last_layer; layer++) {
         uint8_t *smap = (uint8_t *)map + src_level_off +
                         (uint64_t)layer * src_layer_stride;
         uint8_t *dmap = (uint8_t *)map + dst_level_off +
                         (uint64_t)layer * dst_layer_stride;

         lg1xx_mip_generate_layer(smap, src_stride, sw, sh,
                                  dmap, dst_stride, dw, dh, format);
      }
   }
   return true;
}

static void
lg1xx_flush_resource(struct pipe_context *pctx, struct pipe_resource *resource)
{
   /* T-FLUSH-WAIT: flush_resource 语义 = 让该资源的写对后续访问可见；
    * 旋钮开时等价于一次 lg1xx_flush（等最后 seq）。默认关 = 空函数（现行为）。 */
   { /* T-FLUSH-WAIT */
      const char *fw = os_get_option("LG1XX_FLUSH_WAIT"); /* T-FLUSH-WAIT */
      if (fw && fw[0] && fw[0] != '0') /* T-FLUSH-WAIT */
         lg1xx_flush(pctx, NULL, 0); /* T-FLUSH-WAIT */
   } /* T-FLUSH-WAIT */
   (void)resource; /* T-FLUSH-WAIT */
}

/* ------------------------------------------------------------------ */
/* transfers                                                          */
/* ------------------------------------------------------------------ */

/* ------------------------------------------------------------------ *
 * LG1XX_DUMP_TEX：纹理 BO 内容取证通道（env 门控，**默认关闭**）。      *
 *                                                                     *
 * 动机（2026-09-09 真机 m3q 间歇全黑）：IB / VS / FS / SRD / VBO /      *
 * ioctl 序列在新旧构建间逐字节相同，唯一无观测手段的是**纹理 BO 内容**  *
 * （ib_capture.so 只在真提交时才有 bo/）。本通道把上传完成后的整块 BO    *
 * dump 成「头部 + 前 N dword」并附 SHA-256，供新旧构建两侧逐字节对比。   *
 *                                                                     *
 *   LG1XX_DUMP_TEX=<path>        输出文件（**追加**模式；未设 = 零行为） *
 *   LG1XX_DUMP_TEX_DWORDS=<n>    额外打印的前 n 个 dword（默认 64）      *
 *                                                                     *
 * 零行为保证：未设 env 时 `lg1xx_tex_dump_bo` 在**读取 BO 之前**就返回， *
 * 不 map、不分配、不写一个字节；`lg1xx_tex_dump_bytes` 同样先查 env。    *
 * ------------------------------------------------------------------ */

/* 自包含 SHA-256（FIPS 180-4）：零外部依赖，避免为取证通道引入 crypto 库。
 * 已知答案向量自测见 tools/isa/texdump（""/abc/56B 三条 NIST KAT）。 */
struct lg1xx_sha256_ctx {
   uint32_t h[8];
   uint64_t len;
   uint8_t  buf[64];
   unsigned n;
};

static uint32_t
lg1xx_sha256_rotr(uint32_t x, unsigned n)
{
   return (x >> n) | (x << (32 - n));
}

static void
lg1xx_sha256_block(struct lg1xx_sha256_ctx *c, const uint8_t *p)
{
   static const uint32_t k[64] = {
      0x428a2f98u, 0x71374491u, 0xb5c0fbcfu, 0xe9b5dba5u, 0x3956c25bu,
      0x59f111f1u, 0x923f82a4u, 0xab1c5ed5u, 0xd807aa98u, 0x12835b01u,
      0x243185beu, 0x550c7dc3u, 0x72be5d74u, 0x80deb1feu, 0x9bdc06a7u,
      0xc19bf174u, 0xe49b69c1u, 0xefbe4786u, 0x0fc19dc6u, 0x240ca1ccu,
      0x2de92c6fu, 0x4a7484aau, 0x5cb0a9dcu, 0x76f988dau, 0x983e5152u,
      0xa831c66du, 0xb00327c8u, 0xbf597fc7u, 0xc6e00bf3u, 0xd5a79147u,
      0x06ca6351u, 0x14292967u, 0x27b70a85u, 0x2e1b2138u, 0x4d2c6dfcu,
      0x53380d13u, 0x650a7354u, 0x766a0abbu, 0x81c2c92eu, 0x92722c85u,
      0xa2bfe8a1u, 0xa81a664bu, 0xc24b8b70u, 0xc76c51a3u, 0xd192e819u,
      0xd6990624u, 0xf40e3585u, 0x106aa070u, 0x19a4c116u, 0x1e376c08u,
      0x2748774cu, 0x34b0bcb5u, 0x391c0cb3u, 0x4ed8aa4au, 0x5b9cca4fu,
      0x682e6ff3u, 0x748f82eeu, 0x78a5636fu, 0x84c87814u, 0x8cc70208u,
      0x90befffau, 0xa4506cebu, 0xbef9a3f7u, 0xc67178f2u,
   };
   uint32_t w[64], a, b, cc, d, e, f, g, h, t1, t2;
   unsigned i;

   for (i = 0; i < 16; i++)
      w[i] = ((uint32_t)p[i * 4] << 24) | ((uint32_t)p[i * 4 + 1] << 16) |
             ((uint32_t)p[i * 4 + 2] << 8) | (uint32_t)p[i * 4 + 3];
   for (i = 16; i < 64; i++) {
      uint32_t s0 = lg1xx_sha256_rotr(w[i - 15], 7) ^
                    lg1xx_sha256_rotr(w[i - 15], 18) ^ (w[i - 15] >> 3);
      uint32_t s1 = lg1xx_sha256_rotr(w[i - 2], 17) ^
                    lg1xx_sha256_rotr(w[i - 2], 19) ^ (w[i - 2] >> 10);
      w[i] = w[i - 16] + s0 + w[i - 7] + s1;
   }

   a = c->h[0]; b = c->h[1]; cc = c->h[2]; d = c->h[3];
   e = c->h[4]; f = c->h[5]; g = c->h[6]; h = c->h[7];

   for (i = 0; i < 64; i++) {
      uint32_t S1 = lg1xx_sha256_rotr(e, 6) ^ lg1xx_sha256_rotr(e, 11) ^
                    lg1xx_sha256_rotr(e, 25);
      uint32_t ch = (e & f) ^ (~e & g);
      uint32_t S0 = lg1xx_sha256_rotr(a, 2) ^ lg1xx_sha256_rotr(a, 13) ^
                    lg1xx_sha256_rotr(a, 22);
      uint32_t maj = (a & b) ^ (a & cc) ^ (b & cc);

      t1 = h + S1 + ch + k[i] + w[i];
      t2 = S0 + maj;
      h = g; g = f; f = e; e = d + t1;
      d = cc; cc = b; b = a; a = t1 + t2;
   }

   c->h[0] += a; c->h[1] += b; c->h[2] += cc; c->h[3] += d;
   c->h[4] += e; c->h[5] += f; c->h[6] += g; c->h[7] += h;
}

static void
lg1xx_sha256_init(struct lg1xx_sha256_ctx *c)
{
   c->h[0] = 0x6a09e667u; c->h[1] = 0xbb67ae85u; c->h[2] = 0x3c6ef372u;
   c->h[3] = 0xa54ff53au; c->h[4] = 0x510e527fu; c->h[5] = 0x9b05688cu;
   c->h[6] = 0x1f83d9abu; c->h[7] = 0x5be0cd19u;
   c->len = 0;
   c->n = 0;
}

static void
lg1xx_sha256_update(struct lg1xx_sha256_ctx *c, const void *data, size_t len)
{
   const uint8_t *p = (const uint8_t *)data;

   c->len += (uint64_t)len;
   while (len) {
      unsigned take = 64 - c->n;

      if ((size_t)take > len)
         take = (unsigned)len;
      memcpy(c->buf + c->n, p, take);
      c->n += take;
      p += take;
      len -= take;
      if (c->n == 64) {
         lg1xx_sha256_block(c, c->buf);
         c->n = 0;
      }
   }
}

static void
lg1xx_sha256_final(struct lg1xx_sha256_ctx *c, uint8_t out[32])
{
   uint64_t bits = c->len * 8;
   uint8_t pad = 0x80, zero = 0, lenb[8];
   unsigned i;

   lg1xx_sha256_update(c, &pad, 1);
   while (c->n != 56)
      lg1xx_sha256_update(c, &zero, 1);
   for (i = 0; i < 8; i++)
      lenb[i] = (uint8_t)(bits >> (56 - 8 * i));
   lg1xx_sha256_update(c, lenb, 8);

   for (i = 0; i < 8; i++) {
      out[i * 4 + 0] = (uint8_t)(c->h[i] >> 24);
      out[i * 4 + 1] = (uint8_t)(c->h[i] >> 16);
      out[i * 4 + 2] = (uint8_t)(c->h[i] >> 8);
      out[i * 4 + 3] = (uint8_t)(c->h[i]);
   }
}

static void
lg1xx_sha256(const void *data, size_t len, uint8_t out[32])
{
   struct lg1xx_sha256_ctx c;

   lg1xx_sha256_init(&c);
   lg1xx_sha256_update(&c, data, len);
   lg1xx_sha256_final(&c, out);
}

/* 把一段已知内容按取证格式追加写入 LG1XX_DUMP_TEX（未设 env → 立即返回）。
 * 与 BO 无关，故单测可直接调用（tools/isa/texdump）。 */
static void
lg1xx_tex_dump_bytes(const char *fmt_name, unsigned width, unsigned height,
                     unsigned stride, unsigned level,
                     const void *data, size_t size)
{
   const char *path = getenv("LG1XX_DUMP_TEX");
   const char *dw_env;
   unsigned ndw = 64, i, n;
   uint8_t hash[32];
   char hex[65];
   FILE *fp;

   if (!path || !path[0] || (!data && size))
      return;

   dw_env = getenv("LG1XX_DUMP_TEX_DWORDS");
   if (dw_env && dw_env[0]) {
      long v = strtol(dw_env, NULL, 0);

      if (v > 0)
         ndw = (unsigned)v;
   }

   lg1xx_sha256(data, size, hash);
   for (i = 0; i < 32; i++)
      snprintf(hex + i * 2, 3, "%02x", hash[i]);
   hex[64] = '\0';

   fp = fopen(path, "a");
   if (!fp) {
      fprintf(stderr, "[tex-dump] fopen failed: %s\n", path);
      return;
   }
   fprintf(fp, "[tex-dump] fmt=%s size=%ux%u stride=%u level=%u bo_size=%u "
               "sha256=%s\n",
           fmt_name ? fmt_name : "?", width, height, stride, level,
           (unsigned)size, hex);

   n = (unsigned)(size / 4);
   if (n > ndw)
      n = ndw;
   fprintf(fp, "[tex-dump] dw[0..%u]:", n ? n - 1 : 0);
   for (i = 0; i < n; i++) {
      uint32_t w;

      memcpy(&w, (const uint8_t *)data + (size_t)i * 4, sizeof(w));
      fprintf(fp, " %08x", w);
   }
   fprintf(fp, "\n");
   fclose(fp);
}

/* 纹理上传完成处调用：dump 该纹理的**整块 BO**（未设 env → 零行为）。 */
static void
lg1xx_tex_dump_bo(const struct lg1xx_resource *res,
                  const struct pipe_resource *pres, unsigned level)
{
   void *map;

   if (!getenv("LG1XX_DUMP_TEX") || !res || !res->bo || !pres)
      return;

   map = lg1xx_bo_map(res->bo);
   if (!map || map == MAP_FAILED)
      return;

   lg1xx_tex_dump_bytes(util_format_name(pres->format),
                        pres->width0, pres->height0,
                        util_format_get_stride(pres->format, pres->width0),
                        level, map, lg1xx_bo_size(res->bo));
}

/* T-DUMP-CB: 定义（前向声明见 lg1xx_present_detile_surface 之前）。默认未设
 * `LG1XX_DUMP_CB` ⇒ 在读取 BO **之前**返回（不 map、不分配、不写字节、不等待）。 */
static void /* T-DUMP-CB */
lg1xx_dump_cb_raw(struct lg1xx_context *ctx) /* T-DUMP-CB */
{ /* T-DUMP-CB */
   static unsigned seq; /* T-DUMP-CB: 本进程已落块数（偏移 = seq*bytes） */
   const char *path = os_get_option("LG1XX_DUMP_CB"); /* T-DUMP-CB */
   const char *ne; /* T-DUMP-CB */
   unsigned maxn = 4u, i; /* T-DUMP-CB */
   struct pipe_resource *pres; /* T-DUMP-CB */
   struct lg1xx_resource *res; /* T-DUMP-CB */
   uint32_t stride; /* T-DUMP-CB */
   uint64_t bytes, bo_size; /* T-DUMP-CB */
   const void *map; /* T-DUMP-CB */
   FILE *fp; /* T-DUMP-CB */
   uint8_t hash[32]; /* T-DUMP-CB */
   char hex[65]; /* T-DUMP-CB */

   if (!path || !path[0]) /* T-DUMP-CB */
      return; /* T-DUMP-CB */
   ne = os_get_option("LG1XX_DUMP_CB_N"); /* T-DUMP-CB */
   if (ne && ne[0]) { /* T-DUMP-CB */
      long v = strtol(ne, NULL, 0); /* T-DUMP-CB */
      if (v > 0) /* T-DUMP-CB */
         maxn = (unsigned)v; /* T-DUMP-CB */
      if (maxn > 64u) /* T-DUMP-CB */
         maxn = 64u; /* T-DUMP-CB */
   } /* T-DUMP-CB */
   if (seq >= maxn) /* T-DUMP-CB */
      return; /* T-DUMP-CB */
   if (!ctx->framebuffer.nr_cbufs || !ctx->framebuffer.cbufs[0].texture) /* T-DUMP-CB */
      return; /* T-DUMP-CB */
   pres = ctx->framebuffer.cbufs[0].texture; /* T-DUMP-CB */
   res = lg1xx_resource(pres); /* T-DUMP-CB */
   if (!res || !res->bo) /* T-DUMP-CB */
      return; /* T-DUMP-CB */
   stride = res->stride ? res->stride /* T-DUMP-CB */
                        : lg1xx_pad256_stride(pres->format, pres->width0); /* T-DUMP-CB */
   if (!stride || !pres->height0) /* T-DUMP-CB */
      return; /* T-DUMP-CB */
   bo_size = (uint64_t)lg1xx_bo_size(res->bo); /* T-DUMP-CB */
   bytes = (uint64_t)stride * (uint64_t)pres->height0; /* T-DUMP-CB: 3,276,800 @800x800/pitch4096 */
   if (bytes > bo_size) /* T-DUMP-CB */
      bytes = bo_size; /* T-DUMP-CB: 绝不读出 BO 之外 */
   if (!bytes) /* T-DUMP-CB */
      return; /* T-DUMP-CB */
   /* 与去瓦同款的读前等待：flush 时提交可能仍在写该 BO，不等待会 dump 到中间态。
    * 只在门开时发生（默认路径零等待、零代价）。 */
   lg1xx_bo_wait_idle(res->bo, os_time_get_nano() + 3000000000ull); /* T-DUMP-CB */
   if (ctx->last_seq) { /* T-DUMP-CB */
      struct lg1xx_fence *f = lg1xx_fence_create(ctx->ctx, ctx->last_seq); /* T-DUMP-CB */
      if (f) { /* T-DUMP-CB */
         lg1xx_fence_wait(f, os_time_get_nano() + 3000000000ull); /* T-DUMP-CB */
         lg1xx_fence_destroy(f); /* T-DUMP-CB */
      } /* T-DUMP-CB */
   } /* T-DUMP-CB */
   map = lg1xx_bo_map(res->bo); /* T-DUMP-CB */
   if (!map || map == MAP_FAILED) /* T-DUMP-CB */
      return; /* T-DUMP-CB */
   fp = fopen(path, "ab"); /* T-DUMP-CB: 追加、header-free 整块 raw */
   if (!fp) { /* T-DUMP-CB */
      fprintf(stderr, "[dump-cb] fopen failed: %s\n", path); /* T-DUMP-CB */
      return; /* T-DUMP-CB */
   } /* T-DUMP-CB */
   if (fwrite(map, 1, (size_t)bytes, fp) != (size_t)bytes) { /* T-DUMP-CB */
      fprintf(stderr, "[dump-cb] short write (%llu B) -> %s\n", /* T-DUMP-CB */
              (unsigned long long)bytes, path); /* T-DUMP-CB */
      fclose(fp); /* T-DUMP-CB */
      return; /* T-DUMP-CB */
   } /* T-DUMP-CB */
   fclose(fp); /* T-DUMP-CB */
   lg1xx_sha256(map, (size_t)bytes, hash); /* T-DUMP-CB: 复用既有自包含 SHA-256 */
   for (i = 0; i < 32; i++) /* T-DUMP-CB */
      snprintf(hex + i * 2, 3, "%02x", hash[i]); /* T-DUMP-CB */
   hex[64] = '\0'; /* T-DUMP-CB */
   fprintf(stderr, /* T-DUMP-CB */
           "[dump-cb] seq=%u n=%u off=%llu bytes=%llu stride=%u %ux%u fmt=%s sha256=%s\n", /* T-DUMP-CB */
           seq, maxn, (unsigned long long)((uint64_t)seq * bytes), /* T-DUMP-CB */
           (unsigned long long)bytes, stride, pres->width0, pres->height0, /* T-DUMP-CB */
           util_format_name(pres->format), hex); /* T-DUMP-CB */
   seq++; /* T-DUMP-CB */
} /* T-DUMP-CB */

static int /* T-TILED-read */
lg1xx_read_detile_mode(void) /* T-TILED-read */
{ /* T-TILED-read */
   const char *ev = os_get_option("LG1XX_READ_DETILE"); /* T-TILED-read */
   if (!ev || !ev[0]) /* T-TILED-read */
      ev = os_get_option("LG1XX_TILED_READ"); /* T-TILED-read: R1 期别名，等价接受 */
   if (ev && ev[0]) { /* T-TILED-read */
      if (strcmp(ev, "0") == 0) /* T-READ-DETILE-DEFAULT */
         return 0; /* T-READ-DETILE-DEFAULT: 显式 =0 → 逐字节回退旧行为（A/B、rollback） */
      return strcmp(ev, "all") == 0 ? 2 : 1; /* T-TILED-read */
   } /* T-TILED-read */
   return 1; /* T-READ-DETILE-DEFAULT: 默认开 = 窗口14 档①/② 的 LG1XX_READ_DETILE=1 语义 */
} /* T-TILED-read */
static void *
lg1xx_transfer_map(struct pipe_context *pctx,
                   struct pipe_resource *resource,
                   unsigned level,
                   unsigned usage,
                   const struct pipe_box *box,
                   struct pipe_transfer **ptransfer)
{
   struct lg1xx_resource *res = lg1xx_resource(resource);
   struct lg1xx_context *ctx = lg1xx_context(pctx);
   struct pipe_transfer *transfer;
   void *map;
   unsigned stride, layer_stride, blocksize;

   map = lg1xx_bo_map(res->bo);
   if (map == MAP_FAILED)
      return NULL;

   /* GBM 读回根因修复（2026-09-07 主线）：glReadPixels 与 gbm_bo_map 都经
    * transfer_map(PIPE_MAP_READ) 读 BO。此前既不等待提交、也不做 CPU 缓存 flush，
    * 读到的常是 GPU 尚未从 L2 刷出的 stale DRAM（headless readback 全 0 /
    * bo-map 乱码）。对齐 lg1xx_cb_read 的可靠路径：先等 GPU 对该 BO 的写全部
    * 落地，再 dbar 全屏障 + msync(MS_SYNC|MS_INVALIDATE) 让 CPU 看到 DMA 写回。
    *
    * 两条等待互补，缺一不可：
    *  - lg1xx_bo_wait_idle（GEM_WAIT_IDLE）按 BO 等 GPU 写完成，context 无关，
    *    覆盖 gbm_bo_map 经 gbm 内部按需自建的独立 context 的读回：该 context 的
    *    ctx->last_seq==0，lg1xx_fence_wait 短路立即返回，等不到渲染 context
    *    最近一次提交的 fence，仅靠 dbar+msync 读到的仍是 GPU 尚未写穿的 stale
    *    DRAM（实测 bo-map 乱码、lg1xx_cb_read 同一 BO 却正确）；
    *  - lg1xx_fence_wait（WAIT_CS）等本 context 最近一次提交，覆盖 glReadPixels
    *    同 context 快路径。
    * PIPE_MAP_WRITE（上传）无需此 flush。 */
   if (usage & PIPE_MAP_READ) {
      struct lg1xx_fence *f;

      lg1xx_bo_wait_idle(res->bo, lg1xx_read_wait_deadline_ns());

      /* M2 §5.2 跨 context 读回：gbm_bo_map 经 gbm 按需自建的独立 context
       * 读回，其 ctx->last_seq==0（从未提交）→ lg1xx_fence_create(ctx,0) 的
       * fence 在 lg1xx_fence_wait 内 seq==0 短路、不发 WAIT_CS，等不到渲染
       * context 的提交。改用 winsys 记录的全局最近提交 (ctx_id, seq) 构造
       * fence，让 WAIT_CS 等渲染 context 的真实 fence（与 lg1xx_cb_read 语义
       * 对齐）。同 context 的 glReadPixels 仍走 ctx->last_seq 快路径。 */
      if (ctx->last_seq)
         f = lg1xx_fence_create(ctx->ctx, ctx->last_seq);
      else
         f = lg1xx_winsys_last_submit_fence(lg1xx_bo_winsys(res->bo));

      lg1xx_fence_wait(f, lg1xx_read_wait_deadline_ns());
      lg1xx_fence_destroy(f);
      __builtin_loongarch_dbar(0);
      msync(map, lg1xx_bo_size(res->bo), MS_SYNC | MS_INVALIDATE);
   }

   transfer = CALLOC_STRUCT(pipe_transfer);
   if (!transfer)
      return NULL;

   pipe_resource_reference(&transfer->resource, resource);
   transfer->level = level;
   transfer->usage = usage;
   transfer->box = *box;

   blocksize = util_format_get_blocksize(resource->format);
   /* T-PITCH-POW2: unify 档也走 `res->stride` —— 对**表面**它是 pow2 行距（与 slot38/SRD 同源）；
    * 对 **PIPE_BUFFER** 它是创建时设的 `templ->width0`，**不可**走 pad256/pow2
    * （否则 300 B 的 buffer 会报 stride 512 ⇒ 传输语义被改）。 */
   stride = ((os_get_option("LG1XX_STRIDE_TRUTH") || /* T-PITCH-POW2 */
              lg1xx_pitch_unify_enabled()) && lg1xx_resource(resource)->stride) /* T-STRIDE-TRUTH */
               ? lg1xx_resource(resource)->stride /* T-STRIDE-TRUTH */
               : lg1xx_pad256_stride(resource->format, resource->width0); /* T-STRIDE-TRUTH */
   layer_stride = util_format_get_2d_size(resource->format, stride,
                                          resource->height0);

   transfer->stride = stride;
   transfer->layer_stride = layer_stride;

   *ptransfer = transfer;
   /* SRD-ALIGN: CPU 写经本指针 ⇒ 该 BO 物理布局变为线性（最后写者胜），
    * 并同步声明给 DDX/DC。 */
   if (usage & PIPE_MAP_WRITE)
      lg1xx_resource_set_layout(res, LG1XX_SURF_MODE_LINEAR);
   /* T-CB-SRD-FORMAT: 去瓦片只覆盖 4 B/px；其余格式此前**静默**返回 tiled。 */
   if ((usage & PIPE_MAP_READ) && res->tiled && /* T-CB-SRD-FORMAT */
       resource->target != PIPE_BUFFER && level == 0 && blocksize != 4 && /* T-CB-SRD-FORMAT */
       lg1xx_read_detile_mode() != 0 && lg1xx_cb_srd_strict()) { /* T-CB-SRD-FORMAT */
      static bool warned_detile_fmt = false; /* T-CB-SRD-FORMAT */
      if (!warned_detile_fmt) { /* T-CB-SRD-FORMAT */
         warned_detile_fmt = true; /* T-CB-SRD-FORMAT */
         fprintf(stderr, "[lg1xx-reject] read-detile-unsupported: fmt=%s " /* T-CB-SRD-FORMAT */
                 "blocksize=%u -> returns raw tiled data (no detiler)\n", /* T-CB-SRD-FORMAT */
                 util_format_name(resource->format), blocksize); /* T-CB-SRD-FORMAT */
      } /* T-CB-SRD-FORMAT */
   } /* T-CB-SRD-FORMAT */
   if ((usage & PIPE_MAP_READ) && /* T-TILED-read */
       (lg1xx_read_detile_mode() == 2 || /* T-TILED-read */
        (lg1xx_read_detile_mode() == 1 && res->tiled)) && /* T-TILED-read */
       !res->present_linear && /* T-PRESENT-DETILE-R2-CHAIN: 已线性化 ⇒ 勿二次去瓦片 */
       resource->target != PIPE_BUFFER && level == 0 && blocksize == 4 && /* T-TILED-read */
       !(resource->width0 & 3u) && !(resource->height0 & 3u)) { /* T-TILED-read */
      uint64_t bytes = (uint64_t)resource->width0 * resource->height0 * 4u; /* T-TILED-read */
 /* T-TILED-read */
      if (res->detile_bytes < bytes) { /* T-TILED-read */
         FREE(res->detile); /* T-TILED-read */
         res->detile = MALLOC(bytes); /* T-TILED-read */
         res->detile_bytes = res->detile ? bytes : 0; /* T-TILED-read */
      } /* T-TILED-read */
      if (res->detile && /* T-TILED-read */
          lg1xx_detile_rgba8_pitch(map, lg1xx_bo_size(res->bo), /* T-TILED-read-pitchfix */
                             resource->width0, resource->height0, /* T-TILED-read */
                             res->stride ? (res->stride / blocksize) /* T-TILED-read-pitchfix */
                                         : lg1xx_image_srd_pitch(resource->width0), /* T-TILED-read-pitchfix */
                             res->detile)) { /* T-TILED-read */
         /* T-PAD-256: 去瓦片输出是**紧凑** w*h*4 ⇒ 该视图行距/层距回退未 pad。 */
         stride = util_format_get_stride(resource->format, resource->width0); /* T-PAD-256 */
         layer_stride = util_format_get_2d_size(resource->format, stride, /* T-PAD-256 */
                                                resource->height0); /* T-PAD-256 */
         transfer->stride = stride; /* T-PAD-256 */
         transfer->layer_stride = layer_stride; /* T-PAD-256 */
         return (uint8_t *)res->detile + /* T-TILED-read */
                (uint64_t)box->z * layer_stride + /* T-TILED-read */
                (uint64_t)box->y * stride + /* T-TILED-read */
                (uint64_t)box->x * blocksize; /* T-TILED-read */
      } /* T-TILED-read */
   } /* T-TILED-read */

   /* Linear layout: offset by layer/row, and x within the block. */
   return (uint8_t *)map +
          (uint64_t)box->z * layer_stride +
          (uint64_t)box->y * stride +
          (uint64_t)box->x * blocksize;
}

static void
lg1xx_transfer_flush_region(struct pipe_context *pctx,
                            struct pipe_transfer *transfer,
                            const struct pipe_box *box)
{
}

static void
lg1xx_transfer_unmap(struct pipe_context *pctx,
                     struct pipe_transfer *transfer)
{
   /* 上传方向的一致性屏障 (遗留④): PIPE_MAP_WRITE 的 transfer 是 CPU 往 BO 写,
    * GPU 之后才会读它。UMA 下 CPU 脏行不保证已到 DRAM, 必须 dbar(0)+msync
    * (MS_SYNC) 后才能提交 (读回方向 transfer_map(READ) 早就有对称屏障)。
    * 只对 WRITE 生效: READ transfer 的屏障已在 map 时做过, 不重复。 */
   if (transfer->resource && (transfer->usage & PIPE_MAP_WRITE)) {
      struct lg1xx_resource *res = lg1xx_resource(transfer->resource);
      lg1xx_present_invalidate(lg1xx_context(pctx)); /* T-PRESENT-DETILE-STRIDE-TRUTH: CPU 上传写 BO */
      if (res->bo)
         lg1xx_cpu_upload_barrier(lg1xx_bo_map(res->bo), lg1xx_bo_size(res->bo));
      else
         lg1xx_cpu_dbar();

      /* 纹理 BO 取证（LG1XX_DUMP_TEX，默认关闭 → 零行为；PIPE_BUFFER 走
       * buffer_subdata 路径，不在此重复 dump）。 */
      if (transfer->resource->target != PIPE_BUFFER)
         lg1xx_tex_dump_bo(res, transfer->resource, transfer->level);
   }

   pipe_resource_reference(&transfer->resource, NULL);
   FREE(transfer);
}

static void
lg1xx_buffer_subdata(struct pipe_context *pctx,
                     struct pipe_resource *resource,
                     unsigned usage, unsigned offset,
                     unsigned size, const void *data)
{
   struct lg1xx_resource *res = lg1xx_resource(resource);
   void *map = lg1xx_bo_map(res->bo);

   if (map != MAP_FAILED) {
      memcpy((uint8_t *)map + offset, data, size);
      /* 遗留④: 直写 BO 后立刻做上传屏障, GPU 读到的才是新内容。 */
      lg1xx_cpu_upload_barrier(map, lg1xx_bo_size(res->bo));
   }
}

static void
lg1xx_texture_subdata(struct pipe_context *pctx,
                      struct pipe_resource *resource,
                      unsigned level,
                      unsigned usage,
                      const struct pipe_box *box,
                      const void *data,
                      unsigned stride,
                      uintptr_t layer_stride)
{
   struct lg1xx_resource *res = lg1xx_resource(resource);
   void *map;
   unsigned blocksize, dst_stride, dst_layer_stride, lw, lh;
   unsigned z, y;

   (void)usage;
   lg1xx_present_invalidate(lg1xx_context(pctx)); /* T-PRESENT-DETILE-STRIDE-TRUTH: CPU 写 BO */

   if (!res || !res->bo)
      return;
   map = lg1xx_bo_map(res->bo);
   if (map == MAP_FAILED)
      return;
   /* SRD-ALIGN: 逐行线性 memcpy ⇒ 该 BO 物理布局变为线性（最后写者胜），
    * 并同步声明给 DDX/DC。 */
   lg1xx_resource_set_layout(res, LG1XX_SURF_MODE_LINEAR);

   blocksize = util_format_get_blocksize(resource->format);
   lw = u_minify(resource->width0, level);
   lh = u_minify(resource->height0, level);
   dst_stride = lg1xx_pad256_stride_level(resource->format, lw, level); /* T-PAD-256-CPU */
   dst_layer_stride = util_format_get_2d_size(resource->format, dst_stride, lh);

   /* The caller's row/layer strides are authoritative when given; otherwise
    * derive them from the box (a tightly-packed upload). */
   if (!stride)
      stride = util_format_get_stride(resource->format, box->width);
   if (!layer_stride)
      layer_stride = util_format_get_2d_size(resource->format, stride,
                                             box->height);

   for (z = 0; z < box->depth; z++) {
      const uint8_t *srow = (const uint8_t *)data + (uintptr_t)z * layer_stride;
      uint8_t *drow = (uint8_t *)map +
                      (uint64_t)(box->z + z) * dst_layer_stride;

      for (y = 0; y < box->height; y++) {
         memcpy(drow + (uint64_t)(box->y + y) * dst_stride +
                   (uint64_t)box->x * blocksize,
                srow + (uintptr_t)y * stride,
                (size_t)box->width * blocksize);
      }
   }

   /* 遗留④: 纹理上传完成后的 CPU 屏障 (UMA: CPU 脏行 → DRAM)。 */
   lg1xx_cpu_upload_barrier(map, lg1xx_bo_size(res->bo));

   /* 纹理 BO 取证（LG1XX_DUMP_TEX，默认关闭 → 零行为）。 */
   lg1xx_tex_dump_bo(res, resource, level);
}

/* ------------------------------------------------------------------ */
/* state objects (dummy handles)                                      */
/* ------------------------------------------------------------------ */

/* Each create_*_state callback has a distinct const-struct signature in the
 * pipe_context vtable, so provide typed (but still dummy) wrappers. */
#define DEFINE_CREATE_DUMMY_STATE(name, type)                       \
static void *                                                       \
name(struct pipe_context *pctx, const struct type *state)           \
{                                                                   \
   return MALLOC(1);                                                \
}

/* A1: blend/dsa/rasterizer are recorded by value (copied at bind time), so
 * their CSOs must be real pipe-state structs, not 1-byte dummies. */
static void *
lg1xx_create_blend_state(struct pipe_context *pctx,
                         const struct pipe_blend_state *state)
{
   struct pipe_blend_state *cso = MALLOC_STRUCT(pipe_blend_state);

   if (cso)
      *cso = *state;
   return cso;
}

static void *
lg1xx_create_dsa_state(struct pipe_context *pctx,
                       const struct pipe_depth_stencil_alpha_state *state)
{
   struct pipe_depth_stencil_alpha_state *cso =
      MALLOC_STRUCT(pipe_depth_stencil_alpha_state);

   if (cso)
      *cso = *state;
   return cso;
}

static void *
lg1xx_create_rs_state(struct pipe_context *pctx,
                      const struct pipe_rasterizer_state *state)
{
   struct pipe_rasterizer_state *cso = MALLOC_STRUCT(pipe_rasterizer_state);

   if (cso)
      *cso = *state;
   return cso;
}

/* P0 textured-path: a real sampler CSO (copy of pipe_sampler_state). */
static void *
lg1xx_create_sampler_state(struct pipe_context *pctx,
                           const struct pipe_sampler_state *state)
{
   struct lg1xx_sampler_state *s = CALLOC_STRUCT(lg1xx_sampler_state);

   if (s)
      s->state = *state;
   return s;
}

DEFINE_CREATE_DUMMY_STATE(lg1xx_create_compute_state, pipe_compute_state)
DEFINE_CREATE_DUMMY_STATE(lg1xx_create_shader_state, pipe_shader_state) /* unused stages */

/* Shader oracle (LG1XX_SHADER_ORACLE=1, diagnostic mode): obtain the shader's
 * machine code from the closed-source compiler through the out-of-process
 * oracle helper instead of running our own ACO, and install it through the same
 * path as LG1XX_VS_BIN/LG1XX_FS_BIN.  Returns the CSO on success, NULL when the
 * mode is off or the oracle had nothing/failed (the caller then runs ACO).
 *
 * The cache key is derived from the runtime shader itself: stage + the
 * vertex-element src_format signature + the serialized (RAW, pre-lowering) NIR
 * blob.  The blob is also shipped to the helper so it can write the evidence
 * trail (request.nir + meta.txt + shader.bin) required by the RUNBOOK.
 * GL_RENDERER / pipe_screen state are never touched here. */
static struct lg1xx_shader *
lg1xx_shader_oracle_try(const char *stage_name, const struct nir_shader *nir,
                        const uint32_t *fmts, unsigned nfmts)
{
   struct lg1xx_oracle_code code;
   struct lg1xx_shader *sh;
   void *blob = NULL;
   size_t blob_size = 0;
   bool ok;

   if (!lg1xx_oracle_enabled() || !nir)
      return NULL;

   if (lg1xx_nir_serialize(nir, &blob, &blob_size) != 0) {
      /* Serialization failure only costs the NIR part of the key + the evidence
       * copy; a store/map entry can still be found.  Not fatal. */
      blob = NULL;
      blob_size = 0;
   }

   ok = lg1xx_oracle_fetch(stage_name, fmts, nfmts, blob, blob_size, &code);
   free(blob);
   if (!ok)
      return NULL;

   sh = MALLOC_STRUCT(lg1xx_shader);
   if (!sh) {
      lg1xx_oracle_code_release(&code);
      return NULL;
   }
   memset(sh, 0, sizeof(*sh));
   /* P4a: upstream si_shader.c:7025-7026 initialises both indices to -1. */
   sh->face_vgpr_index = (signed char)-1;
   sh->ancillary_vgpr_index = (signed char)-1;
   lg1xx_shader_code_set(sh, code.dwords, code.num_dwords, false /* copy */);
   sh->code_is_oracle = true;
   /* The oracle product carries no .LoongGPU.config; pin the M0b static config
    * (same conservative bytes the B2 fallback uses).  Documented risk: if a
    * closed shader needs more SGPR/VGPR than that config declares, the shader
    * resource descriptor may under-size it. */
   memcpy(sh->config, lg1xx_shader_config, sizeof(sh->config));

   fprintf(stderr,
           "[oracle] %s installed: %u dw (%u B) sha8=%08x source=%s key=%016llx\n",
           stage_name, sh->num_dwords, sh->code_size, code.sha8, code.source,
           (unsigned long long)code.key);
   lg1xx_oracle_code_release(&code);
   return sh;
}

/* A4: compile a pipe_shader_state into an owned lg1xx_shader CSO.
 *
 * On PIPE_SHADER_IR_NIR input the NIR walker (lg1xx_compile_nir, B3/B4) is
 * used and the resulting config[10] carries the real SGPR/VGPR/scratch counts.
 * When there is no NIR input, or the walker rejects the shader (unsupported
 * intrinsic / control flow / register exhaustion), fall back to the B2 stub
 * (lg1xx_compile), which emits the canonical minimal shader; in that case the
 * config is pinned to the M0b static bytes lg1xx_shader_config so the fallback
 * never depends on a half-filled config.  On success the returned shader owns
 * sh->code (heap); lg1xx_delete_shader_state() releases it.  Returns NULL on
 * OOM / total failure (never crashes on a bad shader).
 *
 * LG1XX_SHADER_ORACLE=1 (diagnostic) short-circuits the whole ACO path: the
 * closed-compiler bytes from the oracle helper are installed instead (see
 * lg1xx_shader_oracle_try).  With the env var unset this is a single
 * lg1xx_oracle_enabled() check that returns false. */
/* GOV-0100 hard condition 1: mirror of the compiler-side gate
 * (lg1xx_compiler.c:lg1xx_ps_addr_from_compiler); static, internal linkage. */
static bool
lg1xx_ps_addr_from_compiler(void)
{
   const char *v = getenv("LG1XX_PS_ADDR_FROM_COMPILER");
   return v && v[0] && v[0] != '0';
}

static struct lg1xx_shader *
lg1xx_shader_compile(const struct pipe_shader_state *state,
                     lg1xx_shader_stage stage,
                     const uint32_t *attr_src_formats,
                     uint32_t num_attr_formats)
{
   struct lg1xx_compiler *compiler = NULL;
   struct lg1xx_program prog;
   struct lg1xx_shader *sh = NULL;
   const char *stage_name = stage == LG1XX_STAGE_VS ? "VS" : "FS";
   bool oracle = false;
   /* CR-A-002: 只有 lg1xx_compile_nir 成功才采信 prog.num_vgprs；
    * B2 stub 回退会把 config 钉成 lg1xx_shader_config，计数不可信 ⇒ 保持 0。 */
   unsigned vgprs_from_nir = 0;
   unsigned sgprs_from_nir = 0;   /* CR-A-003 */
   /* slot92/93/96 FS-head truth; same rc==0 guard as CR-A-002/003. */
   uint32_t ena_from_nir = 0;
   unsigned invgprs_from_nir = 0;
   /* P4a carriers; same rc==0 guard as CR-A-002/003. */
   uint32_t addr_from_nir = 0;
   unsigned ninsgpr_from_nir = 0;
   signed char face_from_nir = (signed char)-1;
   signed char anc_from_nir = (signed char)-1;
   int rc = -1;

   memset(&prog, 0, sizeof(prog));

   /* Shader oracle first: closed-compiler bytes replace our ACO product, so a
    * shader our compiler cannot handle yet still exercises the runtime chain.
    * The key/evidence use the RAW NIR (serialized inside the helper call, the
    * same form as LG1XX_DUMP_NIR); afterwards the NIR is lowered exactly as the
    * ACO path would, so a later ACO fallback (draw-time VS recompile after an
    * oracle miss) still sees the form lg1xx_compile_nir expects. */
   if (state->type == PIPE_SHADER_IR_NIR && state->ir.nir) {
      sh = lg1xx_shader_oracle_try(stage_name, state->ir.nir, attr_src_formats,
                                   num_attr_formats);
      oracle = (sh != NULL);
      if (oracle)
         lg1xx_nir_prepare(state->ir.nir);
   }

   if (!oracle) {
      compiler = lg1xx_compiler_create();
      if (!compiler)
         return NULL;

      if (state->type == PIPE_SHADER_IR_NIR && state->ir.nir) {
         /* 真实 NIR 回放 harness: LG1XX_DUMP_NIR=<path> 在 lower 之前把 st/mesa
          * 交来的 RAW nir_shader (变量 + load_deref 形态) 序列化落盘, 供离线回放
          * (tools/isa/m2b) 走同一条 lg1xx_nir_prepare + lg1xx_compile_nir 链路
          * 逐字节断言 VS 取指 prologue。VS 写 <path>, FS 写 <path>.fs (避免覆盖)。 */
         const char *nir_dump = os_get_option("LG1XX_DUMP_NIR");
         if (nir_dump && nir_dump[0]) {
            char p[1024];
            if (stage == LG1XX_STAGE_VS)
               snprintf(p, sizeof(p), "%s", nir_dump);
            else
               snprintf(p, sizeof(p), "%s.fs", nir_dump);
            if (lg1xx_nir_dump(state->ir.nir, p) == 0)
               fprintf(stderr, "[dump-nir] %s -> %s\n",
                       stage == LG1XX_STAGE_VS ? "VS" : "FS", p);
            else
               fprintf(stderr, "[dump-nir] FAILED to write %s\n", p);
         }

         /* P0 textured path: scalarize real GLSL IO/ALU before the ACO isel
          * (load_input/load_interpolated_input per-component + scalar ALU; the
          * tex instruction is left for the isel's nir_tex handling). */
         lg1xx_nir_prepare(state->ir.nir);
         rc = lg1xx_compile_nir(compiler, state->ir.nir, &prog,
                                attr_src_formats, num_attr_formats);
         if (rc == 0)
            vgprs_from_nir = prog.num_vgprs;   /* CR-A-002 */
         if (rc == 0)
            sgprs_from_nir = prog.num_sgprs;   /* CR-A-003 */
         if (rc == 0) {
            ena_from_nir = prog.ps_input_ena;
            invgprs_from_nir = prog.ps_input_vgprs;
            addr_from_nir = prog.spi_ps_input_addr;
            ninsgpr_from_nir = prog.num_input_sgprs;
            face_from_nir = prog.face_vgpr_index;
            anc_from_nir = prog.ancillary_vgpr_index;
         }
      }

      if (rc != 0) {
         struct lg1xx_compile_input in;

         /* ★静默回退是归因陷阱: B2 stub 是固定 5dw (VS 全顶点落 (0,0,0,1) /
          * FS 常量红), 真机现象 = 整帧清屏色, 与「取指/渲染坏了」外观一致
          * (B2控制流与整数-离线审计报告 §2.2)。这里显式打一条日志标明回退
          * 原因, 便于真机/日志归因 (纯 stderr, 零行为变化)。 */
         fprintf(stderr, "[dbg-stub] %s: isel/ACO rejected NIR (rc=%d) -> B2 stub "
                         "fallback (几何退化/常量红; 见审计报告 §2.2)\n",
                 stage == LG1XX_STAGE_VS ? "VS" : "FS", rc);

         memset(&in, 0, sizeof(in));
         in.stage = stage;
         rc = lg1xx_compile(compiler, &in, &prog);
         if (rc == 0)
            /* M0b fallback: config stays the static lg1xx_shader_config bytes. */
            memcpy(prog.config, lg1xx_shader_config, sizeof(prog.config));
      }

      lg1xx_compiler_destroy(compiler);

      if (rc != 0) {
         lg1xx_program_destroy(&prog);
         return NULL;
      }

      sh = MALLOC_STRUCT(lg1xx_shader);
      if (!sh) {
         lg1xx_program_destroy(&prog);
         return NULL;
      }
      sh->code = prog.code;           /* transfer ownership of the heap code */
      sh->code_owned = true;
      sh->code_is_oracle = false;
      sh->code_is_bin_override = false;
      sh->num_dwords = prog.num_dwords;
      sh->code_size = prog.code_size;
      sh->num_vgprs = vgprs_from_nir;   /* CR-A-002 (stub 回退 ⇒ 0) */
      sh->num_sgprs = sgprs_from_nir;   /* CR-A-003 (stub 回退 ⇒ 0) */
      sh->ps_input_ena = ena_from_nir;
      sh->ps_input_vgprs = invgprs_from_nir;
      /* GOV-0166/B: per-FS-input SPI map (prog -> shader).  Not a P4a carrier,
       * so propagated unconditionally; the consumer is gated by
       * LG1XX_SPI_INPUT_MAP (default off). */
      sh->num_fs_inputs = prog.num_fs_inputs;
      memset(sh->fs_inputs, 0, sizeof(sh->fs_inputs));
      if (prog.num_fs_inputs)
         memcpy(sh->fs_inputs, prog.fs_inputs,
                sizeof(prog.fs_inputs[0]) * prog.num_fs_inputs);
      /* GOV-0100 hard condition 1: default off -- the P4a carriers are only
       * propagated (and thus only ever consumed) when the arm is enabled. */
      if (lg1xx_ps_addr_from_compiler()) {
         sh->spi_ps_input_addr = addr_from_nir;
         sh->num_input_sgprs = ninsgpr_from_nir;
         sh->face_vgpr_index = face_from_nir;
         sh->ancillary_vgpr_index = anc_from_nir;
      }
      memcpy(sh->config, prog.config, sizeof(sh->config));
   }

   /* A3 format-feed: retain the (already-lowered) NIR + the src_format signature
    * so lg1xx_emit_draw can recompile the VS when the bound vertex_elements
    * change.  `state->ir.nir` is borrowed (owned by st/program, alive for this
    * CSO's lifetime).  NULL for FS / fallback (rc!=0) shaders. */
   sh->nir = (stage == LG1XX_STAGE_VS && state->type == PIPE_SHADER_IR_NIR)
                ? state->ir.nir : NULL;
   sh->num_attr_formats = 0;
   if (attr_src_formats && num_attr_formats) {
      sh->num_attr_formats = num_attr_formats < LG1XX_SHADER_MAX_ATTRS
                                ? num_attr_formats : LG1XX_SHADER_MAX_ATTRS;
      memcpy(sh->attr_src_formats, attr_src_formats,
             sh->num_attr_formats * sizeof(sh->attr_src_formats[0]));
   }

   /* G-MultiTex: 纹理单元掩码只在非 oracle 路径存在（oracle 的 sh 已 memset
    * 为 0 → 供给退化按绑定视图数，与旧行为一致）。 */
   sh->tex_units_mask = oracle ? 0 : prog.tex_units_mask;

   /* [dbg-shader] VS/FS 编译字节 dump（LG1XX_DUMP_SHADER=1）。VS 顶点取指层调试用。 */
   if (os_get_option("LG1XX_DUMP_SHADER")) {
      unsigned i;
      fprintf(stderr, "[dbg-shader] stage=%s num_dwords=%u sgprs=%u vgprs=%u%s\n",
              stage == LG1XX_STAGE_VS ? "VS" : "FS",
              sh->num_dwords, oracle ? 0 : prog.num_sgprs,
              oracle ? 0 : prog.num_vgprs, oracle ? " (oracle)" : "");
      for (i = 0; i < sh->num_dwords; i++)
         fprintf(stderr, "  dw[%02u] 0x%08x\n", i, sh->code[i]);
   }
   return sh;
}

/* Recompile the bound VS when the vertex-element src_format signature differs
 * from what ctx->vs was compiled for.  create_vs_state runs before
 * bind_vertex_elements_state, so the first compile has no src_format; this is
 * where the draw-time vertex_elements feed the isel (3attr format 源修复).
 * The NIR is already lowered (lg1xx_nir_prepare ran at first compile), so this
 * calls lg1xx_compile_nir directly without re-lowering.  On failure the old
 * code is kept.  Returns the (possibly recompiled) VS. */
static struct lg1xx_shader *
lg1xx_vs_ensure_format(struct lg1xx_context *ctx)
{
   struct lg1xx_shader *vs = ctx->vs;
   struct lg1xx_vertex_elements *ve = ctx->vertex_elements;
   uint32_t fmts[LG1XX_SHADER_MAX_ATTRS];
   unsigned n = 0;
   bool same;

   if (!vs || !vs->nir)
      return vs;   /* no retained NIR (FS / fallback): nothing to recompile */

   if (ve) {
      for (n = 0; n < ve->count && n < LG1XX_SHADER_MAX_ATTRS; n++)
         fmts[n] = (uint32_t)ve->elements[n].src_format;
   }

   same = (n == vs->num_attr_formats);
   if (same) {
      for (unsigned i = 0; i < n; i++)
         if (fmts[i] != vs->attr_src_formats[i]) { same = false; break; }
   }
   if (same)
      return vs;

   /* Shader oracle (LG1XX_SHADER_ORACLE=1): the draw-time recompile is where the
    * src_format signature is finally known, so it is also the most precise
    * oracle key.  On success the VS code is replaced and the formats recorded so
    * the `same` check above stops re-fetching every draw; on failure the ACO
    * path below runs exactly as before. */
   if (lg1xx_oracle_enabled()) {
      struct lg1xx_shader *osh = lg1xx_shader_oracle_try("VS", vs->nir, fmts, n);

      if (osh) {
         lg1xx_shader_code_set(vs, osh->code, osh->num_dwords, true /* own */);
         vs->code_is_oracle = true;
         vs->num_vgprs = 0;   /* CR-A-002: 闭源字节无真实计数 ⇒ 回落代理条件 */
         vs->num_sgprs = 0;   /* CR-A-003: 闭源字节无真实计数 ⇒ 回落 init。 */
         memcpy(vs->config, osh->config, sizeof(vs->config));
         vs->num_attr_formats = n;
         memcpy(vs->attr_src_formats, fmts, n * sizeof(fmts[0]));
         fprintf(stderr,
                 "[oracle] VS draw-recompile (src_format aware): %u dw attrs=%u\n",
                 vs->num_dwords, n);
         if (os_get_option("LG1XX_DUMP_SHADER")) {
            unsigned i;
            fprintf(stderr,
                    "[dbg-shader] VS-RECOMPILE num_dwords=%u sgprs=0 vgprs=0 attrs=%u (oracle)\n",
                    vs->num_dwords, n);
            for (i = 0; i < vs->num_dwords; i++)
               fprintf(stderr, "  dw[%02u] 0x%08x\n", i, vs->code[i]);
         }
         FREE(osh);   /* code ownership moved into vs */
         goto vs_recompiled;
      }
   }

   {
      struct lg1xx_compiler *compiler = lg1xx_compiler_create();
      struct lg1xx_program prog;
      int rc = -1;

      if (compiler) {
         memset(&prog, 0, sizeof(prog));
         rc = lg1xx_compile_nir(compiler, vs->nir, &prog, fmts, n);
         lg1xx_compiler_destroy(compiler);
      }
      if (rc != 0)
         return vs;   /* keep the old code on failure */

      lg1xx_shader_code_set(vs, prog.code, prog.num_dwords, true /* own */);
      vs->code_is_oracle = false;
      vs->num_vgprs = prog.num_vgprs;   /* CR-A-002 */
      vs->num_sgprs = prog.num_sgprs;   /* CR-A-003 */
      memcpy(vs->config, prog.config, sizeof(vs->config));
      vs->num_attr_formats = n;
      memcpy(vs->attr_src_formats, fmts, n * sizeof(fmts[0]));

      /* [dbg-shader] ensure_format 重编结果 dump（LG1XX_DUMP_SHADER=1）。
       * 首次编译 (create_vs_state) 无 src_format，dump 恒为兜底 maxcomp 版本；
       * 此处补 dump draw 时重编、src_format 驱动后的最终 VS 取指
       * (3attr/vec3: xyzw×2 + xy×1)。无 env 时零行为。 */
      if (os_get_option("LG1XX_DUMP_SHADER")) {
         unsigned i;
         fprintf(stderr, "[dbg-shader] VS-RECOMPILE num_dwords=%u sgprs=%u vgprs=%u attrs=%u\n",
                 vs->num_dwords, prog.num_sgprs, prog.num_vgprs, n);
         for (i = 0; i < vs->num_dwords; i++)
            fprintf(stderr, "  dw[%02u] 0x%08x\n", i, vs->code[i]);
      }
   }

vs_recompiled:
   /* 真实 NIR 回放 harness: 把 draw 期才知的 vertex_elements.src_format
    * 写 <path>.fmt sidecar (文本: 首行 count, 其后每行一个 hex pipe_format),
    * 供离线回放按与 arena SRD 同源的格式喂给 lg1xx_compile_nir。ACO 与 oracle
    * 两条重编路径共用（取证口径一致）。 */
   {
      const char *nir_dump = os_get_option("LG1XX_DUMP_NIR");
      if (nir_dump && nir_dump[0] && n > 0) {
         char p[1024];
         FILE *fp;
         snprintf(p, sizeof(p), "%s.fmt", nir_dump);
         fp = fopen(p, "w");
         if (fp) {
            fprintf(fp, "%u\n", n);
            for (unsigned i = 0; i < n; i++)
               fprintf(fp, "0x%08x\n", fmts[i]);
            fclose(fp);
            fprintf(stderr, "[dump-nir] src_format (%u) -> %s\n", n, p);
         } else {
            fprintf(stderr, "[dump-nir] FAILED to write %s\n", p);
         }
      }
   }
   return vs;
}

static void *
lg1xx_create_vs_state(struct pipe_context *pctx, const struct pipe_shader_state *state)
{
   /* vertex_elements 尚未绑定 (create_vs_state 先于 bind_vertex_elements_state),
    * 故首次编译无 src_format; lg1xx_emit_draw 里 lg1xx_vs_ensure_format 会按
    * 实际绑定的 vertex_elements 重编。 */
   return lg1xx_shader_compile(state, LG1XX_STAGE_VS, NULL, 0);
}

static void *
lg1xx_create_fs_state(struct pipe_context *pctx, const struct pipe_shader_state *state)
{
   return lg1xx_shader_compile(state, LG1XX_STAGE_FS, NULL, 0);
}

static void
lg1xx_delete_shader_state(struct pipe_context *pctx, void *state)
{
   struct lg1xx_shader *sh = (struct lg1xx_shader *)state;

   if (sh) {
      if (sh->code_owned)
         free((void *)sh->code);   /* owned .text (heap: ACO / oracle / copied golden bin) */
      FREE(sh);
   }
}

static void
lg1xx_bind_vs_state(struct pipe_context *pctx, void *state)
{
   lg1xx_state_bind_vs_state(lg1xx_context(pctx), state);
}

static void
lg1xx_bind_fs_state(struct pipe_context *pctx, void *state)
{
   lg1xx_state_bind_fs_state(lg1xx_context(pctx), state);
}

static void
lg1xx_bind_blend_state(struct pipe_context *pctx, void *state)
{
   lg1xx_state_bind_blend_state(lg1xx_context(pctx), state);
}

static void
lg1xx_bind_dsa_state(struct pipe_context *pctx, void *state)
{
   lg1xx_state_bind_dsa_state(lg1xx_context(pctx), state);
}

static void
lg1xx_bind_rasterizer_state(struct pipe_context *pctx, void *state)
{
   lg1xx_state_bind_rasterizer_state(lg1xx_context(pctx), state);
}

static void
lg1xx_bind_vertex_elements_state(struct pipe_context *pctx, void *state)
{
   lg1xx_state_bind_vertex_elements_state(lg1xx_context(pctx), state);
}

static void *
lg1xx_create_vertex_elements(struct pipe_context *pctx,
                             unsigned count,
                             const struct pipe_vertex_element *state)
{
   struct lg1xx_vertex_elements *ve;

   if (count > PIPE_MAX_ATTRIBS)
      return NULL;

   ve = CALLOC_STRUCT(lg1xx_vertex_elements);
   if (!ve)
      return NULL;

   ve->count = count;
   if (count)
      memcpy(ve->elements, state, count * sizeof(ve->elements[0]));
   return ve;
}

static void
lg1xx_bind_dummy_state(struct pipe_context *pctx, void *state)
{
}

static void
lg1xx_delete_dummy_state(struct pipe_context *pctx, void *state)
{
   FREE(state);
}

static struct pipe_sampler_view *
lg1xx_create_sampler_view(struct pipe_context *pctx,
                          struct pipe_resource *texture,
                          const struct pipe_sampler_view *state)
{
   struct pipe_sampler_view *view = CALLOC_STRUCT(pipe_sampler_view);

   if (!view)
      return NULL;

   *view = *state;
   view->texture = NULL;
   pipe_resource_reference(&view->texture, texture);
   pipe_reference_init(&view->reference, 1);
   view->context = pctx;
   return view;
}

static void
lg1xx_sampler_view_destroy(struct pipe_context *pctx,
                           struct pipe_sampler_view *view)
{
   pipe_resource_reference(&view->texture, NULL);
   FREE(view);
}

/* P0 textured-path: record the bound sampler views (refcounted).  The views
 * carry the texture resource; at draw time the FS-bound view's BO VA is turned
 * into an image SRD and handed to the FS via the FS user-SGPR slots. */
static void
lg1xx_set_sampler_views(struct pipe_context *pctx, mesa_shader_stage shader,
                        unsigned start, unsigned count,
                        unsigned unbind_num_trailing_slots,
                        struct pipe_sampler_view **views)
{
   struct lg1xx_context *ctx = lg1xx_context(pctx);
   unsigned i;

   (void)unbind_num_trailing_slots;

   for (i = 0; i < count && (start + i) < PIPE_MAX_SHADER_SAMPLER_VIEWS; i++)
      pipe_sampler_view_reference(&ctx->sampler_views[shader][start + i],
                                  views ? views[i] : NULL);
   if (start + count > ctx->num_sampler_views[shader])
      ctx->num_sampler_views[shader] = start + count;
}

/* P0 textured-path: record the bound sampler CSOs.  The sampler state is a
 * driver-owned handle created by lg1xx_create_sampler_state; no refcount is
 * taken (the state tracker keeps them alive across the draw). */
static void
lg1xx_bind_sampler_states(struct pipe_context *pctx, mesa_shader_stage shader,
                          unsigned start, unsigned count, void **states)
{
   struct lg1xx_context *ctx = lg1xx_context(pctx);
   unsigned i;

   for (i = 0; i < count && (start + i) < PIPE_MAX_SAMPLERS; i++)
      ctx->samplers[shader][start + i] = (struct lg1xx_sampler_state *)states[i];
}

static void
lg1xx_delete_sampler_state(struct pipe_context *pctx, void *state)
{
   FREE(state);
}

static void
lg1xx_set_clip_state(struct pipe_context *pctx,
                     const struct pipe_clip_state *state)
{
   lg1xx_state_set_clip_state(lg1xx_context(pctx), state);
}

static void
lg1xx_set_polygon_stipple(struct pipe_context *pctx,
                          const struct pipe_poly_stipple *state)
{
   lg1xx_state_set_polygon_stipple(lg1xx_context(pctx), state);
}

static void
lg1xx_set_sample_mask(struct pipe_context *pctx, unsigned sample_mask)
{
   lg1xx_state_set_sample_mask(lg1xx_context(pctx), sample_mask);
}

static void
lg1xx_set_scissor_states(struct pipe_context *pctx,
                         unsigned start_slot, unsigned num_scissors,
                         const struct pipe_scissor_state *state)
{
   lg1xx_state_set_scissor_states(lg1xx_context(pctx), start_slot,
                                  num_scissors, state);
}

static void
lg1xx_set_stencil_ref(struct pipe_context *pctx,
                      const struct pipe_stencil_ref state)
{
   lg1xx_state_set_stencil_ref(lg1xx_context(pctx), state);
}

static void
lg1xx_set_viewport_states(struct pipe_context *pctx,
                          unsigned start_slot, unsigned num_viewports,
                          const struct pipe_viewport_state *state)
{
   lg1xx_state_set_viewport_states(lg1xx_context(pctx), start_slot,
                                   num_viewports, state);
}

static void
lg1xx_set_framebuffer_state(struct pipe_context *pctx,
                            const struct pipe_framebuffer_state *state)
{
   if (debug_get_bool_option("LG1XX_TRACE", false))
      fprintf(stderr, "[dbg-fb] set_framebuffer_state nr_cbufs=%u cbuf0=%p w=%u h=%u\n",
              state->nr_cbufs,
              (void *)(state->nr_cbufs ? state->cbufs[0].texture : NULL),
              state->width, state->height);
   /* T-PRESENT-LINEAR-CB-R3: 与原地 CPU 去瓦片（PRESENT_DETILE）互斥告警。 */
   /* GOV-0457: PRESENT_DETILE 现在**默认开** ⇒ 冲突告警必须按"功能是否真的开"判，
    * 不能按"env 是否被设过"判（否则 `PRESENT_LINEAR_CB=1` 单独设时告警会漏报）。 */
   if (os_get_option("LG1XX_PRESENT_LINEAR_CB") && lg1xx_present_detile_enabled()) { /* T-PRESENT-LINEAR-CB-R3 */
      static bool warned_lcb; /* T-PRESENT-LINEAR-CB-R3 */
      if (!warned_lcb) { /* T-PRESENT-LINEAR-CB-R3 */
         warned_lcb = true; /* T-PRESENT-LINEAR-CB-R3 */
         fprintf(stderr, "[lg1xx-warn] LG1XX_PRESENT_LINEAR_CB=1 + LG1XX_PRESENT_DETILE=1 " /* T-PRESENT-LINEAR-CB-R3 */
                 "conflict: CB already linear; disable PRESENT_DETILE\n"); /* T-PRESENT-LINEAR-CB-R3 */
      } /* T-PRESENT-LINEAR-CB-R3 */
   } /* T-PRESENT-LINEAR-CB-R3 */
   for (unsigned i = 0; i < state->nr_cbufs && i < PIPE_MAX_COLOR_BUFS; i++) /* T-TILED-read */
      if (state->cbufs[i].texture) { /* T-TILED-read */
         /* T-PRESENT-LINEAR-CB-R3 / SRD-ALIGN: 布局真值与 CB 写模式一致。 */
         lg1xx_resource_set_layout( /* SRD-ALIGN */
            lg1xx_resource(state->cbufs[i].texture),
            os_get_option("LG1XX_PRESENT_LINEAR_CB") ? LG1XX_SURF_MODE_LINEAR
                                                     : LG1XX_SURF_MODE_TILED4);
         lg1xx_resource(state->cbufs[i].texture)->present_linear = false; /* T-PRESENT-DETILE-R2-CHAIN: 将按 TILED 重写 */
      } /* T-PRESENT-DETILE-R2-CHAIN */
   if (state->zsbuf.texture) /* T-TILED-read */
      lg1xx_resource_set_layout(lg1xx_resource(state->zsbuf.texture), /* SRD-ALIGN */
                                LG1XX_SURF_MODE_TILED4);
   lg1xx_state_set_framebuffer_state(lg1xx_context(pctx), state);
}

static void
lg1xx_set_constant_buffer(struct pipe_context *pctx,
                          mesa_shader_stage shader, uint index,
                          const struct pipe_constant_buffer *cb)
{
   lg1xx_state_set_constant_buffer(lg1xx_context(pctx), shader, index, cb);
}

static void
lg1xx_set_inlinable_constants(struct pipe_context *pctx,
                              mesa_shader_stage shader,
                              uint num_values, uint32_t *values)
{
}

static void
lg1xx_set_vertex_buffers(struct pipe_context *pctx,
                         unsigned count,
                         const struct pipe_vertex_buffer *buffers)
{
   lg1xx_state_set_vertex_buffers(lg1xx_context(pctx), count, buffers);
}

static void
lg1xx_set_shader_buffers(struct pipe_context *pctx,
                         mesa_shader_stage shader,
                         unsigned start_slot, unsigned count,
                         const struct pipe_shader_buffer *buffers,
                         unsigned writable_bitmask)
{
}

static void
lg1xx_set_shader_images(struct pipe_context *pctx,
                        mesa_shader_stage shader,
                        unsigned start_slot, unsigned count,
                        unsigned unbind_num_trailing_slots,
                        const struct pipe_image_view *images)
{
}

static void
lg1xx_set_window_rectangles(struct pipe_context *pctx, bool include,
                            unsigned num_rectangles,
                            const struct pipe_scissor_state *rects)
{
   lg1xx_state_set_window_rectangles(lg1xx_context(pctx), include,
                                     num_rectangles, rects);
}

static void
lg1xx_set_tess_state(struct pipe_context *pctx,
                     const float default_outer_level[4],
                     const float default_inner_level[2])
{
}

static void
lg1xx_set_min_samples(struct pipe_context *pctx, unsigned min_samples)
{
   lg1xx_state_set_min_samples(lg1xx_context(pctx), min_samples);
}

static void
lg1xx_set_sample_locations(struct pipe_context *pctx, size_t size,
                           const uint8_t *locations)
{
}

static void
lg1xx_set_patch_vertices(struct pipe_context *pctx, uint8_t patch_vertices)
{
   lg1xx_state_set_patch_vertices(lg1xx_context(pctx), patch_vertices);
}

static void
lg1xx_set_blend_color(struct pipe_context *pctx,
                      const struct pipe_blend_color *state)
{
   lg1xx_state_set_blend_color(lg1xx_context(pctx), state);
}

static struct pipe_stream_output_target *
lg1xx_create_stream_output_target(struct pipe_context *pctx,
                                  struct pipe_resource *res,
                                  unsigned buffer_offset,
                                  unsigned buffer_size)
{
   struct pipe_stream_output_target *t = CALLOC_STRUCT(pipe_stream_output_target);

   if (!t)
      return NULL;

   pipe_reference_init(&t->reference, 1);
   pipe_resource_reference(&t->buffer, res);
   t->buffer_offset = buffer_offset;
   t->buffer_size = buffer_size;
   return t;
}

static void
lg1xx_stream_output_target_destroy(struct pipe_context *pctx,
                                   struct pipe_stream_output_target *t)
{
   pipe_resource_reference(&t->buffer, NULL);
   FREE(t);
}

static void
lg1xx_set_stream_output_targets(struct pipe_context *pctx,
                                unsigned num_targets,
                                struct pipe_stream_output_target **targets,
                                const unsigned *offsets,
                                enum mesa_prim output_prim)
{
}

/* ------------------------------------------------------------------ */
/* queries (stubs)                                                    */
/* ------------------------------------------------------------------ */

struct lg1xx_query {
   unsigned query_type;
};

static struct pipe_query *
lg1xx_create_query(struct pipe_context *pctx, unsigned query_type, unsigned index)
{
   struct lg1xx_query *query = CALLOC_STRUCT(lg1xx_query);

   if (!query)
      return NULL;

   query->query_type = query_type;
   return (struct pipe_query *)query;
}

static void
lg1xx_destroy_query(struct pipe_context *pctx, struct pipe_query *query)
{
   FREE(query);
}

static bool
lg1xx_begin_query(struct pipe_context *pctx, struct pipe_query *query)
{
   return true;
}

static bool
lg1xx_end_query(struct pipe_context *pctx, struct pipe_query *query)
{
   return true;
}

static bool
lg1xx_get_query_result(struct pipe_context *pctx, struct pipe_query *query,
                       bool wait, union pipe_query_result *result)
{
   memset(result, 0, sizeof(*result));
   return true;
}

static void
lg1xx_set_active_query_state(struct pipe_context *pctx, bool enable)
{
}

static void
lg1xx_render_condition(struct pipe_context *pctx, struct pipe_query *query,
                       bool condition, enum pipe_render_cond_flag mode)
{
}

static void
lg1xx_get_query_result_resource(struct pipe_context *pctx,
                                struct pipe_query *q,
                                enum pipe_query_flags flags,
                                enum pipe_query_value_type result_type,
                                int index,
                                struct pipe_resource *resource,
                                unsigned offset)
{
}

/* ------------------------------------------------------------------ */
/* misc                                                               */
/* ------------------------------------------------------------------ */

static void
lg1xx_texture_barrier(struct pipe_context *pctx, unsigned flags)
{
}

static void
lg1xx_memory_barrier(struct pipe_context *pctx, unsigned flags)
{
}

static void
lg1xx_clear_texture(struct pipe_context *pctx, struct pipe_resource *res,
                    unsigned level, const struct pipe_box *box,
                    const void *data)
{
   /* T-CLEAR-TEXTURE: closed `pipe_context::clear_texture` is
    * `FUN_ram_002995a8` (ELF 0x1995a8, string "gsgpu_clear_texture failed");
    * it CREATES a surface and clears the caller's box (tiled -> u_blitter
    * rect clear; linear -> per-format clear).  Ours was an empty stub, i.e.
    * zero write coverage for glClearTex[Sub]Image.  Arm (default off) routes
    * to Mesa's reference CPU fallback util_clear_texture_sw() (u_surface.c),
    * which maps the box through transfer_map and fills it -- correct for the
    * LINEAR resources that clear_texture is normally used on.  Left OFF by
    * default because a TILED4 resource would be filled at linear offsets (the
    * separate transfer-map divergence T-XFER-TILED).  LG1XX_CLEAR_TEXTURE=0
    * (or unset) = legacy no-op, byte-for-byte. */
   const char *ct = os_get_option("LG1XX_CLEAR_TEXTURE"); /* T-CLEAR-TEXTURE */

   if (!ct || !ct[0] || ct[0] == '0') /* T-CLEAR-TEXTURE */
      return; /* T-CLEAR-TEXTURE: legacy = no write */
   util_clear_texture_sw(pctx, res, level, box, data); /* T-CLEAR-TEXTURE */
}

/* G8 (M3 收尾): sync_file CPU poll 回退。U1 已裁决 core syncobj 可用 →
 * fence_server_sync / import 默认走 SYNCOBJ_IN chunk 主路径。此 helper 仅在主路径
 * 失败（import/export 返回 -1）时用作回退：阻塞 poll 一个 sync_file fd 到 POLLIN
 * （readable == signalled），等价于在 CPU 侧等完外部 fence 再继续，不注册 GPU
 * SYNCOBJ_IN 等待。回退代码保留、默认不触发（主路径优先）。 */
static void
lg1xx_sync_file_cpu_wait(int fd)
{
   struct pollfd pfd;

   pfd.fd = fd;
   pfd.events = POLLIN;
   pfd.revents = 0;

   while (poll(&pfd, 1, -1) < 0) {
      if (errno != EINTR)
         break;
   }
}

/* G8 (M3 收尾): 跨进程 sync_file → drm_syncobj（SYNCOBJ_FD_TO_HANDLE +
 * IMPORT_SYNC_FILE），挂到 ctx->pending_syncobj 供下次提交作 SYNCOBJ_IN
 * （EXT_external_objects / DRI3 跨进程 fence）。主路径 = lg1xx_syncobj_import_sync_file
 * （U1 已裁决 core syncobj 可用）；回退 = import 返回 -1 时 CPU poll 该 fd（见上）。
 * 当前 pipe_fence_handle 恒为原生 seq fence（本驱动无 fence_from_fd），故本入口由
 * fence_server_sync 之外调用（预留接线）；单测 tools/isa/m3g8 直接覆盖。 */
void
lg1xx_fence_server_sync_import_sync_file(struct lg1xx_context *ctx,
                                         int sync_file_fd)
{
   int handle;

   if (sync_file_fd < 0)
      return;   /* invalid fd -> no-op */

   handle = lg1xx_syncobj_import_sync_file(lg1xx_ctx_winsys(ctx->ctx),
                                           sync_file_fd);
   if (handle < 0) {
      /* CPU poll 回退（代码保留；U1 已裁决可用故默认走主路径）。 */
      lg1xx_sync_file_cpu_wait(sync_file_fd);
      return;
   }

   /* A second server_sync before the next submit replaces the previous wait
    * (single-slot design); release the superseded handle to avoid a leak. */
   if (ctx->has_pending_syncobj && ctx->pending_syncobj)
      lg1xx_syncobj_destroy(lg1xx_ctx_winsys(ctx->ctx), ctx->pending_syncobj);

   ctx->pending_syncobj = (uint32_t)handle;
   ctx->has_pending_syncobj = true;
}

static void
lg1xx_fence_server_sync(struct pipe_context *pctx,
                        struct pipe_fence_handle *fence, uint64_t value)
{
   struct lg1xx_context *ctx = lg1xx_context(pctx);
   struct lg1xx_fence *f = (struct lg1xx_fence *)fence;
   int handle;

   (void)value;   /* timeline value: not supported (binary fences only) */

   if (!f)
      return;   /* no fence -> no-op */

   /* seq==0 == "already signalled". Per lg1xx_fence_export_syncobj that would
    * be a freshly-minted SIGNALED syncobj, so a SYNCOBJ_IN wait on it is a
    * no-op: drop any stale pending wait and do not register one. */
   if (lg1xx_fence_get_seq(f) == 0) {
      if (ctx->has_pending_syncobj && ctx->pending_syncobj) {
         lg1xx_syncobj_destroy(lg1xx_ctx_winsys(ctx->ctx), ctx->pending_syncobj);
         ctx->pending_syncobj = 0;
         ctx->has_pending_syncobj = false;
      }
      return;
   }

   /* Same-process native fence -> drm_syncobj handle (FENCE_TO_HANDLE
    * GET_SYNCOBJ); consumed by the next C1b submit as its SYNCOBJ_IN chunk. */
   handle = lg1xx_fence_export_syncobj(f);
   if (handle < 0)
      return;

   /* A second server_sync before the next submit replaces the previous wait
    * (single-slot design); release the superseded handle to avoid a leak. */
   if (ctx->has_pending_syncobj && ctx->pending_syncobj)
      lg1xx_syncobj_destroy(lg1xx_ctx_winsys(ctx->ctx), ctx->pending_syncobj);

   ctx->pending_syncobj = (uint32_t)handle;
   ctx->has_pending_syncobj = true;
}

static void
lg1xx_fence_server_signal(struct pipe_context *pctx,
                          struct pipe_fence_handle *fence, uint64_t value)
{
   struct lg1xx_context *ctx = lg1xx_context(pctx);
   int handle;

   (void)value;   /* timeline value: not supported (binary fences only) */

   if (!fence)
      return;   /* no fence -> no-op */

   /* Mint an unsignalled drm_syncobj; the next C1b submit carries it as a
    * SYNCOBJ_OUT chunk and, on completion, the kernel associates the submission
    * fence with it (drm_syncobj_replace_fence in loonggpu_cs_post_dependencies).
    * The target fence is a native seq fence; see the G8 report for the fence
    * completion note. */
   handle = lg1xx_syncobj_create(lg1xx_ctx_winsys(ctx->ctx), 0 /* flags */);
   if (handle < 0)
      return;

   /* A second server_signal before the next submit replaces the previous one. */
   if (ctx->has_pending_signal && ctx->pending_signal_syncobj)
      lg1xx_syncobj_destroy(lg1xx_ctx_winsys(ctx->ctx), ctx->pending_signal_syncobj);

   ctx->pending_signal_syncobj = (uint32_t)handle;
   ctx->has_pending_signal = true;
}

static bool
lg1xx_resource_commit(struct pipe_context *pctx, struct pipe_resource *res,
                      unsigned level, struct pipe_box *box, bool commit)
{
   return true;
}

static enum pipe_reset_status
lg1xx_get_device_reset_status(struct pipe_context *pctx)
{
   return PIPE_NO_RESET;
}

static void
lg1xx_invalidate_resource(struct pipe_context *pctx,
                          struct pipe_resource *resource)
{
}

static void
lg1xx_set_context_param(struct pipe_context *pctx,
                        enum pipe_context_param param, unsigned value)
{
}

static void
lg1xx_set_frontend_noop(struct pipe_context *pctx, bool enable)
{
}

static void
lg1xx_resource_release(struct pipe_context *pctx, struct pipe_resource *resource)
{
   pipe_resource_reference(&resource, NULL);
}

/* ------------------------------------------------------------------ */
/* context create / destroy                                           */
/* ------------------------------------------------------------------ */

static void
lg1xx_context_destroy(struct pipe_context *pctx)
{
   struct lg1xx_context *ctx = lg1xx_context(pctx);
   unsigned i, j;

   free(ctx->present_detile); /* T-PRESENT-DETILE-R2-CHAIN */
   ctx->present_detile = NULL; /* T-PRESENT-DETILE-R2-CHAIN */
   ctx->present_detile_bytes = 0; /* T-PRESENT-DETILE-R2-CHAIN */

   if (pctx->stream_uploader)
      u_upload_destroy(pctx->stream_uploader);

   if (ctx->arena)
      lg1xx_arena_destroy(ctx->arena);

   if (ctx->event_bo) {
      if (ctx->event_va)
         lg1xx_bo_va_unmap(ctx->event_bo, ctx->event_va);
      lg1xx_bo_destroy(ctx->event_bo);
   }
   if (ctx->event_bo2) {
      if (ctx->event_va2)
         lg1xx_bo_va_unmap(ctx->event_bo2, ctx->event_va2);
      lg1xx_bo_destroy(ctx->event_bo2);
   }
   if (ctx->warmup_cb_bo) {
      if (ctx->warmup_cb_va)
         lg1xx_bo_va_unmap(ctx->warmup_cb_bo, ctx->warmup_cb_va);
      lg1xx_bo_destroy(ctx->warmup_cb_bo);
   }

   if (ctx->submit)
      lg1xx_submit_destroy(ctx->submit);

   /* G8: release any pending syncobj handles (a fence_server_sync/signal that
    * never reached a submit) before tearing down the winsys context. */
   if (ctx->has_pending_syncobj && ctx->pending_syncobj)
      lg1xx_syncobj_destroy(lg1xx_ctx_winsys(ctx->ctx), ctx->pending_syncobj);
   if (ctx->has_pending_signal && ctx->pending_signal_syncobj)
      lg1xx_syncobj_destroy(lg1xx_ctx_winsys(ctx->ctx), ctx->pending_signal_syncobj);
   ctx->pending_syncobj = 0;
   ctx->has_pending_syncobj = false;
   ctx->pending_signal_syncobj = 0;
   ctx->has_pending_signal = false;

   /* §55 VMID 泄漏修复: 显式释放 fd 的 reserved VMID。dummy/render 双 CTX 共用
    * 同一 fd/fpriv->vm，故只解一次；必须在 lg1xx_ctx_destroy(ctx->ctx) 之前取
    * ws (lg1xx_ctx_winsys 需 ctx->ctx 有效)。内核 free_reserved 幂等，重复无害。 */
   if (ctx->ctx && !debug_get_bool_option("LG1XX_NO_RESERVE_VMID", false))
      lg1xx_winsys_unreserve_vmid(lg1xx_ctx_winsys(ctx->ctx));

   if (ctx->ctx) {
      lg1xx_ctx_destroy(ctx->ctx);
      ctx->ctx = NULL;
   }

   /* §67 并列泄漏: ctx1_dummy（ALLOC_CTX #1 的内核 ctx 对象）此前从未 FREE_CTX，
    * 补漏释放并置空。 */
   if (ctx->ctx1_dummy) {
      lg1xx_ctx_destroy(ctx->ctx1_dummy);
      ctx->ctx1_dummy = NULL;
   }

   /* A1: release refcounted state acquired by set_* (framebuffer surfaces,
    * vertex buffers, constant buffers). */
   for (i = 0; i < PIPE_MAX_COLOR_BUFS; i++)
      pipe_resource_reference(&ctx->framebuffer.cbufs[i].texture, NULL);
   pipe_resource_reference(&ctx->framebuffer.zsbuf.texture, NULL);
   pipe_resource_reference(&ctx->framebuffer.resolve, NULL);
   for (i = 0; i < PIPE_MAX_ATTRIBS; i++)
      pipe_resource_reference(&ctx->vertex_buffers[i].buffer.resource, NULL);
   for (i = 0; i < MESA_SHADER_STAGES; i++)
      for (j = 0; j < PIPE_MAX_CONSTANT_BUFFERS; j++)
         pipe_resource_reference(&ctx->constant_buffer[i][j].buffer, NULL);

   /* P0 textured-path: release the recorded sampler views (sampler CSOs are
    * driver-owned handles and are freed by delete_sampler_state, not here). */
   for (i = 0; i < MESA_SHADER_STAGES; i++)
      for (j = 0; j < PIPE_MAX_SHADER_SAMPLER_VIEWS; j++)
         pipe_sampler_view_reference(&ctx->sampler_views[i][j], NULL);

   FREE(ctx);
}

struct pipe_context *
lg1xx_context_create(struct pipe_screen *pscreen, void *priv, unsigned flags)
{
   struct lg1xx_screen *screen = lg1xx_screen(pscreen);
   struct lg1xx_context *ctx = CALLOC_STRUCT(lg1xx_context);
   struct pipe_context *pctx;

   if (!ctx)
      return NULL;

   pctx = &ctx->base;

   /* A1: initialize the recorded pipe-state defaults (256x256 viewport,
    * default blend/dsa/rasterizer, ~0 sample mask, ...) and mark everything
    * dirty so the first draw emits all state. */
   lg1xx_context_state_init(ctx);

   /* M2 multi-context fixed-VA fix: assign this context a unique 16MB fixed-VA
    * window before any BO is VA-mapped, so glmark2's multiple render contexts
    * no longer collide on the hardcoded 0x1050xxxx family. */
   ctx->va_base = lg1xx_alloc_va_base();

   /* G8: pending syncobj state is zero-initialised by CALLOC_STRUCT; reset
    * explicitly so the invariant is obvious and independent of the allocator. */
   ctx->pending_syncobj = 0;
   ctx->has_pending_syncobj = false;
   ctx->pending_signal_syncobj = 0;
   ctx->has_pending_signal = false;

   /* §67: 闭源客户端 ALLOC_CTX 两次，全部 CS 提交在 ctx_id=2 上。
    * 复刻：先建一个弃用的 ctx1，再建真正的渲染 ctx（将拿到 ctx_id=2）。 */
   ctx->ctx1_dummy = lg1xx_ctx_create(screen->ws, true);
   if (!ctx->ctx1_dummy) {
      FREE(ctx);
      return NULL;
   }
   ctx->ctx = lg1xx_ctx_create(screen->ws, false);
   if (!ctx->ctx) {
      FREE(ctx);
      return NULL;
   }
   /* C1b: per-context 提交容器（共享 bo_list/fence BO/专用 ring BO，M0b 配方）。 */
   ctx->submit = lg1xx_submit_create(ctx->ctx);
   if (!ctx->submit) {
      lg1xx_ctx_destroy(ctx->ctx);
      FREE(ctx);
      return NULL;
   }
   printf("[lg1xx] 双 CTX：dummy=%p render=%p（闭源同款 ctx_id=2 模式）\n",
          (void *)ctx->ctx1_dummy, (void *)ctx->ctx);

   /* §55: 动态 vmid 对照（无 RESERVE_VMID）。GOV-0168: reserve 是可观测的失败点。
    * 失败时**不改变策略**（本 VM 继续走内核动态 VMID = 现状语义，默认路径下发字节
    * 一字不动），但必须留下带 pid/ctx 的明确告警 —— 全局预留池只有 1 个
    * (内核 LOONGGPU_VM_MAX_RESERVED_VMID=1)，失败会在 dmesg 写
    * "Over limitation of reserved vmid"；两条日志必须能按 pid 对上，才可把
    * "撞预留池"与其它 fault/reset 区分开，不再静默退化。 */
   if (debug_get_bool_option("LG1XX_NO_RESERVE_VMID", false) == false) {
      if (lg1xx_winsys_reserve_vmid(screen->ws) != 0)
         fprintf(stderr,
                 "[lg1xx] VMID reserve failed (pid=%d ctx=%p) — falling back to "
                 "dynamic VMID (reserved pool exhausted?); see dmesg "
                 "'Over limitation of reserved vmid'\n",
                 (int)getpid(), (void *)ctx);
   }

   ctx->cb_surface_va = 0;   /* 待填：CB surface base (M1, capture lab) */
   ctx->no_submit = debug_get_bool_option("LG1XX_NO_SUBMIT", false); /* GOV-0466: 默认 false = 真提交；显式 1 = dump-only 逃逸 */

   /* F1 已回退（实验）：viewport 默认值疑似破坏 headless 裁剪语义，
    * 待 X 序列裁决后再决定落法。 */

   pctx->screen = pscreen;
   pctx->priv = priv;

   pctx->stream_uploader = u_upload_create_default(pctx);
   if (!pctx->stream_uploader) {
      /* GOV-0168: reserve 已在上方 (:6673) 执行 ⇒ 这条 **create 失败路径** 必须与
       * 销毁路径 (:6579-6580) 对称地归还，否则该 fd 的 reserved VMID 会一直占着
       * 全局唯一的预留槽，直到 fd 关闭（内核 vm_fini 兜底）。只在
       * u_upload_create_default 失败时进入；reserve 未成功/未开时，
       * lg1xx_vmid_free_reserved 幂等 no-op（内核 :463 判 vm->reserved_vmid）。 */
      if (ctx->ctx && !debug_get_bool_option("LG1XX_NO_RESERVE_VMID", false))
         lg1xx_winsys_unreserve_vmid(lg1xx_ctx_winsys(ctx->ctx));
      lg1xx_ctx_destroy(ctx->ctx);
      FREE(ctx);
      return NULL;
   }
   pctx->const_uploader = pctx->stream_uploader;

   pctx->destroy = lg1xx_context_destroy;
   pctx->flush = lg1xx_flush;
   pctx->clear = lg1xx_clear;
   pctx->clear_render_target = lg1xx_clear_render_target;
   pctx->clear_depth_stencil = lg1xx_clear_depth_stencil;
   pctx->resource_copy_region = lg1xx_resource_copy_region;
   pctx->image_copy_buffer = lg1xx_image_copy_buffer;
   pctx->generate_mipmap = lg1xx_generate_mipmap;
   pctx->blit = lg1xx_blit;
   pctx->flush_resource = lg1xx_flush_resource;
   pctx->create_query = lg1xx_create_query;
   pctx->destroy_query = lg1xx_destroy_query;
   pctx->begin_query = lg1xx_begin_query;
   pctx->end_query = lg1xx_end_query;
   pctx->get_query_result = lg1xx_get_query_result;
   pctx->set_active_query_state = lg1xx_set_active_query_state;
   pctx->render_condition = lg1xx_render_condition;
   pctx->get_query_result_resource = lg1xx_get_query_result_resource;
   pctx->buffer_map = lg1xx_transfer_map;
   pctx->texture_map = lg1xx_transfer_map;
   pctx->transfer_flush_region = lg1xx_transfer_flush_region;
   pctx->buffer_unmap = lg1xx_transfer_unmap;
   pctx->texture_unmap = lg1xx_transfer_unmap;
   pctx->buffer_subdata = lg1xx_buffer_subdata;
   pctx->texture_subdata = lg1xx_texture_subdata;
   pctx->invalidate_resource = lg1xx_invalidate_resource;
   pctx->set_context_param = lg1xx_set_context_param;
   pctx->set_frontend_noop = lg1xx_set_frontend_noop;
   pctx->resource_release = lg1xx_resource_release;
   pctx->set_debug_callback = u_default_set_debug_callback;
   pctx->clear_texture = lg1xx_clear_texture;
   /* T-CLEAR-BUFFER: left NULL on purpose.  Closed gsgpu also never
    * installs pipe_context::clear_buffer (its vtable installer
    * FUN_ram_00299858 writes only +0x230/+0x238/+0x240/+0x248), so its
    * calloc'd context keeps NULL and Mesa's clear_buffer_subdata_sw()
    * (main/bufferobj.c) performs glClearBuffer[Sub]Data.  Our previous
    * empty stub suppressed that fallback -> the clear silently did
    * nothing.  Leaving it NULL restores Mesa's own implementation. */
   pctx->fence_server_sync = lg1xx_fence_server_sync;
   pctx->fence_server_signal = lg1xx_fence_server_signal;
   pctx->texture_barrier = lg1xx_texture_barrier;
   pctx->memory_barrier = lg1xx_memory_barrier;
   pctx->resource_commit = lg1xx_resource_commit;
   pctx->get_sample_position = u_default_get_sample_position;
   pctx->get_device_reset_status = lg1xx_get_device_reset_status;

   /* State objects. */
   pctx->create_blend_state = lg1xx_create_blend_state;
   pctx->create_depth_stencil_alpha_state = lg1xx_create_dsa_state;
   pctx->create_fs_state = lg1xx_create_fs_state;
   pctx->create_rasterizer_state = lg1xx_create_rs_state;
   pctx->create_sampler_state = lg1xx_create_sampler_state;
   pctx->create_sampler_view = lg1xx_create_sampler_view;
   pctx->create_vertex_elements_state = lg1xx_create_vertex_elements;
   pctx->create_compute_state = lg1xx_create_compute_state;
   pctx->create_tcs_state = lg1xx_create_shader_state;
   pctx->create_tes_state = lg1xx_create_shader_state;
   pctx->create_gs_state = lg1xx_create_shader_state;
   pctx->create_vs_state = lg1xx_create_vs_state;
   pctx->create_ts_state = lg1xx_create_shader_state;
   pctx->create_ms_state = lg1xx_create_shader_state;
   pctx->bind_blend_state = lg1xx_bind_blend_state;
   pctx->bind_depth_stencil_alpha_state = lg1xx_bind_dsa_state;
   pctx->bind_sampler_states = lg1xx_bind_sampler_states;
   pctx->bind_fs_state = lg1xx_bind_fs_state;
   pctx->bind_rasterizer_state = lg1xx_bind_rasterizer_state;
   pctx->bind_vertex_elements_state = lg1xx_bind_vertex_elements_state;
   pctx->bind_compute_state = lg1xx_bind_dummy_state;
   pctx->bind_tcs_state = lg1xx_bind_dummy_state;
   pctx->bind_tes_state = lg1xx_bind_dummy_state;
   pctx->bind_gs_state = lg1xx_bind_dummy_state;
   pctx->bind_vs_state = lg1xx_bind_vs_state;
   pctx->bind_ts_state = lg1xx_bind_dummy_state;
   pctx->bind_ms_state = lg1xx_bind_dummy_state;
   pctx->delete_blend_state = lg1xx_delete_dummy_state;
   pctx->delete_depth_stencil_alpha_state = lg1xx_delete_dummy_state;
   pctx->delete_fs_state = lg1xx_delete_shader_state;
   pctx->delete_rasterizer_state = lg1xx_delete_dummy_state;
   pctx->delete_sampler_state = lg1xx_delete_sampler_state;
   pctx->delete_vertex_elements_state = lg1xx_delete_dummy_state;
   pctx->delete_compute_state = lg1xx_delete_dummy_state;
   pctx->delete_tcs_state = lg1xx_delete_dummy_state;
   pctx->delete_tes_state = lg1xx_delete_dummy_state;
   pctx->delete_gs_state = lg1xx_delete_dummy_state;
   pctx->delete_vs_state = lg1xx_delete_shader_state;
   pctx->delete_ts_state = lg1xx_delete_dummy_state;
   pctx->delete_ms_state = lg1xx_delete_dummy_state;
   pctx->set_blend_color = lg1xx_set_blend_color;
   pctx->set_clip_state = lg1xx_set_clip_state;
   pctx->set_constant_buffer = lg1xx_set_constant_buffer;
   pctx->set_inlinable_constants = lg1xx_set_inlinable_constants;
   pctx->set_sampler_views = lg1xx_set_sampler_views;
   pctx->set_shader_buffers = lg1xx_set_shader_buffers;
   pctx->set_shader_images = lg1xx_set_shader_images;
   pctx->set_framebuffer_state = lg1xx_set_framebuffer_state;
   pctx->set_polygon_stipple = lg1xx_set_polygon_stipple;
   pctx->set_sample_mask = lg1xx_set_sample_mask;
   pctx->set_scissor_states = lg1xx_set_scissor_states;
   pctx->set_stencil_ref = lg1xx_set_stencil_ref;
   pctx->set_vertex_buffers = lg1xx_set_vertex_buffers;
   pctx->set_viewport_states = lg1xx_set_viewport_states;
   pctx->set_window_rectangles = lg1xx_set_window_rectangles;
   pctx->sampler_view_destroy = lg1xx_sampler_view_destroy;
   pctx->sampler_view_release = u_default_sampler_view_release;
   pctx->draw_vbo = lg1xx_draw_vbo;
   pctx->draw_vertex_state = lg1xx_draw_vertex_state;
   pctx->launch_grid = lg1xx_launch_grid;
   pctx->create_stream_output_target = lg1xx_create_stream_output_target;
   pctx->stream_output_target_destroy = lg1xx_stream_output_target_destroy;
   pctx->set_stream_output_targets = lg1xx_set_stream_output_targets;
   pctx->set_min_samples = lg1xx_set_min_samples;
   pctx->set_sample_locations = lg1xx_set_sample_locations;
   pctx->set_tess_state = lg1xx_set_tess_state;
   pctx->set_patch_vertices = lg1xx_set_patch_vertices;

   return pctx;
}
