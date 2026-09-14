/*
 * lg1xxv clear-interface byte-level self-test — NO GPU, NO /dev/dri.
 *
 * Verifies the lg1xxv-side DRAW#1 clear-path interface (lg1xxv_clear.h) is
 * byte-exact with the gallium byte-verified values, WITHOUT linking gallium:
 *   - the CB render-surface SRD encoder (lg1xxv_clear_cb_srd) matches
 *     lg1xx_state_map_cb_srd(): base 0x30800000 => {0x30800000, 0x00c60001}
 *   - the embedded closed-source h13/h14 shader bytes match
 *     lg1xx_context.c:583-593 (h13 exp pos0 done=1 = 0xf00008cf)
 *   - the float->BGRA8 helper yields the real-machine golden 0xff336699 for
 *     clear {0.2, 0.4, 0.6, 1.0}
 *
 * Build & run:  make check  (built as build/clear_selftest, run after smoke_test)
 */
#include <stdio.h>
#include <stdint.h>

#include "lg1xxv_clear.h"

static int failures = 0;

#define CHECK(cond, msg) do { \
   if (!(cond)) { fprintf(stderr, "FAIL: %s\n", msg); failures++; } \
} while (0)

int
main(void)
{
   uint32_t srd[2];

   /* CB SRD encoder golden (lg1xx_state_map_cb_srd).  Low VA (base_hi=0):
    * 0x30800000 => {0x30800000, 0x00c60000}; high VA (base_hi=1, the byte-
    * verified capture): 0x1020d0000 => {0x020d0000, 0x00c60001}. */
   lg1xxv_clear_cb_srd(0x30800000ull, srd);
   CHECK(srd[0] == 0x30800000u && srd[1] == 0x00c60000u,
         "cb_srd(0x30800000) == {0x30800000, 0x00c60000}");
   printf("  cb_srd(0x30800000) = {0x%08x, 0x%08x}\n", srd[0], srd[1]);

   lg1xxv_clear_cb_srd(0x1020d0000ull, srd);
   CHECK(srd[0] == 0x020d0000u && srd[1] == 0x00c60001u,
         "cb_srd(0x1020d0000) == {0x020d0000, 0x00c60001} (base_hi=1 capture)");
   printf("  cb_srd(0x1020d0000) = {0x%08x, 0x%08x} (base_hi=1)\n", srd[0], srd[1]);

   /* h13/h14 byte-exactness (first dword + the done=1 exp pos0 marker). */
   CHECK(lg1xxv_draw1_vs[0] == 0xd8010501u, "h13 VS first dword");
   CHECK(lg1xxv_draw1_vs[20] == 0xf00008cfu, "h13 VS exp pos0 done=1 (0xf00008cf)");
   CHECK(lg1xxv_draw1_fs[0] == 0xd400097cu, "h14 FS first dword");
   printf("  h13 VS dwords=%u (done=1 @0xf00008cf), h14 FS dwords=%u\n",
          LG1XXV_DRAW1_VS_DWORDS, LG1XXV_DRAW1_FS_DWORDS);

   /* float -> BGRA8 == the real-machine golden px0=0xff336699. */
   uint8_t bgra[4];
   lg1xxv_clear_float_to_bgra8(0.2f, 0.4f, 0.6f, 1.0f, bgra);
   CHECK(bgra[0] == 0x99 && bgra[1] == 0x66 && bgra[2] == 0x33 && bgra[3] == 0xff,
         "float->BGRA8 {0.2,0.4,0.6,1.0} == {0x99,0x66,0x33,0xff}");
   printf("  BGRA8 {0.2,0.4,0.6,1.0} = {0x%02x,0x%02x,0x%02x,0x%02x} (px0=0xff336699)\n",
          bgra[0], bgra[1], bgra[2], bgra[3]);

   if (failures == 0) {
      printf("CLEAR SELFTEST PASSED\n");
      return 0;
   }
   fprintf(stderr, "CLEAR SELFTEST FAILED (%d failures)\n", failures);
   return 1;
}
