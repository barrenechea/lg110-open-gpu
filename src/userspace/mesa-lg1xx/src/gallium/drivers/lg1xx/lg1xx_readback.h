/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 *
 * D2 readback/settle convergence.
 *
 * The colour-buffer readback that used to be inlined inside lg1xx_emit_draw()
 * (test-grade: hand-rolled 3s fence wait + R1/R3/R2/R4 multi-probe prints) is
 * converged here into a single function. The single reliable path is:
 *
 *   lg1xx_fence_wait(fence, absolute deadline)
 *     -> LoongArch __builtin_loongarch_dbar(0) full barrier
 *     -> msync(MS_SYNC | MS_INVALIDATE)
 *     -> scan the existing lg1xx_bo_map() mapping
 *
 * A seq==0 fence ("never submitted") short-circuits inside lg1xx_fence_wait and
 * issues no WAIT_CS ioctl, so the "zero submission" boundary is covered for
 * free. The "真丢帧 → 重提交同一 IB" retry is deliberately NOT here: it stays
 * in the caller's attempt loop (lg1xx_emit_draw), per the D1 report §6 rule
 * that the resubmit fallback belongs to the readback/submit layer, not inside
 * lg1xx_flush()/the fence.
 *
 * This header depends only on <stdint.h> / <stdbool.h> plus the two opaque
 * winsys types, so it can be unit-tested standalone (tools/isa/d2).
 */

#ifndef LG1XX_READBACK_H
#define LG1XX_READBACK_H

#include <stdint.h>
#include <stdbool.h>

/* Opaque winsys types (defined in lg1xx/drm/lg1xx_winsys.h). */
struct lg1xx_bo;
struct lg1xx_fence;

/* Readback tuning. deadline_ms / poll_ms default here; lg1xx_emit_draw reads
 * the LG1XX_CB_DEADLINE_MS / LG1XX_CB_POLL_MS env overrides and passes the
 * resolved values in, so these macros are the single source of the defaults. */
#define LG1XX_CB_DEADLINE_MS 15000
#define LG1XX_CB_POLL_MS     200

/* The render target is 256x256 BGRA8 = 65536 dwords = 256 KiB. */
#define LG1XX_CB_DWORDS      65536
#define LG1XX_CB_BYTES       (LG1XX_CB_DWORDS * 4)

/* Owned result (no live-service references; plain data only). */
struct lg1xx_cb_read_result {
   unsigned nonzero;      /* dwords read back non-zero in the final scan */
   unsigned total;        /* dwords scanned (LG1XX_CB_DWORDS) */
   unsigned elapsed_ms;   /* ms to convergence, or the deadline on timeout */
   bool fence_ok;         /* lg1xx_fence_wait() result for this submission */
   bool settled;          /* 判据收敛（legacy: nonzero==total；哨兵见下） */ /* T-CB-READ-GATE */
};

/* Read the colour buffer back after waiting on `fence`.
 *
 * deadline_ms is a relative timeout that is converted to the absolute
 * CLOCK_MONOTONIC deadline handed to lg1xx_fence_wait() (so the old 3s
 * hardcode os_time_get_nano()+3000000000ull is gone). poll_ms is the CB
 * polling granularity between full-frame scans. The stable
 * `[cb-read] 全帧 非零=X/65536 (t=Yms)` diagnostic line is emitted from here;
 * its exact format is a real-machine runbook grep target and must not change.
 *
 * Returns true iff the whole frame settled (out->settled). On a NULL cb_bo the
 * fence is still awaited (out->fence_ok reflects it) but no scan is done. */
bool lg1xx_cb_read(struct lg1xx_bo *cb_bo, struct lg1xx_fence *fence,
                   unsigned deadline_ms, unsigned poll_ms,
                   struct lg1xx_cb_read_result *out);

/* ------------------------------------------------------------------ */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE (2026-09-10): 主单段 draw 路径的同步 CB 读回门控。      */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE                                                       */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE 背景：主 draw 路径（lg1xx_context.c 的 attempt 循环）  */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE 恒调用 lg1xx_cb_read()，于是**每 draw** 一次 fence 等待  */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE + msync(256 KiB,MS_SYNC|MS_INVALIDATE) + 扫 65536 dword + */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE 200 ms 轮询到 15 s。判据「全帧 65536 dword 全非零」对含  */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE alpha=0 像素的真实帧**必然失败**（实测 65519/65536），   */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE 于是打满 deadline 并触发 §75 重提交（默认 2 attempt）。  */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE                                                       */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE 本门控**默认关**（env 未设/=0）：跳过 dbar/msync/扫描/  */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE 15 s 轮询/§75 重提，但**保留 fence 等待**（提交串行化  */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE 语义不变）与调用方的既有打印。`LG1XX_CB_READ=1` 恢复   */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE 与历史逐字节相同的读回（含哨兵/重提交）。              */ /* T-CB-READ-GATE */
/* ------------------------------------------------------------------ */ /* T-CB-READ-GATE */

/* T-CB-READ-GATE: env 门控解析（纯函数，opt = os_get_option(name) 结果）。 */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE: 与 lg1xx_multidraw_enabled / lg1xx_env_truthy 同款约定： */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE: 未设(NULL)/空串/首字符 '0' ⇒ false（默认关）；其它 ⇒ true。*/ /* T-CB-READ-GATE */
/* T-CB-READ-GATE: 同一解析同时服务 LG1XX_CB_READ 与 LG1XX_CB_SENTINEL，   */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE: 抽成纯函数使离线单测可断言真值表（不引入 mesa util 依赖）。*/ /* T-CB-READ-GATE */
bool lg1xx_cb_gate_on(const char *opt);                                   /* T-CB-READ-GATE */

/* T-CB-READ-GATE: 门控读回入口（替代 context.c 直接调用 lg1xx_cb_read）。 */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE:   gate 关 ⇒ 只等 fence（绝对 deadline 同 legacy），     */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE:           不做 dbar/msync/扫描/轮询，零 `[cb-read]` 打印；*/ /* T-CB-READ-GATE */
/* T-CB-READ-GATE:           out->settled=true（无收敛信号 ⇒ 视为落地，§75  */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE:           重提交分支不触发），out->fence_ok 照常填。      */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE:   gate 开 + sentinel 关 ⇒ 与历史 lg1xx_cb_read 逐字节相同。*/ /* T-CB-READ-GATE */
/* T-CB-READ-GATE:   gate 开 + sentinel 开 ⇒ lg1xx_cb_read_sentinel 判据。   */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE: 返回 out->settled（out==NULL 时返回门控/legacy 判定）。   */ /* T-CB-READ-GATE */
bool lg1xx_cb_read_gated(struct lg1xx_bo *cb_bo, struct lg1xx_fence *fence, /* T-CB-READ-GATE */
                         unsigned deadline_ms, unsigned poll_ms,           /* T-CB-READ-GATE */
                         const char *gate_opt, const char *sentinel_opt,   /* T-CB-READ-GATE */
                         uint32_t sentinel,                                /* T-CB-READ-GATE */
                         struct lg1xx_cb_read_result *out);                /* T-CB-READ-GATE */

/* T-CB-READ-GATE: 哨兵判据读回（默认关，仅 LG1XX_CB_READ=1 + SENTINEL=1）。 */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE: 与 legacy 同样的 fence 等待/dbar/msync/轮询节奏，但成功  */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE: 判据换成「清屏色哨兵在场且被覆盖」，而不是「全帧非零」： */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE:   nsent   = #dword == sentinel（clear 落地的证据）       */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE:   covered = #dword != sentinel（被绘制内容覆盖）         */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE:   settled = (nsent > 0 && covered > 0)  清屏底+覆盖       */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE:          || (covered == total && nonzero > 0) 全被覆盖   */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE:   sentinel==0（透明黑清屏色）时退化为「非全零」（与 legacy */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE: 的差别只剩：不再要求 65536 个 dword **全部**非零）。      */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE: 稳定行 `[cb-read] 全帧 非零=X/65536 (t=Yms)` 的 X 仍是  */ /* T-CB-READ-GATE */
/* T-CB-READ-GATE: **字面非零**计数（格式/语义不变），另加一行哨兵明细。     */ /* T-CB-READ-GATE */
bool lg1xx_cb_read_sentinel(struct lg1xx_bo *cb_bo, struct lg1xx_fence *fence, /* T-CB-READ-GATE */
                            unsigned deadline_ms, unsigned poll_ms,           /* T-CB-READ-GATE */
                            uint32_t sentinel,                                /* T-CB-READ-GATE */
                            struct lg1xx_cb_read_result *out);                /* T-CB-READ-GATE */

#endif /* LG1XX_READBACK_H */
