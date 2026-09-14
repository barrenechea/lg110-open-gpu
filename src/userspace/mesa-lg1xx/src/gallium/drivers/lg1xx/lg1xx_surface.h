/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 *
 * P1 表面/纹理 CPU 路径的纯 helper（header-only，可被 lg1xx_context.c 与
 * tools/isa/p1 单测共享）。只依赖 pipe 头 + util/format + util/u_math +
 * util/u_pack_color（全部 header 或 libmesa_util.a），不依赖 winsys/arena/
 * state，因此可 standalone 单测。
 *
 * 覆盖三类 P1 缺口：
 *   - lg1xx_resource_level_offset / _layer_stride：linear mip 布局的字节偏移
 *     （与 util_resource_size 的 level-by-level 打包一致）。
 *   - lg1xx_mip_generate_layer：CPU 2×2 box downscale（mip 逐级生成核心）。
 *   - lg1xx_clear_zs_region：depth/stencil 区域 CPU clear（含 mip level 偏移 +
 *     切片偏移 + 组合格式的 read-modify-write 语义）。
 */

#ifndef LG1XX_SURFACE_H
#define LG1XX_SURFACE_H

#include <stdint.h>
#include <string.h>

#include "pipe/p_defines.h"
#include "util/u_math.h"
#include "util/format/u_format.h"
#include "util/u_pack_color.h"

/* 计算 mip level `level` 在 BO 内的字节偏移。linear mip 打包：逐 level 连续，
 * 每个 level 占 2d_size(该 level) × slices（cube=6 / 3D=该 level depth / 其余
 * array_size），与 util_resource_size() 逐字一致。 */
static inline uint64_t
lg1xx_resource_level_offset(const struct pipe_resource *res, unsigned level)
{
   unsigned width = res->width0, height = res->height0, depth = res->depth0;
   uint64_t off = 0;
   unsigned l;

   for (l = 0; l < level; l++) {
      unsigned slices;

      if (res->target == PIPE_TEXTURE_CUBE)
         slices = 6;
      else if (res->target == PIPE_TEXTURE_3D)
         slices = depth;
      else
         slices = res->array_size ? res->array_size : 1;

      off += (uint64_t)util_format_get_2d_size(res->format,
                 util_format_get_stride(res->format, width), height) * slices;

      width  = u_minify(width, 1);
      height = u_minify(height, 1);
      depth  = u_minify(depth, 1);
   }
   return off;
}

/* 单个 mip level 的 layer（slice）字节 stride。 */
static inline uint64_t
lg1xx_resource_level_layer_stride(const struct pipe_resource *res,
                                  unsigned level)
{
   unsigned w = u_minify(res->width0, level);
   unsigned h = u_minify(res->height0, level);
   unsigned stride = util_format_get_stride(res->format, w);

   return util_format_get_2d_size(res->format, stride, h);
}

/* CPU 2×2 box downscale：由父 level 的一个 layer（src, sw×sh）生成子 level 的
 * 一个 layer（dst, dw×dh，dw=sw/2 向上取整等）。format-aware，经
 * util_format_read_4ub/write_4ub 走 RGBA8 staging。 */
static inline void
lg1xx_mip_generate_layer(const uint8_t *src, unsigned src_stride,
                         unsigned sw, unsigned sh,
                         uint8_t *dst, unsigned dst_stride,
                         unsigned dw, unsigned dh,
                         enum pipe_format format)
{
   unsigned y, x;

   for (y = 0; y < dh; y++) {
      for (x = 0; x < dw; x++) {
         uint8_t p[4][4];
         int valid[4];
         int c, k, nvalid = 0;
         unsigned acc[4] = {0, 0, 0, 0};   /* 累加须用宽类型：4×255 会溢出 uint8 */
         uint8_t out[4];

         for (k = 0; k < 4; k++) {
            int sy = (int)y * 2 + (k >> 1);
            int sx = (int)x * 2 + (k & 1);

            valid[k] = (sx < (int)sw && sy < (int)sh);
            if (valid[k]) {
               util_format_read_4ub(format, p[k], 4, src, src_stride,
                                    sx, sy, 1, 1);
               nvalid++;
            }
         }
         if (!nvalid)
            continue;
         for (k = 0; k < 4; k++)
            if (valid[k])
               for (c = 0; c < 4; c++)
                  acc[c] += p[k][c];
         for (c = 0; c < 4; c++)
            out[c] = (uint8_t)(acc[c] / (unsigned)nvalid);

         util_format_write_4ub(format, out, 4, dst, dst_stride, x, y, 1, 1);
      }
   }
}

/* depth/stencil 区域 CPU clear（linear mip）：先按 level 偏移 + layer 偏移定位，
 * 再逐行填 packed 值。组合格式且只清 depth 或只清 stencil 之一时走
 * read-modify-write（对齐 util_fill_zs_rect 语义）。未压缩深度格式 blocksize 恒
 * 1/2/4/8 字节。 */
/* T-PAD-256-CPU2: 行距/layer 距可显式覆盖的版本（0 = 按 res 紧凑推导 = 原行为）。
 * T-PAD-256-CPU2: 深度 BO 在 LG1XX_PAD_256 下按 align(W,256) 布局，CPU clear 用同一行距，
 * T-PAD-256-CPU2: 否则非 256 宽深度面清屏错位；PAD 关时调用方传 0 ⇒ 与旧版逐字节相同。 */
static inline void /* T-PAD-256-CPU2 */
lg1xx_clear_zs_region_strided(uint8_t *map, const struct pipe_resource *res, /* T-PAD-256-CPU2 */
                              enum pipe_format format, unsigned level, /* T-PAD-256-CPU2 */
                              unsigned first_layer, unsigned last_layer, /* T-PAD-256-CPU2 */
                              unsigned clear_flags, double depth, unsigned stencil, /* T-PAD-256-CPU2 */
                              unsigned dstx, unsigned dsty, /* T-PAD-256-CPU2 */
                              unsigned width, unsigned height, /* T-PAD-256-CPU2 */
                              unsigned stride_override, /* T-PAD-256-CPU2 */
                              uint64_t layer_stride_override) /* T-PAD-256-CPU2 */
{ /* T-PAD-256-CPU2 */
   uint64_t zstencil;
   unsigned blocksize;
   enum pipe_format pack_fmt = format;

   /* 支持的 depth/stencil 格式白名单（GLES2 核心 + 常见扩展）。Z16_UNORM_S8_UINT
    * 等罕见组合格式 util_pack_z 不支持（会 assert），此处直接 no-op 跳过。 */
   if (format != PIPE_FORMAT_Z16_UNORM &&
       format != PIPE_FORMAT_Z24_UNORM_S8_UINT &&
       format != PIPE_FORMAT_Z24X8_UNORM &&
       format != PIPE_FORMAT_S8_UINT_Z24_UNORM &&
       format != PIPE_FORMAT_X8Z24_UNORM &&
       format != PIPE_FORMAT_S8_UINT &&
       format != PIPE_FORMAT_Z32_UNORM &&
       format != PIPE_FORMAT_Z32_FLOAT &&
       format != PIPE_FORMAT_Z32_FLOAT_S8X24_UINT)
      return;

   /* 硬件深度布局恒为 depth[31:8]（stencil 若存在则占 [7:0]）。判据不是 Mesa 的
    * 格式名，而是**我方 zbuf SRD 码**：lg1xx_zbuf_srd_format() 对
    * Z24_UNORM_S8_UINT / Z24X8_UNORM / 未识别格式一律返回 D24(0x2500)，即硬件对
    * 同一块 BO 永远按 depth 高 24 位解释。故所有 4 字节深度面必须统一按
    * depth 高 24 位打包：
    *   Z24_UNORM_S8_UINT (Mesa: depth 低 24 / stencil 高 8) → 重映射
    *   Z24X8_UNORM       (Mesa: depth 低 24 / 高 8 未用)    → 重映射
    *   S8_UINT_Z24_UNORM / X8Z24_UNORM (Mesa: depth 高 24)  → 原生一致
    * 若按 Mesa 的低 24 位打包，depth=1.0 会写成 0x00ffffff，被硬件读成
    * 0x00ffff/0xffffff ≈ 0.0039 → LEQUAL/LESS 全拒（只剩清屏色）。真机证据：
    *   闭源 depth_AB：清屏 depth=1.0 的 BO = 全 0xffffff00；z=-0.5 的写入 = 全
    *   0x3fffff00（depth 0x3fffff = 0.25）；我方同一 BO = 全 0x00ffffff 且全拒。
    * 窗口 A'（前缀 fca36d05）定谳：清屏深度面格式是 **PIPE_FORMAT_Z24X8_UNORM**
    * （EGL_DEPTH_SIZE=24 无 stencil → st 映射到 Z24X8），只覆盖 Z24_UNORM_S8_UINT
    * 的旧重映射漏掉它 → depth/depthnowrite 档只剩清屏色。详见
    * tools/drm/dmesg_evidence/phase4_windowA_fca36d05/SUMMARY.md §2。
    * 因此打包与 RMW 掩码一律按 pack_fmt 走；blocksize/stride/need_rmw 仍按原
    * format（两者元素宽度与 depth_and_stencil 属性一致，数值不变）。 */
   if (format == PIPE_FORMAT_Z24_UNORM_S8_UINT ||
       format == PIPE_FORMAT_Z24X8_UNORM)
      pack_fmt = PIPE_FORMAT_S8_UINT_Z24_UNORM;

   if (format == PIPE_FORMAT_Z32_FLOAT) {
      /* 32-bit float depth：util_pack_z 不覆盖，直接 bit-cast。 */
      union { float f; uint32_t u; } fu;

      fu.f = (float)depth;
      zstencil = fu.u;
   } else if (pack_fmt == PIPE_FORMAT_S8_UINT_Z24_UNORM ||
              pack_fmt == PIPE_FORMAT_X8Z24_UNORM) {
      /* 硬件把窗口深度转 24 位定点用**截断**（闭源真机 z=-0.5 → 窗口 0.25 →
       * 0x3fffff00 = trunc(0.25 * 0xffffff) << 8），而 Mesa util_pack_z 用
       * lrint 四舍五入（会得 0x40000000，差 1 LSB）。按硬件口径截断，使 CPU
       * clear 与光栅化写入逐位一致。无 stencil 的格式（Z24X8 / X8Z24）低 8 位
       * 写 0，避免把无意义的 stencil 参数漏进未用位。 */
      uint32_t z24 = (depth <= 0.0)   ? 0u
                   : (depth >= 1.0)   ? 0xffffffu
                                      : (uint32_t)(depth * 0xffffff);
      uint8_t s8 = util_format_has_stencil(util_format_description(format))
                      ? (uint8_t)(stencil & 0xffu) : 0u;

      zstencil = ((uint64_t)z24 << 8) | (uint64_t)s8;
   } else {
      zstencil = util_pack64_z_stencil(pack_fmt, depth, stencil);
   }

   blocksize = util_format_get_blocksize(format); /* T-PAD-256-CPU2 */
   unsigned w = u_minify(res->width0, level); /* T-PAD-256-CPU2 */
   unsigned stride = stride_override /* T-PAD-256-CPU2 */
      ? stride_override /* T-PAD-256-CPU2 */
      : util_format_get_stride(format, w); /* T-PAD-256-CPU2 */
   uint64_t layer_stride = layer_stride_override /* T-PAD-256-CPU2 */
      ? layer_stride_override /* T-PAD-256-CPU2 */
      : lg1xx_resource_level_layer_stride(res, level); /* T-PAD-256-CPU2 */
   uint64_t base = lg1xx_resource_level_offset(res, level);
   bool need_rmw = false;
   unsigned layer;

   if ((clear_flags & (PIPE_CLEAR_DEPTH | PIPE_CLEAR_STENCIL)) &&
       (clear_flags & (PIPE_CLEAR_DEPTH | PIPE_CLEAR_STENCIL)) !=
          (PIPE_CLEAR_DEPTH | PIPE_CLEAR_STENCIL) &&
       util_format_is_depth_and_stencil(format))
      need_rmw = true;

   for (layer = first_layer; layer <= last_layer; layer++) {
      uint8_t *lmap = map + base + (uint64_t)layer * layer_stride;
      unsigned y, x;

      for (y = 0; y < height; y++) {
         uint8_t *row = lmap + (uint64_t)(dsty + y) * stride;

         switch (blocksize) {
         case 1:
            memset(row + dstx, (uint8_t)zstencil, width);
            break;
         case 2:
            for (x = 0; x < width; x++) {
               uint16_t *px = (uint16_t *)(row + (dstx + x) * 2);
               *px = (uint16_t)zstencil;
            }
            break;
         case 4:
            for (x = 0; x < width; x++) {
               uint32_t *px = (uint32_t *)(row + (dstx + x) * 4);

               if (!need_rmw) {
                  *px = (uint32_t)zstencil;
               } else {
                  uint32_t dst_mask;

                  /* 掩码按**打包布局**（pack_fmt）取，与上面的重映射同源：depth 高
                   * 24 位的布局（S8Z24；X8Z24 无 stencil 故实际到不了 RMW，一并
                   * 列出以保持不变量显式）→ depth 掩码 0xffffff00；否则 Mesa 的
                   * Z24_UNORM_S8_UINT（depth 低 24 / stencil 高 8）→ 0x00ffffff。 */
                  if (pack_fmt == PIPE_FORMAT_S8_UINT_Z24_UNORM ||
                      pack_fmt == PIPE_FORMAT_X8Z24_UNORM)
                     dst_mask = 0xffffff00u;   /* depth 掩码；stencil 在低 8 位 */
                  else   /* PIPE_FORMAT_Z24_UNORM_S8_UINT */
                     dst_mask = 0x00ffffffu;   /* depth 掩码；stencil 在高 8 位 */

                  if (clear_flags & PIPE_CLEAR_DEPTH)
                     dst_mask = ~dst_mask;
                  *px = (*px & dst_mask) | ((uint32_t)zstencil & ~dst_mask);
               }
            }
            break;
         case 8:
            for (x = 0; x < width; x++) {
               uint64_t *px = (uint64_t *)(row + (dstx + x) * 8);

               if (!need_rmw) {
                  *px = zstencil;
               } else {
                  uint64_t src_mask;

                  if (clear_flags & PIPE_CLEAR_DEPTH)
                     src_mask = 0x00000000ffffffffull;
                  else
                     src_mask = 0x000000ff00000000ull;

                  *px = (*px & ~src_mask) | (zstencil & src_mask);
               }
            }
            break;
         default:
            break;   /* 未压缩深度格式恒 1/2/4/8 字节 */
         }
      }
   }
}

/* T-PAD-256-CPU2: 原 13 参签名保持可用（tools/isa/p1 不需改）——薄封装，
 * T-PAD-256-CPU2: 0/0 ⇒ _strided 走紧凑推导 = 旧行为逐字节相同。 */
static inline void /* T-PAD-256-CPU2 */
lg1xx_clear_zs_region(uint8_t *map, const struct pipe_resource *res, /* T-PAD-256-CPU2 */
                      enum pipe_format format, unsigned level, /* T-PAD-256-CPU2 */
                      unsigned first_layer, unsigned last_layer, /* T-PAD-256-CPU2 */
                      unsigned clear_flags, double depth, unsigned stencil, /* T-PAD-256-CPU2 */
                      unsigned dstx, unsigned dsty, /* T-PAD-256-CPU2 */
                      unsigned width, unsigned height) /* T-PAD-256-CPU2 */
{ /* T-PAD-256-CPU2 */
   lg1xx_clear_zs_region_strided(map, res, format, level, /* T-PAD-256-CPU2 */
                                 first_layer, last_layer, /* T-PAD-256-CPU2 */
                                 clear_flags, depth, stencil, /* T-PAD-256-CPU2 */
                                 dstx, dsty, width, height, /* T-PAD-256-CPU2 */
                                 0u, 0ull); /* T-PAD-256-CPU2 */
} /* T-PAD-256-CPU2 */

#endif /* LG1XX_SURFACE_H */
