/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 *
 * Standalone GPU virtual-address manager (see lg1xx_vamgr.h).
 *
 * Data structure: a singly-linked list of free intervals (sorted by base) and
 * a singly-linked list of allocated intervals (also sorted by base, used only
 * so free(va) can recover the size of the range to release). The VA hole is
 * never inserted into either list: it is simply outside the managed window
 * and refused by an explicit guard. Complexity is O(n) per operation with n
 * = number of live intervals; n is tiny for a winsys (a few dozen BOs), so a
 * sorted list is simpler and faster than a full interval tree here.
 *
 * Allocatable space is the HIGH window only ([high_va_offset, high_va_max)),
 * because the LG110 CP fetches the IB and descriptors only from base_hi=1 VAs
 * (docs/M0b准备报告.md §40/§75). The low window is the kernel's general VA
 * range and is used solely as the ceiling clamp (virtual_address_max), never
 * as an allocation pool.
 */

#include <stdint.h>
#include <stdlib.h>

#include "lg1xx_vamgr.h"

/* Kernel VA hole (loonggpu_vm.h:48-49): [0x8000_0000_0000_0000,
 * 0xffff_8000_0000_0000). Addresses are 48-bit; this is the sign-extension
 * region that GEM_VA rejects. It is ~1e18 bytes above our window, but we
 * guard it explicitly so the manager can never hand it out. */
#define LG1XX_VA_HOLE_START 0x8000000000000000ull
#define LG1XX_VA_HOLE_END   0xffff800000000000ull

/* A single interval [start, end). */
struct lg1xx_vamgr_node {
   uint64_t start;
   uint64_t end;      /* exclusive */
   struct lg1xx_vamgr_node *next;
};

struct lg1xx_vamgr {
   uint64_t high_base;    /* allocatable window: [high_base, high_end) */
   uint64_t high_end;
   uint64_t align;
   struct lg1xx_vamgr_node *free_head;   /* sorted free intervals */
   struct lg1xx_vamgr_node *alloc_head;  /* sorted allocated intervals */
   unsigned live;                         /* live allocated intervals */
};

/* align_up requires `a` to be a non-zero power of two (checked in init). */
static uint64_t
align_up(uint64_t v, uint64_t a)
{
   return (v + a - 1) & ~(a - 1);
}

/* Does [start, end) touch the kernel VA hole? */
static int
range_in_hole(uint64_t start, uint64_t end)
{
   return start < LG1XX_VA_HOLE_END && end > LG1XX_VA_HOLE_START;
}

static struct lg1xx_vamgr_node *
node_new(uint64_t start, uint64_t end)
{
   struct lg1xx_vamgr_node *n = calloc(1, sizeof(*n));

   if (n) {
      n->start = start;
      n->end = end;
   }
   return n;
}

/* Insert [start, end) into the sorted free list, merging with adjacent
 * intervals so the list stays canonical (no two free intervals touch). */
static void
free_list_insert(struct lg1xx_vamgr *mgr, uint64_t start, uint64_t end)
{
   struct lg1xx_vamgr_node *prev = NULL;
   struct lg1xx_vamgr_node *cur = mgr->free_head;
   struct lg1xx_vamgr_node *new;

   if (start >= end)
      return;

   /* Find the insertion point: cur = first node with cur->start >= start,
    * prev = the node immediately before it. */
   while (cur && cur->start < start) {
      prev = cur;
      cur = cur->next;
   }

   /* Merge with the predecessor (ends exactly at `start`). */
   if (prev && prev->end == start) {
      prev->end = end;
      /* Possibly also merge with `cur` (cur->start == end). */
      if (cur && cur->start == prev->end) {
         prev->end = cur->end;
         prev->next = cur->next;
         free(cur);
      }
      return;
   }

   /* Merge with the successor (starts exactly at `end`). */
   if (cur && cur->start == end) {
      cur->start = start;
      return;
   }

   /* No merge: insert a fresh node between prev and cur. */
   new = node_new(start, end);
   if (!new)
      return; /* OOM: lose the range (acceptable in this debug module) */
   new->next = cur;
   if (prev)
      prev->next = new;
   else
      mgr->free_head = new;
}

/* Insert an already-built node into the sorted allocated list. */
static void
alloc_list_insert_node(struct lg1xx_vamgr *mgr, struct lg1xx_vamgr_node *n)
{
   struct lg1xx_vamgr_node **pp = &mgr->alloc_head;

   while (*pp && (*pp)->start < n->start)
      pp = &(*pp)->next;
   n->next = *pp;
   *pp = n;
}

/* Remove (and free) a node from the sorted allocated list. */
static void
alloc_list_remove(struct lg1xx_vamgr *mgr, struct lg1xx_vamgr_node *n)
{
   struct lg1xx_vamgr_node **pp = &mgr->alloc_head;

   while (*pp && *pp != n)
      pp = &(*pp)->next;
   if (*pp == n) {
      *pp = n->next;
      free(n);
   }
}

/* Carve [start, start+size) out of the free interval `fn`. `start` must be
 * aligned and the range must lie fully inside [fn->start, fn->end). Returns
 * start, or 0 on OOM. */
static uint64_t
carve(struct lg1xx_vamgr *mgr, struct lg1xx_vamgr_node *fn,
      uint64_t start, uint64_t size)
{
   uint64_t fn_start = fn->start;
   uint64_t fn_end = fn->end;
   struct lg1xx_vamgr_node *n = node_new(start, start + size);

   if (!n)
      return 0;

   /* Unlink fn from the free list (we re-insert its leftover pieces). */
   {
      struct lg1xx_vamgr_node **pp = &mgr->free_head;
      while (*pp && *pp != fn)
         pp = &(*pp)->next;
      if (*pp == fn)
         *pp = fn->next;
      free(fn);
   }

   if (fn_start < start)
      free_list_insert(mgr, fn_start, start);
   if (start + size < fn_end)
      free_list_insert(mgr, start + size, fn_end);

   alloc_list_insert_node(mgr, n);
   mgr->live++;
   return start;
}

/* Find the first free interval that can hold `size` aligned bytes. */
static struct lg1xx_vamgr_node *
find_free(struct lg1xx_vamgr *mgr, uint64_t size, uint64_t *aligned_out)
{
   struct lg1xx_vamgr_node *n;

   for (n = mgr->free_head; n; n = n->next) {
      uint64_t aligned = align_up(n->start, mgr->align);

      if (aligned + size <= n->end) {
         *aligned_out = aligned;
         return n;
      }
   }
   return NULL;
}

struct lg1xx_vamgr *
lg1xx_vamgr_init(uint64_t base, uint64_t size, uint64_t align,
                 uint64_t high_va_offset)
{
   struct lg1xx_vamgr *mgr;
   uint64_t low_end, high_end;

   if (!align)
      align = 16384;
   if (align & (align - 1))
      return NULL; /* non-power-of-two alignment unsupported */

   low_end = base + size;
   if (low_end < base)
      return NULL; /* overflow */

   /* High window extends to the next 4 GiB boundary (gsgpu vamgr_high_32). */
   high_end = (high_va_offset & ~0xffffffffull) + 0x100000000ull;
   if (high_end <= high_va_offset)
      return NULL;

   /* The high window must sit inside the kernel's general VA range: at/above
    * the low base (i.e. above the 1 MiB reserved region) and clamped to the
    * low ceiling (virtual_address_max). On LG110 the 4 GiB high window is
    * fully within [0x100000, 0xfffff00000), so high_end is unchanged. */
   if (high_va_offset < base)
      return NULL;
   if (high_end > low_end)
      high_end = low_end;
   if (high_end <= high_va_offset)
      return NULL; /* no usable high window */

   mgr = calloc(1, sizeof(*mgr));
   if (!mgr)
      return NULL;

   mgr->high_base = high_va_offset;
   mgr->high_end = high_end;
   mgr->align = align;

   free_list_insert(mgr, high_va_offset, high_end);

   return mgr;
}

uint64_t
lg1xx_vamgr_alloc(struct lg1xx_vamgr *mgr, uint64_t size)
{
   struct lg1xx_vamgr_node *fn;
   uint64_t aligned = 0;

   if (!mgr || !size)
      return 0;

   size = align_up(size, mgr->align);
   if (!size)
      return 0;

   fn = find_free(mgr, size, &aligned);
   if (!fn)
      return 0;

   return carve(mgr, fn, aligned, size);
}

uint64_t
lg1xx_vamgr_reserve(struct lg1xx_vamgr *mgr, uint64_t va, uint64_t size)
{
   struct lg1xx_vamgr_node *fn;
   uint64_t end;

   if (!mgr || !size)
      return 0;
   if (va % mgr->align)
      return 0;

   size = align_up(size, mgr->align);
   if (!size)
      return 0;

   end = va + size;
   if (end < va)
      return 0; /* overflow */

   /* Never hand out a range touching the kernel VA hole. */
   if (range_in_hole(va, end))
      return 0;

   /* The range must lie entirely inside one free interval. Since the free
    * list only covers the high window, this also rejects anything below
    * high_base, above high_end, or in the VA hole. */
   for (fn = mgr->free_head; fn; fn = fn->next) {
      if (va >= fn->start && end <= fn->end)
         return carve(mgr, fn, va, size);
   }
   return 0;
}

int
lg1xx_vamgr_free(struct lg1xx_vamgr *mgr, uint64_t va)
{
   struct lg1xx_vamgr_node *n;

   if (!mgr || !va)
      return 0;

   for (n = mgr->alloc_head; n; n = n->next) {
      if (n->start == va) {
         uint64_t start = n->start;
         uint64_t end = n->end;
         alloc_list_remove(mgr, n);
         free_list_insert(mgr, start, end);
         mgr->live--;
         return 1;
      }
   }
   return 0;
}

void
lg1xx_vamgr_destroy(struct lg1xx_vamgr *mgr)
{
   struct lg1xx_vamgr_node *n, *next;

   if (!mgr)
      return;

   for (n = mgr->free_head; n; n = next) {
      next = n->next;
      free(n);
   }
   for (n = mgr->alloc_head; n; n = next) {
      next = n->next;
      free(n);
   }
   free(mgr);
}

unsigned
lg1xx_vamgr_live_count(const struct lg1xx_vamgr *mgr)
{
   return mgr ? mgr->live : 0;
}
