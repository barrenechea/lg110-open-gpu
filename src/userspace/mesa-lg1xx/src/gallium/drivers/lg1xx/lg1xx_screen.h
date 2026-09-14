/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 */

#ifndef LG1XX_SCREEN_H
#define LG1XX_SCREEN_H

#include "pipe/p_screen.h"
#include "frontend/winsys_handle.h"

#include "lg1xx/drm/lg1xx_winsys.h"

#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>

#include "lg1xx_cpu_barrier.h"

struct lg1xx_screen {
   struct pipe_screen base;

   struct lg1xx_winsys *ws;
   const struct lg1xx_device_info *info;
};

static inline struct lg1xx_screen *
lg1xx_screen(struct pipe_screen *pscreen)
{
   return (struct lg1xx_screen *)pscreen;
}

/* SRD-ALIGN: 与 X/DDX/DC 共享的 tile-mode 枚举（= 内核 GEM
 * metadata.tiling_info 低 2 位）。来源：
 *   refs/xf86-video-loongson/src/loongson_pixmap.h:48-54 (GSGPU_SURF_MODE_*)
 *   refs/xf86-video-loongson/src/gsgpu_bo_helper.c:115
 *   refs/closed/dkms-src/.../include/loonggpu_drm.h:338-353 (ARRAY_MODE[3:0])
 * 0 = unknown；DDX gsgpu_exa.c:425-431 对 0 返回 FALSE（copy 走软路径）。 */
#define LG1XX_SURF_MODE_MASK    0x3u
#define LG1XX_SURF_MODE_UNKNOWN 0u
#define LG1XX_SURF_MODE_LINEAR  1u
#define LG1XX_SURF_MODE_TILED4  2u
#define LG1XX_SURF_MODE_TILED8  3u

struct pipe_resource;
struct lg1xx_resource;

struct lg1xx_resource {
   struct pipe_resource base;
   struct lg1xx_bo *bo;
   /* C3b: cached GPU VA (bo->va at lg1xx_resource_create time); 0 = not
    * VA-mapped (imported / map failed). Unmapped at lg1xx_bo_destroy. */
   uint64_t va;
   bool tiled; /* T-TILED-read */
   void *detile; /* T-TILED-read */
   uint64_t detile_bytes; /* T-TILED-read */
   bool present_linear;   /* T-PRESENT-DETILE-R2-CHAIN: BO 已被 present 线性化 */
   uint32_t stride;       /* T-STRIDE-TRUTH: 真实行距（字节）单一真值 */
   /* SRD-ALIGN: 物理布局单一真值（LG1XX_SURF_MODE_*）。每任写者
    * （CPU 上传 / GPU CB / clear）经 lg1xx_resource_set_layout() 更新；
    * image SRD word1[31] / GEM metadata / export stride 只读它。 */
   uint32_t layout;
   /* EXPMETA: 最近一次导出面 GEM metadata 声明值（0 = 未声明）。布局变更时
    * 由 lg1xx_resource_set_layout() 失效。 */
   uint64_t declared_tiling;
};

/* SRD-ALIGN: 更新布局真值，并把同一值写入内核 GEM metadata.tiling_info
 * （DDX/DC 据此选消费者路径）。 */
void lg1xx_resource_set_layout(struct lg1xx_resource *res, unsigned layout);

/* EXPMETA: 导出面 GEM_METADATA 声明臂（LG1XX_EXPORT_METADATA，默认关）。
 * 值 = 闭源 gsgpu_buffer_set_metadata (ELF 0x19aa50) 对该资源的编码结果。 */
bool lg1xx_export_metadata_enabled(void);
uint64_t lg1xx_export_metadata_for(const struct lg1xx_resource *res);

static inline struct lg1xx_resource *
lg1xx_resource(struct pipe_resource *res)
{
   return (struct lg1xx_resource *)res;
}

/* C3b: resolve a pipe_resource to its cached GPU VA (resource→bo→VA). Returns
 * 0 when the resource is NULL, is not backed by a BO, or carries no VA yet.
 * (Same "the resource is always one of ours" assumption as the existing
 * lg1xx_resource_destroy / lg1xx_resource_get_handle cast sites.) */
static inline uint64_t
lg1xx_resource_va(const struct pipe_resource *pres)
{
   const struct lg1xx_resource *res = (const struct lg1xx_resource *)pres;

   return (res && res->bo) ? res->va : 0;
}

/* C3b: resolve the GPU VA an SRD should reference, preferring the resource's
 * own BO VA and falling back to `fallback` (the M0b preset BO VA) when the
 * resource is absent or unmapped. `offset` (the vertex-buffer buffer_offset)
 * is added only when a resource is present — mirrors A2's exact arithmetic.
 * Single source for lg1xx_fill_vbo / lg1xx_fill_cbuf's "real resource VA vs
 * M0b preset" decision; unit-tested in tools/isa/c3b. */
static inline uint64_t
lg1xx_resource_base_va(const struct pipe_resource *pres, uint64_t offset,
                       uint64_t fallback)
{
   if (!pres)
      return fallback;
   {
      uint64_t va = lg1xx_resource_va(pres);
      return (va ? va : fallback) + offset;
   }
}

/* 方案 A (VBO 小资源回退修复): 当顶点缓冲 resource 存在但无缓存 VA
 * (lg1xx_resource_va(pres)==0, 即 lg1xx_resource_map_va 的 size<16384 门), 把
 * 真实顶点数据从资源 BO CPU memcpy 进预设 ctx->vbo_bo, 使预设成为真实数据的
 * 顶点取指源 (de65aab DRAW#2 已证 ctx->vbo_va 能顶点取指)。glmark2 的小 VBO
 * (cube ≈1152B) 因此不再取指到全零预设。
 *
 * 语义: 拷贝整个资源 BO (lg1xx_bo_size(src_bo), 必 <16384), 落进预设 BO 偏移 0,
 * 与 lg1xx_resource_base_va 的 "SRD base = vbo_va + offset" 自洽 —— 拷贝后
 * vbo_bo[offset..] == res->bo[offset..], GPU 从 vbo_va+offset 取指读到正确数据,
 * 且 num_records(=bo_size-offset, c3bf921 闭源语义) 落在拷贝范围内。
 *
 * 返回拷贝字节数; 0 = 源/目标缺失、同一 BO、size 超 16KB、或任一 BO map 失败
 * (此时保持旧回退语义, 不破坏预设)。不 unmap: 与 lg1xx_buffer_subdata /
 * DRAW#2 直写一致, 保留 bo->map 缓存。unit-tested in tools/isa/c3b. */
/* T-VBO-ATTR-SLOT: 预设区整体清零 (每 draw 一次; 替代旧 fallback_copy 内的
 * memset, 使多槽位拷贝能共用同一清零)。 T-VBO-ATTR-SLOT */
/* T-VBO-FB-BARRIER（`LG1XX_VBO_FALLBACK_BARRIER`，默认关）：给预设回退的
 * 整块 CPU memcpy 补上传屏障（dbar+msync），与 `lg1xx_context.c` 的
 * buffer_subdata/transfer_unmap/texture_subdata 三条上传路径对齐。门关 ⇒ 与现状
 * 逐字节/逐指令相同（只多一个 getenv）。 */
static inline bool /* T-VBO-FB-BARRIER */
lg1xx_vbo_fallback_barrier(void) /* T-VBO-FB-BARRIER */
{ /* T-VBO-FB-BARRIER */
   const char *e = getenv("LG1XX_VBO_FALLBACK_BARRIER"); /* T-VBO-FB-BARRIER */
   return e && e[0] && e[0] != '0'; /* T-VBO-FB-BARRIER */
} /* T-VBO-FB-BARRIER */

static inline void  /* T-VBO-ATTR-SLOT */
lg1xx_vbo_preset_zero(struct lg1xx_bo *vbo_bo)  /* T-VBO-ATTR-SLOT */
{  /* T-VBO-ATTR-SLOT */
   void *dst;  /* T-VBO-ATTR-SLOT */
  /* T-VBO-ATTR-SLOT */
   if (!vbo_bo)  /* T-VBO-ATTR-SLOT */
      return;  /* T-VBO-ATTR-SLOT */
   dst = lg1xx_bo_map(vbo_bo);  /* T-VBO-ATTR-SLOT */
   if (dst != MAP_FAILED)  /* T-VBO-ATTR-SLOT */
      memset(dst, 0, 16384);  /* T-VBO-ATTR-SLOT */
}  /* T-VBO-ATTR-SLOT */
  /* T-VBO-ATTR-SLOT */
/* T-VBO-ATTR-SLOT: 与 lg1xx_vbo_fallback_copy 同构, 但把整 BO 拷到预设区
 * dst_off 处且不清零 (调用方先 lg1xx_vbo_preset_zero)。返回拷贝字节数; 0 = T-VBO-ATTR-SLOT
 * 参数缺失/同一 BO/源超 16 KiB/槽位越界/映射失败。 T-VBO-ATTR-SLOT */
static inline size_t
lg1xx_vbo_fallback_copy_at(struct lg1xx_bo *vbo_bo, struct lg1xx_bo *src_bo,  /* T-VBO-ATTR-SLOT */
                           size_t dst_off)  /* T-VBO-ATTR-SLOT */
{
   size_t n;
   void *dst;
   const void *src;

   if (!vbo_bo || !src_bo || vbo_bo == src_bo)
      return 0;

   n = lg1xx_bo_size(src_bo);
   /* res->va==0 在本驱动 resource_create 路径的充要条件是 size<16384; 更大的 BO
    * 若因导入/映射失败而 va==0, 其内容可能超 16KB 预设, 拒绝拷贝(保守)。 */
   if (n > 16384 || dst_off + n > 16384)  /* T-VBO-ATTR-SLOT */
      return 0;

   dst = lg1xx_bo_map(vbo_bo);
   src = lg1xx_bo_map(src_bo);
   if (dst == MAP_FAILED || src == MAP_FAILED)
      return 0;

   memcpy((char *)dst + dst_off, src, n);  /* T-VBO-ATTR-SLOT */
   if (lg1xx_vbo_fallback_barrier()) /* T-VBO-FB-BARRIER */
      lg1xx_cpu_upload_barrier(dst, 16384); /* T-VBO-FB-BARRIER */
   return n;
}

static inline size_t  /* T-VBO-ATTR-SLOT */
lg1xx_vbo_fallback_copy(struct lg1xx_bo *vbo_bo, struct lg1xx_bo *src_bo)  /* T-VBO-ATTR-SLOT */
{  /* T-VBO-ATTR-SLOT */
   if (!vbo_bo || !src_bo || vbo_bo == src_bo)  /* T-VBO-ATTR-SLOT */
      return 0;  /* T-VBO-ATTR-SLOT */
   lg1xx_vbo_preset_zero(vbo_bo);  /* T-VBO-ATTR-SLOT */
   return lg1xx_vbo_fallback_copy_at(vbo_bo, src_bo, 0);  /* T-VBO-ATTR-SLOT */
}  /* T-VBO-ATTR-SLOT */
  /* T-VBO-ATTR-SLOT */
/* G1 (M3 收尾): fill a WINSYS_HANDLE_TYPE_KMS handle for scanout-direct export.
 * KMS handle == the BO's GEM handle (all BOs live in the same renderD128 fpriv,
 * so no PRIME_FD_TO_HANDLE round-trip is needed — unlike amdgpu's cross-device
 * case). stride/modifier/size describe the scanout layout (LINEAR for the GTT
 * allocator; size = authoritative BO allocation size). Single source for
 * lg1xx_resource_get_handle's KMS branch; unit-tested in tools/isa/m3g8. */
static inline bool
lg1xx_resource_get_handle_kms(struct winsys_handle *handle,
                              struct lg1xx_bo *bo,
                              unsigned stride, uint64_t modifier)
{
   handle->handle = lg1xx_bo_handle(bo);
   handle->stride = stride;
   handle->modifier = modifier;
   handle->size = lg1xx_bo_size(bo);
   return true;
}

/* T-PAD-256: 成对 pad 的唯一定义（分配 size/导出 stride/CB·深度 pitch/transfer
 * stride/image SRD pitch/去瓦片 pitch 必须共用，避免「只改 SRD ⇒ 按未 pad 分配却
 * 按 padded 寻址」）。默认关（LG1XX_PAD_256 未设或 =0 ⇒ 逐字节回退现行为）。 */
bool lg1xx_pad256_enabled(void); /* T-PAD-256 */
unsigned lg1xx_pad256_stride(enum pipe_format fmt, unsigned width); /* T-PAD-256 */
/* T-STRIDE-KERNEL: 门 `LG1XX_STRIDE_KERNEL_ALIGN` 的判定（默认关）。门开时行距口径 =
 * 内核 `loonggpu_align_pitch`（字节对齐 256）；**fail-closed**：门开但与
 * `LG1XX_PITCH_UNIFY=0` + `LG1XX_PAD_256=1` 同开时，该组合会让 slot38=align(W,256)
 * 与 BO=内核口径脱钩（审计 R3）⇒ 本判定返回 false（忽略本门，回到现行为），
 * 并在 `LG1XX_DECL_TRACE=1` 时打一行 `[lg1xx-decl] reject`（可观测）。 */
bool lg1xx_stride_kernel_align(void); /* T-STRIDE-KERNEL */
/* T-PAD-256-CPU: 按 mip level 取行距 —— level0 走 pad（= 分配/导出/CB/SRD/去瓦片
 * 口径），level>0 的 mip 链仍按 util_resource_size 的紧凑布局（T-PAD-256 只 pad
 * level0 的分配与偏移，见 lg1xx_resource_level_offset）。PAD_256 关 ⇒ 恒等于
 * util_format_get_stride(fmt,width)（逐字节零变化）。 */
unsigned lg1xx_pad256_stride_level(enum pipe_format fmt, unsigned width, /* T-PAD-256-CPU */
                                   unsigned level); /* T-PAD-256-CPU */

#endif
