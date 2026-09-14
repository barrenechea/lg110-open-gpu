/* p4_harness.c — P4 interp.p1/p2（0xDC/0xDD）真机功能验证 harness（离线准备，禁止运行）。
 *
 * 目的：把「我们驱动功能测试」的 p1/p2 FS 真机提交落成可执行载体。复用 m0b 复刻配方
 * 的静态 VA 布局 + 双 DRAW IB（ib_000001.bin）+ arena 快照，把 DRAW#2 的 VS/FS 换成
 * 本任务生成的 vs_interp_p1p2.bin / fs_interp_p1p2.bin，并把 DRAW#2 的 initiator 的
 * bit24（1 varying）置位。提交后 CB 读回，与期望值（R/G/B 三顶点 + 中心混合 0xFF404080）
 * 对照。
 *
 * 载体蓝本：tools/drm/m0b_replica_test.c（BO/VA/提交配方）+ tools/drm/e9c_trigger.c
 * （validate_ib_vas 静态 VA 校验 + dmesg 前后自查）+ tools/drm/m3e5_crosspriv.c（E5 的
 * FS2 字面量打补丁做法——这是「FS2 替换生效」的真机实证基准）。
 *
 * FS2 替换机制（关键，见 P4 报告 §4 修复记录）：
 *   闭源 h13~h16 快照的 .text 之后紧跟 5 个 NOP（0xbf9f0000）取指安全垫。E5 探针
 *   m3e5_crosspriv.c 实证「在已加载的 h16 快照字节上打补丁（dword[2]/[4]/[6] 颜色
 *   字面量）」生效；本 harness 第一版用 make_bo(init_data=fs_img) 整 BO 替换（44B 我
 *   FS + 0 填充）被真机判为「未生效」（V0 常量灰 = 闭源 h16 常量色仍在跑）。修复：
 *   仿 E5 先把闭源快照载入 shader BO，再按 env 在快照上打补丁（P4_PATCH_FS2=颜色）或
 *   用我方/变体 .text 覆盖并**保留/补写 5-NOP 取指垫**（默认我方 p1/p2 FS；P4_FS_VARIANT=变体）。
 *
 * env：
 *   P4_NO_SUBMIT=1          只 dump（加载 + 静态校验 + 期望值打印），不做任何 GPU 提交。
 *   P4_FS_VARIANT=<path>    DRAW#2 FS 用 <path> 指定的变体 FS（P4 插值变体设计 V0..V4，
 *                           .text + 5-NOP 垫；期望值见 runbook §2A）。
 *   （默认）                DRAW#2 FS 用我方 p1/p2 FS（fs_interp_p1p2.bin + 5-NOP 垫）。
 *   P4_PATCH_FS2=0xRRGGBB   DRAW#2 FS 改为「在闭源 h16 快照上打 3 颜色字面量补丁」（E5 同款，
 *                           直接可跑的控制组；设置后优先于 P4_FS_VARIANT）。
 *   P4_SHADER_DIR=…         覆盖默认 shader .bin 目录。
 *
 * 安全红线：纯离线编译，本会话不运行；提交路径由 env P4_NO_SUBMIT=1 干跑。主线执行时：
 * 单次提交 + fence 等待 + dmesg 前后对照 + 无复位；IB 引用 VA 先静态校验。
 *
 * 编译（不运行）：见同目录 runbook.md，或
 *   gcc -O2 -Wall -Wextra -I/usr/src/loonggpu-1.0.2/include -o p4_harness p4_harness.c
 */
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>
#include <time.h>

#include "loonggpu_drm.h"

#define NSEC_PER_SEC 1000000000ull

/* ---- 闭源 VA 布局（m0b_invivo_b GEM_VA 轨迹逐字，同 m0b_replica_test.c） ---- */
#define VA_RING1      0x101060000ull
#define VA_RING2      0x101090000ull
#define VA_ARENA2     0x1010c0000ull
#define VA_BO9        0x1020c0000ull
#define VA_CB         0x1020d0000ull
#define VA_BO11       0x102110000ull
#define VA_STAGING    0x102114000ull
#define VA_VS1        0x103114000ull
#define VA_FS1        0x103118000ull
#define VA_VS2        0x10311c000ull
#define VA_FS2        0x103120000ull
#define VA_CB2        0x103124000ull

#define CB_BYTES      (262144u)        /* 256KB CB */
#define CB_DWORDS     (CB_BYTES / 4u)  /* 65536 dword */
#define SHADER_BO_BYTES 16384u         /* shader BO 尺寸（闭源 h13~h16 同款） */

/* DRAW#2 在双 DRAW IB 内的起始 dword 偏移（dw[132] = DRAW#2 头，slot N = dw[134+N]） */
#define DRAW2_BASE_DW 132u
/* DRAW#2 initiator = slot 0 = dw[134]；原值 0x40000400（TRIANGLES,3 顶点,0 varying） */
#define INITIATOR_TRI_1VARY 0x41000400u  /* 原值 | bit24(1 varying) */

/* 闭源 shader .text 之后的取指安全垫（NOP）：h13~h16 快照逐字实测紧跟 5 个。 */
#define SHADER_PAD_NOP     0xbf9f0000u
#define SHADER_PAD_NOP_CNT 5

/* 期望 ARGB（8bit 量化，见 expected_model.md §4；0xAARRGGBB） */
static const uint32_t kExpectCenter = 0xff404080u;
static const uint32_t kExpectV0     = 0xffff0000u;  /* R */
static const uint32_t kExpectV1     = 0xff00ff00u;  /* G */
static const uint32_t kExpectV2     = 0xff0000ffu;  /* B */

/* h16 (FS2) 常量色 FS 的颜色字面量 dword 偏移（E5 实证：v_mov v1/v2/v3,literal 模式）。
 * s1→B(dw2) s2→G(dw4) s3→R(dw6)，BGRA 打包。 */
#define FS2_B_DW 2
#define FS2_G_DW 4
#define FS2_R_DW 6

static int fd = -1;

static uint64_t now_ns(void)
{
   struct timespec ts;
   clock_gettime(CLOCK_MONOTONIC, &ts);
   return (uint64_t)ts.tv_sec * NSEC_PER_SEC + ts.tv_nsec;
}

static int do_ioctl(unsigned long req, void *arg)
{
   int r = ioctl(fd, req, arg);
   if (r != 0)
      fprintf(stderr, "[P4] ioctl req=0x%lx failed: %s\n", req, strerror(errno));
   return r;
}

static uint32_t gem_create(uint64_t size)
{
   union drm_loonggpu_gem_create cr = {0};
   cr.in.bo_size = size;
   cr.in.alignment = 16384;
   cr.in.domains = LOONGGPU_GEM_DOMAIN_GTT;
   cr.in.domain_flags = 0;
   if (do_ioctl(DRM_IOCTL_LOONGGPU_GEM_CREATE, &cr))
      return 0;
   return cr.out.handle;
}

static void *gem_mmap_cpu(uint32_t handle, uint64_t size)
{
   union drm_loonggpu_gem_mmap mm = {0};
   mm.in.handle = handle;
   if (do_ioctl(DRM_IOCTL_LOONGGPU_GEM_MMAP, &mm))
      return MAP_FAILED;
   return mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, (off_t)mm.out.addr_ptr);
}

static int gem_va_map(uint32_t handle, uint64_t va, uint64_t size, uint64_t flags)
{
   struct drm_loonggpu_gem_va gv = {0};
   gv.handle = handle;
   gv.operation = LOONGGPU_VA_OP_MAP;
   gv.flags = flags;
   gv.va_address = va;
   gv.offset_in_bo = 0;
   gv.map_size = size;
   return do_ioctl(DRM_IOCTL_LOONGGPU_GEM_VA, &gv);
}

static int ctx_alloc(void)
{
   union drm_loonggpu_ctx c = {0};
   c.in.op = LOONGGPU_CTX_OP_ALLOC_CTX;
   if (do_ioctl(DRM_IOCTL_LOONGGPU_CTX, &c))
      return -1;
   printf("[P4] ALLOC_CTX -> ctx_id=%u\n", c.out.alloc.ctx_id);
   return (int)c.out.alloc.ctx_id;
}

static uint32_t bo_list_create(struct drm_loonggpu_bo_list_entry *e, unsigned n)
{
   union drm_loonggpu_bo_list bl = {0};
   bl.in.operation = LOONGGPU_BO_LIST_OP_CREATE;
   bl.in.bo_number = n;
   bl.in.bo_info_size = sizeof(*e);
   bl.in.bo_info_ptr = (uintptr_t)e;
   if (do_ioctl(DRM_IOCTL_LOONGGPU_BO_LIST, &bl))
      return 0;
   return bl.out.list_handle;
}

static int cs_submit(int ctx_id, uint32_t bo_list_handle,
                     uint64_t ib_va, uint32_t ib_bytes, uint32_t ip_type,
                     uint32_t fence_handle, uint32_t fence_offset,
                     uint64_t *seq_out)
{
   struct drm_loonggpu_cs_chunk_ib cib = {0};
   struct drm_loonggpu_cs_chunk_fence cf = {0};
   struct drm_loonggpu_cs_chunk ch[2] = {0};
   uintptr_t ptrs[2];
   union drm_loonggpu_cs cs = {0};
   union drm_loonggpu_wait_cs w = {0};

   cib.va_start = ib_va;
   cib.ib_bytes = ib_bytes;
   cib.ip_type = ip_type;
   cib.ip_instance = 0;
   cib.ring = 0;

   ch[0].chunk_id = LOONGGPU_CHUNK_ID_IB;
   ch[0].length_dw = sizeof(cib) / 4;
   ch[0].chunk_data = (uintptr_t)&cib;
   ch[1].chunk_id = LOONGGPU_CHUNK_ID_FENCE;
   ch[1].length_dw = sizeof(cf) / 4;
   cf.handle = fence_handle;
   cf.offset = fence_offset;
   ch[1].chunk_data = (uintptr_t)&cf;

   ptrs[0] = (uintptr_t)&ch[0];
   ptrs[1] = (uintptr_t)&ch[1];

   cs.in.ctx_id = ctx_id;
   cs.in.bo_list_handle = bo_list_handle;
   cs.in.num_chunks = 2;
   cs.in.chunks = (uintptr_t)ptrs;
   if (do_ioctl(DRM_IOCTL_LOONGGPU_CS, &cs))
      return -1;

   w.in.ctx_id = ctx_id;
   w.in.handle = cs.out.handle;
   w.in.timeout = 3000000000ull;   /* 3s watchdog */
   w.in.ip_type = ip_type;
   if (do_ioctl(DRM_IOCTL_LOONGGPU_WAIT_CS, &w)) {
      fprintf(stderr, "[P4] WAIT_CS failed\n");
      return -1;
   }
   printf("[P4] CS ip_type=%u seq=%llu WAIT ok\n",
          ip_type, (unsigned long long)w.out.status);
   if (seq_out)
      *seq_out = (uint64_t)w.out.status;
   return 0;
}

static int read_file(const char *path, void **out, size_t *out_len)
{
   FILE *f = fopen(path, "rb");
   long n;

   if (!f) {
      fprintf(stderr, "[P4] cannot open %s\n", path);
      return -1;
   }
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

static uint32_t va_flags_x  = LOONGGPU_VM_PAGE_READABLE | LOONGGPU_VM_PAGE_EXECUTABLE;
static uint32_t va_flags_rw = LOONGGPU_VM_PAGE_READABLE | LOONGGPU_VM_PAGE_WRITEABLE;

static uint32_t make_bo(uint64_t size, uint64_t va, uint32_t flags,
                        void **cpu_out, const void *init_data, size_t init_len)
{
   uint32_t h = gem_create(size);
   if (!h)
      return 0;
   if (va && gem_va_map(h, va, size, flags)) {
      fprintf(stderr, "[P4] GEM_VA map va=0x%" PRIx64 " failed\n", va);
      return 0;
   }
   if (cpu_out || init_data) {
      void *m = gem_mmap_cpu(h, size);
      if (m == MAP_FAILED) {
         fprintf(stderr, "[P4] GEM_MMAP failed\n");
         return 0;
      }
      memset(m, 0, size);
      if (init_data && init_len)
         memcpy(m, init_data, init_len < size ? init_len : size);
      if (cpu_out)
         *cpu_out = m;
   }
   printf("[P4] BO handle=%u va=0x%llx size=0x%llx flags=0x%x\n",
          h, (unsigned long long)va, (unsigned long long)size, flags);
   return h;
}

/* 把 shader .text 写进 shader BO 并在其后补 5-NOP 取指垫（闭源 h13~h16 同款结构）。 */
static int write_shader_padded(uint32_t handle, const void *bytes, size_t len)
{
   void *m = gem_mmap_cpu(handle, SHADER_BO_BYTES);
   uint32_t *w;
   unsigned ndw, k;

   if (m == MAP_FAILED) {
      fprintf(stderr, "[P4] shader BO mmap 失败\n");
      return -1;
   }
   memset(m, 0, SHADER_BO_BYTES);
   if (len)
      memcpy(m, bytes, len < SHADER_BO_BYTES ? len : SHADER_BO_BYTES);
   w = (uint32_t *)m;
   ndw = (unsigned)((len + 3) / 4);
   for (k = 0; k < SHADER_PAD_NOP_CNT; k++)
      w[ndw + k] = SHADER_PAD_NOP;
   return 0;
}

/* ---- 静态 VA 校验：IB 引用的每个 SRD VA 必须在已映射区间内（e9c_trigger 同款） ---- */
struct va_range { uint64_t base; uint64_t size; };

static const struct va_range va_ranges[] = {
   { VA_RING1,   196608   },
   { VA_RING2,   196608   },
   { VA_ARENA2,  16777216 },
   { VA_BO9,     65536    },
   { VA_CB,      262144   },
   { VA_BO11,    16384    },
   { VA_STAGING, 16777216 },
   { VA_VS1,     16384    },
   { VA_FS1,     16384    },
   { VA_VS2,     16384    },
   { VA_FS2,     16384    },
   { VA_CB2,     262144   },
};

static int va_is_mapped(uint64_t va)
{
   size_t k;
   for (k = 0; k < sizeof(va_ranges) / sizeof(va_ranges[0]); k++)
      if (va >= va_ranges[k].base && va < va_ranges[k].base + va_ranges[k].size)
         return 1;
   return 0;
}

/* 扫描 IB 偶数索引 (lo,hi) 对：SRD 指针对判定 (hi & 0xffff)==1 且 lo<0x10000000；
 * 重建 VA=0x100000000+lo，逐一校验落在已映射区间。返回 0=全映射，-1=有未映射。 */
static int validate_ib_vas(const uint32_t *dw, unsigned ndw, const char *label)
{
   unsigned i;
   int bad = 0;

   for (i = 0; i + 1 < ndw; i += 2) {
      uint32_t lo = dw[i];
      uint32_t hi = dw[i + 1];
      uint64_t va;
      if ((hi & 0xffffu) != 1u)
         continue;
      if (lo >= 0x10000000u)
         continue;
      if (lo < 0x01060000u)
         continue;   /* 主线修复2：低于最小真实 VA 低段（0x01060000）必非指针 */
      va = 0x100000000ull + (uint64_t)lo;
      printf("[P4] %s SRD va=0x%llx", label, (unsigned long long)va);
      if (va_is_mapped(va)) {
         printf(" OK\n");
      } else {
         printf(" *** 未映射（VM 外）***\n");
         bad = 1;
      }
   }
   return bad ? -1 : 0;
}

/* ---- dmesg 前后自查（best-effort，只读） ---- */
static void dmesg_before(void)
{
   (void)system("dmesg 2>/dev/null | tail -80 > /tmp/p4_dmesg_before.txt 2>&1");
}

static void dmesg_after_report(void)
{
   FILE *f;
   char line[512];

   (void)system("dmesg 2>/dev/null | tail -80 > /tmp/p4_dmesg_after.txt 2>&1");
   (void)system("diff /tmp/p4_dmesg_before.txt /tmp/p4_dmesg_after.txt 2>/dev/null "
                "| grep -E 'loonggpu|gsgpu|drm' > /tmp/p4_dmesg.diff 2>&1");
   f = fopen("/tmp/p4_dmesg.diff", "r");
   if (!f) {
      printf("[P4] dmesg 自查：无法生成 diff（如需请以 root/sudo 运行）\n");
      return;
   }
   printf("[P4] dmesg 前后 diff（loonggpu/gsgpu/drm 行）：\n");
   while (fgets(line, sizeof(line), f)) {
      line[strcspn(line, "\n")] = 0;
      if (line[0])
         printf("  %s\n", line);
   }
   fclose(f);
}

/* UNORM 字节 → IEEE-754 float 位型（E5 unorm_bits 同款，0.6f=0x3f19999a 等）。 */
static uint32_t unorm_bits(uint32_t byte)
{
   float f = (float)(byte & 0xffu) / 255.0f;
   uint32_t bits;
   memcpy(&bits, &f, sizeof(bits));
   return bits;
}

/* 解析 "0xRRGGBB"/"RRGGBB"，失败返回 -1。 */
static int parse_color_rgb(const char *s, uint32_t *out)
{
   char *end = NULL;
   unsigned long v;
   if (!s || !*s)
      return -1;
   v = strtoul(s, &end, 0);
   if (end == s || *end != '\0' || v > 0xfffffful)
      return -1;
   *out = (uint32_t)v;
   return 0;
}

/* 在 CB 里统计期望色出现次数（与期望值对照；y-flip 不敏感）。
 * variant_mode：P4_FS_VARIANT 变体 FS（期望值变体相关，见 runbook §2A），仅 dump 不判色。 */
static void cb_compare(const uint32_t *cb, uint32_t patch_expect, int variant_mode)
{
   unsigned i;
   unsigned n_center = 0, n_r = 0, n_g = 0, n_b = 0, n_patch = 0, n_nonzero = 0;

   for (i = 0; i < CB_DWORDS; i++) {
      uint32_t v = cb[i];
      if (v == 0)
         continue;
      n_nonzero++;
      if (patch_expect != 0 && v == patch_expect) n_patch++;
      else if (v == kExpectCenter) n_center++;
      else if (v == kExpectV0) n_r++;
      else if (v == kExpectV1) n_g++;
      else if (v == kExpectV2) n_b++;
   }
   printf("[P4] CB@0x%llx 读回：nonzero=%u/%u\n",
          (unsigned long long)VA_CB, n_nonzero, CB_DWORDS);
   printf("[P4] === 首 8 px: %08x %08x %08x %08x %08x %08x %08x %08x\n",
          cb[0], cb[1], cb[2], cb[3], cb[4], cb[5], cb[6], cb[7]);
   if (variant_mode) {
      printf("[P4] 判读：P4_FS_VARIANT 变体 FS，期望值见 runbook §2A（变体相关）\n");
      return;
   }
   if (patch_expect != 0) {
      printf("[P4] 补丁期望色(0x%08x)=%u  nonzero=%u\n", patch_expect, n_patch, n_nonzero);
      printf("[P4] 判读：P4_PATCH_FS2 控制组，补丁色出现即 FS2 替换机制生效（E5 同款）\n");
      return;
   }
   printf("[P4] 期望色计数：center(0x%08x)=%u  R(0x%08x)=%u  G(0x%08x)=%u  B(0x%08x)=%u\n",
          kExpectCenter, n_center, kExpectV0, n_r, kExpectV1, n_g, kExpectV2, n_b);
   if (n_center > 0 && (n_r > 0 || n_g > 0 || n_b > 0)) {
      printf("[P4] 判读：中心混合色 + ≥1 顶点色均出现 → p1/p2(0xDC/0xDD) 疑似闭环"
             "（请按 runbook 做空间排布 + 容差复核）\n");
   } else if (n_nonzero > 0) {
      printf("[P4] 判读：CB 非零但期望色缺失 → 疑似垃圾值（编码错），回退 A/B 方案\n");
   } else {
      printf("[P4] 判读：CB 全零 → 挂死/未落地（编码错或提交未命中），见 runbook\n");
   }
}

int main(int argc, char **argv)
{
   const char *capdir = argc > 1 ? argv[1]
      : "/home/lionude/tmp/7a2000/tools/drm/capture/m0b_invivo_b";
   const char *shader_dir = getenv("P4_SHADER_DIR") ? getenv("P4_SHADER_DIR") : ".";
   int no_submit = getenv("P4_NO_SUBMIT") != NULL;
   int patch_fs2 = getenv("P4_PATCH_FS2") != NULL;
   const char *fs_variant = getenv("P4_FS_VARIANT");   /* 变体 FS 路径（P4 插值变体设计） */
   uint32_t patch_color = 0;
   char path[1024];
   void *ib_xdma, *ib_dual, *arena_img, *vs_img, *fs_img;
   size_t ib_xdma_len, ib_dual_len, arena_len, vs_len, fs_len;
   uint32_t h_ring1, h_ring2, h_arena2, h_bo9, h_cb, h_bo11, h_staging;
   uint32_t h_vs1, h_fs1, h_vs2, h_fs2, h_cb2, h_fence;
   void *cb_cpu = NULL;
   struct drm_loonggpu_bo_list_entry boes[16];
   uint32_t bo_list_handle;
   int ctx1, ctx2;
   uint64_t t0, t1;
   unsigned i;

   setvbuf(stdout, NULL, _IONBF, 0);

   if (patch_fs2) {
      if (parse_color_rgb(getenv("P4_PATCH_FS2"), &patch_color)) {
         fprintf(stderr, "[P4] P4_PATCH_FS2 非法（需 0xRRGGBB）: %s\n", getenv("P4_PATCH_FS2"));
         return 1;
      }
      printf("[P4] P4_PATCH_FS2=0x%06x（E5 字面量补丁控制组）\n", patch_color);
   } else if (fs_variant) {
      printf("[P4] P4_FS_VARIANT=%s（DRAW#2 FS 用变体 FS）\n", fs_variant);
   } else {
      printf("[P4] 默认（DRAW#2 FS 用我方 p1/p2 FS）\n");
   }

   /* IB + arena + shader 内容 */
   snprintf(path, sizeof(path), "%s/ib_000000.bin", capdir);
   if (read_file(path, &ib_xdma, &ib_xdma_len)) return 1;
   snprintf(path, sizeof(path), "%s/ib_000001.bin", capdir);
   if (read_file(path, &ib_dual, &ib_dual_len)) return 1;
   printf("[P4] XDMA IB %zu B, dual IB %zu B\n", ib_xdma_len, ib_dual_len);
   if (ib_xdma_len != 64 || ib_dual_len != 1088) {
      fprintf(stderr, "[P4] IB 尺寸不符（期望 64/1088）\n");
      return 1;
   }
   snprintf(path, sizeof(path), "%s/init/bo_h8_off124388000.bin", capdir);
   if (read_file(path, &arena_img, &arena_len)) return 1;
   printf("[P4] arena2 快照 %zu B\n", arena_len);
   snprintf(path, sizeof(path), "%s/vs_interp_p1p2.bin", shader_dir);
   if (read_file(path, &vs_img, &vs_len)) return 1;
   if (vs_len != 124) {
      fprintf(stderr, "[P4] VS 尺寸不符（期望 124B）: %zu\n", vs_len);
      return 1;
   }
   if (patch_fs2) {
      /* P4_PATCH_FS2 模式不需要我方/变体 FS 文件（直接在闭源 h16 快照上打补丁）。 */
      fs_img = NULL;
      fs_len = 0;
   } else if (fs_variant) {
      snprintf(path, sizeof(path), "%s", fs_variant);
      if (read_file(path, &fs_img, &fs_len)) return 1;
   } else {
      snprintf(path, sizeof(path), "%s/fs_interp_p1p2.bin", shader_dir);
      if (read_file(path, &fs_img, &fs_len)) return 1;
      if (fs_len != 44) {
         fprintf(stderr, "[P4] 默认 FS 尺寸不符（期望 44B）: %zu\n", fs_len);
         return 1;
      }
   }
   printf("[P4] shader: VS %zu B, FS %zu B\n", vs_len, fs_len);

   /* 把 DRAW#2 initiator 置 bit24（1 varying）。slot 0 = dw[DRAW2_BASE_DW + 2]。
    * PATCH_FS2 控制组不打（E5 同款配方 = 无 initiator 补丁；主线 2026-09-07 修复）。 */
   if (!patch_fs2) {
      uint32_t *ddw = (uint32_t *)ib_dual;
      uint32_t old = ddw[DRAW2_BASE_DW + 2];
      ddw[DRAW2_BASE_DW + 2] = INITIATOR_TRI_1VARY;
      printf("[P4] DRAW#2 initiator: 0x%08x -> 0x%08x\n", old, INITIATOR_TRI_1VARY);
   } else {
      printf("[P4] PATCH_FS2 控制组：不打 initiator 补丁（E5 同款）\n");
   }

   fd = open("/dev/dri/renderD128", O_RDWR | O_CLOEXEC);
   if (fd < 0) {
      fprintf(stderr, "[P4] open renderD128: %s\n", strerror(errno));
      return 1;
   }

   ctx1 = ctx_alloc();
   ctx2 = ctx_alloc();
   if (ctx1 < 0 || ctx2 < 0) return 1;

   /* BO 布局逐字对齐闭源 GEM_VA 轨迹；shader BO 先建空，再仿 E5 打补丁/覆盖。 */
   h_ring1   = make_bo(196608, VA_RING1,   va_flags_x,  NULL, ib_dual, ib_dual_len);
   h_ring2   = make_bo(196608, VA_RING2,   va_flags_x,  NULL, ib_xdma, ib_xdma_len);
   h_arena2  = make_bo(16777216, VA_ARENA2, va_flags_x, NULL, arena_img, arena_len);
   h_bo9     = make_bo(65536,   VA_BO9,     va_flags_rw, NULL, NULL, 0);
   h_cb      = make_bo(262144,  VA_CB,      va_flags_rw, &cb_cpu, NULL, 0);
   h_bo11    = make_bo(16384,   VA_BO11,    va_flags_rw, NULL, NULL, 0);
   h_staging = make_bo(16777216, VA_STAGING, va_flags_x, NULL, NULL, 0);
   h_vs1     = make_bo(16384,   VA_VS1,     va_flags_x,  NULL, NULL, 0);
   h_fs1     = make_bo(16384,   VA_FS1,     va_flags_x,  NULL, NULL, 0);
   h_vs2     = make_bo(16384,   VA_VS2,     va_flags_x,  NULL, NULL, 0);
   h_fs2     = make_bo(16384,   VA_FS2,     va_flags_x,  NULL, NULL, 0);
   h_cb2     = make_bo(262144,  VA_CB2,     va_flags_rw, NULL, NULL, 0);
   h_fence   = make_bo(16384,   0,          0,            NULL, NULL, 0);
   if (!h_ring1 || !h_ring2 || !h_arena2 || !h_cb || !h_staging ||
       !h_vs1 || !h_fs1 || !h_vs2 || !h_fs2 || !h_cb2 || !h_fence) {
      fprintf(stderr, "[P4] BO 创建失败\n");
      return 1;
   }

   /* DRAW#1 的 VS/FS 沿用闭源快照（h13/h14），仅 DRAW#2 的 VS/FS 被替换/补丁。 */
   {
      struct { uint32_t h; const char *file; } sh[2] = {
         { h_vs1, "init/bo_h13_off125edc000.bin" },
         { h_fs1, "init/bo_h14_off125ee0000.bin" },
      };
      for (i = 0; i < 2; i++) {
         void *img;
         size_t len;
         void *m;
         snprintf(path, sizeof(path), "%s/%s", capdir, sh[i].file);
         if (read_file(path, &img, &len)) return 1;
         m = gem_mmap_cpu(sh[i].h, SHADER_BO_BYTES);
         if (m == MAP_FAILED) return 1;
         memset(m, 0, SHADER_BO_BYTES);
         memcpy(m, img, len < SHADER_BO_BYTES ? len : SHADER_BO_BYTES);
         free(img);
      }
   }
   /* DRAW#2 VS：我方三角形+颜色 VS（.text + 5-NOP 取指垫）。 */
   if (write_shader_padded(h_vs2, vs_img, vs_len)) return 1;
   printf("[P4] DRAW#2 VS 已写入我方 VS（%zuB + 5-NOP 垫）\n", vs_len);

   /* DRAW#2 FS：P4_PATCH_FS2=颜色 → 闭源 h16 快照上打 3 字面量补丁（E5 同款）；
    * 否则 → 变体 FS（P4_FS_VARIANT）或默认 p1/p2 FS（.text + 5-NOP 垫）。 */
   if (patch_fs2) {
      void *img;
      size_t len;
      void *m;
      uint32_t *fs2;
      uint32_t r8 = (patch_color >> 16) & 0xffu;
      uint32_t g8 = (patch_color >> 8) & 0xffu;
      uint32_t b8 = patch_color & 0xffu;

      snprintf(path, sizeof(path), "%s/init/bo_h16_off125730000.bin", capdir);
      if (read_file(path, &img, &len)) return 1;
      m = gem_mmap_cpu(h_fs2, SHADER_BO_BYTES);
      if (m == MAP_FAILED) return 1;
      memset(m, 0, SHADER_BO_BYTES);
      memcpy(m, img, len < SHADER_BO_BYTES ? len : SHADER_BO_BYTES);
      free(img);
      fs2 = (uint32_t *)m;
      /* 结构守卫（E5 同款）：确认是 v_mov v1/v2/v3,literal 常量着色模式 */
      if (fs2[1] != 0xd801ff01u || fs2[3] != 0xd801ff02u || fs2[5] != 0xd801ff03u) {
         fprintf(stderr, "[P4] FS2 结构不符（非 v_mov v1/v2/v3,literal 常量模式），拒绝打补丁\n");
         return 1;
      }
      fs2[FS2_B_DW] = unorm_bits(b8);
      fs2[FS2_G_DW] = unorm_bits(g8);
      fs2[FS2_R_DW] = unorm_bits(r8);
      printf("[P4] FS2 颜色打补丁: R=0x%02x G=0x%02x B=0x%02x -> 期望 0xff%06x\n",
             r8, g8, b8, patch_color);
   } else {
      if (write_shader_padded(h_fs2, fs_img, fs_len)) return 1;
      printf("[P4] DRAW#2 FS 已写入 FS（%zuB + 5-NOP 垫）\n", fs_len);
   }

   {
      uint32_t hs[16] = { h_ring1, h_ring2, h_arena2, h_bo9, h_cb, h_bo11,
                          h_staging, h_vs1, h_fs1, h_vs2, h_fs2, h_cb2,
                          h_fence };
      unsigned n = 13;
      for (i = 0; i < n; i++) {
         boes[i].bo_handle = hs[i];
         boes[i].bo_priority = 0;
      }
      bo_list_handle = bo_list_create(boes, n);
      if (!bo_list_handle) return 1;
      printf("[P4] bo_list handle=%u, %u BOs\n", bo_list_handle, n);
   }

   /* 提交前静态 VA 校验（野描述符会挂死 gfx ring，红线） */
   if (validate_ib_vas((uint32_t *)ib_dual, (unsigned)(ib_dual_len / 4), "IB#1")) {
      fprintf(stderr, "[P4] IB#1 含未映射 VA，拒绝提交（异常即退）\n");
      return 1;
   }

   if (no_submit) {
      printf("[P4] P4_NO_SUBMIT=1：干跑完成（BO/VA/IB/shader 已就绪 + 静态 VA 校验通过），"
             "不做任何 GPU 提交，退出。\n");
      if (patch_fs2) {
         printf("[P4] 补丁期望值：0x%08x\n", 0xff000000u | patch_color);
      } else {
         printf("[P4] 期望值：center=%08x R=%08x G=%08x B=%08x（详见 expected_model.md）\n",
                kExpectCenter, kExpectV0, kExpectV1, kExpectV2);
      }
      close(fd);
      return 0;
   }

   dmesg_before();
   t0 = now_ns();
   /* CS#1: DMA XDMA（ring2），FENCE offset=16；CS#2: GFX 双 DRAW（ring1），FENCE offset=0 */
   if (cs_submit(ctx2, bo_list_handle, VA_RING2, 64, LOONGGPU_HW_IP_DMA,
                 h_fence, 16, NULL)) return 1;
   if (cs_submit(ctx2, bo_list_handle, VA_RING1, (uint32_t)ib_dual_len, LOONGGPU_HW_IP_GFX,
                 h_fence, 0, NULL)) return 1;
   t1 = now_ns();

   __sync_synchronize();
   {
      void *fm = gem_mmap_cpu(h_fence, 16384);
      volatile uint32_t *fw;
      if (fm == MAP_FAILED) {
         fprintf(stderr, "[P4] fence BO mmap 失败\n");
         return 1;
      }
      fw = (volatile uint32_t *)fm;
      for (i = 0; i < 3000; i++) {
         if (fw[0] != 0 && (fw[4] != 0 || fw[16] != 0))
            break;
         usleep(1000);
      }
      printf("[P4] fence BO: gfx=%u dma4=%u dma16=%u (轮询 %u ms)\n",
             fw[0], fw[4], fw[16], i);
   }
   usleep(200000);
   cb_compare((const uint32_t *)cb_cpu, patch_fs2 ? (0xff000000u | patch_color) : 0,
              (fs_variant != NULL) && !patch_fs2);

   printf("[P4] 总耗时 %llu ms\n", (unsigned long long)((t1 - t0) / 1000000ull));
   dmesg_after_report();
   close(fd);
   return 0;
}
