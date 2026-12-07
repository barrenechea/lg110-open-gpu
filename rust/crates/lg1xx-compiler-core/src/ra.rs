//! Register allocation: map SSA temps to physical registers in the SGPR and
//! VGPR files. This is the LG110 register allocator, ported from the C++
//! `lg1xx_aco_ra.cpp`, the reference it is diffed against for parity.
//!
//! Two allocators, both SGPR/VGPR-separated and both hard-fail (no spill) when
//! the peak exceeds the ISA register bound:
//!
//!   [`allocate_registers`]          identity base (temp N -> phys N). Kept for
//!     the hand-built IR tests that bake physical register numbers into temp
//!     ids. The isel hands out dense temp ids in closed-source order, so for
//!     the minimal shaders identity already matches the oracle.
//!   [`allocate_registers_liveness`] linear-scan liveness (production, NIR
//!     path). Each temp gets a live range `[def, last-use]`. A dead temp's
//!     register is freed and reused. In-place reuse (a temp whose last use is
//!     the SAME instruction as another temp's def) is honoured: expiry uses
//!     `end <= start`, because the destination write lands after the source
//!     reads. This is exactly what the closed-source backend does.
//!
//! Width: a defining instruction may write more than one register (a `v_cmp`
//! SGPR pair, an `s_load_dwordx4` x4). The width tables now live on
//! [`Opcode::dst_width`] and [`Opcode::src_width`], the single source the
//! assembler will share, replacing the duplicated C++ tables. Liveness allocates
//! width CONSECUTIVE registers from the lowest free run.
//!
//! Spill / register bound: the ISA operand field only encodes 0x00-0x66, i.e.
//! 103 encodable general registers per class (`lg1xx_encoder.c` `parse_reg`
//! rejects >= 0x67). This bound applies to PHYSICAL registers, not to SSA temp
//! ids, so a shader with hundreds of logical temps still fits as long as the
//! SIMULTANEOUS live set is <= 103. Only genuine simultaneous pressure > 103 is
//! a hard error. Tier-0 spill (live-range reuse) is therefore already
//! implemented. Tier-1 spill (memory) is unsupported. The decision half of the
//! spill plan is carried in [`RaError::live_at_peak`]. The emission prose is a
//! deferred watch item (there is no `no_std` stderr sink here).
//!
//! The C++ env-gated diagnostics (`LG1XX_RA_FALLBACK`, `LG1XX_RA_TRACE`,
//! `LG1XX_RA_WIDE_ALIAS_FIX`, the fingerprint and trace lines) have no `no_std`
//! env or stderr, so the code defaults they select (fallback on, wide-alias-fix
//! on) are ported as always-on behaviour and the off-switches are watch items.
//! [`verify_map`] is kept as an explicit public debug check, the second,
//! independent liveness implementation the C++ runs under `LG1XX_RA_TRACE=2`.

use alloc::vec;
use alloc::vec::Vec;

use crate::ir::{Instruction, Opcode, Operand, Program, RegClass, Term};

/// Register bound: `lg1xx_encoder.c` `parse_reg` rejects register numbers 0x67
/// and above, so the encodable general registers are 0x00-0x66 (103 of them).
/// Same bound as the isel and `lg1xx_compiler.c`.
const MAX_REGS: usize = 103;

/// Sentinel for "no index": an absent def or last-use entry.
const NO_IDX: usize = usize::MAX;

/// Register-allocation result, consumed by the assembler to resolve Temp
/// operands into physical `"s<N>"`/`"v<N>"` names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllocResult {
    /// Per-class physical maps: `sgpr[temp_id]` / `vgpr[temp_id]` hold the
    /// physical register number assigned to an SSA temp of that class.
    pub sgpr: Vec<u32>,
    /// See `sgpr`, for the VGPR file.
    pub vgpr: Vec<u32>,
    /// Peak general-SGPR count, for `.LoongGPU.config` RSRC1 granulation.
    pub num_sgprs: u32,
    /// Peak VGPR count.
    pub num_vgprs: u32,
}

/// Register allocation failed: the peak exceeds the ISA register bound and
/// spill is unsupported. Carries the offending class and peak, plus the temps
/// live at the pressure peak when a scan recorded them, so a caller can produce
/// an actionable message (the C++ `report_spill_plan` stderr line) through a
/// different channel than stderr.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RaError {
    /// The register file that overflowed.
    pub class: RegClass,
    /// The peak register count that exceeded `MAX_REGS`.
    pub peak: u32,
    /// The temps live at the pressure peak, the candidate list a spill plan
    /// would break. Empty when no scan recorded one (the identity allocator).
    pub live_at_peak: Vec<u32>,
}

/// Why [`verify_map`] rejected a register map. Carries the temps and physical
/// registers involved so a caller can produce an actionable message. This is
/// the `no_std` counterpart of the C++ `verify_map` `std::string &why` out
/// parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyFailure {
    /// A temp was placed on a physical register at or above the ISA bound.
    PhysAboveBound,
    /// A temp was placed on a pre-coloured hardware-ABI register.
    OnFixedAbiRegister,
    /// The independent backward dataflow did not converge.
    DataflowDiverged,
    /// Two temps live at the same point share a physical register run.
    SharedRun {
        /// The first temp of the colliding pair.
        a: u32,
        /// The second temp of the colliding pair.
        b: u32,
        /// The shared physical register base.
        phys: u32,
    },
    /// A definition overwrites a register another live temp still needs after
    /// it. Carries the destination base, the overwritten temp, and the global
    /// instruction index.
    DstOverwritesLive {
        /// The destination base temp of the defining instruction.
        dst: u32,
        /// The temp whose live register is overwritten.
        other: u32,
        /// The global instruction index of the definition.
        gi: u32,
    },
}

/// Grow `v` to index `idx`, new entries default to `fill`. The counterpart of
/// the C++ `ensure` / `ensure_u32` helpers, generalised over the element type.
fn grow<T: Clone>(v: &mut Vec<T>, idx: usize, fill: T) {
    if idx >= v.len() {
        v.resize(idx + 1, fill);
    }
}

/// A `u32` index carried by the IR (a temp id, a physical register number) as
/// a `usize` slice index. Every supported target (`x86_64`, `loongarch64`) has
/// a 64-bit `usize`, so the conversion is infallible. This is the clippy-clean
/// counterpart of the C++ implicit `u32`-to-`size_t` conversion, following the
/// `ir.rs` `validate` precedent for infallible `try_from`, because the crate
/// denies `as` casts (`clippy::as_conversions`).
#[inline]
fn ix(v: u32) -> Option<usize> {
    usize::try_from(v).ok()
}

/// `Opcode::dst_width` as a `usize` count. The width is one of 1, 2, 4 or 8,
/// all far below `usize::MAX`, so the conversion is infallible and the
/// `unwrap_or` arm is unreachable.
#[inline]
fn dst_w(op: Opcode) -> usize {
    usize::try_from(op.dst_width()).unwrap_or(1)
}

/// `Opcode::src_width` as a `usize` count. The width is one of 1 or 2, both far
/// below `usize::MAX`, so the conversion is infallible and the `unwrap_or` arm
/// is unreachable.
#[inline]
fn src_w(op: Opcode, slot: usize) -> usize {
    usize::try_from(op.src_width(slot)).unwrap_or(1)
}

/// A `usize` physical register number or temp id as the `u32` the IR and
/// [`AllocResult`] carry. Real register numbers are far below `u32::MAX`, so
/// the conversion is infallible. The `unwrap_or` arm is unreachable.
#[inline]
fn to_u32(v: usize) -> u32 {
    // INFALLIBLE: register numbers and temp ids are far below u32::MAX.
    u32::try_from(v).unwrap_or(u32::MAX)
}

/// A small `u32` (here a bit offset from `trailing_zeros`, always below 64) as
/// a `usize`. The value is far below `usize::MAX` on every supported target, so
/// the conversion is infallible and the `unwrap_or` arm is unreachable. It
/// exists because the crate denies `as` casts (`clippy::as_conversions`).
#[inline]
fn usz(v: u32) -> usize {
    // INFALLIBLE: a u32 always fits usize on the 64-bit targets.
    usize::try_from(v).unwrap_or(0)
}

/// The identity allocator (legacy, hand-built IR tests): temp N maps to phys N
/// per namespace, the peak widened by each temp's width. Returns the map and
/// peak counts, or [`RaError`] on register exhaustion (spill unsupported).
/// Callers must run [`crate::ir::validate`] first: it caps temp ids so the
/// per-temp width tables stay bounded.
///
/// # Errors
///
/// Returns `Err` naming the first overflowing class when a peak exceeds
/// `MAX_REGS`. The identity allocator records no live set, so `live_at_peak` is
/// empty.
#[expect(
    clippy::similar_names,
    reason = "SGPR and VGPR are parallel register files, the paired max_/num_ locals mirror the C++ two-namespace structure"
)]
pub fn allocate_registers(prog: &Program) -> Result<AllocResult, RaError> {
    let mut max_sgpr = 0usize;
    let mut max_vgpr = 0usize;
    let mut sgpr_width: Vec<usize> = Vec::new();
    let mut vgpr_width: Vec<usize> = Vec::new();

    // Pass 1: record every referenced temp and the width of its defining
    // instruction. A temp that is only ever a source (driver input: srsrc,
    // vertex id, ...) keeps the default width 1. Mirrors the C++, which updates
    // the SGPR width from a source's `src_width` but only grows the VGPR width
    // table (a VGPR source is always 32-bit).
    for b in &prog.blocks {
        for ins in &b.instructions {
            if let Operand::Temp { id, class } = ins.dst {
                let Some(t) = ix(id) else {
                    // INFALLIBLE: a temp id below the validate ceiling fits usize.
                    continue;
                };
                let (width_t, max_t) = if class == RegClass::Sgpr {
                    (&mut sgpr_width, &mut max_sgpr)
                } else {
                    (&mut vgpr_width, &mut max_vgpr)
                };
                grow(width_t, t, 1);
                width_t[t] = width_t[t].max(dst_w(ins.opcode));
                *max_t = (*max_t).max(t + 1);
            }
            for (s, o) in ins.src.iter().enumerate() {
                let Operand::Temp { id, class } = *o else {
                    continue;
                };
                let Some(t) = ix(id) else {
                    // INFALLIBLE: a temp id below the validate ceiling fits usize.
                    continue;
                };
                // SGPR-only source widening, mirrored by the liveness allocator.
                if class == RegClass::Sgpr {
                    grow(&mut sgpr_width, t, 1);
                    sgpr_width[t] = sgpr_width[t].max(src_w(ins.opcode, s));
                    max_sgpr = max_sgpr.max(t + 1);
                } else {
                    grow(&mut vgpr_width, t, 1);
                    max_vgpr = max_vgpr.max(t + 1);
                }
            }
        }
    }

    // Pass 2: identity base per namespace, peak count widened by width.
    let mut out = AllocResult {
        sgpr: vec![0u32; max_sgpr],
        vgpr: vec![0u32; max_vgpr],
        num_sgprs: 0,
        num_vgprs: 0,
    };
    let mut num_sgprs = 0usize;
    for (i, slot) in out.sgpr.iter_mut().enumerate() {
        *slot = to_u32(i);
        let w = sgpr_width.get(i).copied().unwrap_or(1);
        num_sgprs = num_sgprs.max(i + w);
    }
    let mut num_vgprs = 0usize;
    for (i, slot) in out.vgpr.iter_mut().enumerate() {
        *slot = to_u32(i);
        let w = vgpr_width.get(i).copied().unwrap_or(1);
        num_vgprs = num_vgprs.max(i + w);
    }
    out.num_sgprs = to_u32(num_sgprs);
    out.num_vgprs = to_u32(num_vgprs);

    check_overflow(out, &[], &[])
}

/// The shared overflow check. SGPR is checked first, matching the C++
/// `check_spill` order. On success it returns the map unchanged. On overflow it
/// names the first overflowing class and fills `RaError::live_at_peak` from the
/// live set recorded for that class.
fn check_overflow(
    out: AllocResult,
    sgpr_live: &[u32],
    vgpr_live: &[u32],
) -> Result<AllocResult, RaError> {
    if out.num_sgprs > MAX_REGS_U32 {
        return Err(RaError {
            class: RegClass::Sgpr,
            peak: out.num_sgprs,
            live_at_peak: sgpr_live.to_vec(),
        });
    }
    if out.num_vgprs > MAX_REGS_U32 {
        return Err(RaError {
            class: RegClass::Vgpr,
            peak: out.num_vgprs,
            live_at_peak: vgpr_live.to_vec(),
        });
    }
    Ok(out)
}

/// `MAX_REGS` as the `u32` the [`AllocResult`] peak counts and [`RaError`] use.
const MAX_REGS_U32: u32 = 103;

/// One temp's live range for the linear scan.
#[derive(Debug, Clone, Copy)]
struct Interval {
    temp: usize,
    /// def instruction index (0 for a live-in input).
    start: usize,
    /// last-use instruction index.
    end: usize,
    width: usize,
    /// assigned base, filled by the scan.
    phys: usize,
}

/// Find `width` consecutive free slots. It extends the bitmap when none are free.
fn find_free(used: &mut Vec<bool>, width: usize) -> usize {
    let mut run = 0usize;
    for (i, &u) in used.iter().enumerate() {
        if u {
            run = 0;
        } else {
            run += 1;
            if run == width {
                return i + 1 - width;
            }
        }
    }
    let base = used.len();
    used.resize(base + width, false);
    base
}

/// B2 P3: extend each temp's live range to the last program point it is live on
/// the CFG, not just its last read. A linear interval cannot express a loop back
/// edge, so a loop invariant (single def in the preheader, used in the body)
/// would be released at the latch and the next iteration would read an
/// overwritten value. This is a standard block-level backward dataflow:
///
/// ```text
/// live_out[b] = union of live_in[succ(b)]
/// live_in[b]  = use[b] | (live_out[b] - def[b])
/// ```
///
/// After convergence, for each `t` live out of block `b`, `end[t]` grows to
/// `block_last_idx[b] + 1`, because `t` must survive the block's last
/// instruction (consistent with the scan's `end <= start` in-place reuse rule).
/// A single-block program returns unchanged, so its endpoints are byte-identical
/// to the no-extension form.
fn cfg_extend_intervals(
    prog: &Program,
    is_sgpr: bool,
    block_last_idx: &[usize],
    last_use: &mut [usize],
) {
    let nb = prog.blocks.len();
    if nb < 2 {
        return;
    }

    // Count the temps of this class.
    let mut ntemps = 0usize;
    for b in &prog.blocks {
        for ins in &b.instructions {
            if let Operand::Temp { id, class } = ins.dst {
                if (class == RegClass::Sgpr) == is_sgpr {
                    if let Some(t) = ix(id) {
                        ntemps = ntemps.max(t + 1);
                    }
                }
            }
            for o in &ins.src {
                if let Operand::Temp { id, class } = *o {
                    if (class == RegClass::Sgpr) == is_sgpr {
                        if let Some(t) = ix(id) {
                            ntemps = ntemps.max(t + 1);
                        }
                    }
                }
            }
        }
    }
    if ntemps == 0 {
        return;
    }

    let mut use_b: Vec<Vec<u8>> = vec![vec![0u8; ntemps]; nb];
    let mut def_b: Vec<Vec<u8>> = vec![vec![0u8; ntemps]; nb];
    let mut live_in: Vec<Vec<u8>> = vec![vec![0u8; ntemps]; nb];
    let mut live_out: Vec<Vec<u8>> = vec![vec![0u8; ntemps]; nb];

    for (bi, b) in prog.blocks.iter().enumerate() {
        for ins in &b.instructions {
            for o in &ins.src {
                if let Operand::Temp { id, class } = *o {
                    if (class == RegClass::Sgpr) == is_sgpr {
                        if let Some(t) = ix(id) {
                            if def_b[bi][t] == 0 {
                                use_b[bi][t] = 1;
                            }
                        }
                    }
                }
            }
            if let Operand::Temp { id, class } = ins.dst {
                if (class == RegClass::Sgpr) == is_sgpr {
                    if let Some(t) = ix(id) {
                        def_b[bi][t] = 1;
                    }
                }
            }
        }
    }

    // Backward dataflow to a fixpoint, in reverse block order.
    let mut changed = true;
    let mut rounds = 0usize;
    while changed {
        changed = false;
        rounds += 1;
        let mut r = nb;
        while r > 0 {
            r -= 1;
            // Successors from the terminator alone, matching the C++
            // cfg_extend_intervals successor convention.
            let mut lo = vec![0u8; ntemps];
            let mut succs: Vec<usize> = Vec::new();
            succs_from_term(prog, r, &mut succs);
            for &s in &succs {
                for t in 0..ntemps {
                    if live_in[s][t] != 0 {
                        lo[t] = 1;
                    }
                }
            }
            let mut li = vec![0u8; ntemps];
            for t in 0..ntemps {
                li[t] = u8::from(use_b[r][t] != 0 || (lo[t] != 0 && def_b[r][t] == 0));
            }
            if lo != live_out[r] || li != live_in[r] {
                live_out[r] = lo;
                live_in[r] = li;
                changed = true;
            }
        }
        // The dataflow is monotone, so this is a deadlock guard only.
        if rounds > nb + 2 {
            break;
        }
    }

    for (bi, live_out_b) in live_out.iter().enumerate() {
        for (t, &live) in live_out_b.iter().enumerate() {
            if live == 0 {
                continue;
            }
            if t >= last_use.len() || last_use[t] == NO_IDX {
                // Only extend a temp that actually appears.
                continue;
            }
            let end = block_last_idx[bi] + 1;
            if last_use[t] < end {
                last_use[t] = end;
            }
        }
    }
}

/// The successors of block `bi` from its terminator alone (`Fallthrough` ->
/// b+1, `Branch` -> target, `CBranch` -> target and b+1), clamped to the block
/// count. The C++ `cfg_extend_intervals` uses this terminator convention alone.
fn succs_from_term(prog: &Program, bi: usize, out: &mut Vec<usize>) {
    let nb = prog.blocks.len();
    let b = &prog.blocks[bi];
    match b.term.kind {
        Term::Fallthrough => {
            if bi + 1 < nb {
                out.push(bi + 1);
            }
        }
        Term::Branch => {
            if let Some(t) = ix(b.term.target) {
                if t < nb {
                    out.push(t);
                }
            }
        }
        Term::CBranch => {
            if let Some(t) = ix(b.term.target) {
                if t < nb {
                    out.push(t);
                }
            }
            if bi + 1 < nb {
                out.push(bi + 1);
            }
        }
    }
}

/// The successors of block `bi` from its terminator plus explicit successors,
/// clamped to the block count and deduped. Used by `verify_map`.
fn collect_succs(prog: &Program, bi: usize, out: &mut Vec<usize>) {
    succs_from_term(prog, bi, out);
    let nb = prog.blocks.len();
    for &t in &prog.blocks[bi].successors {
        if let Some(t) = ix(t) {
            if t < nb && !out.contains(&t) {
                out.push(t);
            }
        }
    }
}

/// Build live intervals for one register class from the `(def, last_use, width,
/// fixed)` tables, run the linear scan, and return `(phys, peak, peak_live)`.
/// `peak_live` is the widest live set seen, the candidate list a spill plan
/// would break on overflow.
fn scan_class(
    def: &[usize],
    last_use: &[usize],
    width: &[usize],
    fixed: &[usize],
) -> (Vec<usize>, usize, Vec<usize>) {
    let n = def.len().max(last_use.len()).max(width.len());

    let mut intervals: Vec<Interval> = Vec::new();
    for t in 0..n {
        let has_def = t < def.len() && def[t] != NO_IDX;
        let has_use = t < last_use.len() && last_use[t] != NO_IDX;
        if !has_def && !has_use {
            continue;
        }
        let start = if has_def { def[t] } else { 0 };
        let end = if has_use { last_use[t] } else { start };
        let w = if t < width.len() { width[t] } else { 1 };
        intervals.push(Interval {
            temp: t,
            start,
            end,
            width: w,
            phys: 0,
        });
    }

    // Deterministic order: by start, then temp id.
    intervals.sort_by(|a, b| a.start.cmp(&b.start).then(a.temp.cmp(&b.temp)));

    let mut phys = vec![0usize; n];
    let mut used: Vec<bool> = Vec::new();
    // Pre-colour the fixed physical registers (hardware ABI inputs) so no temp
    // is allocated onto them. Floor the peak at max(fixed)+1 so the config
    // reports enough registers even when a fixed register is the highest. A
    // fixed register at or above MAX_REGS is unencodable, so it is skipped in
    // the bitmap to avoid a huge Vec<bool> resize, and the peak floor rejects
    // it. The C++ marks every fixed register instead, so for such a register
    // the allocation and the spill-plan live set differ from the C++. Both
    // reject the program, so only the failure text differs.
    let mut peak = 0usize;
    for &f in fixed {
        if f < MAX_REGS {
            if f >= used.len() {
                used.resize(f + 1, false);
            }
            used[f] = true;
        }
        peak = peak.max(f + 1);
    }
    let mut active: Vec<usize> = Vec::new();
    let mut peak_live: Vec<usize> = Vec::new();

    for ii in 0..intervals.len() {
        let start = intervals[ii].start;
        let width_iv = intervals[ii].width;
        // Expire temps whose last use is <= this def (in-place reuse): the
        // destination write lands after the source reads.
        active.retain(|&ai| {
            if intervals[ai].end <= start {
                let p = intervals[ai].phys;
                let w = intervals[ai].width;
                for k in 0..w {
                    used[p + k] = false;
                }
                false
            } else {
                true
            }
        });
        let base = find_free(&mut used, width_iv);
        for k in 0..width_iv {
            used[base + k] = true;
        }
        intervals[ii].phys = base;
        phys[intervals[ii].temp] = base;
        let new_peak = peak.max(base + width_iv);
        if new_peak > peak {
            peak_live.clear();
            for &ai in &active {
                peak_live.push(intervals[ai].temp);
            }
            peak_live.push(intervals[ii].temp);
        }
        peak = new_peak;
        active.push(ii);
    }

    // T-RA-WIDE-ALIAS-FIX (ported as always-on): re-pin the wide-def component
    // aliases AFTER the whole scan. A component temp (T+1..T+N-1) is only read
    // and has no def, so liveness gives it its own live-from-entry interval that
    // would otherwise take an independent register instead of the wide def's
    // consecutive run, and a later reader of the wide def would encode channels
    // the load never wrote. Re-pinning at the end means no interval can rewrite
    // it again.
    for iv in &intervals {
        if iv.width < 2 {
            continue;
        }
        let temp = iv.temp;
        let base = iv.phys;
        if phys.len() < temp + iv.width {
            phys.resize(temp + iv.width, 0);
        }
        for w in 1..iv.width {
            phys[temp + w] = base + w;
        }
    }

    (phys, peak, peak_live)
}

/// A bitset over temp ids, the `no_std` counterpart of the C++ `Bits`
/// (`std::vector<uint64_t>`).
type Bits = Vec<u64>;

fn bits_set(v: &mut Bits, i: usize) {
    v[i >> 6] |= 1u64 << (i & 63);
}

fn bits_test(v: &Bits, i: usize) -> bool {
    (v[i >> 6] >> (i & 63)) & 1 != 0
}

fn bits_clear(v: &mut Bits, i: usize) {
    v[i >> 6] &= !(1u64 << (i & 63));
}

fn bits_or(d: &mut Bits, s: &Bits) {
    for i in 0..d.len() {
        d[i] |= s[i];
    }
}

/// Map a temp id to the base of the multi-register run it aliases. A width-N
/// defining instruction owns temps T..T+N-1, so a read of T+i keeps the whole
/// run live. Returns the base id. Used by the bitset CFG-liveness dataflow.
fn alias_base(t: usize, width: &[usize]) -> usize {
    if t == 0 {
        return 0;
    }
    let mut d = 1usize;
    while d < 16 && d <= t {
        let b = t - d;
        if b < width.len() && width[b] > d {
            return b;
        }
        d += 1;
    }
    t
}

/// Per-instruction liveness for one register class, the CFG-liveness dataflow
/// result the interference-graph colouring consumes.
#[derive(Debug, Default)]
struct Liveness {
    /// Temp id bound.
    n: usize,
    /// Per-global-instruction live sets.
    live_before: Vec<Bits>,
    /// Per-global-instruction live sets after the instruction.
    live_after: Vec<Bits>,
    /// Per-instruction dst temp id, `NO_IDX` if none.
    ins_dst: Vec<usize>,
}

/// Compute per-instruction liveness for register class `rc` over `n` temps with
/// the given widths. Returns `false` on a malformed CFG or a dataflow that does
/// not converge, in which case the caller keeps the conservative linear ends.
#[expect(
    clippy::too_many_lines,
    reason = "faithful port of the cohesive C++ CFG-liveness dataflow, the three passes share the use/def/live tables"
)]
fn compute_liveness(
    prog: &Program,
    rc: RegClass,
    n: usize,
    width: &[usize],
    lv: &mut Liveness,
) -> bool {
    if n == 0 {
        return false;
    }
    let mut succ: Vec<Vec<usize>> = Vec::new();
    if !build_succ(prog, &mut succ) {
        return false;
    }

    let nb = prog.blocks.len();
    let words = n.div_ceil(64);
    let mut use_b: Vec<Bits> = Vec::new();
    let mut def_b: Vec<Bits> = Vec::new();
    let mut lin: Vec<Bits> = Vec::new();
    let mut lout: Vec<Bits> = Vec::new();
    for _ in 0..nb {
        use_b.push(vec![0u64; words]);
        def_b.push(vec![0u64; words]);
        lin.push(vec![0u64; words]);
        lout.push(vec![0u64; words]);
    }

    // Pass 1: global instruction index plus per-block upward-exposed uses/defs.
    lv.n = n;
    let mut blk_start = vec![0; nb];
    let mut nins = 0usize;
    for b in 0..nb {
        blk_start[b] = nins;
        let mut defined: Bits = vec![0u64; words];
        for ins in &prog.blocks[b].instructions {
            for o in &ins.src {
                let Operand::Temp { id, class } = *o else {
                    continue;
                };
                if class != rc {
                    continue;
                }
                let Some(t) = ix(id) else {
                    // INFALLIBLE: a temp id below the validate ceiling fits usize.
                    continue;
                };
                let t = alias_base(t, width);
                if t < n && !bits_test(&defined, t) {
                    bits_set(&mut use_b[b], t);
                }
            }
            if let Operand::Temp { id, class } = ins.dst {
                if class == rc {
                    if let Some(base) = ix(id) {
                        let w = dst_w(ins.opcode);
                        for k in 0..w {
                            if base + k < n {
                                bits_set(&mut def_b[b], base + k);
                                bits_set(&mut defined, base + k);
                            }
                        }
                    }
                }
            }
            nins += 1;
        }
    }

    // Pass 2: backward dataflow to a fixpoint, in reverse block order.
    let mut changed = true;
    let mut rounds = 0usize;
    while changed && rounds <= nb + 2 {
        rounds += 1;
        changed = false;
        let mut bi = nb;
        while bi > 0 {
            bi -= 1;
            let mut no: Bits = vec![0u64; words];
            for &s in &succ[bi] {
                bits_or(&mut no, &lin[s]);
            }
            let mut ni: Bits = use_b[bi].clone();
            let mut live_out_minus_def = no.clone();
            for wi in 0..words {
                live_out_minus_def[wi] &= !def_b[bi][wi];
            }
            bits_or(&mut ni, &live_out_minus_def);
            if no != lout[bi] || ni != lin[bi] {
                lout[bi] = no;
                lin[bi] = ni;
                changed = true;
            }
        }
    }
    if changed {
        // Did not converge: keep the conservative linear ends.
        return false;
    }

    // Pass 3: per-block backward scan to per-instruction live sets.
    lv.live_before = vec![vec![0u64; words]; nins];
    lv.live_after = vec![vec![0u64; words]; nins];
    lv.ins_dst = vec![NO_IDX; nins];
    for bi in 0..nb {
        let mut live: Bits = lout[bi].clone();
        let blk = &prog.blocks[bi];
        let mut k = blk.instructions.len();
        while k > 0 {
            k -= 1;
            let ins = &blk.instructions[k];
            let gi = blk_start[bi] + k;
            lv.live_after[gi].clone_from(&live);
            if let Operand::Temp { id, class } = ins.dst {
                if class == rc {
                    if let Some(base) = ix(id) {
                        lv.ins_dst[gi] = base;
                        let w = dst_w(ins.opcode);
                        for j in 0..w {
                            if base + j < n {
                                bits_clear(&mut live, base + j);
                            }
                        }
                    }
                }
            }
            for o in &ins.src {
                let Operand::Temp { id, class } = *o else {
                    continue;
                };
                if class != rc {
                    continue;
                }
                let Some(t) = ix(id) else {
                    // INFALLIBLE: a temp id below the validate ceiling fits usize.
                    continue;
                };
                let t = alias_base(t, width);
                if t < n {
                    bits_set(&mut live, t);
                }
            }
            lv.live_before[gi].clone_from(&live);
        }
    }
    true
}

/// Successor lists from the terminator plus explicit successors. Returns `false`
/// on a malformed CFG (a branch target out of range).
fn build_succ(prog: &Program, succ: &mut Vec<Vec<usize>>) -> bool {
    let nb = prog.blocks.len();
    succ.clear();
    succ.resize(nb, Vec::new());
    for b in 0..nb {
        let blk = &prog.blocks[b];
        let s = &mut succ[b];
        let mut add = |t: usize| -> bool {
            if t >= nb {
                return false;
            }
            if !s.contains(&t) {
                s.push(t);
            }
            true
        };
        match blk.term.kind {
            Term::Fallthrough => {
                if b + 1 < nb && !add(b + 1) {
                    return false;
                }
            }
            Term::Branch => {
                let Some(t) = ix(blk.term.target) else {
                    return false;
                };
                if !add(t) {
                    return false;
                }
            }
            Term::CBranch => {
                let Some(t) = ix(blk.term.target) else {
                    return false;
                };
                if !add(t) {
                    return false;
                }
                if b + 1 < nb && !add(b + 1) {
                    return false;
                }
            }
        }
        for &t in &blk.successors {
            let Some(t) = ix(t) else {
                return false;
            };
            if !add(t) {
                return false;
            }
        }
    }
    true
}

/// Interference-graph colouring over the true live sets. Returns `None` when a
/// temp cannot be coloured inside `0..MAX_REGS` (genuine overflow) or a width is
/// out of range. On success returns `(phys, peak, peak_live)`.
#[expect(
    clippy::too_many_lines,
    reason = "faithful port of the cohesive C++ interference colouring, adjacency building and greedy colouring share the owner/node state"
)]
fn color_class(
    lv: &Liveness,
    def: &[usize],
    last: &[usize],
    width: &[usize],
    fixed: &[usize],
) -> Option<(Vec<usize>, usize, Vec<usize>)> {
    let n = lv.n;

    // Component temps of a wide def share the base's run.
    let mut owner: Vec<usize> = (0..n).collect();
    for b in 0..n {
        let w = if b < width.len() { width[b] } else { 1 };
        let mut i = 1usize;
        while i < w && b + i < n {
            if owner[b + i] == b + i {
                owner[b + i] = b;
            }
            i += 1;
        }
    }

    let mut node_of = vec![NO_IDX; n];
    let mut nodes: Vec<usize> = Vec::new();
    for t in 0..n {
        if owner[t] != t {
            continue;
        }
        let has_def = t < def.len() && def[t] != NO_IDX;
        let has_use = t < last.len() && last[t] != NO_IDX;
        let w = if t < width.len() { width[t] } else { 1 };
        if !has_def && !has_use && w <= 1 {
            continue;
        }
        node_of[t] = nodes.len();
        nodes.push(t);
    }
    let nn = nodes.len();
    let mut phys = vec![0usize; n];
    if nn == 0 {
        let mut peak = 0usize;
        for &f in fixed {
            peak = peak.max(f + 1);
        }
        return Some((phys, peak, Vec::new()));
    }

    let node_width = |nd: usize| -> usize {
        let t = nodes[nd];
        if t < width.len() { width[t] } else { 1 }
    };

    // Interference adjacency (bitset over nodes). The edge helpers are free
    // functions so the adjacency borrow does not fight the collect closures.
    let nw = nn.div_ceil(64);
    let mut adj: Vec<Bits> = vec![vec![0u64; nw]; nn];

    let mut set_a: Vec<usize> = Vec::new();
    let mut set_b: Vec<usize> = Vec::new();

    for gi in 0..lv.live_before.len() {
        collect_bases(&lv.live_before[gi], &owner, &node_of, n, &mut set_a);
        collect_bases(&lv.live_after[gi], &owner, &node_of, n, &mut set_b);
        for i in 0..set_a.len() {
            for j in (i + 1)..set_a.len() {
                add_adj_edge(&mut adj, set_a[i], set_a[j]);
            }
        }
        for i in 0..set_b.len() {
            for j in (i + 1)..set_b.len() {
                add_adj_edge(&mut adj, set_b[i], set_b[j]);
            }
        }

        // A definition CLOBBERS its destination register, so it interferes with
        // every temp still live AFTER it, except its own components (whose read
        // lands before the write, the in-place reuse the scan honours). Omitting
        // these edges is a soundness bug, not a missed optimisation.
        if gi < lv.ins_dst.len() && lv.ins_dst[gi] != NO_IDX {
            let d = lv.ins_dst[gi];
            let db = if d < n { owner[d] } else { NO_IDX };
            if db != NO_IDX && node_of[db] != NO_IDX {
                let nd = node_of[db];
                for &other in &set_b {
                    if other != nd {
                        add_adj_edge(&mut adj, nd, other);
                    }
                }
            }
        }
    }

    // Greedy order: highest degree first, then widest, then temp id.
    let deg: Vec<u32> = adj
        .iter()
        .map(|adj_i| adj_i.iter().map(|&w| w.count_ones()).sum::<u32>())
        .collect();
    let mut order: Vec<usize> = (0..nn).collect();
    order.sort_by(|&a, &b| {
        deg[a]
            .cmp(&deg[b])
            .reverse()
            .then_with(|| node_width(b).cmp(&node_width(a)))
            .then_with(|| nodes[a].cmp(&nodes[b]))
    });

    // Fixed hardware-ABI registers are reserved for the whole program.
    let mut reg_fixed = [false; MAX_REGS];
    let mut fixed_floor = 0usize;
    for &f in fixed {
        if f < MAX_REGS {
            reg_fixed[f] = true;
        }
        fixed_floor = fixed_floor.max(f + 1);
    }

    let mut occ: Vec<Vec<usize>> = vec![Vec::new(); MAX_REGS];
    let mut color = vec![NO_IDX; nn];
    for &nd in &order {
        let w = node_width(nd);
        if w == 0 || w > MAX_REGS {
            return None;
        }
        let mut chosen = NO_IDX;
        let mut base = 0usize;
        while base + w <= MAX_REGS && chosen == NO_IDX {
            let mut ok = true;
            let mut k = 0usize;
            while k < w && ok {
                if reg_fixed[base + k] {
                    ok = false;
                    break;
                }
                for &other in &occ[base + k] {
                    if adj_adjacent(&adj, nd, other) {
                        ok = false;
                        break;
                    }
                }
                k += 1;
            }
            if ok {
                chosen = base;
            }
            base += 1;
        }
        if chosen == NO_IDX {
            return None;
        }
        color[nd] = chosen;
        for k in 0..w {
            occ[chosen + k].push(nd);
        }
    }

    // Publish the map (components follow their base's run).
    for t in 0..n {
        let base = owner[t];
        if base >= n || node_of[base] == NO_IDX {
            continue;
        }
        phys[t] = color[node_of[base]] + (t - base);
    }

    let mut peak = fixed_floor;
    for (nd, &c) in color.iter().enumerate() {
        peak = peak.max(c + node_width(nd));
    }

    // Widest live set, for the spill plan on genuine overflow.
    let mut best_gi = 0usize;
    let mut best_cnt = 0u32;
    for (gi, live_b) in lv.live_before.iter().enumerate() {
        let cnt: u32 = live_b.iter().map(|&w| w.count_ones()).sum();
        if cnt > best_cnt {
            best_cnt = cnt;
            best_gi = gi;
        }
    }
    // INFALLIBLE: compute_liveness returned true for this class, so n > 0 and
    // the class has a temp referenced by an instruction, hence live_before is
    // non-empty and best_gi indexes a real entry.
    let mut peak_live: Vec<usize> = Vec::new();
    for (wi, &word) in lv.live_before[best_gi].iter().enumerate() {
        let mut m = word;
        while m != 0 {
            let bit = usz(m.trailing_zeros());
            m &= m - 1;
            let t = wi * 64 + bit;
            if t < n {
                peak_live.push(t);
            }
        }
    }

    Some((phys, peak, peak_live))
}

/// Add a symmetric interference edge between nodes `a` and `b`.
fn add_adj_edge(adj: &mut [Bits], a: usize, b: usize) {
    if a == b {
        return;
    }
    adj[a][b >> 6] |= 1u64 << (b & 63);
    adj[b][a >> 6] |= 1u64 << (a & 63);
}

/// Whether nodes `a` and `b` interfere.
fn adj_adjacent(adj: &[Bits], a: usize, b: usize) -> bool {
    (adj[a][b >> 6] >> (b & 63)) & 1 != 0
}

/// Collect the distinct base node ids live in bitset `s`, sorted and deduped,
/// into `out`.
fn collect_bases(s: &Bits, owner: &[usize], node_of: &[usize], n: usize, out: &mut Vec<usize>) {
    out.clear();
    for (wi, &word) in s.iter().enumerate() {
        let mut m = word;
        while m != 0 {
            let bit = usz(m.trailing_zeros());
            m &= m - 1;
            let t = wi * 64 + bit;
            if t >= n {
                continue;
            }
            let base = owner[t];
            if base < n && node_of[base] != NO_IDX {
                out.push(node_of[base]);
            }
        }
    }
    out.sort_unstable();
    out.dedup();
}

/// Map a temp id to the base of the multi-register run it aliases, the
/// `verify_map` counterpart of [`alias_base`]. Kept as a separate implementation
/// so the verification does not share a code path with the allocator.
fn owner_of(t: usize, width: &[usize]) -> usize {
    let mut d = 1usize;
    while d < 16 && d <= t {
        let b = t - d;
        if b < width.len() && width[b] > d {
            return b;
        }
        d += 1;
    }
    t
}

/// Independently re-verify a recovered register map, the second liveness
/// implementation the C++ runs under `LG1XX_RA_TRACE=2`. Deliberately a second
/// implementation: plain byte arrays instead of bitsets, `owner_of` instead of
/// `alias_base`, and a different fixpoint sweep. A disagreement is a hard
/// error: a register map that cannot be proven legal must never reach the GPU.
/// Callers must run [`crate::ir::validate`] first: it caps temp ids so the
/// per-temp byte tables stay bounded.
///
/// The check is a width-aware interference test over independently derived
/// live sets. Two temps live at the same point may not share a physical register
/// run. A defining instruction may not write a register a DIFFERENT temp still
/// needs after it. Every physical register must be encodable, and no temp may
/// occupy a pre-coloured hardware-ABI register.
///
/// # Errors
///
/// Returns `Err` naming the failure when the map is illegal or the independent
/// dataflow diverges.
#[expect(
    clippy::too_many_lines,
    reason = "faithful port of the independent C++ verification, the three checks share the width/phys/owner closures"
)]
pub fn verify_map(
    prog: &Program,
    rc: RegClass,
    width: &[usize],
    phys: &[u32],
    fixed: &[u32],
) -> Result<(), VerifyFailure> {
    let nb = prog.blocks.len();
    let mut n = 0usize;
    for b in &prog.blocks {
        for ins in &b.instructions {
            if let Operand::Temp { id, class } = ins.dst {
                if class == rc {
                    if let Some(t) = ix(id) {
                        n = n.max(t + 1);
                    }
                }
            }
            for o in &ins.src {
                if let Operand::Temp { id, class } = *o {
                    if class == rc {
                        if let Some(t) = ix(id) {
                            n = n.max(t + 1);
                        }
                    }
                }
            }
        }
    }
    if n == 0 {
        return Ok(());
    }

    let w_of = |t: usize| -> usize { if t < width.len() { width[t] } else { 1 } };
    let phys_of = |t: usize| -> Option<usize> { phys.get(t).and_then(|&p| ix(p)) };
    let range_hit =
        |a: usize, wa: usize, b: usize, wb: usize| -> bool { !(a + wa <= b || b + wb <= a) };

    // 1. every physical register is encodable and never a pre-coloured one.
    for t in 0..n {
        let Some(p) = phys_of(t) else {
            continue;
        };
        for j in 0..w_of(t) {
            if p + j >= MAX_REGS {
                return Err(VerifyFailure::PhysAboveBound);
            }
            if fixed.iter().any(|&f| ix(f) == Some(p + j)) {
                return Err(VerifyFailure::OnFixedAbiRegister);
            }
        }
    }

    // 2. block-level use/def plus backward dataflow (independent formulation).
    let mut use_b: Vec<Vec<u8>> = vec![vec![0u8; n]; nb];
    let mut def_b: Vec<Vec<u8>> = vec![vec![0u8; n]; nb];
    let mut lin: Vec<Vec<u8>> = vec![vec![0u8; n]; nb];
    let mut lout: Vec<Vec<u8>> = vec![vec![0u8; n]; nb];
    for bi in 0..nb {
        let mut defined = vec![0u8; n];
        for ins in &prog.blocks[bi].instructions {
            for o in &ins.src {
                let Operand::Temp { id, class } = *o else {
                    continue;
                };
                if class != rc {
                    continue;
                }
                let Some(t) = ix(id) else {
                    // INFALLIBLE: a temp id below the validate ceiling fits usize.
                    continue;
                };
                let t = owner_of(t, width);
                if t < n && defined[t] == 0 {
                    use_b[bi][t] = 1;
                }
            }
            if let Operand::Temp { id, class } = ins.dst {
                if class == rc {
                    if let Some(base) = ix(id) {
                        let w = dst_w(ins.opcode);
                        for k in 0..w {
                            if base + k < n {
                                defined[base + k] = 1;
                                def_b[bi][base + k] = 1;
                            }
                        }
                    }
                }
            }
        }
    }

    // Round cap and the DataflowDiverged guard mirror C++ verify_map
    // (lg1xx_aco_ra.cpp:1048 and 1081). Forcing it needs a pathological CFG,
    // so this variant is a deliberate test gap.
    let mut converged = false;
    for _round in 0..=nb + 2 {
        let mut changed = false;
        let mut bi = nb;
        while bi > 0 {
            bi -= 1;
            let mut ss: Vec<usize> = Vec::new();
            collect_succs(prog, bi, &mut ss);
            let mut lo = vec![0u8; n];
            for &s in &ss {
                for t in 0..n {
                    if lin[s][t] != 0 {
                        lo[t] = 1;
                    }
                }
            }
            let mut li = vec![0u8; n];
            for t in 0..n {
                li[t] = u8::from(use_b[bi][t] != 0 || (lo[t] != 0 && def_b[bi][t] == 0));
            }
            if lo != lout[bi] || li != lin[bi] {
                lout[bi] = lo;
                lin[bi] = li;
                changed = true;
            }
        }
        converged = !changed;
        if converged {
            break;
        }
    }
    if !converged {
        return Err(VerifyFailure::DataflowDiverged);
    }

    // 3. per-instruction interference check.
    let mut bstart = vec![0usize; nb];
    let mut gi = 0usize;
    for bi in 0..nb {
        bstart[bi] = gi;
        gi += prog.blocks[bi].instructions.len();
    }

    let check_pairwise = |live: &[u8]| -> Result<(), VerifyFailure> {
        let mut bases: Vec<usize> = Vec::new();
        for (t, &live_t) in live.iter().enumerate() {
            if live_t != 0 {
                bases.push(owner_of(t, width));
            }
        }
        bases.sort_unstable();
        bases.dedup();
        for i in 0..bases.len() {
            for j in (i + 1)..bases.len() {
                let a = bases[i];
                let b = bases[j];
                if let (Some(pa), Some(pb)) = (phys_of(a), phys_of(b)) {
                    if range_hit(pa, w_of(a), pb, w_of(b)) {
                        return Err(VerifyFailure::SharedRun {
                            a: to_u32(a),
                            b: to_u32(b),
                            phys: to_u32(pa),
                        });
                    }
                }
            }
        }
        Ok(())
    };

    for bi in 0..nb {
        let mut live = lout[bi].clone();
        let blk = &prog.blocks[bi];
        let mut j = blk.instructions.len();
        while j > 0 {
            j -= 1;
            let ins = &blk.instructions[j];
            check_pairwise(&live)?;

            let mut dst_base = NO_IDX;
            let mut dst_w = 1usize;
            if let Operand::Temp { id, class } = ins.dst {
                if class == rc {
                    if let Some(base) = ix(id) {
                        dst_base = owner_of(base, width);
                        dst_w = w_of(dst_base);
                    }
                }
            }
            if dst_base != NO_IDX {
                for (t, &live_t) in live.iter().enumerate() {
                    if live_t == 0 || owner_of(t, width) == dst_base {
                        continue;
                    }
                    let o = owner_of(t, width);
                    if let (Some(pd), Some(po)) = (phys_of(dst_base), phys_of(o)) {
                        if range_hit(pd, dst_w, po, w_of(o)) {
                            return Err(VerifyFailure::DstOverwritesLive {
                                dst: to_u32(dst_base),
                                other: to_u32(o),
                                gi: to_u32(bstart[bi] + j),
                            });
                        }
                    }
                }
                for c in 0..dst_w {
                    if dst_base + c < n {
                        live[dst_base + c] = 0;
                    }
                }
            }
            for o in &ins.src {
                let Operand::Temp { id, class } = *o else {
                    continue;
                };
                if class != rc {
                    continue;
                }
                let Some(t) = ix(id) else {
                    // INFALLIBLE: a temp id below the validate ceiling fits usize.
                    continue;
                };
                let t = owner_of(t, width);
                if t < n {
                    live[t] = 1;
                }
            }
            check_pairwise(&live)?;
        }
    }
    Ok(())
}

/// The linear-scan liveness allocator (production, NIR path): reuses dead
/// temps' registers. Returns the map and peak counts, or [`RaError`] on register
/// exhaustion (spill unsupported). Callers must run [`crate::ir::validate`]
/// first: it caps temp ids so the per-temp tables stay bounded.
///
/// The C++ fast path returns the linear result unchanged when both class peaks
/// fit. Otherwise the CFG-liveness interference-graph colouring fallback runs
/// (default on, ported as always-on) and the caller keeps the smaller peak per
/// class. A malformed CFG, a non-converging dataflow or an uncolorable graph can
/// only lose the optimisation, never correctness, because the linear result is
/// the floor.
///
/// # Errors
///
/// Returns `Err` naming the first overflowing class and, where a scan recorded
/// it, the widest live set, when a peak exceeds `MAX_REGS` after the fallback.
#[expect(
    clippy::similar_names,
    reason = "SGPR and VGPR are parallel register files, the paired sgpr_/vgpr_ locals mirror the C++ two-namespace structure"
)]
#[expect(
    clippy::too_many_lines,
    reason = "faithful port of the cohesive C++ linear-scan allocator, pass 1 fills the per-class tables the scan and fallback consume"
)]
pub fn allocate_registers_liveness(prog: &Program) -> Result<AllocResult, RaError> {
    let mut sgpr_def: Vec<usize> = Vec::new();
    let mut vgpr_def: Vec<usize> = Vec::new();
    let mut sgpr_last: Vec<usize> = Vec::new();
    let mut vgpr_last: Vec<usize> = Vec::new();
    let mut sgpr_width: Vec<usize> = Vec::new();
    let mut vgpr_width: Vec<usize> = Vec::new();
    let mut fixed_sgpr: Vec<usize> = Vec::new();
    let mut fixed_vgpr: Vec<usize> = Vec::new();

    // Pass 1: per-class def-index / last-use-index / width tables, plus the set
    // of pre-coloured FIXED physical registers (hardware ABI inputs).
    let mut idx = 0usize;
    for b in &prog.blocks {
        for ins in &b.instructions {
            match ins.dst {
                Operand::Fixed { phys, class } => {
                    // Reserve the FULL width of a multi-register fixed
                    // destination so the linear scan never reallocates its lanes.
                    let dw = dst_w(ins.opcode);
                    let Some(base) = ix(phys) else {
                        // INFALLIBLE: a u32 phys fits usize on the 64-bit targets.
                        idx += 1;
                        continue;
                    };
                    let list = if class == RegClass::Sgpr {
                        &mut fixed_sgpr
                    } else {
                        &mut fixed_vgpr
                    };
                    for k in 0..dw {
                        list.push(base + k);
                    }
                }
                Operand::Temp { id, class } => {
                    let Some(t) = ix(id) else {
                        // INFALLIBLE: a temp id below the validate ceiling fits usize.
                        idx += 1;
                        continue;
                    };
                    let (def_t, width_t) = if class == RegClass::Sgpr {
                        (&mut sgpr_def, &mut sgpr_width)
                    } else {
                        (&mut vgpr_def, &mut vgpr_width)
                    };
                    grow(def_t, t, NO_IDX);
                    if def_t[t] == NO_IDX {
                        def_t[t] = idx;
                    }
                    grow(width_t, t, 1);
                    width_t[t] = width_t[t].max(dst_w(ins.opcode));
                }
                _ => {}
            }
            for (s, o) in ins.src.iter().enumerate() {
                match *o {
                    Operand::Fixed { phys, class } => {
                        let fw = src_w(ins.opcode, s);
                        let Some(base) = ix(phys) else {
                            // INFALLIBLE: a u32 phys fits usize on the 64-bit targets.
                            continue;
                        };
                        let list = if class == RegClass::Sgpr {
                            &mut fixed_sgpr
                        } else {
                            &mut fixed_vgpr
                        };
                        for k in 0..fw {
                            list.push(base + k);
                        }
                    }
                    Operand::Temp { id, class } => {
                        let Some(t) = ix(id) else {
                            // INFALLIBLE: a temp id below the validate ceiling fits usize.
                            continue;
                        };
                        let sw = src_w(ins.opcode, s);
                        let (last_t, width_t) = if class == RegClass::Sgpr {
                            (&mut sgpr_last, &mut sgpr_width)
                        } else {
                            (&mut vgpr_last, &mut vgpr_width)
                        };
                        grow(last_t, t, NO_IDX);
                        last_t[t] = if last_t[t] == NO_IDX {
                            idx
                        } else {
                            last_t[t].max(idx)
                        };
                        // A VGPR source is always 32-bit, so only an SGPR source
                        // widens a width table. Matches the C++ and the identity
                        // allocator above.
                        if sw > 1 && class == RegClass::Sgpr {
                            grow(width_t, t, 1);
                            width_t[t] = width_t[t].max(sw);
                        }
                    }
                    _ => {}
                }
            }
            idx += 1;
        }
    }

    // B2 P3: CFG-liveness interval extension. A single-block program returns
    // unchanged, so its endpoints are byte-identical to the no-extension form.
    let mut block_last_idx = vec![0usize; prog.blocks.len()];
    {
        let mut k = 0usize;
        for (bi, b) in prog.blocks.iter().enumerate() {
            k += b.instructions.len();
            block_last_idx[bi] = if k > 0 { k - 1 } else { 0 };
        }
    }
    cfg_extend_intervals(prog, true, &block_last_idx, &mut sgpr_last);
    cfg_extend_intervals(prog, false, &block_last_idx, &mut vgpr_last);

    // Pass 2: linear scan per class (fixed regs are pre-coloured).
    let (sgpr_map, sgpr_peak, sgpr_live) =
        scan_class(&sgpr_def, &sgpr_last, &sgpr_width, &fixed_sgpr);
    let (vgpr_map, vgpr_peak, vgpr_live) =
        scan_class(&vgpr_def, &vgpr_last, &vgpr_width, &fixed_vgpr);

    let mut out = AllocResult {
        sgpr: to_u32_vec(&sgpr_map),
        vgpr: to_u32_vec(&vgpr_map),
        num_sgprs: to_u32(sgpr_peak),
        num_vgprs: to_u32(vgpr_peak),
    };

    // Fast path: the historical linear scan fits, return it unchanged.
    if sgpr_peak <= MAX_REGS && vgpr_peak <= MAX_REGS {
        return Ok(out);
    }

    // N1 fallback: recompute the overflowing class(es) from a real CFG liveness
    // and keep the allocation with the smallest peak per class.
    let n_sgpr = sgpr_def.len().max(sgpr_last.len()).max(sgpr_width.len());
    let n_vgpr = vgpr_def.len().max(vgpr_last.len()).max(vgpr_width.len());

    let mut lv_sgpr = Liveness::default();
    let mut lv_vgpr = Liveness::default();
    let have_sgpr = sgpr_peak > MAX_REGS
        && compute_liveness(prog, RegClass::Sgpr, n_sgpr, &sgpr_width, &mut lv_sgpr);
    let have_vgpr = vgpr_peak > MAX_REGS
        && compute_liveness(prog, RegClass::Vgpr, n_vgpr, &vgpr_width, &mut lv_vgpr);

    let mut best_sgpr = sgpr_peak;
    let mut best_vgpr = vgpr_peak;
    let mut best_sgpr_live = sgpr_live.clone();
    let mut best_vgpr_live = vgpr_live.clone();
    let mut best_sgpr_map = sgpr_map.clone();
    let mut best_vgpr_map = vgpr_map.clone();

    // Stage 2: interference-graph colouring over the true live sets. Stage 1
    // (linear rescan over CFG-tightened ends) is intentionally absent: its clamp
    // made the endpoints identical to the linear ones, so it never fired.
    if have_sgpr {
        if let Some((map, pk, live)) =
            color_class(&lv_sgpr, &sgpr_def, &sgpr_last, &sgpr_width, &fixed_sgpr)
        {
            if pk < best_sgpr {
                best_sgpr = pk;
                best_sgpr_live = live;
                best_sgpr_map = map;
            }
        }
    }
    if have_vgpr {
        if let Some((map, pk, live)) =
            color_class(&lv_vgpr, &vgpr_def, &vgpr_last, &vgpr_width, &fixed_vgpr)
        {
            if pk < best_vgpr {
                best_vgpr = pk;
                best_vgpr_live = live;
                best_vgpr_map = map;
            }
        }
    }

    out.sgpr = to_u32_vec(&best_sgpr_map);
    out.vgpr = to_u32_vec(&best_vgpr_map);
    out.num_sgprs = to_u32(best_sgpr);
    out.num_vgprs = to_u32(best_vgpr);

    if best_sgpr <= MAX_REGS && best_vgpr <= MAX_REGS {
        return Ok(out);
    }

    // Still over the ISA bound: fail with the tightest plan known.
    check_overflow(
        out,
        &to_u32_vec(&best_sgpr_live),
        &to_u32_vec(&best_vgpr_live),
    )
}

/// Convert an internal `usize` physical/temp table to the `u32` the
/// [`AllocResult`] carries. Real register numbers are far below `u32::MAX`, so
/// the conversion is infallible. The `unwrap_or` arm is unreachable.
fn to_u32_vec(v: &[usize]) -> Vec<u32> {
    v.iter()
        .map(|&x| {
            // INFALLIBLE: register numbers and temp ids are far below u32::MAX.
            u32::try_from(x).unwrap_or(u32::MAX)
        })
        .collect()
}

/// T-RA-UNDEF-TEMP: zero-initialise every temp that is only read and never
/// written, including the lanes of a wide operand, by inserting
/// `s_mov_b32`/`v_mov_b32` = 0 at the head of block 0. This removes the
/// dependence on a previous shader/wave's residual value. Returns the number of
/// instructions inserted. The C++ gates the call on `LG1XX_RA_UNDEF_TEMP` at the
/// pipeline (default off, zero behaviour), so the function itself is pure and the
/// gating stays with the pipeline. Callers must run [`crate::ir::validate`]
/// first: it caps temp ids so the per-temp info tables stay bounded.
#[must_use]
pub fn init_undef_temps(prog: &mut Program) -> u32 {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct TInfo {
        def: bool,
        /// The C++ field is `use`, a keyword here, so it is `used`.
        used: bool,
        w: usize,
        cls: RegClass,
    }

    let mut info: Vec<TInfo> = Vec::new();
    let default_info = || TInfo {
        def: false,
        used: false,
        w: 1,
        cls: RegClass::Sgpr,
    };

    for b in &prog.blocks {
        for ins in &b.instructions {
            if let Operand::Temp { id, class } = ins.dst {
                let dw = dst_w(ins.opcode);
                if let Some(base) = ix(id) {
                    for k in 0..dw {
                        grow(&mut info, base + k, default_info());
                        info[base + k].def = true;
                        info[base + k].cls = class;
                    }
                }
            }
            for (si, o) in ins.src.iter().enumerate() {
                let Operand::Temp { id, class } = *o else {
                    continue;
                };
                let Some(t) = ix(id) else {
                    // INFALLIBLE: a temp id below the validate ceiling fits usize.
                    continue;
                };
                grow(&mut info, t, default_info());
                info[t].used = true;
                info[t].cls = class;
                info[t].w = info[t].w.max(src_w(ins.opcode, si));
            }
        }
    }

    let mut want = vec![false; info.len()];
    let mut n = 0u32;
    for t in 0..info.len() {
        if !info[t].used || info[t].def {
            continue;
        }
        for k in 0..info[t].w {
            let lane = t + k;
            grow(&mut info, lane, default_info());
            if lane >= want.len() {
                want.resize(lane + 1, false);
            }
            if !want[lane] && !info[lane].def {
                want[lane] = true;
                n += 1;
            }
        }
    }
    if n == 0 || prog.blocks.is_empty() {
        return 0;
    }

    let mut inits: Vec<Instruction> = Vec::new();
    for t in 0..want.len() {
        if !want[t] {
            continue;
        }
        let mut in_item = Instruction::new();
        let cls = if t < info.len() {
            info[t].cls
        } else {
            RegClass::Sgpr
        };
        in_item.opcode = if cls == RegClass::Sgpr {
            Opcode::SMovB32
        } else {
            Opcode::VMovB32
        };
        let id_u32 = to_u32(t);
        in_item.dst = Operand::Temp {
            id: id_u32,
            class: cls,
        };
        in_item.src[0] = Operand::ImmI32(0);
        inits.push(in_item);
    }
    if let Some(block0) = prog.blocks.first_mut() {
        block0.instructions.splice(0..0, inits);
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::Instruction;

    fn temp(id: u32, class: RegClass) -> Operand {
        Operand::Temp { id, class }
    }

    fn fixed(phys: u32, class: RegClass) -> Operand {
        Operand::Fixed { phys, class }
    }

    fn ins(opcode: Opcode, src: [Operand; 4], dst: Operand) -> Instruction {
        Instruction {
            opcode,
            src,
            dst,
            aux: [0; 4],
        }
    }

    const V: RegClass = RegClass::Vgpr;

    // Identity allocator: temp N maps to physical N, and a wide destination
    // widens the peak by its width.
    #[test]
    fn identity_maps_temp_to_phys_and_widens_peak() {
        let mut prog = Program::default();
        let b = prog.add_block();
        // t2 = t0 + t1 (all VGPR, width 1), then a width-4 VGPR load into t3.
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [temp(0, V), temp(1, V), Operand::None, Operand::None],
            temp(2, V),
        ));
        prog.blocks[b].instructions.push(ins(
            Opcode::BufferLoadDwordx4,
            [Operand::None; 4],
            temp(3, V),
        ));
        let r = allocate_registers(&prog).expect("identity allocation fits");
        assert_eq!(r.vgpr, vec![0, 1, 2, 3]);
        // t3 is a width-4 dst at base 3, so the VGPR peak widens to 3 + 4.
        assert_eq!(r.num_vgprs, 7);
        assert_eq!(r.num_sgprs, 0);
        assert!(r.sgpr.is_empty(), "{:?}", r.sgpr);
    }

    // Linear scan: a def-use chain where each temp dies exactly where the next
    // is defined reuses one register for the whole chain.
    #[test]
    fn linear_scan_reuses_a_dead_temp() {
        let mut prog = Program::default();
        let b = prog.add_block();
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [
                Operand::ImmI32(1),
                Operand::ImmI32(2),
                Operand::None,
                Operand::None,
            ],
            temp(0, V),
        ));
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [temp(0, V), Operand::ImmI32(3), Operand::None, Operand::None],
            temp(1, V),
        ));
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [temp(1, V), Operand::ImmI32(4), Operand::None, Operand::None],
            temp(2, V),
        ));
        let r = allocate_registers_liveness(&prog).expect("chain fits");
        // One register serves the whole chain: t0 dies at ins1 where t1 is
        // defined, t1 dies at ins2 where t2 is defined (in-place reuse).
        assert_eq!(r.num_vgprs, 1);
        assert_eq!(r.vgpr, vec![0, 0, 0]);
    }

    // A wide destination binds a consecutive physical run and aliases its
    // component temps onto the lanes of that run.
    #[test]
    fn wide_def_binds_consecutive_run_and_aliases_components() {
        let mut prog = Program::default();
        let b = prog.add_block();
        // buffer_load_dwordx4 writes four VGPRs into the run starting at t0.
        prog.blocks[b].instructions.push(ins(
            Opcode::BufferLoadDwordx4,
            [Operand::None; 4],
            temp(0, V),
        ));
        let r = allocate_registers_liveness(&prog).expect("one run fits");
        // The run is phys 0..3 and the component temps alias onto its lanes.
        assert_eq!(r.vgpr, vec![0, 1, 2, 3]);
        assert_eq!(r.num_vgprs, 4);
    }

    // A component temp that a later instruction reads still aliases onto the
    // wide def's run. This is the case T-RA-WIDE-ALIAS-FIX exists for: the
    // component has no def of its own, so liveness would give it an independent
    // register and a reader would encode a channel the load never wrote.
    #[test]
    fn wide_def_component_read_aliases_onto_the_run() {
        let mut prog = Program::default();
        let b = prog.add_block();
        // buffer_load_dwordx4 writes four VGPRs into the run starting at t0.
        prog.blocks[b].instructions.push(ins(
            Opcode::BufferLoadDwordx4,
            [Operand::None; 4],
            temp(0, V),
        ));
        // A following instruction reads component temp t2, lane 2 of the run.
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [temp(2, V), Operand::ImmI32(0), Operand::None, Operand::None],
            temp(4, V),
        ));
        let r = allocate_registers_liveness(&prog).expect("fits");
        // t2 resolves to the run's lane 2, the channel the load wrote, not to a
        // register of its own.
        assert_eq!(r.vgpr[2], 2);
    }

    // A fixed register floors the peak at max(fixed) + 1 even when no temp
    // reaches it, so the reported register count still covers the ABI input.
    #[test]
    fn fixed_registers_floor_the_peak() {
        let mut prog = Program::default();
        let b = prog.add_block();
        // v5 is a fixed source. The two temps below never reach v5.
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [
                fixed(5, V),
                Operand::ImmI32(0),
                Operand::None,
                Operand::None,
            ],
            temp(0, V),
        ));
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [temp(0, V), Operand::ImmI32(0), Operand::None, Operand::None],
            temp(1, V),
        ));
        let r = allocate_registers_liveness(&prog).expect("fits");
        assert_eq!(r.num_vgprs, 6);
    }

    // A pre-coloured ABI register is never allocated onto. Six temps are
    // simultaneously live so the scan is forced past v5: t0..t4 take v0..v4 and
    // the sixth temp t5 lands on v6. Without the reservation t5 would land on v5.
    #[test]
    fn fixed_registers_are_reserved() {
        let mut prog = Program::default();
        let b = prog.add_block();
        for i in 0..6u32 {
            prog.blocks[b].instructions.push(ins(
                Opcode::VAddF32,
                [
                    fixed(5, V),
                    Operand::ImmI32(0),
                    Operand::None,
                    Operand::None,
                ],
                temp(i, V),
            ));
        }
        // Read t0..t4 back so each stays live while t5 is allocated.
        for i in 0..5u32 {
            prog.blocks[b].instructions.push(ins(
                Opcode::VAddF32,
                [temp(i, V), Operand::ImmI32(0), Operand::None, Operand::None],
                temp(6 + i, V),
            ));
        }
        let r = allocate_registers_liveness(&prog).expect("fits");
        assert_eq!(r.vgpr[5], 6);
    }

    // A single-block program with a self-loop back edge is still a no-op: the
    // nb < 2 guard returns before the back edge can make t0 live out, so the
    // endpoints stay byte-identical to the no-extension form.
    #[test]
    fn cfg_extend_is_a_noop_for_a_single_block() {
        let mut prog = Program::default();
        let b = prog.add_block();
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [temp(0, V), Operand::ImmI32(0), Operand::None, Operand::None],
            temp(1, V),
        ));
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [temp(1, V), Operand::ImmI32(0), Operand::None, Operand::None],
            temp(2, V),
        ));
        // Self-loop back edge so the block has a successor. Without the guard
        // the dataflow marks t0 live out and extends its last use past the block.
        prog.blocks[b].term.kind = Term::Branch;
        prog.blocks[b].term.target = u32::try_from(b).expect("block index fits u32");
        prog.blocks[b].successors = vec![u32::try_from(b).expect("block index fits u32")];
        let mut last = vec![0usize, 1, NO_IDX];
        let before = last.clone();
        cfg_extend_intervals(&prog, false, &[1], &mut last);
        assert_eq!(last, before);
    }

    // cfg_extend_intervals extends a loop-carried temp whose live range leaves
    // a self-looping body block, so the next iteration reads a live value.
    #[test]
    fn cfg_extend_extends_a_loop_carried_temp() {
        let mut prog = Program::default();
        let b0 = prog.add_block();
        let b1 = prog.add_block();
        // Block 0 (preheader): define t0, branch into the body.
        prog.blocks[b0].instructions.push(ins(
            Opcode::VAddF32,
            [
                Operand::ImmI32(0),
                Operand::ImmI32(0),
                Operand::None,
                Operand::None,
            ],
            temp(0, V),
        ));
        prog.blocks[b0].term.kind = Term::Branch;
        prog.blocks[b0].term.target = 1;
        prog.blocks[b0].successors = vec![1];
        // Block 1 (body): use t0 early, then a second instruction, then a
        // self-loop back edge.
        prog.blocks[b1].instructions.push(ins(
            Opcode::VAddF32,
            [temp(0, V), Operand::ImmI32(0), Operand::None, Operand::None],
            temp(1, V),
        ));
        prog.blocks[b1].instructions.push(ins(
            Opcode::VAddF32,
            [
                Operand::ImmI32(0),
                Operand::ImmI32(0),
                Operand::None,
                Operand::None,
            ],
            temp(2, V),
        ));
        prog.blocks[b1].term.kind = Term::Branch;
        prog.blocks[b1].term.target = 1;
        prog.blocks[b1].successors = vec![1];

        // Global instruction indices: block 0 has one (index 0), block 1 has
        // two (indices 1 and 2), so block_last_idx is [0, 2].
        let mut last = vec![NO_IDX; 3];
        last[0] = 1; // t0 is last read at global index 1 (block 1 ins0).
        cfg_extend_intervals(&prog, false, &[0, 2], &mut last);
        // t0 is live out of the self-looping body, so its range extends past the
        // body to index 3. t1 and t2 are not live out, so they stay unchanged.
        assert_eq!(last[0], 3);
        assert_eq!(last[1], NO_IDX);
        assert_eq!(last[2], NO_IDX);
    }

    // The N1 fallback wins a loop-carried hole. The linear scan stretches the
    // carried temp over the whole self-looping body and overflows the bound, but
    // true CFG liveness sees the temp dead across the back edge, so interference
    // colouring fits the clique of 103 pressure temps under the cap.
    #[test]
    fn the_colouring_fallback_wins_a_loop_carried_hole() {
        let mut prog = Program::default();
        let b0 = prog.add_block();
        let b1 = prog.add_block();
        // Block 0 (preheader): define the carried temp t0, branch into the body.
        prog.blocks[b0].instructions.push(ins(
            Opcode::VAddF32,
            [
                Operand::ImmI32(0),
                Operand::ImmI32(0),
                Operand::None,
                Operand::None,
            ],
            temp(0, V),
        ));
        prog.blocks[b0].term.kind = Term::Branch;
        prog.blocks[b0].term.target = 1;
        prog.blocks[b0].successors = vec![1];
        // Block 1 (body): read t0 once at the header, define 103 pressure temps,
        // consume each once, then re-define t0 at the latch and self-loop.
        prog.blocks[b1].instructions.push(ins(
            Opcode::VAddF32,
            [temp(0, V), Operand::ImmI32(0), Operand::None, Operand::None],
            temp(1, V),
        ));
        for i in 0u32..103 {
            prog.blocks[b1].instructions.push(ins(
                Opcode::VAddF32,
                [
                    Operand::ImmI32(0),
                    Operand::ImmI32(0),
                    Operand::None,
                    Operand::None,
                ],
                temp(2 + i, V),
            ));
        }
        for i in 0u32..103 {
            prog.blocks[b1].instructions.push(ins(
                Opcode::VAddF32,
                [
                    temp(2 + i, V),
                    Operand::ImmI32(0),
                    Operand::None,
                    Operand::None,
                ],
                temp(105 + i, V),
            ));
        }
        // Latch: re-define the carried temp from a scratch, then self-loop.
        prog.blocks[b1].instructions.push(ins(
            Opcode::VAddF32,
            [
                Operand::ImmI32(0),
                Operand::ImmI32(0),
                Operand::None,
                Operand::None,
            ],
            temp(208, V),
        ));
        prog.blocks[b1].instructions.push(ins(
            Opcode::VAddF32,
            [
                temp(208, V),
                Operand::ImmI32(0),
                Operand::None,
                Operand::None,
            ],
            temp(0, V),
        ));
        prog.blocks[b1].term.kind = Term::Branch;
        prog.blocks[b1].term.target = 1;
        prog.blocks[b1].successors = vec![1];

        let r = allocate_registers_liveness(&prog)
            .expect("colouring fallback fits the 103-pressure clique");
        // The fallback must land exactly on the cap, not over it.
        assert_eq!(r.num_vgprs, 103, "the fallback peak is the cap");
        assert_eq!(r.num_sgprs, 0);
        // Every temp is a 32-bit result or source, so width is 1.
        let width = vec![1; r.vgpr.len()];
        assert!(
            verify_map(&prog, RegClass::Vgpr, &width, &r.vgpr, &[]).is_ok(),
            "the fallback map must be legal"
        );
    }

    // The dst-clobber edge, exercised in isolation. t0 is a dead dst (defined
    // here, never read) and t1 is live after it, so the edge must keep t0 off
    // t1's register. A synthetic liveness drives color_class directly, because
    // an end-to-end program that overflows the bound forces a 103-temp clique
    // that leaves no free register for a dead dst to collide onto.
    #[test]
    fn color_class_keeps_a_dead_dst_off_a_live_temp() {
        let lv = Liveness {
            n: 2,
            live_before: vec![vec![0]],   // nothing live before ins0
            live_after: vec![vec![0b10]], // t1 live after ins0
            ins_dst: vec![0],             // t0 is the dst at ins0
        };
        let def = vec![0, NO_IDX]; // t0 defined at ins0, t1 not defined here
        let last = vec![NO_IDX, 0]; // t1 referenced, so it gets a node
        let width = vec![1, 1];
        let (phys, _peak, _live) = color_class(&lv, &def, &last, &width, &[]).expect("fits");
        // Without the clobber edge t0 is isolated and lands on register 0, the
        // same register t1 takes, so the two would share it.
        assert_ne!(phys[0], phys[1]);
    }

    // The identity allocator fails with the offending class and peak when the
    // peak exceeds the ISA register bound, and records no live set.
    #[test]
    fn exceeding_the_register_bound_fails() {
        let mut prog = Program::default();
        let b = prog.add_block();
        // Referencing temp 103 makes the identity peak 103 + 1 = 104, over 103.
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [temp(0, V), temp(1, V), Operand::None, Operand::None],
            temp(103, V),
        ));
        let err = allocate_registers(&prog).expect_err("104 VGPRs overflow the bound");
        assert_eq!(err.class, RegClass::Vgpr);
        assert_eq!(err.peak, 104);
        assert!(err.live_at_peak.is_empty(), "{:?}", err.live_at_peak);
    }

    // The liveness allocator rejects a 104-temp simultaneous-live clique, and
    // unlike the identity allocator it carries the widest live set in the error.
    #[test]
    fn liveness_overflow_records_the_live_set() {
        let mut prog = Program::default();
        let b = prog.add_block();
        // Define t0..t103 with immediate sources so no temp is read here, and
        // every def stays live until a later instruction reads it.
        for id in 0..104u32 {
            prog.blocks[b].instructions.push(ins(
                Opcode::VAddF32,
                [
                    Operand::ImmI32(0),
                    Operand::ImmI32(0),
                    Operand::None,
                    Operand::None,
                ],
                temp(id, V),
            ));
        }
        // Read every temp after all the defs. A None destination records no def,
        // so these only push each last-use index to at least 104 and no interval
        // expires before the scan has placed all 104.
        for pair in 0..52u32 {
            prog.blocks[b].instructions.push(ins(
                Opcode::VAddF32,
                [
                    temp(pair * 2, V),
                    temp(pair * 2 + 1, V),
                    Operand::None,
                    Operand::None,
                ],
                Operand::None,
            ));
        }
        let err =
            allocate_registers_liveness(&prog).expect_err("104 live VGPRs overflow the bound");
        assert_eq!(err.class, RegClass::Vgpr);
        assert_eq!(err.peak, 104);
        // The widest live set is the spill-plan candidate list, non-empty here
        // while the identity allocator records none.
        assert!(!err.live_at_peak.is_empty(), "{:?}", err.live_at_peak);
    }

    // A fitting program's liveness-allocated map passes the independent check.
    // The program is a fully-defined def-use chain, so the scan's in-place
    // reuse (each temp dies exactly where the next is defined) is the intended,
    // legal case rather than the live-in-source corner the C++ `end <= start`
    // heuristic also aliases.
    #[test]
    fn liveness_allocator_result_passes_verify_map() {
        let mut prog = Program::default();
        let b = prog.add_block();
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [
                Operand::ImmI32(0),
                Operand::ImmI32(0),
                Operand::None,
                Operand::None,
            ],
            temp(0, V),
        ));
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [temp(0, V), Operand::ImmI32(0), Operand::None, Operand::None],
            temp(1, V),
        ));
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [temp(1, V), Operand::ImmI32(0), Operand::None, Operand::None],
            temp(2, V),
        ));
        let r = allocate_registers_liveness(&prog).expect("fits");
        // Every temp here is a 32-bit result or a 32-bit source, so width is 1.
        let width = vec![1; r.vgpr.len()];
        assert!(verify_map(&prog, RegClass::Vgpr, &width, &r.vgpr, &[]).is_ok());
    }

    // The source-width guard is SGPR-only: a VGPR source never widens the VGPR
    // width table, even for an opcode whose src_width is 2. The C++ widens only
    // SGPR sources. isel never feeds a vector source to a B64 scalar op, so the
    // guard is what stops a 32-bit source from reserving two VGPRs.
    #[test]
    fn a_vgpr_source_never_widens_the_vgpr_width_table() {
        let mut prog = Program::default();
        let b = prog.add_block();
        // t0 is a 32-bit VGPR result.
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [
                Operand::ImmI32(0),
                Operand::ImmI32(0),
                Operand::None,
                Operand::None,
            ],
            temp(0, V),
        ));
        // SMovB64 reads t0 in slot 0, where src_width is 2. t0 is a VGPR, so the
        // width table must stay 1 for it.
        prog.blocks[b].instructions.push(ins(
            Opcode::SMovB64,
            [temp(0, V), Operand::None, Operand::None, Operand::None],
            temp(1, RegClass::Sgpr),
        ));
        let r = allocate_registers_liveness(&prog).expect("fits");
        assert_eq!(
            r.num_vgprs, 1,
            "a VGPR source does not widen the width table"
        );
    }

    // The SGPR source-width rule reserves a 64-bit sbase as a physical SGPR
    // pair. One s_load_dword reads the sbase t1, the highest temp id so its pair
    // is not aliased onto another temp, and writes t0. The SGPR peak is 3 with
    // the widening and 1 without it, which pins the SGPR-only source-width guard
    // end to end through the liveness allocator.
    #[test]
    fn an_sgpr_sbase_source_reserves_a_physical_pair() {
        let mut prog = Program::default();
        let b = prog.add_block();
        prog.blocks[b].instructions.push(ins(
            Opcode::SLoadDword,
            [
                temp(1, RegClass::Sgpr),
                Operand::None,
                Operand::None,
                Operand::None,
            ],
            temp(0, RegClass::Sgpr),
        ));
        let r = allocate_registers_liveness(&prog).expect("fits");
        assert_eq!(r.num_sgprs, 3, "the sbase pair widens the SGPR peak");
    }

    // verify_map rejects two temps live at the same point that share a
    // physical register run.
    #[test]
    fn verify_map_rejects_two_live_temps_on_one_register() {
        let mut prog = Program::default();
        let b = prog.add_block();
        // t1 and t2 are both read at ins0, so they are both live there.
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [temp(1, V), temp(2, V), Operand::None, Operand::None],
            temp(0, V),
        ));
        let width = vec![1, 1, 1];
        // t1 and t2 are both mapped onto register 0, a collision at ins0.
        let phys = vec![1, 0, 0];
        let err = verify_map(&prog, RegClass::Vgpr, &width, &phys, &[]).expect_err("collision");
        assert!(matches!(err, VerifyFailure::SharedRun { .. }));
    }

    // verify_map rejects a temp mapped to a physical register at or above the
    // ISA bound, the first unencodable register number.
    #[test]
    fn verify_map_rejects_a_physical_above_the_isa_bound() {
        let mut prog = Program::default();
        let b = prog.add_block();
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [temp(0, V), temp(1, V), Operand::None, Operand::None],
            temp(2, V),
        ));
        let width = vec![1; 3];
        // t2 is mapped to register 103, the first one the encoder rejects.
        let phys = vec![0, 1, 103];
        let err = verify_map(&prog, RegClass::Vgpr, &width, &phys, &[]).expect_err("above bound");
        assert!(matches!(err, VerifyFailure::PhysAboveBound));
    }

    // verify_map rejects a temp placed on a pre-coloured hardware-ABI register.
    #[test]
    fn verify_map_rejects_a_temp_on_a_fixed_abi_register() {
        let mut prog = Program::default();
        let b = prog.add_block();
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [temp(0, V), temp(1, V), Operand::None, Operand::None],
            temp(2, V),
        ));
        let width = vec![1; 3];
        let phys = vec![0, 1, 5];
        // Register 5 is a pre-coloured ABI register, so t2 may not land on it.
        let fixed = [5];
        let err = verify_map(&prog, RegClass::Vgpr, &width, &phys, &fixed).expect_err("on fixed");
        assert!(matches!(err, VerifyFailure::OnFixedAbiRegister));
    }

    // verify_map rejects a definition that overwrites the register of a temp
    // still live after it. t4 is a dead dst defined at ins0, and t2 is read at
    // ins1, so t2 is live across ins0. Mapping t4 onto t2's register clobbers it.
    #[test]
    fn verify_map_rejects_a_dead_dst_overwriting_a_live_temp() {
        let mut prog = Program::default();
        let b = prog.add_block();
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [temp(0, V), temp(1, V), Operand::None, Operand::None],
            temp(4, V),
        ));
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [temp(2, V), temp(3, V), Operand::None, Operand::None],
            temp(5, V),
        ));
        let width = vec![1; 6];
        // t4 (the dead dst) shares t2's register 0, clobbering it while t2 lives.
        let phys = vec![2, 3, 0, 1, 0, 4];
        let err = verify_map(&prog, RegClass::Vgpr, &width, &phys, &[]).expect_err("clobber");
        assert!(matches!(
            err,
            VerifyFailure::DstOverwritesLive {
                dst: 4,
                other: 2,
                gi: 0
            }
        ));
    }

    // init_undef_temps zero-initialises every read-only temp at the head of
    // block 0 and returns the number inserted.
    #[test]
    fn init_undef_temps_inserts_zero_inits_for_read_only_temps() {
        let mut prog = Program::default();
        let b = prog.add_block();
        // t0 and t2 are only read, t1 is defined.
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [temp(0, V), temp(2, V), Operand::None, Operand::None],
            temp(1, V),
        ));
        let n = init_undef_temps(&mut prog);
        assert_eq!(n, 2);
        assert_eq!(prog.blocks[b].instructions.len(), 3);
        // Inits are ordered by temp id: t0 then t2, both v_mov_b32 = 0.
        let head0 = &prog.blocks[b].instructions[0];
        let head1 = &prog.blocks[b].instructions[1];
        assert_eq!(head0.dst, temp(0, V));
        assert_eq!(head1.dst, temp(2, V));
        assert_eq!(head0.opcode, Opcode::VMovB32);
        assert_eq!(head1.opcode, Opcode::VMovB32);
        assert_eq!(head0.src[0], Operand::ImmI32(0));
        assert_eq!(head1.src[0], Operand::ImmI32(0));
    }

    // init_undef_temps inserts nothing when every read temp is also written.
    #[test]
    fn init_undef_temps_is_a_noop_when_every_read_temp_is_written() {
        let mut prog = Program::default();
        let b = prog.add_block();
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [
                Operand::ImmI32(0),
                Operand::ImmI32(0),
                Operand::None,
                Operand::None,
            ],
            temp(0, V),
        ));
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [temp(0, V), Operand::ImmI32(0), Operand::None, Operand::None],
            temp(1, V),
        ));
        let before_len = prog.blocks[b].instructions.len();
        let n = init_undef_temps(&mut prog);
        assert_eq!(n, 0);
        assert_eq!(prog.blocks[b].instructions.len(), before_len);
    }

    // The C++ has one owner of the register bound, `kMaxRegs`
    // (lg1xx_aco_ra.cpp:60). The port stores it twice because the scan compares
    // usize and AllocResult carries u32, and the no-as-cast rule forbids
    // converting one into the other inline. lg1xx-isa's reg_field rejects
    // n >= 0x67, the same physical cap, but this crate cannot depend on it, so
    // the second assert pins MAX_REGS_U32 to that literal.
    #[test]
    fn the_register_bound_copies_agree() {
        assert_eq!(usize::try_from(MAX_REGS_U32).ok(), Some(MAX_REGS));
        assert_eq!(MAX_REGS_U32, 0x67);
    }
}
