/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 *
 * Standalone GPU virtual-address manager for the loonggpu (gsgpu) winsys.
 * Replaces the M0b bump allocator (lg1xx_winsys.c::lg1xx_winsys_va_alloc)
 * with a real interval manager: 16 KiB alignment, high-window VA allocation,
 * kernel VA-hole avoidance, fixed-VA reservation, and free/reuse.
 *
 * Pure C with no gallium/winsys/mesa dependency (header only needs
 * <stdint.h>), so it can be unit-tested standalone (see tools/isa/c3/).
 * Modeled on libdrm-gsgpu's gsgpu_vamgr.c (a port of amdgpu_vamgr.c),
 * simplified to a single ordered free-interval list.
 *
 * VA layout (DEV_INFO, see docs/M0b准备报告.md §41 / libdrm-gsgpu调研.md §4):
 *
 *     low  window : [virtual_address_offset, virtual_address_max)
 *                   = [0x100000, 0xfffff00000)             (~1 TiB, general)
 *     high window : [high_va_offset, high_va_offset + high_size)
 *                   = [0x100000000, 0x200000000)           (4 GiB, base_hi=1)
 *
 * The ALLOCATABLE space is the high window only: the CP fetches the IB and
 * the shader/descriptor tables only from base_hi=1 VAs, so every GEM BO VA
 * the driver assigns lives in [high_va_offset, high_va_max) and the closed
 * source never allocates above it. The low window is kept purely as the
 * kernel's general VA range: it provides the 1 MiB floor (base) and the
 * virtual_address_max ceiling that clamps the high window. The kernel VA hole
 * [0x8000000000000000, 0xffff800000000000) (loonggpu_vm.h) lies far above and
 * is refused outright by reserve()/alloc().
 *
 * §75 hard constraint: the VA mapping size of the ring BO (the IB chunk
 * target) must be >= 64 KiB — 16 KiB maps black, 32 KiB occasionally drops
 * frames, 64 KiB stable; the closed source uses 192 KiB (0x30000). alloc()/
 * reserve() round sizes up to `align`, so an LG1XX_RING_SIZE of 196608
 * (0x30000) maps to a full 192 KiB VA range.
 */

#ifndef LG1XX_VAMGR_H
#define LG1XX_VAMGR_H

#include <stdint.h>

struct lg1xx_vamgr;

/*
 * Initialize a VA manager.
 *
 *   base           : low-window base (virtual_address_offset, e.g. 0x100000).
 *                    Validation floor only — the manager never allocates
 *                    below it (it is the 1 MiB reserved region).
 *   size           : low-window size (virtual_address_max - base,
 *                    e.g. 0xfffef00000). Validation ceiling only — the high
 *                    window is clamped to base + size.
 *   align          : allocation alignment (virtual_address_alignment, 16384).
 *                    Must be a power of two (16 KiB = 0x4000).
 *   high_va_offset : high-window base (high_va_offset, e.g. 0x100000000).
 *                    This is the ALLOCATABLE window; it extends to the next
 *                    4 GiB boundary, (high_va_offset & ~0xffffffff) +
 *                    0x100000000 (gsgpu vamgr_high_32), matching the DEV_INFO
 *                    high_va_max (0x200000000 on LG110).
 *
 * Returns NULL on invalid parameters (non-power-of-two align, size overflow,
 * high window below the low base or clamped empty) or OOM.
 */
struct lg1xx_vamgr *lg1xx_vamgr_init(uint64_t base, uint64_t size,
                                     uint64_t align, uint64_t high_va_offset);

/*
 * Allocate a VA range of `size` bytes (rounded up to `align`) from the high
 * window [high_va_offset, high_va_max). Returns the 16 KiB-aligned base VA,
 * or 0 if the high window is exhausted.
 */
uint64_t lg1xx_vamgr_alloc(struct lg1xx_vamgr *mgr, uint64_t size);

/*
 * Reserve the fixed VA range [va, va + size) (rounded up to `align`). Used for
 * the ring BO (192 KiB = 0x30000, §75) and the 0x1050xxxx fixed-VA family
 * (VS/FS/VBO/CB/IB). Returns va on success, or 0 if va is not `align`-aligned,
 * out of bounds, overlaps an existing range, or falls in the VA hole.
 */
uint64_t lg1xx_vamgr_reserve(struct lg1xx_vamgr *mgr, uint64_t va,
                             uint64_t size);

/*
 * Release a range previously returned by alloc()/reserve(). `va` must be the
 * exact base returned. Returns 1 if freed, 0 if `va` was not a live
 * allocation base.
 */
int lg1xx_vamgr_free(struct lg1xx_vamgr *mgr, uint64_t va);

/* Free all storage. */
void lg1xx_vamgr_destroy(struct lg1xx_vamgr *mgr);

/* Debug: number of live (allocated/reserved) intervals. */
unsigned lg1xx_vamgr_live_count(const struct lg1xx_vamgr *mgr);

#endif /* LG1XX_VAMGR_H */
