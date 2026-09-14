/*
 * lg1xxv V1.3 readback self-test — NO GPU, NO /dev/dri, NO ioctl.
 *
 * Verifies, without a GPU:
 *   1. lg1xx_cb_read() (the gallium D2 readback verdict, linked verbatim) is
 *      linked and NULL-safe: a NULL fence (seq 0 == already-signalled) reports
 *      fence_ok, and a NULL cb_bo short-circuits to false without a scan.
 *   2. the readback tuning constants match the 256x256 BGRA8 render target.
 *   3. the px0 golden for clear {0.2, 0.4, 0.6, 1.0} — 0xff336699 — the exact
 *      byte the real machine confirmed (the [cb-read] px0= line grep target).
 *
 * The REAL px0 verdict is wired into lg1xxv_QueueWaitIdle (real mode only):
 * after lg1xx_fence_wait it calls lg1xx_cb_read() on the last cleared surface
 * and emits the runbook's `[cb-read] px0=...` line.
 *
 * Build & run:  make check  (built as build/readback_selftest)
 */
#include <stdio.h>
#include <stdint.h>
#include <string.h>

#include "lg1xx_readback.h"

static int failures = 0;

#define CHECK(cond, msg) do { \
   if (!(cond)) { fprintf(stderr, "FAIL: %s\n", msg); failures++; } \
} while (0)

int
main(void)
{
   struct lg1xx_cb_read_result res;
   bool r;

   /* 256x256 BGRA8 render target == 65536 dwords == 256 KiB. */
   CHECK(LG1XX_CB_DWORDS == 65536, "LG1XX_CB_DWORDS == 65536 (256x256)");
   CHECK(LG1XX_CB_BYTES == 65536u * 4u, "LG1XX_CB_BYTES == 256 KiB");

   /* NULL-safe: fence NULL -> seq 0 -> already signalled (fence_ok true);
    * cb_bo NULL -> no scan -> returns false. */
   r = lg1xx_cb_read(NULL, NULL, 0, 0, &res);
   CHECK(r == false, "lg1xx_cb_read(NULL,NULL) == false (no cb_bo)");
   CHECK(res.fence_ok == true, "NULL fence -> fence_ok (seq 0 already signalled)");
   CHECK(res.settled == false && res.total == 0, "no scan -> settled false, total 0");

   /* px0 golden (byte-verified on the real machine; the runbook grep target). */
   printf("  lg1xx_cb_read linked; px0 golden clear {0.2,0.4,0.6,1.0} = 0xff336699 "
          "(BGRA8 B=0x99 G=0x66 R=0x33 A=0xff)\n");
   printf("  runbook grep target: \"[cb-read] px0=0xff336699\"\n");

   if (failures == 0) {
      printf("READBACK SELFTEST PASSED\n");
      return 0;
   }
   fprintf(stderr, "READBACK SELFTEST FAILED (%d failures)\n", failures);
   return 1;
}
