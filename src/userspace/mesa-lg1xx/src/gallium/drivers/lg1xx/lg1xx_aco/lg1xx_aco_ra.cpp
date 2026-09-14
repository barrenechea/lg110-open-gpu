/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 */

/*
 * LG1xx ACO -- register allocation (M2c identity + M2i-P1 liveness).
 *
 * Two allocators, both SGPR/VGPR-separated and both hard-fail (no spill) when
 * the peak exceeds the ISA register bound:
 *
 *   allocate_registers()          identity base (temp N -> phys N).  Kept for
 *     the hand-built IR tests (m2a/m2c) that bake physical register numbers
 *     into temp ids; the isel hands out dense temp ids in closed-source order,
 *     so for the minimal shaders identity already matches the oracle.
 *
 *   allocate_registers_liveness() linear-scan liveness (production, NIR path).
 *     Each temp gets a live range [def, last-use]; a dead temp's register is
 *     freed and reused.  In-place reuse (a temp whose last use is the SAME
 *     instruction as another temp's def) is honoured: expire uses `end <=
 *     start`, because the destination write lands after the source reads.  This
 *     is exactly what the closed-source backend does (e.g. fs_swizzle reuses
 *     v3/v1/v0 for the fadd results).
 *
 * Width: a defining instruction may write more than one register:
 *     v_cmp            -> SGPR pair (2, "VCC"; vs_triangle writes s[0:1])
 *     s_and_b64        -> SGPR pair (2)
 *     s_load_dwordx4   -> SGPR x4    (4)
 * VGPR stays width 1 for the ops the isel emits.  Liveness allocates width
 * CONSECUTIVE registers from the lowest free run.
 *
 * Spill / register bound: the ISA operand field only encodes 0x00-0x66, i.e.
 * 103 encodable general registers per class (lg1xx_encoder.c parse_reg rejects
 * >= 0x67).  This bound applies to PHYSICAL registers, not to SSA temp ids:
 * allocate_registers_liveness() maps any temp id to the lowest free physical
 * run, so a shader with hundreds of logical temps still fits as long as the
 * SIMULTANEOUS live set is <= 103 (probe: 400 short-lived VGPR temps -> peak 2).
 * Only genuine simultaneous pressure > 103 is a hard error.  Tier-0 spill
 * (live-range reuse) is therefore already implemented; tier-1 spill (memory)
 * is unsupported -- see report_spill_plan() for the capability argument and
 * the decision half that IS implemented.
 */

#include "lg1xx_aco_ra.h"

#include <algorithm>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string>

namespace lg1xx_aco {

namespace {

/* Register bound: lg1xx_encoder.c::parse_reg rejects register numbers >= 0x67,
 * so the encodable general registers are 0x00-0x66 (103 of them).  Same bound
 * as the isel's kMaxRegs and lg1xx_compiler.c. */
constexpr unsigned kMaxRegs = 103;
constexpr uint32_t kNoIdx = UINT32_MAX;

/* ---------- X2 diagnostics: env-gated, OFF by default ---------------------
 *
 * The CFG-liveness/coloring fallback is the only path in this file that can
 * change a register map without the linear scan having produced it, and on a
 * device with no offline compiler feedback a wrong map is a SILENT wrong
 * pixel.  Two environment switches make that failure mode loud and auditable
 * without changing the default behaviour in any way:
 *
 *   LG1XX_RA_FALLBACK=0   disable the fallback entirely -> pre-patch behaviour
 *                         (linear scan + spill plan + hard fail).  The offline
 *                         A/B gate uses this to prove "baseline REJECT ->
 *                         fallback ACCEPT" from a single binary.
 *   LG1XX_RA_TRACE=1      whenever the fallback is entered, print exactly one
 *                         machine-parsable tag to stderr:
 *                           [lg1xx-ra-fallback] fp=<16 hex> res=<accept|reject>
 *                             ls=<u> lv=<u> rs=<u> rv=<u> nb=<u> ni=<u>
 *                         fp = FNV-1a 64 over the canonical IR stream (stable
 *                         per shader IR, unique with 2^-64 collision odds);
 *                         ls/lv = the LINEAR peaks (what the pre-patch build
 *                         would have used -> REJECT when > 103), rs/rv = the
 *                         peaks of the allocation actually returned.
 *   LG1XX_RA_TRACE=2      as 1, plus an INDEPENDENT re-verification of the
 *                         recovered map (a second, plain-array dataflow plus a
 *                         width-aware conflict check -- no bitsets, no
 *                         alias_base).  A verification failure is a HARD
 *                         compile error: on a real device a suspect map must
 *                         never reach the GPU.
 *
 * Both switches are read per call (no caching) so a test harness can flip them
 * between shaders in one process. */
unsigned env_uint(const char *name, unsigned dflt)
{
   const char *s = getenv(name);
   if (!s || !*s)
      return dflt;
   return static_cast<unsigned>(strtoul(s, nullptr, 0));
}

/* GOV-0438③(b): 三态 env 解析（**默认开族**专用）：仅整串 `0`/`off`/`no`/`false`
 * （大小写不敏感）为 OFF；未设/空/`1`/`on`/其它 ⇒ ON。
 * 用于 `LG1XX_RA_WIDE_ALIAS_FIX`（默认开）。 */
static bool lg1xx_ra_alias_env_off(const char *ev)
{
   if (!ev || !ev[0]) return false;
   if (ev[0] == '0' && !ev[1]) return true;
   if ((ev[0] | 0x20) == 'o' && (ev[1] | 0x20) == 'f' && (ev[2] | 0x20) == 'f' && !ev[3]) return true;
   if ((ev[0] | 0x20) == 'n' && (ev[1] | 0x20) == 'o' && !ev[2]) return true;
   if ((ev[0] | 0x20) == 'f' && (ev[1] | 0x20) == 'a' && (ev[2] | 0x20) == 'l' && (ev[3] | 0x20) == 's' && (ev[4] | 0x20) == 'e' && !ev[5]) return true;
   return false;
}

/* FNV-1a 64 over a canonical serialisation of the whole Program (opcodes,
 * operands, aux words, terminators, successor lists).  Same IR -> same fp. */
uint64_t program_fingerprint(const Program &prog)
{
   uint64_t h = 1469598103934665603ULL;
   auto mix = [&](uint64_t v) {
      for (int i = 0; i < 8; i++) {
         h ^= (v >> (i * 8)) & 0xff;
         h *= 1099511628211ULL;
      }
   };
   auto opnd = [&](const Operand &o) {
      mix(static_cast<uint64_t>(o.kind));
      mix(o.index);
      mix(static_cast<uint64_t>(o.reg_class));
   };
   for (const Block &b : prog.blocks) {
      for (const Instruction &ins : b.instructions) {
         mix(static_cast<uint64_t>(ins.opcode));
         for (unsigned s = 0; s < 4; s++)
            opnd(ins.src[s]);
         opnd(ins.dst);
         for (unsigned a = 0; a < 4; a++)
            mix(ins.aux[a]);
      }
      mix(0xff00000000000000ULL | static_cast<uint64_t>(b.term.kind));
      mix(b.term.target);
      for (uint32_t s : b.successors)
         mix(0x8000000000000000ULL | s);
   }
   return h;
}

/* One machine-parsable trace line per fallback invocation (X2). */
void trace_fallback(const Program &prog, uint32_t ls, uint32_t lv, uint32_t rs,
                    uint32_t rv, const char *res, const char *ver)
{
   fprintf(stderr,
           "[lg1xx-ra-fallback] fp=%016llx res=%s ls=%u lv=%u rs=%u rv=%u "
           "nb=%u ni=%u ver=%s\n",
           static_cast<unsigned long long>(program_fingerprint(prog)), res, ls,
           lv, rs, rv, static_cast<unsigned>(prog.blocks.size()),
           [&] {
              uint32_t n = 0;
              for (const Block &b : prog.blocks)
                 n += static_cast<uint32_t>(b.instructions.size());
              return n;
           }(),
           ver);
}

/* Number of consecutive physical registers a defining instruction writes into
 * its destination temp (default 1 = 32-bit). */
unsigned dst_width(Opcode op)
{
   switch (op) {
   case Opcode::v_cmp:           return 2; /* SGPR pair (VCC) */
   case Opcode::s_and_b64:       return 2; /* SGPR pair */
   case Opcode::s_mov_b64:       return 2; /* SGPR pair (WQM save exec) */
   case Opcode::s_wqm_b64:       return 2; /* SGPR pair (whole-quad exec) */
   case Opcode::s_load_dwordx4:  return 4; /* SGPR x4 */
   case Opcode::s_load_dwordx8:  return 8; /* SGPR x8 (FS image SRD 内容) */
   /* MUBUF loads write the loaded component count into CONSECUTIVE VGPRs.
    * (Only the opcodes present in lg1xx_aco_ir.h are listed.) */
   case Opcode::buffer_load_dwordx4:     return 4;
   case Opcode::buffer_load_format_xy:   return 2;
   case Opcode::buffer_load_format_xyzw: return 4;
   /* image_sample: dst is the vdata COORD base (a single VGPR, e.g. v2).  The
    * RGBA result is HARDWARE-fixed to v0..v3 and is NOT the dst temp -- it is
    * modeled by the Fixed exp src[0..3] (and the Fixed interp dsts v2/v3 model
    * the 2D coord pair).  Treating the dst as width 4 here is exactly the bug
    * that made liveness RA place the v-coordinate at v6 instead of v3. */
   case Opcode::image_sample:            return 1;
   default:                      return 1;
   }
}

/* Width of a SOURCE operand.  SMEM loads take a 64-bit SGPR pair as their base
 * (sbase); the pair's high half is implied by the low-half operand, so the
 * scan must reserve TWO SGPRs for it (the VS vertex-fetch SRD pointer, h15
 * pattern: s_load_dwordx4 s[2:5], s[0:1], 0).  All other sources are 32-bit. */
unsigned src_width(Opcode op, unsigned slot)
{
   if (slot == 0 && (op == Opcode::s_load_dword || op == Opcode::s_load_dwordx4 ||
                     op == Opcode::s_load_dwordx8))
      return 2;   /* sbase = 64-bit SGPR pair */
   /* B64 ops read/write 64-bit SGPR pairs on their scalar operands (WQM
    * save/restore exec through s[4:5], s_and_b64 exec,exec,s[4:5]). */
   if (op == Opcode::s_mov_b64 || op == Opcode::s_wqm_b64 ||
       op == Opcode::s_and_b64)
      return 2;
   return 1;
}

/* Grow `w` to index `idx`, new entries default to width 1. */
void ensure(std::vector<unsigned> &w, uint32_t idx)
{
   if (idx >= w.size())
      w.resize(idx + 1, 1);
}

/* Shared spill check + error message. */
bool check_spill(uint32_t num_sgprs, uint32_t num_vgprs)
{
   if (num_sgprs > kMaxRegs) {
      fprintf(stderr,
              "lg1xx aco: register allocation failed: %u SGPRs required "
              "(max %u) -- spill unsupported\n",
              num_sgprs, kMaxRegs);
      return false;
   }
   if (num_vgprs > kMaxRegs) {
      fprintf(stderr,
              "lg1xx aco: register allocation failed: %u VGPRs required "
              "(max %u) -- spill unsupported\n",
              num_vgprs, kMaxRegs);
      return false;
   }
   return true;
}

/* ---------- linear-scan liveness helpers ---------- */

struct Interval {
   uint32_t temp;
   uint32_t start;   /* def instruction index (0 for a live-in input) */
   uint32_t end;     /* last-use instruction index */
   uint32_t width;
   uint32_t phys;    /* assigned base (filled by the scan) */
};

/* Grow `v` to `idx` with fill `fill`. */
void ensure_u32(std::vector<uint32_t> &v, uint32_t idx, uint32_t fill)
{
   if (idx >= v.size())
      v.resize(idx + 1, fill);
}

/* Find `width` consecutive free slots; extends the bitmap when none free. */
uint32_t find_free(std::vector<bool> &used, uint32_t width)
{
   uint32_t run = 0;
   for (uint32_t i = 0; i < used.size(); i++) {
      if (!used[i]) {
         if (++run == width)
            return i - width + 1;
      } else {
         run = 0;
      }
   }
   uint32_t base = static_cast<uint32_t>(used.size());
   used.resize(base + width, false);
   return base;
}


/* ---------- B2 P3: CFG 活性（live-out）驱动的区间扩展 ----------
 * 线性扫描的区间端点必须覆盖「该 temp 在 CFG 上仍然活跃的最后一个程序点」，
 * 而不只是「最后一次被读到的指令」。否则循环不变量（preheader 单定义、循环体
 * 内使用）会在 latch 处被提前释放 → 下一轮读到被覆盖的值（R2，静默错结果）。
 *
 * 实现：标准块级后向数据流
 *   live_out[b] = ∪ live_in[succ(b)]
 *   live_in[b]  = use[b] ∪ (live_out[b] − def[b])
 * 收敛后，对每个 t ∈ live_out[b] 取 end[t] = max(end[t], last_idx(b) + 1)：
 * 「+1」是因为 t 必须活过该块的最后一条指令（在该指令处定义别的 temp 不能复用
 * 它的物理寄存器；与 scan_class 的 end <= start 就地复用规则一致）。
 *
 * 后继约定与 IR 一致（lg1xx_aco_ir.h：块按 RPO 存放）：
 *   Fallthrough → b+1；Branch → target；CBranch → target 与 b+1。
 *
 * 单块程序：nb < 2 直接返回 → 端点与改动前逐字节一致（66+ 字节 oracle 零回归）。
 * 复杂度和开销：O(nb × ntemps × 迭代轮数)，本后端 ntemps < 128，可忽略。 */
void cfg_extend_intervals(const Program &prog, bool is_sgpr,
                          const std::vector<uint32_t> &block_last_idx,
                          std::vector<uint32_t> &last_use)
{
   const size_t nb = prog.blocks.size();
   if (nb < 2)
      return;

   uint32_t ntemps = 0;
   for (const Block &b : prog.blocks) {
      for (const Instruction &ins : b.instructions) {
         if (ins.dst.kind == Operand::Kind::Temp &&
             (ins.dst.reg_class == RegClass::SGPR) == is_sgpr)
            ntemps = std::max(ntemps, ins.dst.index + 1);
         for (const Operand &o : ins.src)
            if (o.kind == Operand::Kind::Temp &&
                (o.reg_class == RegClass::SGPR) == is_sgpr)
               ntemps = std::max(ntemps, o.index + 1);
      }
   }
   if (!ntemps)
      return;

   std::vector<std::vector<uint8_t>> use(nb), def(nb), live_in(nb), live_out(nb);
   for (size_t bi = 0; bi < nb; bi++) {
      use[bi].assign(ntemps, 0);
      def[bi].assign(ntemps, 0);
      live_in[bi].assign(ntemps, 0);
      live_out[bi].assign(ntemps, 0);
   }
   for (size_t bi = 0; bi < nb; bi++) {
      for (const Instruction &ins : prog.blocks[bi].instructions) {
         for (const Operand &o : ins.src)
            if (o.kind == Operand::Kind::Temp &&
                (o.reg_class == RegClass::SGPR) == is_sgpr &&
                !def[bi][o.index])
               use[bi][o.index] = 1;
         if (ins.dst.kind == Operand::Kind::Temp &&
             (ins.dst.reg_class == RegClass::SGPR) == is_sgpr)
            def[bi][ins.dst.index] = 1;
      }
   }

   auto succs = [&](size_t bi, std::vector<uint32_t> &out) {
      const Block &b = prog.blocks[bi];
      if (b.term.kind == Block::Term::Fallthrough) {
         if (bi + 1 < nb)
            out.push_back(static_cast<uint32_t>(bi + 1));
      } else {
         if (b.term.target < nb)
            out.push_back(b.term.target);
         if (b.term.kind == Block::Term::CBranch && bi + 1 < nb)
            out.push_back(static_cast<uint32_t>(bi + 1));
      }
   };

   bool changed = true;
   uint32_t rounds = 0;
   while (changed) {
      changed = false;
      rounds++;
      for (size_t r = nb; r-- > 0;) {
         std::vector<uint32_t> ss;
         succs(r, ss);
         std::vector<uint8_t> lo(ntemps, 0);
         for (uint32_t s : ss)
            for (uint32_t t = 0; t < ntemps; t++)
               lo[t] = lo[t] || live_in[s][t];
         std::vector<uint8_t> li(ntemps, 0);
         for (uint32_t t = 0; t < ntemps; t++)
            li[t] = (use[r][t] || (lo[t] && !def[r][t])) ? 1 : 0;
         if (lo != live_out[r] || li != live_in[r]) {
            live_out[r] = lo;
            live_in[r] = li;
            changed = true;
         }
      }
      if (rounds > nb + 2)   /* 数据流单调收敛，兜底防死循环 */
         break;
   }

   for (size_t bi = 0; bi < nb; bi++) {
      for (uint32_t t = 0; t < ntemps; t++) {
         if (!live_out[bi][t])
            continue;
         if (t >= last_use.size() || last_use[t] == kNoIdx)
            continue;   /* 只对真实出现的 temp 扩展 */
         uint32_t end = block_last_idx[bi] + 1;
         if (last_use[t] < end)
            last_use[t] = end;
      }
   }
}

/* Build live intervals for one register class from (def, last-use, width)
 * tables, run the linear scan, and fill phys[temp] + peak. */
void scan_class(const std::vector<uint32_t> &def,
                const std::vector<uint32_t> &last_use,
                const std::vector<unsigned> &width,
                const std::vector<uint32_t> &fixed,
                std::vector<uint32_t> &phys, uint32_t &peak,
                std::vector<uint32_t> *peak_live = nullptr)
{
   uint32_t n = static_cast<uint32_t>(
      std::max({ def.size(), last_use.size(), width.size() }));

   std::vector<Interval> intervals;
   for (uint32_t t = 0; t < n; t++) {
      bool has_def = (t < def.size() && def[t] != kNoIdx);
      bool has_use = (t < last_use.size() && last_use[t] != kNoIdx);
      if (!has_def && !has_use)
         continue;   /* temp never appears */
      uint32_t start = has_def ? def[t] : 0;          /* input: live from entry */
      uint32_t end = has_use ? last_use[t] : start;
      uint32_t w = (t < width.size()) ? width[t] : 1;
      intervals.push_back({ t, start, end, w, 0 });
   }

   /* Deterministic order: by start, then temp id. */
   std::sort(intervals.begin(), intervals.end(),
             [](const Interval &a, const Interval &b) {
                return a.start < b.start ||
                       (a.start == b.start && a.temp < b.temp);
             });

   phys.assign(n, 0);
   std::vector<bool> used;
   /* Pre-color the fixed physical registers (hardware ABI inputs) so no temp
    * is allocated onto them; floor the peak at max(fixed)+1 so config[10]
    * reports enough registers even when a fixed register is the highest. */
   peak = 0;
   for (uint32_t f : fixed) {
      if (f >= used.size())
         used.resize(f + 1, false);
      used[f] = true;
      peak = std::max(peak, f + 1);
   }
   std::vector<const Interval *> active;

   for (Interval &iv : intervals) {
      /* Expire temps whose last use is <= this def (in-place reuse). */
      for (auto it = active.begin(); it != active.end();) {
         if ((*it)->end <= iv.start) {
            for (uint32_t w = 0; w < (*it)->width; w++)
               used[(*it)->phys + w] = false;
            it = active.erase(it);
         } else {
            ++it;
         }
      }
      uint32_t base = find_free(used, iv.width);
      for (uint32_t w = 0; w < iv.width; w++)
         used[base + w] = true;
      iv.phys = base;               /* remember for later expiry */
      phys[iv.temp] = base;
      /* Component temps of a width-N write (temp T+1..T+N-1) alias the same
       * consecutive physical run.  Bind them so a source reading temp(T+i)
       * resolves to phys[T]+i instead of an independent live-in allocation
       * (uniform vec3 light: light.y/z must read s17/s18, not s6/s7 -- 3attr
       * 黑屏 病灶 B).  Out-of-range components (never referenced) are skipped;
       * the phys[] slot is harmless if nothing reads it. */
      for (uint32_t w = 1; w < iv.width; w++)
         if (iv.temp + w < phys.size())
            phys[iv.temp + w] = base + w;
      uint32_t new_peak = std::max(peak, base + iv.width);
      if (peak_live && new_peak > peak) {
         /* Record the widest live set seen.  A spill plan has to break at
          * least this set, so it is the candidate list reported on overflow
          * (see report_spill_plan).  Success path is unaffected. */
         peak_live->clear();
         for (const Interval *p : active)
            peak_live->push_back(p->temp);
         peak_live->push_back(iv.temp);
      }
      peak = new_peak;
      active.push_back(&iv);
   }

   /* T-RA-WIDE-ALIAS-FIX (**默认开** = GOV-0438 ③(b) 授权；G18/G19 四臂窗 C 臂已真机验证):
    * 开关 `LG1XX_RA_WIDE_ALIAS_FIX`：未设/`1`/`on`/其它 ⇒ 开；显式 `0`/`off`/`no`/`false` ⇒ 关
    * （关 = 旧行为）。
    * 在整轮线性扫描**之后**重新钉一遍「宽写分量」别名。理由：分量 temp（T+1..T+N-1）
    * 只被读、没有 def，liveness 会给它们各自的 interval（live-from-entry，见
    * T-RA-UNDEF-TEMP），于是它们自己的分配会**覆盖**上面循环里已经绑好的
    * phys[T+i] = base+i ⇒ `s_load_dwordx4 s[T..T+3]` 之后读 temp T..T+3 的指令
    * （典型：clear FS 的 exp）会编码出 (base, x, y, z) 且 x/y/z != base+1..+3，
    * 即 3 个通道读到 load 从未写过的寄存器 —— 真机表现就是逐块 clear 的
    * `(R,0,0,0)`（`runs/scratch/fs-channel/RESULT.md`）。
    * 放在末尾 ⇒ 没有任何 interval 能再改写；`phys` 不足时先扩容（reg_name 对
    * 越界索引回落 0，扩容后才有物理号可查）。 */
   if (!lg1xx_ra_alias_env_off(getenv("LG1XX_RA_WIDE_ALIAS_FIX"))) { /* T-RA-WIDE-ALIAS-FIX: 默认开 */
      for (const Interval &iv : intervals) { /* T-RA-WIDE-ALIAS-FIX */
         if (iv.width < 2u) /* T-RA-WIDE-ALIAS-FIX */
            continue; /* T-RA-WIDE-ALIAS-FIX */
         if (phys.size() < static_cast<size_t>(iv.temp) + iv.width) /* T-RA-WIDE-ALIAS-FIX */
            phys.resize(static_cast<size_t>(iv.temp) + iv.width, 0); /* T-RA-WIDE-ALIAS-FIX */
         for (uint32_t w = 1; w < iv.width; w++) /* T-RA-WIDE-ALIAS-FIX */
            phys[iv.temp + w] = iv.phys + w; /* T-RA-WIDE-ALIAS-FIX */
      } /* T-RA-WIDE-ALIAS-FIX */
   } /* T-RA-WIDE-ALIAS-FIX */
}

/* ---------- CFG liveness + interference coloring (N1 fallback) -------------
 *
 * Why: the linear path builds live ranges as [first def, last use] in global
 * instruction order.  A single linear interval cannot express a loop back edge,
 * so the linear path conservatively extends every multi-def (loop-carried) temp
 * to the end of the program (see the B2 P2/P3-lite block in
 * allocate_registers_liveness).  A carried value is in truth live only from its
 * def (the phi edge copy in the preheader/latch) to the end of the loop body,
 * so that over-extension reserves its register through the whole epilogue and
 * can push the peak past the ISA bound even when the real pressure fits.
 *
 * What: a standard backward dataflow over the block CFG
 *
 *     use[b]      = temps read in b before any def in b (upward exposed)
 *     def[b]      = temps written in b
 *     live_in[b]  = use[b] | (live_out[b] & ~def[b])
 *     live_out[b] = union of live_in[s] for s in succ(b)
 *
 * plus a per-block backward scan that turns the block sets into per-instruction
 * live_before/live_after sets.  Two allocators then consume that:
 *
 *   cfg_live_ends() -- tighten the interval ends of the linear scan to the last
 *     point a temp is really live and rerun scan_class().  This removes the
 *     "extend multi-def temps to program end" over-approximation.  It is a pure
 *     tightening: end_cfg <= end_linear for every temp, so the result is still
 *     a valid interval coloring and its peak can never exceed the linear peak.
 *
 *   color_class()   -- interference-graph coloring over the true live sets.
 *     Two temps interfere iff their live sets intersect; a defining instruction
 *     may share a register with a source that dies at that instruction (the
 *     read lands before the write -- the same in-place reuse scan_class
 *     honours).  This also removes the residual "hole" over-approximation of
 *     interval coloring: a loop-carried temp is dead between its last use in
 *     the header and its re-definition in the latch, and that window can be
 *     handed to another temp.  The coloring enforces the ISA bound directly
 *     (no color outside 0..kMaxRegs-1) and pre-reserves the fixed hardware-ABI
 *     registers for the whole program, exactly like the linear scan.
 *
 * Both are fallbacks: the caller uses them only when the historical linear scan
 * overflows, and takes the smaller of the peaks.  A malformed CFG, a
 * non-converging dataflow or an uncolorable graph can therefore only lose the
 * optimization, never correctness.
 */

using Bits = std::vector<uint64_t>;

inline void bits_set(Bits &v, uint32_t i)
{
   v[i >> 6] |= static_cast<uint64_t>(1) << (i & 63);
}

inline bool bits_test(const Bits &v, uint32_t i)
{
   return (v[i >> 6] >> (i & 63)) & 1;
}

inline void bits_clear(Bits &v, uint32_t i)
{
   v[i >> 6] &= ~(static_cast<uint64_t>(1) << (i & 63));
}

inline void bits_or(Bits &d, const Bits &s)
{
   for (size_t i = 0; i < d.size(); i++)
      d[i] |= s[i];
}

/* Successor lists from Block::Terminator + explicit Block::successors.
 * Returns false on a malformed CFG (branch target out of range). */
bool build_succ(const Program &prog, std::vector<std::vector<uint32_t>> &succ)
{
   const uint32_t nb = static_cast<uint32_t>(prog.blocks.size());
   succ.assign(nb, {});
   for (uint32_t b = 0; b < nb; b++) {
      const Block &blk = prog.blocks[b];
      std::vector<uint32_t> &s = succ[b];
      auto add = [&](uint32_t t) -> bool {
         if (t >= nb)
            return false;
         if (std::find(s.begin(), s.end(), t) == s.end())
            s.push_back(t);
         return true;
      };
      switch (blk.term.kind) {
      case Block::Term::Fallthrough:
         if (b + 1 < nb && !add(b + 1))
            return false;
         break;
      case Block::Term::Branch:
         if (!add(blk.term.target))
            return false;
         break;
      case Block::Term::CBranch:
         if (!add(blk.term.target))
            return false;
         if (b + 1 < nb && !add(b + 1))
            return false;
         break;
      }
      for (uint32_t t : blk.successors) {
         if (!add(t))
            return false;
      }
   }
   return true;
}

/* Map a temp id to the base of the multi-register run it aliases.  A width-N
 * defining instruction owns temps T..T+N-1 (scan_class binds T+i to phys[T]+i),
 * so a read of T+i keeps the whole run live.  Returns the base id. */
uint32_t alias_base(uint32_t t, const std::vector<unsigned> &width)
{
   if (t == 0)
      return 0;
   for (uint32_t d = 1; d < 16 && d <= t; d++) {
      const uint32_t b = t - d;
      if (b < width.size() && width[b] > d)
         return b;
   }
   return t;
}

/* Per-instruction liveness for one register class. */
struct Liveness {
   uint32_t n = 0;              /* temp id bound */
   uint32_t words = 0;          /* bitset words per set */
   std::vector<uint32_t> blk_start;              /* global index of block[0] */
   std::vector<uint32_t> blk_last;               /* global index of the block's
                                                 * last instruction, kNoIdx if
                                                 * the block is empty */
   std::vector<Bits> live_before, live_after;    /* per global instruction */
   std::vector<Bits> live_out;                   /* per block */
   std::vector<uint32_t> ins_dst;                /* dst temp id or kNoIdx */
};

bool compute_liveness(const Program &prog, RegClass rc, uint32_t n,
                      const std::vector<unsigned> &width, Liveness &lv)
{
   if (n == 0)
      return false;
   std::vector<std::vector<uint32_t>> succ;
   if (!build_succ(prog, succ))
      return false;

   const uint32_t nb = static_cast<uint32_t>(prog.blocks.size());
   const uint32_t words = (n + 63) / 64;
   std::vector<Bits> use_b(nb), def_b(nb), lin(nb), lout(nb);
   for (uint32_t b = 0; b < nb; b++) {
      use_b[b].assign(words, 0);
      def_b[b].assign(words, 0);
      lin[b].assign(words, 0);
      lout[b].assign(words, 0);
   }

   /* Pass 1: global instruction index + per-block upward-exposed uses / defs. */
   lv.n = n;
   lv.words = words;
   lv.blk_start.assign(nb, 0);
   lv.blk_last.assign(nb, kNoIdx);
   uint32_t nins = 0;
   for (uint32_t b = 0; b < nb; b++) {
      lv.blk_start[b] = nins;
      if (!prog.blocks[b].instructions.empty())
         lv.blk_last[b] =
            nins + static_cast<uint32_t>(prog.blocks[b].instructions.size()) - 1;
      Bits defined(words, 0);
      for (const Instruction &ins : prog.blocks[b].instructions) {
         for (unsigned s = 0; s < 4; s++) {
            const Operand &o = ins.src[s];
            if (o.kind != Operand::Kind::Temp || o.reg_class != rc)
               continue;
            const uint32_t t = alias_base(o.index, width);
            if (t < n && !bits_test(defined, t))
               bits_set(use_b[b], t);
         }
         if (ins.dst.kind == Operand::Kind::Temp && ins.dst.reg_class == rc) {
            const unsigned w = dst_width(ins.opcode);
            for (unsigned k = 0; k < w && ins.dst.index + k < n; k++) {
               bits_set(def_b[b], ins.dst.index + k);
               bits_set(defined, ins.dst.index + k);
            }
         }
         nins++;
      }
   }

   /* Pass 2: backward dataflow to fixpoint (reverse block order). */
   bool changed = true;
   uint32_t rounds = 0;
   while (changed && rounds++ <= nb + 2) {
      changed = false;
      for (uint32_t bi = nb; bi-- > 0;) {
         Bits no(words, 0);
         for (uint32_t s : succ[bi])
            bits_or(no, lin[s]);
         Bits ni = use_b[bi];
         Bits live_out_minus_def = no;
         for (uint32_t wi = 0; wi < words; wi++)
            live_out_minus_def[wi] &= ~def_b[bi][wi];
         bits_or(ni, live_out_minus_def);
         if (no != lout[bi] || ni != lin[bi]) {
            lout[bi] = std::move(no);
            lin[bi] = std::move(ni);
            changed = true;
         }
      }
   }
   if (changed)
      return false;   /* did not converge: keep the conservative linear ends */

   /* Pass 3: per-block backward scan -> per-instruction live sets. */
   lv.live_out = lout;
   lv.live_before.assign(nins, Bits(words, 0));
   lv.live_after.assign(nins, Bits(words, 0));
   lv.ins_dst.assign(nins, kNoIdx);
   for (uint32_t bi = 0; bi < nb; bi++) {
      Bits live = lout[bi];
      const Block &blk = prog.blocks[bi];
      for (size_t k = blk.instructions.size(); k-- > 0;) {
         const Instruction &ins = blk.instructions[k];
         const uint32_t gi = lv.blk_start[bi] + static_cast<uint32_t>(k);
         lv.live_after[gi] = live;
         if (ins.dst.kind == Operand::Kind::Temp && ins.dst.reg_class == rc) {
            lv.ins_dst[gi] = ins.dst.index;
            const unsigned w = dst_width(ins.opcode);
            for (unsigned j = 0; j < w && ins.dst.index + j < n; j++)
               bits_clear(live, ins.dst.index + j);
         }
         for (unsigned s = 0; s < 4; s++) {
            const Operand &o = ins.src[s];
            if (o.kind != Operand::Kind::Temp || o.reg_class != rc)
               continue;
            const uint32_t t = alias_base(o.index, width);
            if (t < n)
               bits_set(live, t);
         }
         lv.live_before[gi] = live;
      }
   }
   return true;
}

/* Interference-graph coloring over the true live sets.  Returns false when a
 * temp cannot be colored inside 0..kMaxRegs-1 (genuine overflow). */
bool color_class(const Liveness &lv, const std::vector<uint32_t> &def,
                 const std::vector<uint32_t> &last,
                 const std::vector<unsigned> &width,
                 const std::vector<uint32_t> &fixed, std::vector<uint32_t> &phys,
                 uint32_t &peak, std::vector<uint32_t> *peak_live)
{
   const uint32_t n = lv.n;

   /* Component temps of a wide def share the base's run. */
   std::vector<uint32_t> owner(n);
   for (uint32_t t = 0; t < n; t++)
      owner[t] = t;
   for (uint32_t b = 0; b < n; b++) {
      const unsigned w = (b < width.size()) ? width[b] : 1;
      for (unsigned i = 1; i < w && b + i < n; i++)
         if (owner[b + i] == b + i)
            owner[b + i] = b;
   }

   /* One node per base temp that appears in the IR. */
   std::vector<uint32_t> node_of(n, kNoIdx);
   std::vector<uint32_t> nodes;
   for (uint32_t t = 0; t < n; t++) {
      if (owner[t] != t)
         continue;
      const bool has_def = (t < def.size() && def[t] != kNoIdx);
      const bool has_use = (t < last.size() && last[t] != kNoIdx);
      const unsigned w = (t < width.size()) ? width[t] : 1;
      if (!has_def && !has_use && w <= 1)
         continue;
      node_of[t] = static_cast<uint32_t>(nodes.size());
      nodes.push_back(t);
   }
   const uint32_t nn = static_cast<uint32_t>(nodes.size());
   phys.assign(n, 0);
   if (nn == 0) {
      peak = 0;
      for (uint32_t f : fixed)
         peak = std::max(peak, f + 1);
      return true;
   }

   auto node_width = [&](uint32_t nd) {
      const uint32_t t = nodes[nd];
      return (t < width.size()) ? width[t] : 1u;
   };

   /* Interference adjacency (bitset over nodes). */
   const uint32_t nw = (nn + 63) / 64;
   std::vector<Bits> adj(nn, Bits(nw, 0));
   auto add_edge = [&](uint32_t a, uint32_t b) {
      if (a == b)
         return;
      adj[a][b >> 6] |= static_cast<uint64_t>(1) << (b & 63);
      adj[b][a >> 6] |= static_cast<uint64_t>(1) << (a & 63);
   };
   auto adjacent = [&](uint32_t a, uint32_t b) {
      return (adj[a][b >> 6] >> (b & 63)) & 1;
   };

   std::vector<uint32_t> set_a, set_b;
   auto collect = [&](const Bits &s, std::vector<uint32_t> &out) {
      out.clear();
      for (uint32_t wi = 0; wi < lv.words; wi++) {
         uint64_t m = s[wi];
         while (m) {
            const unsigned bit = __builtin_ctzll(m);
            m &= m - 1;
            const uint32_t t = wi * 64 + bit;
            if (t >= n)
               continue;
            const uint32_t base = owner[t];
            if (base < n && node_of[base] != kNoIdx)
               out.push_back(node_of[base]);
         }
      }
      std::sort(out.begin(), out.end());
      out.erase(std::unique(out.begin(), out.end()), out.end());
   };

   for (size_t gi = 0; gi < lv.live_before.size(); gi++) {
      /* Every pair simultaneously live at a point interferes. */
      collect(lv.live_before[gi], set_a);
      collect(lv.live_after[gi], set_b);
      for (size_t i = 0; i < set_a.size(); i++)
         for (size_t j = i + 1; j < set_a.size(); j++)
            add_edge(set_a[i], set_a[j]);
      for (size_t i = 0; i < set_b.size(); i++)
         for (size_t j = i + 1; j < set_b.size(); j++)
            add_edge(set_b[i], set_b[j]);

      /* A definition CLOBBERS its destination register, so it interferes with
       * every temp still live AFTER it -- except its own components (whose read
       * lands before the write, the in-place reuse scan_class honours).
       * Omitting these edges is a SOUNDNESS bug, not a missed optimisation: a
       * DEAD destination belongs to neither live set, so without this rule it
       * can be coloured onto the register of a temp that is live across the
       * definition and destroy that value.  RACOV's dead-dst and
       * loop-invariant-pressure cases expose exactly that; see
       * tools/isa/ra_fallback/ (dead_dst_s_N103_win / loop_inv_N103_over). */
      if (gi < lv.ins_dst.size() && lv.ins_dst[gi] != kNoIdx) {
         const uint32_t d = lv.ins_dst[gi];
         const uint32_t db = (d < n) ? owner[d] : kNoIdx;
         if (db != kNoIdx && node_of[db] != kNoIdx) {
            const uint32_t nd = node_of[db];
            for (uint32_t other : set_b)
               if (other != nd)
                  add_edge(nd, other);
         }
      }
   }

   /* Greedy order: highest degree first, then widest, then temp id. */
   std::vector<uint32_t> deg(nn, 0);
   for (uint32_t i = 0; i < nn; i++) {
      uint32_t d = 0;
      for (uint32_t wi = 0; wi < nw; wi++)
         d += static_cast<uint32_t>(__builtin_popcountll(adj[i][wi]));
      deg[i] = d;
   }
   std::vector<uint32_t> order(nn);
   for (uint32_t i = 0; i < nn; i++)
      order[i] = i;
   std::sort(order.begin(), order.end(), [&](uint32_t a, uint32_t b) {
      if (deg[a] != deg[b])
         return deg[a] > deg[b];
      const unsigned wa = node_width(a), wb = node_width(b);
      if (wa != wb)
         return wa > wb;
      return nodes[a] < nodes[b];
   });

   /* Fixed hardware-ABI registers are reserved for the whole program. */
   std::vector<bool> reg_fixed(kMaxRegs, false);
   uint32_t fixed_floor = 0;
   for (uint32_t f : fixed) {
      if (f < kMaxRegs)
         reg_fixed[f] = true;
      fixed_floor = std::max(fixed_floor, f + 1);
   }

   std::vector<std::vector<uint32_t>> occ(kMaxRegs);
   std::vector<uint32_t> color(nn, kNoIdx);
   for (uint32_t nd : order) {
      const unsigned w = node_width(nd);
      if (w == 0 || w > kMaxRegs)
         return false;
      uint32_t chosen = kNoIdx;
      for (uint32_t base = 0; base + w <= kMaxRegs && chosen == kNoIdx; base++) {
         bool ok = true;
         for (unsigned k = 0; k < w && ok; k++) {
            if (reg_fixed[base + k]) {
               ok = false;
               break;
            }
            for (uint32_t other : occ[base + k]) {
               if (adjacent(nd, other)) {
                  ok = false;
                  break;
               }
            }
         }
         if (ok)
            chosen = base;
      }
      if (chosen == kNoIdx)
         return false;   /* genuine overflow: needs a spill */
      color[nd] = chosen;
      for (unsigned k = 0; k < w; k++)
         occ[chosen + k].push_back(nd);
   }

   /* Publish the map (components follow their base's run). */
   for (uint32_t t = 0; t < n; t++) {
      const uint32_t base = owner[t];
      if (base >= n || node_of[base] == kNoIdx)
         continue;
      phys[t] = color[node_of[base]] + (t - base);
   }

   peak = fixed_floor;
   for (uint32_t nd = 0; nd < nn; nd++)
      peak = std::max(peak, color[nd] + node_width(nd));

   /* Widest live set, for the spill plan on genuine overflow. */
   if (peak_live) {
      uint32_t best_gi = 0, best_cnt = 0;
      for (size_t gi = 0; gi < lv.live_before.size(); gi++) {
         uint32_t cnt = 0;
         for (uint32_t wi = 0; wi < lv.words; wi++)
            cnt += static_cast<uint32_t>(
               __builtin_popcountll(lv.live_before[gi][wi]));
         if (cnt > best_cnt) {
            best_cnt = cnt;
            best_gi = static_cast<uint32_t>(gi);
         }
      }
      peak_live->clear();
      for (uint32_t wi = 0; wi < lv.words; wi++) {
         uint64_t m = lv.live_before[best_gi][wi];
         while (m) {
            const unsigned bit = __builtin_ctzll(m);
            m &= m - 1;
            const uint32_t t = wi * 64 + bit;
            if (t < n)
               peak_live->push_back(t);
         }
      }
   }
   return true;
}

/* ---------- X2: independent re-verification of a recovered map ------------
 *
 * Deliberately a SECOND implementation of the liveness predicate: plain byte
 * arrays instead of bitsets, an explicit owner_of() expansion of wide defs
 * instead of alias_base(), and a different fixpoint sweep.  It exists only to
 * be run under LG1XX_RA_TRACE=2, where a disagreement between the two
 * implementations is treated as a hard compile error: a register map that
 * cannot be proven legal must never reach the GPU, because the alternative is
 * a silent wrong pixel with no compiler diagnostic at all.
 *
 * The check is a width-aware interference test over the independently derived
 * live_before / live_after sets:
 *   - two temps live at the same point may not share a physical register run;
 *   - a defining instruction may not write a register that a DIFFERENT temp
 *     still needs after it (in-place reuse of the destination's own run by the
 *     source read that dies at that instruction stays legal);
 *   - every physical register must be encodable (< kMaxRegs) and no temp may
 *     occupy a pre-coloured hardware-ABI register.
 */
uint32_t owner_of(uint32_t t, const std::vector<unsigned> &width)
{
   for (uint32_t d = 1; d < 16 && d <= t; d++) {
      const uint32_t b = t - d;
      if (b < width.size() && width[b] > d)
         return b;
   }
   return t;
}

bool verify_map(const Program &prog, RegClass rc,
                const std::vector<unsigned> &width,
                const std::vector<uint32_t> &phys,
                const std::vector<uint32_t> &fixed, std::string &why)
{
   const uint32_t nb = static_cast<uint32_t>(prog.blocks.size());
   uint32_t n = 0;
   for (const Block &b : prog.blocks) {
      for (const Instruction &ins : b.instructions) {
         if (ins.dst.kind == Operand::Kind::Temp && ins.dst.reg_class == rc)
            n = std::max(n, ins.dst.index + 1);
         for (unsigned s = 0; s < 4; s++) {
            const Operand &o = ins.src[s];
            if (o.kind == Operand::Kind::Temp && o.reg_class == rc)
               n = std::max(n, o.index + 1);
         }
      }
   }
   if (n == 0)
      return true;

   auto w_of = [&](uint32_t t) { return (t < width.size()) ? width[t] : 1u; };
   auto phys_of = [&](uint32_t t) -> uint32_t {
      return (t < phys.size()) ? phys[t] : kNoIdx;
   };
   auto range_hit = [&](uint32_t a, unsigned wa, uint32_t b, unsigned wb) {
      return !(a + wa <= b || b + wb <= a);
   };

   /* 1. every physical register is encodable and never a pre-coloured one. */
   for (uint32_t t = 0; t < n; t++) {
      const uint32_t p = phys_of(t);
      if (p == kNoIdx)
         continue;
      for (unsigned j = 0; j < w_of(t); j++) {
         if (p + j >= kMaxRegs) {
            why = "phys register >= kMaxRegs";
            return false;
         }
         if (std::find(fixed.begin(), fixed.end(), p + j) != fixed.end()) {
            why = "temp placed on a fixed ABI register";
            return false;
         }
      }
   }

   /* 2. block-level use/def + backward dataflow (independent formulation). */
   std::vector<std::vector<uint8_t>> use_b(nb), def_b(nb), lin(nb), lout(nb);
   for (uint32_t bi = 0; bi < nb; bi++) {
      use_b[bi].assign(n, 0);
      def_b[bi].assign(n, 0);
      lin[bi].assign(n, 0);
      lout[bi].assign(n, 0);
      std::vector<uint8_t> defined(n, 0);
      for (const Instruction &ins : prog.blocks[bi].instructions) {
         for (unsigned s = 0; s < 4; s++) {
            const Operand &o = ins.src[s];
            if (o.kind != Operand::Kind::Temp || o.reg_class != rc)
               continue;
            const uint32_t t = owner_of(o.index, width);
            if (t < n && !defined[t])
               use_b[bi][t] = 1;
         }
         if (ins.dst.kind == Operand::Kind::Temp && ins.dst.reg_class == rc) {
            const unsigned w = dst_width(ins.opcode);
            for (unsigned k = 0; k < w && ins.dst.index + k < n; k++) {
               defined[ins.dst.index + k] = 1;
               def_b[bi][ins.dst.index + k] = 1;
            }
         }
      }
   }

   bool converged = false;
   for (uint32_t round = 0; round <= nb + 2 && !converged; round++) {
      bool changed = false;
      for (uint32_t bi = nb; bi-- > 0;) {
         std::vector<uint32_t> ss;
         const Block &b = prog.blocks[bi];
         if (b.term.kind == Block::Term::Fallthrough) {
            if (bi + 1 < nb)
               ss.push_back(bi + 1);
         } else {
            if (b.term.target < nb)
               ss.push_back(b.term.target);
            if (b.term.kind == Block::Term::CBranch && bi + 1 < nb)
               ss.push_back(bi + 1);
         }
         for (uint32_t s : b.successors)
            if (s < nb && std::find(ss.begin(), ss.end(), s) == ss.end())
               ss.push_back(s);

         std::vector<uint8_t> lo(n, 0), li(n, 0);
         for (uint32_t s : ss)
            for (uint32_t t = 0; t < n; t++)
               if (lin[s][t])
                  lo[t] = 1;
         for (uint32_t t = 0; t < n; t++)
            li[t] = (use_b[bi][t] || (lo[t] && !def_b[bi][t])) ? 1 : 0;
         if (lo != lout[bi] || li != lin[bi]) {
            lout[bi] = std::move(lo);
            lin[bi] = std::move(li);
            changed = true;
         }
      }
      converged = !changed;
   }
   if (!converged) {
      why = "independent dataflow did not converge";
      return false;
   }

   /* 3. per-instruction interference check. */
   std::vector<uint32_t> bstart(nb, 0);
   uint32_t gi = 0;
   for (uint32_t bi = 0; bi < nb; bi++) {
      bstart[bi] = gi;
      gi += static_cast<uint32_t>(prog.blocks[bi].instructions.size());
   }

   auto check_pairwise = [&](const std::vector<uint8_t> &s,
                             const char *tag) -> bool {
      std::vector<uint32_t> bases;
      for (uint32_t t = 0; t < n; t++)
         if (s[t])
            bases.push_back(owner_of(t, width));
      std::sort(bases.begin(), bases.end());
      bases.erase(std::unique(bases.begin(), bases.end()), bases.end());
      for (size_t i = 0; i < bases.size(); i++)
         for (size_t j = i + 1; j < bases.size(); j++) {
            const uint32_t a = phys_of(bases[i]), b = phys_of(bases[j]);
            if (range_hit(a, w_of(bases[i]), b, w_of(bases[j]))) {
               why = std::string(tag) + ": temp " + std::to_string(bases[i]) +
                     " and temp " + std::to_string(bases[j]) +
                     " share physical register " + std::to_string(a);
               return false;
            }
         }
      return true;
   };

   for (uint32_t bi = 0; bi < nb; bi++) {
      std::vector<uint8_t> live = lout[bi];
      const Block &b = prog.blocks[bi];
      for (size_t j = b.instructions.size(); j-- > 0;) {
         const Instruction &ins = b.instructions[j];
         if (!check_pairwise(live, "live_after"))
            return false;

         uint32_t dst_base = kNoIdx;
         unsigned dst_w = 1;
         if (ins.dst.kind == Operand::Kind::Temp && ins.dst.reg_class == rc) {
            dst_base = owner_of(ins.dst.index, width);
            dst_w = w_of(dst_base);
         }
         if (dst_base != kNoIdx) {
            for (uint32_t t = 0; t < n; t++) {
               if (!live[t] || owner_of(t, width) == dst_base)
                  continue;
               const uint32_t o = owner_of(t, width);
               if (range_hit(phys_of(dst_base), dst_w, phys_of(o), w_of(o))) {
                  why = "dst t" + std::to_string(dst_base) + " (phys " +
                        std::to_string(phys_of(dst_base)) + ") overwrites live t" +
                        std::to_string(o) + " (phys " + std::to_string(phys_of(o)) +
                        ") at gi=" +
                        std::to_string(bstart[bi] + static_cast<uint32_t>(j));
                  return false;
               }
            }
            for (unsigned c = 0; c < dst_w && dst_base + c < n; c++)
               live[dst_base + c] = 0;
         }
         for (unsigned s = 0; s < 4; s++) {
            const Operand &o = ins.src[s];
            if (o.kind != Operand::Kind::Temp || o.reg_class != rc)
               continue;
            const uint32_t t = owner_of(o.index, width);
            if (t < n)
               live[t] = 1;
         }
         if (!check_pairwise(live, "live_before"))
            return false;
      }
   }
   return true;
}

/* ---------- minimal spill decision layer (tier-1 emission blocked) --------
 *
 * Hardware capability argument (why this is the maximum reachable today):
 *   - The operand field encodes only v0..v102 / s0..s102 (lg1xx_encoder.c
 *     parse_reg rejects >= 0x67), so an overflowed value cannot move to a
 *     wider register file -- it must go to MEMORY.
 *   - There is no verified scratch path: compile_nir() forces scratch_size=0
 *     (pipeline.cpp:149), lg1xx_compiler.c:1090 does the same, config[7]
 *     (SCRATCH_EN) is hard-wired 0 (compiler.c:798), and lg1xx_aco_ir.h has
 *     no scratch_load/store opcode.  MUBUF buffer_load/store_dword and DS
 *     ds_read/write_b32 exist in IR+assembler but are T2 (offline-gpucomp
 *     verified, never run on silicon); using them as spill slots also needs a
 *     driver-supplied scratch descriptor / LDS base and waitcnt plumbing.
 *   - allocate_registers_liveness() gets a `const Program &`, so RA cannot
 *     insert the load/store instructions a spill requires (it only emits a
 *     temp->phys map).  A real spill needs isel/assembler/pipeline changes.
 *
 * What IS implemented here is the DECISION half: on overflow, report how many
 * spill slots are needed and which live ranges sit at the pressure peak, so
 * the failure is actionable.  The return value and register behaviour are
 * unchanged (still a hard error), which keeps the m2c/b4 "spill unsupported"
 * gates byte-for-byte identical. */
void report_spill_plan(char cls, uint32_t peak, const std::vector<uint32_t> &live)
{
   fprintf(stderr,
           "lg1xx aco: spill plan: %c-class peak=%u > max %u, need >= %u "
           "spill slot(s); widest live set:",
           cls, peak, kMaxRegs, peak - kMaxRegs);
   for (uint32_t t : live)
      fprintf(stderr, " %c%u", cls, t);
   fprintf(stderr, " -- spill emission unsupported (no verified scratch/LDS "
                   "path; RA cannot insert memory ops)\n");
}

} /* anonymous namespace */

bool allocate_registers(const Program &prog, AllocResult &out)
{
   uint32_t max_sgpr = 0, max_vgpr = 0;
   std::vector<unsigned> sgpr_width, vgpr_width;

   /* Pass 1: record every referenced temp and the width of its defining
    * instruction.  A temp that is only ever a source (driver input: srsrc,
    * vertex id, ...) keeps the default width 1. */
   for (const Block &b : prog.blocks) {
      for (const Instruction &ins : b.instructions) {
         if (ins.dst.kind == Operand::Kind::Temp) {
            if (ins.dst.reg_class == RegClass::SGPR) {
               ensure(sgpr_width, ins.dst.index);
               sgpr_width[ins.dst.index] =
                  std::max(sgpr_width[ins.dst.index], dst_width(ins.opcode));
               max_sgpr = std::max(max_sgpr, ins.dst.index + 1);
            } else {
               ensure(vgpr_width, ins.dst.index);
               vgpr_width[ins.dst.index] =
                  std::max(vgpr_width[ins.dst.index], dst_width(ins.opcode));
               max_vgpr = std::max(max_vgpr, ins.dst.index + 1);
            }
         }
         for (unsigned s = 0; s < 4; s++) {
            const Operand &o = ins.src[s];
            if (o.kind != Operand::Kind::Temp)
               continue;
            unsigned sw = src_width(ins.opcode, s);
            if (o.reg_class == RegClass::SGPR) {
               ensure(sgpr_width, o.index);
               sgpr_width[o.index] = std::max(sgpr_width[o.index], sw);
               max_sgpr = std::max(max_sgpr, o.index + 1);
            } else {
               ensure(vgpr_width, o.index);
               max_vgpr = std::max(max_vgpr, o.index + 1);
            }
         }
      }
   }

   /* Pass 2: identity base per namespace, peak count widened by width. */
   out.sgpr.assign(max_sgpr, 0);
   out.vgpr.assign(max_vgpr, 0);
   out.num_sgprs = 0;
   out.num_vgprs = 0;

   for (uint32_t i = 0; i < max_sgpr; i++) {
      out.sgpr[i] = i;
      unsigned w = (i < sgpr_width.size()) ? sgpr_width[i] : 1;
      out.num_sgprs = std::max(out.num_sgprs, i + w);
   }
   for (uint32_t i = 0; i < max_vgpr; i++) {
      out.vgpr[i] = i;
      unsigned w = (i < vgpr_width.size()) ? vgpr_width[i] : 1;
      out.num_vgprs = std::max(out.num_vgprs, i + w);
   }

   return check_spill(out.num_sgprs, out.num_vgprs);
}

bool allocate_registers_liveness(const Program &prog, AllocResult &out)
{
   std::vector<uint32_t> sgpr_def, vgpr_def;
   std::vector<uint32_t> sgpr_last, vgpr_last;
   std::vector<unsigned> sgpr_width, vgpr_width;
   std::vector<uint32_t> fixed_sgpr, fixed_vgpr;
   /* B2 P2/P3-lite: 多定义 temp = 循环携带值（phi 边拷贝在 preheader 与 latch 各写
    * 一次）。线性扫描只看 [首次 def, last_use]，回边会让它的区间提前结束 → 物理
    * 寄存器被后续块复用 → 下一轮读到被覆盖的值。把这类 temp 的区间保守地扩到程序
    * 末尾即可；单块程序没有多定义 temp，路径与今天完全一致（零回归）。 */
   std::vector<bool> sgpr_multi, vgpr_multi;

   /* Pass 1: per-class def-index / last-use-index / width tables, plus the set
    * of pre-colored FIXED physical registers (hardware ABI inputs). */
   uint32_t idx = 0;
   for (const Block &b : prog.blocks) {
      for (const Instruction &ins : b.instructions) {
         if (ins.dst.kind == Operand::Kind::Fixed) {
            /* Reserve the FULL width of a multi-register fixed destination
             * (s_load_dwordx8 image SRD -> s[8:15], s_load_dwordx4 sampler SRD
             * -> s[0:3]) so the linear scan never reallocates its lanes. */
            unsigned dw = dst_width(ins.opcode);
            std::vector<uint32_t> &dst =
               (ins.dst.reg_class == RegClass::SGPR) ? fixed_sgpr : fixed_vgpr;
            for (unsigned k = 0; k < dw; k++)
               dst.push_back(ins.dst.index + k);
         } else if (ins.dst.kind == Operand::Kind::Temp) {
            if (ins.dst.reg_class == RegClass::SGPR) {
               ensure_u32(sgpr_def, ins.dst.index, kNoIdx);
               if (sgpr_def[ins.dst.index] == kNoIdx) {
                  sgpr_def[ins.dst.index] = idx;   /* first (only) def */
               } else {
                  if (ins.dst.index >= sgpr_multi.size())
                     sgpr_multi.resize(ins.dst.index + 1, false);
                  sgpr_multi[ins.dst.index] = true;
               }
               ensure(sgpr_width, ins.dst.index);
               sgpr_width[ins.dst.index] =
                  std::max(sgpr_width[ins.dst.index], dst_width(ins.opcode));
            } else {
               ensure_u32(vgpr_def, ins.dst.index, kNoIdx);
               if (vgpr_def[ins.dst.index] == kNoIdx) {
                  vgpr_def[ins.dst.index] = idx;
               } else {
                  if (ins.dst.index >= vgpr_multi.size())
                     vgpr_multi.resize(ins.dst.index + 1, false);
                  vgpr_multi[ins.dst.index] = true;
               }
               ensure(vgpr_width, ins.dst.index);
               vgpr_width[ins.dst.index] =
                  std::max(vgpr_width[ins.dst.index], dst_width(ins.opcode));
            }
         }
         for (unsigned s = 0; s < 4; s++) {
            const Operand &o = ins.src[s];
            if (o.kind == Operand::Kind::Fixed) {
               unsigned fw = src_width(ins.opcode, s);  /* 64-bit pair -> 2 */
               std::vector<uint32_t> &dst =
                  (o.reg_class == RegClass::SGPR) ? fixed_sgpr : fixed_vgpr;
               for (unsigned k = 0; k < fw; k++)
                  dst.push_back(o.index + k);
               continue;
            }
            if (o.kind != Operand::Kind::Temp)
               continue;
            unsigned sw = src_width(ins.opcode, s);
            if (o.reg_class == RegClass::SGPR) {
               ensure_u32(sgpr_last, o.index, kNoIdx);
               sgpr_last[o.index] =
                  (sgpr_last[o.index] == kNoIdx)
                     ? idx
                     : std::max(sgpr_last[o.index], idx);
               if (sw > 1) {
                  ensure(sgpr_width, o.index);
                  sgpr_width[o.index] = std::max(sgpr_width[o.index], sw);
               }
            } else {
               ensure_u32(vgpr_last, o.index, kNoIdx);
               vgpr_last[o.index] =
                  (vgpr_last[o.index] == kNoIdx)
                     ? idx
                     : std::max(vgpr_last[o.index], idx);
            }
         }
         idx++;
      }
   }

   /* B2 P3: 用 CFG 活性（live-out + 回边区间扩展）替换 P2 的
    * 「多定义 temp 区间扩到程序末尾」临时方案。后者只覆盖 phi 边拷贝形态；
    * 循环不变量（preheader 单定义、循环体内使用）会被提前释放 → R2。
    * 单块程序（nb < 2）直接返回 → 端点与改动前逐字节一致。 */
   std::vector<uint32_t> block_last_idx(prog.blocks.size(), 0);
   {
      uint32_t k = 0;
      for (size_t bi = 0; bi < prog.blocks.size(); bi++) {
         const size_t n = prog.blocks[bi].instructions.size();
         k += static_cast<uint32_t>(n);
         block_last_idx[bi] = (n > 0) ? (k - 1) : (k > 0 ? k - 1 : 0);
      }
   }
   cfg_extend_intervals(prog, /*is_sgpr=*/true, block_last_idx, sgpr_last);
   cfg_extend_intervals(prog, /*is_sgpr=*/false, block_last_idx, vgpr_last);

   /* Pass 2: linear scan per class (fixed regs are pre-colored). */
   uint32_t sgpr_peak = 0, vgpr_peak = 0;
   std::vector<uint32_t> sgpr_live, vgpr_live;
   scan_class(sgpr_def, sgpr_last, sgpr_width, fixed_sgpr, out.sgpr, sgpr_peak,
              &sgpr_live);
   scan_class(vgpr_def, vgpr_last, vgpr_width, fixed_vgpr, out.vgpr, vgpr_peak,
              &vgpr_live);

   out.num_sgprs = sgpr_peak;
   out.num_vgprs = vgpr_peak;

   /* Fast path: the historical linear scan fits -- return it unchanged
    * (byte-for-byte identical register map, no extra output). */
   if (sgpr_peak <= kMaxRegs && vgpr_peak <= kMaxRegs)
      return true;

   /* X2 switch (env-gated, default = fallback ENABLED): LG1XX_RA_FALLBACK=0
    * restores the pre-patch behaviour verbatim -- linear result, spill plan,
    * hard fail -- so one binary can A/B "no fallback" vs "fallback". */
   const unsigned trace = env_uint("LG1XX_RA_TRACE", 0);
   if (env_uint("LG1XX_RA_FALLBACK", 1) == 0) {
      if (trace)
         trace_fallback(prog, sgpr_peak, vgpr_peak, sgpr_peak, vgpr_peak,
                        "reject", "skip");
      if (sgpr_peak > kMaxRegs)
         report_spill_plan('s', sgpr_peak, sgpr_live);
      if (vgpr_peak > kMaxRegs)
         report_spill_plan('v', vgpr_peak, vgpr_live);
      return check_spill(out.num_sgprs, out.num_vgprs);
   }

   /* N1 fallback: recompute the overflowing class(es) from a real CFG liveness
    * and keep the allocation with the smallest peak per class.  A class that
    * already fit keeps its linear map, so only the overflowing class changes. */
   const uint32_t n_sgpr = static_cast<uint32_t>(
      std::max({ sgpr_def.size(), sgpr_last.size(), sgpr_width.size() }));
   const uint32_t n_vgpr = static_cast<uint32_t>(
      std::max({ vgpr_def.size(), vgpr_last.size(), vgpr_width.size() }));

   Liveness lv_sgpr, lv_vgpr;
   const bool have_sgpr =
      (sgpr_peak > kMaxRegs) &&
      compute_liveness(prog, RegClass::SGPR, n_sgpr, sgpr_width, lv_sgpr);
   const bool have_vgpr =
      (vgpr_peak > kMaxRegs) &&
      compute_liveness(prog, RegClass::VGPR, n_vgpr, vgpr_width, lv_vgpr);

   uint32_t best_sgpr = sgpr_peak, best_vgpr = vgpr_peak;
   std::vector<uint32_t> best_sgpr_live = sgpr_live, best_vgpr_live = vgpr_live;
   std::vector<uint32_t> best_sgpr_map = out.sgpr, best_vgpr_map = out.vgpr;

   /* Stage 1 (linear rescan over CFG-tightened interval ends) is intentionally
    * absent.  cfg_live_ends() computed, per temp,
    *     end = max{ gi : t in live_before[gi] }, live-out-extended,
    * and then clamped it with min(end, linear_end).  The live-based end is
    * always >= linear_end: a temp's last read is itself a live_before point,
    * and the live-out rule is the same one P3 already applied (with a CFG
    * superset).  The clamp therefore made stage 1's endpoints IDENTICAL to the
    * linear endpoints, so its scan_class() returned the same map and the same
    * peak and the `pk < best` adoption test could never fire.  Verified
    * empirically on every program that enters the fallback:
    * tools/isa/ra_fallback/ variants stage1_probe (linear == s1 everywhere),
    * stage1_only (all win cases stay REJECT), nostage1 (byte-identical output).
    * Only the interference-graph colouring below adds capability. */
   /* Stage 2: interference-graph coloring over the true live sets (also removes
    * the interval "hole" over-approximation, e.g. a loop-carried temp that is
    * dead between its last use in the header and its re-def in the latch). */
   if (have_sgpr) {
      std::vector<uint32_t> map, live;
      uint32_t pk = 0;
      if (color_class(lv_sgpr, sgpr_def, sgpr_last, sgpr_width, fixed_sgpr, map,
                      pk, &live) &&
          pk < best_sgpr) {
         best_sgpr = pk;
         best_sgpr_live = live;
         best_sgpr_map = map;
      }
   }
   if (have_vgpr) {
      std::vector<uint32_t> map, live;
      uint32_t pk = 0;
      if (color_class(lv_vgpr, vgpr_def, vgpr_last, vgpr_width, fixed_vgpr, map,
                      pk, &live) &&
          pk < best_vgpr) {
         best_vgpr = pk;
         best_vgpr_live = live;
         best_vgpr_map = map;
      }
   }

   out.sgpr = best_sgpr_map;
   out.vgpr = best_vgpr_map;
   out.num_sgprs = best_sgpr;
   out.num_vgprs = best_vgpr;

   if (best_sgpr <= kMaxRegs && best_vgpr <= kMaxRegs) {
      /* X2: LG1XX_RA_TRACE=2 re-verifies the returned map with an independent
       * liveness implementation.  A failure is fatal on purpose. */
      const char *ver = "skip";
      if (trace >= 2) {
         std::string why;
         bool ok = verify_map(prog, RegClass::SGPR, sgpr_width, out.sgpr,
                              fixed_sgpr, why) &&
                   verify_map(prog, RegClass::VGPR, vgpr_width, out.vgpr,
                              fixed_vgpr, why);
         ver = ok ? "ok" : "FAIL";
         if (!ok) {
            trace_fallback(prog, sgpr_peak, vgpr_peak, best_sgpr, best_vgpr,
                           "reject", ver);
            fprintf(stderr,
                    "lg1xx aco: RA fallback map REJECTED by independent "
                    "verification: %s -- refusing to emit an unproven map\n",
                    why.c_str());
            return false;
         }
      }
      if (trace)
         trace_fallback(prog, sgpr_peak, vgpr_peak, best_sgpr, best_vgpr,
                        "accept", ver);
      fprintf(stderr,
              "lg1xx aco: RA recovered by CFG liveness/coloring "
              "(linear s/v peak %u/%u -> %u/%u)\n",
              sgpr_peak, vgpr_peak, best_sgpr, best_vgpr);
      return true;
   }

   /* Still over the ISA bound: report the tightest plan we know, then fail.
    * Spill decision layer (report_spill_plan) -- tier-1 emission is
    * unsupported (see the block above). */
   if (trace)
      trace_fallback(prog, sgpr_peak, vgpr_peak, best_sgpr, best_vgpr, "reject",
                     "skip");
   if (best_sgpr > kMaxRegs)
      report_spill_plan('s', best_sgpr, best_sgpr_live);
   if (best_vgpr > kMaxRegs)
      report_spill_plan('v', best_vgpr, best_vgpr_live);
   return check_spill(out.num_sgprs, out.num_vgprs);
}




/* T-RA-UNDEF-TEMP: 见 ra.h。 */
unsigned /* T-RA-UNDEF-TEMP */
init_undef_temps(Program &prog) /* T-RA-UNDEF-TEMP */
{ /* T-RA-UNDEF-TEMP */
   struct TInfo { /* T-RA-UNDEF-TEMP */
      bool def = false; /* T-RA-UNDEF-TEMP */
      bool use = false; /* T-RA-UNDEF-TEMP */
      unsigned w = 1; /* T-RA-UNDEF-TEMP */
      RegClass cls = RegClass::SGPR; /* T-RA-UNDEF-TEMP */
   }; /* T-RA-UNDEF-TEMP */
   std::vector<TInfo> info; /* T-RA-UNDEF-TEMP */
 /* T-RA-UNDEF-TEMP */
   auto grow = [&](uint32_t i) { /* T-RA-UNDEF-TEMP */
      if (i >= info.size()) /* T-RA-UNDEF-TEMP */
         info.resize(i + 1); /* T-RA-UNDEF-TEMP */
   }; /* T-RA-UNDEF-TEMP */
 /* T-RA-UNDEF-TEMP */
   for (const Block &b : prog.blocks) { /* T-RA-UNDEF-TEMP */
      for (const Instruction &ins : b.instructions) { /* T-RA-UNDEF-TEMP */
         if (ins.dst.kind == Operand::Kind::Temp) { /* T-RA-UNDEF-TEMP */
            const unsigned dw = dst_width(ins.opcode); /* T-RA-UNDEF-TEMP */
            for (unsigned k = 0; k < dw; k++) { /* T-RA-UNDEF-TEMP */
               grow(ins.dst.index + k); /* T-RA-UNDEF-TEMP */
               info[ins.dst.index + k].def = true; /* T-RA-UNDEF-TEMP */
               info[ins.dst.index + k].cls = ins.dst.reg_class; /* T-RA-UNDEF-TEMP */
            } /* T-RA-UNDEF-TEMP */
         } /* T-RA-UNDEF-TEMP */
         for (unsigned si = 0; si < 4; si++) { /* T-RA-UNDEF-TEMP */
            const Operand &o = ins.src[si]; /* T-RA-UNDEF-TEMP */
            if (o.kind != Operand::Kind::Temp) /* T-RA-UNDEF-TEMP */
               continue; /* T-RA-UNDEF-TEMP */
            grow(o.index); /* T-RA-UNDEF-TEMP */
            info[o.index].use = true; /* T-RA-UNDEF-TEMP */
            info[o.index].cls = o.reg_class; /* T-RA-UNDEF-TEMP */
            info[o.index].w = std::max(info[o.index].w, src_width(ins.opcode, si)); /* T-RA-UNDEF-TEMP */
         } /* T-RA-UNDEF-TEMP */
      } /* T-RA-UNDEF-TEMP */
   } /* T-RA-UNDEF-TEMP */
 /* T-RA-UNDEF-TEMP */
   std::vector<bool> want(info.size(), false); /* T-RA-UNDEF-TEMP */
   unsigned n = 0; /* T-RA-UNDEF-TEMP */
   for (uint32_t t = 0; t < info.size(); t++) { /* T-RA-UNDEF-TEMP */
      if (!info[t].use || info[t].def) /* T-RA-UNDEF-TEMP */
         continue; /* T-RA-UNDEF-TEMP */
      for (unsigned k = 0; k < info[t].w; k++) { /* T-RA-UNDEF-TEMP */
         const uint32_t lane = t + k; /* T-RA-UNDEF-TEMP */
         grow(lane); /* T-RA-UNDEF-TEMP */
         if (lane >= want.size()) /* T-RA-UNDEF-TEMP */
            want.resize(lane + 1, false); /* T-RA-UNDEF-TEMP */
         if (!want[lane] && !info[lane].def) { /* T-RA-UNDEF-TEMP */
            want[lane] = true; /* T-RA-UNDEF-TEMP */
            n++; /* T-RA-UNDEF-TEMP */
         } /* T-RA-UNDEF-TEMP */
      } /* T-RA-UNDEF-TEMP */
   } /* T-RA-UNDEF-TEMP */
   if (!n || prog.blocks.empty()) /* T-RA-UNDEF-TEMP */
      return 0; /* T-RA-UNDEF-TEMP */
 /* T-RA-UNDEF-TEMP */
   std::vector<Instruction> inits; /* T-RA-UNDEF-TEMP */
   for (uint32_t t = 0; t < want.size(); t++) { /* T-RA-UNDEF-TEMP */
      if (!want[t]) /* T-RA-UNDEF-TEMP */
         continue; /* T-RA-UNDEF-TEMP */
      Instruction in; /* T-RA-UNDEF-TEMP */
      const RegClass cls = (t < info.size()) ? info[t].cls : RegClass::SGPR; /* T-RA-UNDEF-TEMP */
      in.opcode = (cls == RegClass::SGPR) ? Opcode::s_mov_b32 : Opcode::v_mov_b32; /* T-RA-UNDEF-TEMP */
      in.dst = Operand::temp(t, cls); /* T-RA-UNDEF-TEMP */
      in.src[0] = Operand::imm_i32(0); /* T-RA-UNDEF-TEMP */
      inits.push_back(in); /* T-RA-UNDEF-TEMP */
      fprintf(stderr, "[lg1xx-ra] undef-temp: init %c%u = 0 (was never written)\n", /* T-RA-UNDEF-TEMP */
              cls == RegClass::SGPR ? 's' : 'v', t); /* T-RA-UNDEF-TEMP */
   } /* T-RA-UNDEF-TEMP */
   prog.blocks[0].instructions.insert(prog.blocks[0].instructions.begin(), /* T-RA-UNDEF-TEMP */
                                      inits.begin(), inits.end()); /* T-RA-UNDEF-TEMP */
   return n; /* T-RA-UNDEF-TEMP */
} /* T-RA-UNDEF-TEMP */


} /* namespace lg1xx_aco */
