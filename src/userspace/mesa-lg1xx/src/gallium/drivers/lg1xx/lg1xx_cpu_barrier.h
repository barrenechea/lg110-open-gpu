/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 *
 * 上传侧 CPU 屏障（UMA 无硬件一致性）。
 *
 * 背景：LG110 与 CPU 共享 DRAM（UMA），但 CPU 的 D-cache 与 GPU 的读写**不保证
 * 硬件一致**（读回侧早已实证：`transfer_map(PIPE_MAP_READ)` 必须
 * `dbar(0) + msync(MS_SYNC|MS_INVALIDATE)` 才能看到 GPU 写回的像素，见
 * `lg1xx_readback.c` / `lg1xx_context.c::lg1xx_transfer_map`）。**上传方向此前
 * 没有对称屏障**：CPU 写进 BO 的顶点/uniform/纹理脏行可能还留在 D-cache 里，
 * GPU 通过自己的路径读到的是 DRAM 旧内容 —— 静态资源（只写一次、首用前）恰好
 * 命中不到 stale 行，所以既有绿路径从未暴露；一旦同一 BO 跨帧复用（流式 VBO/
 * 动态 uniform/子纹理更新），或该 BO 曾被 GPU 读过（L2 有副本），就会读到旧数据。
 *
 * 屏障 = 两件事（与读回侧对称）：
 *   1. `dbar 0` —— LoongArch 全内存屏障，保证屏障前的内存访问对其它 agent 可见；
 *   2. `msync(MS_SYNC)` —— 把该映射的脏页写回 DRAM（MS_INVALIDATE 是读方向用）。
 *
 * 成本：dbar 是一条 CPU 指令（纳秒级）；msync 只回写脏页，且只在真正的
 * 上传（write 映射 unmap / subdata）路径调用，**不改变任何 IB / shader 字节**，
 * 因此对既有绿路径是零字节回归（时序上只多一次系统调用）。
 */

#ifndef LG1XX_CPU_BARRIER_H
#define LG1XX_CPU_BARRIER_H

#include <stddef.h>
#include <stdint.h>
#include <sys/mman.h>

/* LoongArch 全内存屏障（等价 __asm__("dbar 0")）。非 LoongArch 构建退化为
 * 编译器屏障，保证单测/交叉编译不破。 */
static inline void
lg1xx_cpu_dbar(void)
{
#if defined(__loongarch__) || defined(__loongarch64)
   __builtin_loongarch_dbar(0);
#else
   __atomic_thread_fence(__ATOMIC_SEQ_CST);
#endif
}

/* 上传完成屏障：dbar(0) + msync(MS_SYNC)（map/size 为 0 时只做 dbar）。
 * `map` 必须是 BO 的映射基址（不是 transfer 的偏移指针），`size` 为 BO 字节数。 */
static inline void
lg1xx_cpu_upload_barrier(const void *map, size_t size)
{
   lg1xx_cpu_dbar();
   if (map && map != MAP_FAILED && size)
      msync((void *)(uintptr_t)map, size, MS_SYNC);
}

#endif /* LG1XX_CPU_BARRIER_H */
