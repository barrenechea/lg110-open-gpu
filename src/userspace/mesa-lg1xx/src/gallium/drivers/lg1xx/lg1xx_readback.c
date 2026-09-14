/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 *
 * D2 readback/settle convergence (see lg1xx_readback.h).
 * T-CB-READ-GATE: 
 * T-CB-READ-GATE (2026-09-10): 本文件新增主 draw 路径的**门控入口**
 * T-CB-READ-GATE: lg1xx_cb_read_gated() 与**哨兵判据** lg1xx_cb_read_sentinel()；两者的成功
 * T-CB-READ-GATE: 判据都收敛到下面的 static lg1xx_cb_read_impl()。lg1xx_cb_read() 仍是
 * T-CB-READ-GATE: legacy 判据的公开入口，行为/打印与打补丁前逐字节相同（tools/isa/d2 基线）。
 */

#include "lg1xx_readback.h"

#include "lg1xx/drm/lg1xx_winsys.h"   /* lg1xx_bo_map / lg1xx_fence_wait */
#include "util/os_time.h"             /* os_time_get_nano */

#include <stdio.h>
#include <string.h>
#include <sys/mman.h>                 /* msync */
#include <unistd.h>                   /* usleep */
#include <stdlib.h>                   /* T-CB-READ-OFFSET: getenv / strtoul */

/* T-CB-READ-OFFSET (2026-09-10): 解析十进制或 0x 十六进制 dword 偏移/计数。
 * T-CB-READ-OFFSET: 仅被下面的区域分支调用；默认路径（env 未设）不进入这里。
 * T-CB-READ-OFFSET: 返回 false 时调用方回落到既有全帧路径。严格解析：整串必须
 * T-CB-READ-OFFSET: 消费完，无尾随字符。 */
static bool                                            /* T-CB-READ-OFFSET */
lg1xx_cb_read_parse_dw(const char *s, unsigned *out)   /* T-CB-READ-OFFSET */
{                                                      /* T-CB-READ-OFFSET */
   char *end = NULL;                                   /* T-CB-READ-OFFSET */
   unsigned long v;                                    /* T-CB-READ-OFFSET */
   /* T-CB-READ-OFFSET: 0x/0X 前缀 => 16 进制，否则 10 进制（不用 strtoul
    * T-CB-READ-OFFSET: base=0，避免前导 0 被当八进制解释）。 */
   int base = (s[0] == '0' && (s[1] == 'x' || s[1] == 'X')) ? 16 : 10; /* T-CB-READ-OFFSET */

   v = strtoul(s, &end, base);                         /* T-CB-READ-OFFSET */
   if (end == s || *end != '\0' || v > 0xfffffffful)   /* T-CB-READ-OFFSET */
      return false;                                    /* T-CB-READ-OFFSET */
   *out = (unsigned)v;                                 /* T-CB-READ-OFFSET */
   return true;                                        /* T-CB-READ-OFFSET */
}                                                      /* T-CB-READ-OFFSET */

/* T-CB-READ-GATE: env 门控真值解析（纯函数）。未设/空串/首字符 '0' ⇒ 关。 */
bool                                                                    /* T-CB-READ-GATE */
lg1xx_cb_gate_on(const char *opt)                                       /* T-CB-READ-GATE */
{                                                                       /* T-CB-READ-GATE */
   return opt && opt[0] && opt[0] != '0';                               /* T-CB-READ-GATE */
}                                                                       /* T-CB-READ-GATE */

/* T-CB-READ-GATE: 哨兵判据收敛（纯函数，便于离线单测断言真值表）。
 *   T-CB-READ-GATE: sentinel==0 ⇒ 退化为「非全零」（清屏色=透明黑时 nsent/covered 不可分）；
 *   T-CB-READ-GATE: 否则 settled = (清屏色在场且被覆盖) || (清屏色被完全覆盖且帧非全零)。
 * T-CB-READ-GATE: 与 legacy「65536 个 dword 全非零」的差别：**允许帧内存在 alpha=0 像素**
 * T-CB-READ-GATE: （0x00000000），只要清屏底仍在场（nsent>0）即判落地。 */
static bool                                                             /* T-CB-READ-GATE */
lg1xx_cb_sentinel_settled(unsigned nsent, unsigned covered, unsigned nonzero, /* T-CB-READ-GATE */
                          uint32_t sentinel)                            /* T-CB-READ-GATE */
{                                                                       /* T-CB-READ-GATE */
   if (sentinel == 0u)                                                  /* T-CB-READ-GATE */
      return nonzero > 0;                                               /* T-CB-READ-GATE */
   if (nsent > 0u && covered > 0u)                                      /* T-CB-READ-GATE */
      return true;                                                      /* T-CB-READ-GATE */
   if (covered == LG1XX_CB_DWORDS && nonzero > 0u)                      /* T-CB-READ-GATE */
      return true;                                                      /* T-CB-READ-GATE */
   return false;                                                        /* T-CB-READ-GATE */
}                                                                       /* T-CB-READ-GATE */

/* T-CB-READ-GATE: 读回核心。use_sentinel=false ⇒ legacy 判据（全帧非零），
 * T-CB-READ-GATE: 打印与循环节奏与打补丁前逐字节相同；true ⇒ 哨兵判据（多打一行明细）。 */
static bool                                                             /* T-CB-READ-GATE */
lg1xx_cb_read_impl(struct lg1xx_bo *cb_bo, struct lg1xx_fence *fence,   /* T-CB-READ-GATE */
                   unsigned deadline_ms, unsigned poll_ms,              /* T-CB-READ-GATE */
                   bool use_sentinel, uint32_t sentinel,                /* T-CB-READ-GATE */
                   struct lg1xx_cb_read_result *out)                    /* T-CB-READ-GATE */
{
   uint64_t abs_deadline;
   bool fence_ok;
   bool settled;  /* T-CB-READ-GATE */
   unsigned nonzero = 0;
   unsigned nsent = 0;      /* T-CB-READ-GATE: 哨兵在场 dword 数 */
   unsigned covered = 0;    /* T-CB-READ-GATE: 非哨兵（被覆盖）dword 数 */
   unsigned t = 0;
   uint32_t *p;

   if (out)
      memset(out, 0, sizeof(*out));

   /* D2: 单一可靠路径第 1 步 —— fence 等待。deadline_ms（相对）换算成绝对
    * deadline 交给 lg1xx_fence_wait（替换旧的手写 3s 硬编码）。seq==0 未提交
    * 在 lg1xx_fence_wait 内短路立即 true、不发 WAIT_CS ioctl。 */
   abs_deadline = (uint64_t)os_time_get_nano() +
                  (uint64_t)deadline_ms * 1000000ull;
   fence_ok = lg1xx_fence_wait(fence, abs_deadline);
   if (out)
      out->fence_ok = fence_ok;

   if (!cb_bo)
      return false;

   /* 第 2 步：LoongArch 全内存屏障（等价 __asm__("dbar 0")），确保其后的 CPU
    * 读不越过 GPU 写回的 fence/像素。 */
   __builtin_loongarch_dbar(0);

   /* 第 3+4 步：msync(MS_SYNC|MS_INVALIDATE) 使 CPU 缓存看到 GPU 的 DMA 写回，
    * 再读现有的 lg1xx_bo_map() 映射（不再另开新 mmap，R2/R4 探针已删）。 */
   p = (uint32_t *)lg1xx_bo_map(cb_bo);
   if (p == MAP_FAILED)
      return false;

   /* T-CB-READ-OFFSET (2026-09-10): 区域扫描旋钮，**默认关**。
    * T-CB-READ-OFFSET:
    * T-CB-READ-OFFSET:   LG1XX_CB_READ_OFF = <十进制|0x十六进制> dword 偏移（相对 CB BO 起点）
    * T-CB-READ-OFFSET:   LG1XX_CB_READ_N   = 扫描 dword 数（缺省 LG1XX_CB_DWORDS = 65536）
    * T-CB-READ-OFFSET:
    * T-CB-READ-OFFSET: 未设 LG1XX_CB_READ_OFF 时**整块跳过**，下面的默认全帧路径逐字节
    * T-CB-READ-OFFSET: 不变（[cb-read] 全帧 非零=X/65536 与 px0= 两行的格式/语义/顺序
    * T-CB-READ-OFFSET: 都不动，真机 runbook 的 grep 目标不受影响）。
    * T-CB-READ-OFFSET:
    * T-CB-READ-OFFSET: 动机：800×600 BGRA8 的 CB 在 TILED4 布局下，固定扫描前 65536
    * T-CB-READ-OFFSET: dword（256 KiB）只覆盖约 y<82 的瓦片行，px0 恒为左上角背景，
    * T-CB-READ-OFFSET: 无法判「模型/几何区域是否真的画上」。把 OFF 指到目标像素的 dword
    * T-CB-READ-OFFSET: 偏移，区域 px0 就是**该偏移处的像素值**；N=16 时区域恰好是该像素
    * T-CB-READ-OFFSET: 所在的 4×4 瓦片（64 B）。
    * T-CB-READ-OFFSET:
    * T-CB-READ-OFFSET: 例（glmark2-es2 -s 800x600 -b shading:shading=gouraud --validate
    * T-CB-READ-OFFSET: 上游只采 read_pixel(W/3,H/3)=(266,200)，GL 左下原点）：
    * T-CB-READ-OFFSET: TILED4 P=12800 => OFF=161058；P=16384 => OFF=205858；
    * T-CB-READ-OFFSET: LINEAR 3200B/行 => OFF=160266；y 翻转（BO y=399）各 +156812 /
    * T-CB-READ-OFFSET: +200716 / +159200。公式与推导见
    * T-CB-READ-OFFSET: scratch/roles/cb-read-offset/REPORT-CB-READ-OFFSET.md §4。
    * T-CB-READ-OFFSET:
    * T-CB-READ-OFFSET: 边界：本文件同时被 tools/isa/d2 的 standalone mock 链接（只提供
    * T-CB-READ-OFFSET: lg1xx_bo_map / lg1xx_fence_wait），故**不调用 lg1xx_bo_size**；
    * T-CB-READ-OFFSET: OFF/N 必须落在 CB BO 内，否则可能 SIGSEGV —— 默认路径同样不做
    * T-CB-READ-OFFSET: BO 尺寸检查，本旋钮不改变这一既有契约。 */
   {                                                   /* T-CB-READ-OFFSET */
      const char *off_ev = getenv("LG1XX_CB_READ_OFF");   /* T-CB-READ-OFFSET */
      unsigned off = 0, n = LG1XX_CB_DWORDS;              /* T-CB-READ-OFFSET */

      if (off_ev && off_ev[0] && lg1xx_cb_read_parse_dw(off_ev, &off)) { /* T-CB-READ-OFFSET */
         const char *n_ev = getenv("LG1XX_CB_READ_N");    /* T-CB-READ-OFFSET */
         unsigned rt = 0, rnz = 0, i;                     /* T-CB-READ-OFFSET */
         size_t pg, b0, b1, s0, s1;                       /* T-CB-READ-OFFSET */

         if (n_ev && n_ev[0]) {                           /* T-CB-READ-OFFSET */
            if (!lg1xx_cb_read_parse_dw(n_ev, &n))        /* T-CB-READ-OFFSET */
               n = LG1XX_CB_DWORDS;                       /* T-CB-READ-OFFSET */
         }                                                /* T-CB-READ-OFFSET */
         if (n == 0)                                      /* T-CB-READ-OFFSET */
            n = 1;                                        /* T-CB-READ-OFFSET */

         /* T-CB-READ-OFFSET: msync 要求 addr 页对齐（否则 EINVAL，GPU 写回的像素
          * T-CB-READ-OFFSET: 可能读到陈旧缓存）：把 [off, off+n) 按页向下取整起点、
          * T-CB-READ-OFFSET: 向上取整终点，再整段 MS_SYNC|MS_INVALIDATE。区域可落在
          * T-CB-READ-OFFSET: 前 256 KiB 之外，不能沿用默认路径那条 msync(p,
          * T-CB-READ-OFFSET: LG1XX_CB_BYTES) —— 它失效不到本区域的页。 */
         pg = (size_t)sysconf(_SC_PAGESIZE);              /* T-CB-READ-OFFSET */
         if (pg == 0)                                     /* T-CB-READ-OFFSET */
            pg = 4096;                                    /* T-CB-READ-OFFSET */
         b0 = (size_t)off * 4;                            /* T-CB-READ-OFFSET */
         b1 = b0 + (size_t)n * 4;                         /* T-CB-READ-OFFSET */
         s0 = b0 & ~(pg - 1);                             /* T-CB-READ-OFFSET */
         s1 = (b1 + pg - 1) & ~(pg - 1);                  /* T-CB-READ-OFFSET */

         /* T-CB-READ-OFFSET: 轮询语义与默认路径一致：区域内全非零即收敛，
          * T-CB-READ-OFFSET: 否则到 deadline。 */
         for (rt = 0; rt < deadline_ms; rt += poll_ms) {  /* T-CB-READ-OFFSET */
            rnz = 0;                                      /* T-CB-READ-OFFSET */
            msync((void *)((uintptr_t)p + s0), s1 - s0,   /* T-CB-READ-OFFSET */
                  MS_SYNC | MS_INVALIDATE);               /* T-CB-READ-OFFSET */
            for (i = 0; i < n; i++)                       /* T-CB-READ-OFFSET */
               if (p[off + i])                            /* T-CB-READ-OFFSET */
                  rnz++;                                  /* T-CB-READ-OFFSET */
            if (rnz == n)                                 /* T-CB-READ-OFFSET */
               break;                                     /* T-CB-READ-OFFSET */
            usleep((useconds_t)poll_ms * 1000);           /* T-CB-READ-OFFSET */
         }

         /* T-CB-READ-OFFSET: 与默认路径同款信息（非零计数 + 区域首 dword 的 px0
          * T-CB-READ-OFFSET: 颜色），并额外打印该区域的偏移与左上/中心/右下像素值。 */
         printf("[cb-read] 区域 off=%u n=%u 非零=%u/%u (t=%ums)\n", /* T-CB-READ-OFFSET */
                off, n, rnz, n, rt);                      /* T-CB-READ-OFFSET */
         printf("[cb-read] 区域 px0=0x%08x bytes=[%u,%u,%u,%u] off=%u\n", /* T-CB-READ-OFFSET */
                p[off], (p[off] >> 0) & 0xff,             /* T-CB-READ-OFFSET */
                (p[off] >> 8) & 0xff, (p[off] >> 16) & 0xff, /* T-CB-READ-OFFSET */
                (p[off] >> 24) & 0xff, off);              /* T-CB-READ-OFFSET */
         {                                                /* T-CB-READ-OFFSET */
            unsigned o_tl = off, o_ctr = off + n / 2;     /* T-CB-READ-OFFSET */
            unsigned o_br = off + n - 1;                  /* T-CB-READ-OFFSET */

            printf("[cb-read] 区域 左上=0x%08x 中心=0x%08x 右下=0x%08x "
                   "(off=%u/%u/%u)\n",                    /* T-CB-READ-OFFSET */
                   p[o_tl], p[o_ctr], p[o_br],            /* T-CB-READ-OFFSET */
                   o_tl, o_ctr, o_br);                    /* T-CB-READ-OFFSET */
         }                                                /* T-CB-READ-OFFSET */

         if (out) {                                       /* T-CB-READ-OFFSET */
            out->nonzero = rnz;                           /* T-CB-READ-OFFSET */
            out->total = n;                               /* T-CB-READ-OFFSET */
            out->elapsed_ms = rt;                         /* T-CB-READ-OFFSET */
            out->settled = (rnz == n);                    /* T-CB-READ-OFFSET */
         }
         return rnz == n;                                 /* T-CB-READ-OFFSET */
      }
      if (off_ev && off_ev[0])                            /* T-CB-READ-OFFSET */
         fprintf(stderr, "[cb-read] LG1XX_CB_READ_OFF=%s 非法" /* T-CB-READ-OFFSET */
                 "（需十进制或 0x 十六进制 dword 偏移），回落默认全帧\n", /* T-CB-READ-OFFSET */
                 off_ev);                                 /* T-CB-READ-OFFSET */
   }

   /* §75: 渲染落地延迟实测可达 ~10s（fence 写回 != 像素可见），轮询 CB 全帧
    * 直到 LG1XX_CB_DWORDS 全非零或 deadline。t 语义与旧探针逐字一致：收敛即
    * T-CB-READ-GATE: 当时的 elapsed ms，超时即 deadline_ms。
    * T-CB-READ-GATE: use_sentinel 时额外统计 nsent/covered，收敛判据换成
    * T-CB-READ-GATE: lg1xx_cb_sentinel_settled()（同一趟扫描内完成，不增加 msync/循环次数）。 */
   for (t = 0; t < deadline_ms; t += poll_ms) {
      unsigned nz = 0, i;                              /* T-CB-READ-GATE */
      unsigned ns = 0, cv = 0;                         /* T-CB-READ-GATE */

      msync(p, LG1XX_CB_BYTES, MS_SYNC | MS_INVALIDATE);
      for (i = 0; i < LG1XX_CB_DWORDS; i++) {  /* T-CB-READ-GATE */
         if (p[i])                                     /* T-CB-READ-GATE */
            nz++;
         if (use_sentinel) {                           /* T-CB-READ-GATE */
            if (p[i] == sentinel)                      /* T-CB-READ-GATE */
               ns++;                                   /* T-CB-READ-GATE */
            else                                       /* T-CB-READ-GATE */
               cv++;                                   /* T-CB-READ-GATE */
         }                                             /* T-CB-READ-GATE */
      }  /* T-CB-READ-GATE */
      nonzero = nz;
      nsent = ns;                                      /* T-CB-READ-GATE */
      covered = cv;                                    /* T-CB-READ-GATE */
      if (use_sentinel                                 /* T-CB-READ-GATE */
             ? lg1xx_cb_sentinel_settled(ns, cv, nz, sentinel)  /* T-CB-READ-GATE */
             : (nz == LG1XX_CB_DWORDS))                /* T-CB-READ-GATE */
         break;
      usleep((useconds_t)poll_ms * 1000);
   }

   /* T-CB-READ-GATE: 收敛判定（legacy 与循环内 break 条件等价）。 */
   settled = use_sentinel                                               /* T-CB-READ-GATE */
                ? lg1xx_cb_sentinel_settled(nsent, covered, nonzero, sentinel) /* T-CB-READ-GATE */
                : (nonzero == LG1XX_CB_DWORDS);                         /* T-CB-READ-GATE */

   /* 真机 runbook 的命中判定 grep 这一行，格式与语义必须保持不变。 */
   printf("[cb-read] 全帧 非零=%u/65536 (t=%ums)\n", nonzero, t);
   /* T-CB-READ-GATE: 哨兵模式额外一行明细（legacy 模式**不打印** ⇒ 逐字节不变）。
    * T-CB-READ-GATE: 稳定行的 非零= 仍是字面非零计数；本行的 nsent/covered 才是哨兵判据输入。 */
   if (use_sentinel)                                                    /* T-CB-READ-GATE */
      printf("[cb-read] sentinel=0x%08x nsent=%u covered=%u settled=%d\n", /* T-CB-READ-GATE */
             sentinel, nsent, covered, settled ? 1 : 0);                /* T-CB-READ-GATE */
   /* px0 颜色验证（新增一行，不改上面 runbook 行）：BGRA8 小端，p[0] 字节序
    * = [B,G,R,A]，期望 clear 0x336699 即 B=0x99 G=0x66 R=0x33 A=0xff。 */
   printf("[cb-read] px0=0x%08x bytes=[%u,%u,%u,%u]\n", p[0],
          (p[0] >>  0) & 0xff, (p[0] >>  8) & 0xff,
          (p[0] >> 16) & 0xff, (p[0] >> 24) & 0xff);

   if (out) {
      out->nonzero = nonzero;
      out->total = LG1XX_CB_DWORDS;
      out->elapsed_ms = t;
      out->settled = settled;                          /* T-CB-READ-GATE */
   }

   return settled;                                     /* T-CB-READ-GATE */
}

/* T-CB-READ-GATE: legacy 公开入口 —— 与打补丁前逐字节相同（tools/isa/d2 基线）。 */
bool                                                                    /* T-CB-READ-GATE */
lg1xx_cb_read(struct lg1xx_bo *cb_bo, struct lg1xx_fence *fence,        /* T-CB-READ-GATE */
              unsigned deadline_ms, unsigned poll_ms,                   /* T-CB-READ-GATE */
              struct lg1xx_cb_read_result *out)                         /* T-CB-READ-GATE */
{                                                                       /* T-CB-READ-GATE */
   return lg1xx_cb_read_impl(cb_bo, fence, deadline_ms, poll_ms,        /* T-CB-READ-GATE */
                             false, 0u, out);                           /* T-CB-READ-GATE */
}                                                                       /* T-CB-READ-GATE */

/* T-CB-READ-GATE: 哨兵判据入口（默认关，仅 LG1XX_CB_READ=1 + SENTINEL=1）。 */
bool                                                                    /* T-CB-READ-GATE */
lg1xx_cb_read_sentinel(struct lg1xx_bo *cb_bo, struct lg1xx_fence *fence, /* T-CB-READ-GATE */
                       unsigned deadline_ms, unsigned poll_ms,          /* T-CB-READ-GATE */
                       uint32_t sentinel,                               /* T-CB-READ-GATE */
                       struct lg1xx_cb_read_result *out)                /* T-CB-READ-GATE */
{                                                                       /* T-CB-READ-GATE */
   return lg1xx_cb_read_impl(cb_bo, fence, deadline_ms, poll_ms,        /* T-CB-READ-GATE */
                             true, sentinel, out);                      /* T-CB-READ-GATE */
}                                                                       /* T-CB-READ-GATE */

/* T-CB-READ-GATE: 主 draw 路径的门控入口。
 *   T-CB-READ-GATE: 门关（未设/=0）⇒ **只等 fence**：绝对 deadline 换算与 legacy 完全一致，
 *   T-CB-READ-GATE: 不做 dbar/msync/扫描/轮询，不打任何 `[cb-read]` 行；out->settled=true
 *   T-CB-READ-GATE: （无收敛信号 ⇒ 视为落地）⇒ 调用方的 §75 重提交分支不触发。
 *   T-CB-READ-GATE: 门开 ⇒ legacy 或哨兵判据（见头文件）。 */
bool                                                                    /* T-CB-READ-GATE */
lg1xx_cb_read_gated(struct lg1xx_bo *cb_bo, struct lg1xx_fence *fence,  /* T-CB-READ-GATE */
                    unsigned deadline_ms, unsigned poll_ms,             /* T-CB-READ-GATE */
                    const char *gate_opt, const char *sentinel_opt,     /* T-CB-READ-GATE */
                    uint32_t sentinel,                                  /* T-CB-READ-GATE */
                    struct lg1xx_cb_read_result *out)                   /* T-CB-READ-GATE */
{                                                                       /* T-CB-READ-GATE */
   if (!lg1xx_cb_gate_on(gate_opt)) {                                   /* T-CB-READ-GATE */
      uint64_t abs_deadline;                                            /* T-CB-READ-GATE */
      bool fence_ok;                                                    /* T-CB-READ-GATE */

      if (out)                                                          /* T-CB-READ-GATE */
         memset(out, 0, sizeof(*out));                                  /* T-CB-READ-GATE */
      /* 提交串行化语义保留：绝对 deadline 与 legacy 逐字一致。 */  /* T-CB-READ-GATE */
      abs_deadline = (uint64_t)os_time_get_nano() +                     /* T-CB-READ-GATE */
                     (uint64_t)deadline_ms * 1000000ull;                /* T-CB-READ-GATE */
      fence_ok = lg1xx_fence_wait(fence, abs_deadline);                 /* T-CB-READ-GATE */
      if (out) {                                                        /* T-CB-READ-GATE */
         out->fence_ok = fence_ok;                                      /* T-CB-READ-GATE */
         out->total = LG1XX_CB_DWORDS;                                  /* T-CB-READ-GATE */
         out->settled = true;   /* 无读回 ⇒ 无收敛信号 ⇒ 不重提 */     /* T-CB-READ-GATE */
      }                                                                 /* T-CB-READ-GATE */
      return true;                                                      /* T-CB-READ-GATE */
   }                                                                    /* T-CB-READ-GATE */
   if (lg1xx_cb_gate_on(sentinel_opt))                                  /* T-CB-READ-GATE */
      return lg1xx_cb_read_impl(cb_bo, fence, deadline_ms, poll_ms,     /* T-CB-READ-GATE */
                                true, sentinel, out);                   /* T-CB-READ-GATE */
   return lg1xx_cb_read_impl(cb_bo, fence, deadline_ms, poll_ms,        /* T-CB-READ-GATE */
                             false, 0u, out);                           /* T-CB-READ-GATE */
}                                                                       /* T-CB-READ-GATE */
