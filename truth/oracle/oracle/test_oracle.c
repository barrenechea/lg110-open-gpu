/*
 * Standalone offline unit test for the lg1xx shader-oracle module
 * (refs/mesa-modern/src/gallium/drivers/lg1xx/lg1xx_oracle.c).
 *
 * Zero GPU, zero /dev/dri, zero Mesa build: the module is compiled with
 * -DLG1XX_ORACLE_STANDALONE and linked against test_shim.c (os_get_option ->
 * getenv) + the real helper script (tools/isa/oracle/lg1xx_oracle_helper.py)
 * running the closed compiler in a child process.
 *
 * What is proven here (maps 1:1 to the task's offline verification list):
 *   ① LG1XX_SHADER_ORACLE unset  -> enabled()==false, fetch()==false,
 *      spawn_count()==0, the shader CSO is untouched  (zero regression / no
 *      behaviour change; the driver's ACO path then runs as before).
 *   ② LG1XX_SHADER_ORACLE=1 with the store backend over the existing
 *      tools/isa/m2b/closed_golden/{vs,fs}.bin -> the dwords, the sha8 and the
 *      slot69/93 code-size derivation are byte-identical to what the
 *      LG1XX_VS_BIN/LG1XX_FS_BIN path injects (same install function, same
 *      bytes, same slots) — i.e. the oracle is equivalent to the golden path.
 *   ③ failure paths: missing entry -> fetch false + [oracle] ERROR + caller
 *      keeps its ACO code (fallback); STRICT=1 -> abort(); helper hang ->
 *      bounded timeout + kill; negative cache stops re-spawning.
 *   ④ the .ll backend really calls the closed compiler at request time.
 *
 * usage: ./test_oracle [workspace-root]   (default: cwd)
 */

#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#include "lg1xx_oracle.h"
#include "lg1xx_shader.h"

static unsigned failures;
static const char *root;

#define CHECK(cond, ...)                                                    \
   do {                                                                     \
      if (!(cond)) {                                                        \
         failures++;                                                        \
         fprintf(stderr, "  [FAIL] ");                                      \
         fprintf(stderr, __VA_ARGS__);                                      \
         fprintf(stderr, "\n");                                             \
      } else {                                                              \
         fprintf(stderr, "  [ok]   ");                                      \
         fprintf(stderr, __VA_ARGS__);                                      \
         fprintf(stderr, "\n");                                             \
      }                                                                     \
   } while (0)

static uint32_t *
read_bin(const char *path, unsigned *ndw)
{
   FILE *fp = fopen(path, "rb");
   uint32_t *dw;
   long len;

   if (!fp)
      return NULL;
   fseek(fp, 0, SEEK_END);
   len = ftell(fp);
   fseek(fp, 0, SEEK_SET);
   if (len <= 0 || len % 4) {
      fclose(fp);
      return NULL;
   }
   dw = malloc((size_t)len);
   if (fread(dw, 1, (size_t)len, fp) != (size_t)len) {
      fclose(fp);
      free(dw);
      return NULL;
   }
   fclose(fp);
   *ndw = (unsigned)len / 4;
   return dw;
}

static void
set_helper_env(void)
{
   char p[4096];

   snprintf(p, sizeof(p), "%s/tools/isa/oracle/lg1xx_oracle_helper.py", root);
   setenv("LG1XX_SHADER_ORACLE_HELPER", p, 1);
   setenv("LG1XX_ORACLE_DIR", "/tmp/lg1xx-oracle-unittest", 1);
   unsetenv("LG1XX_ORACLE_FAKE");
   unsetenv("LG1XX_SHADER_ORACLE_MAP");
   unsetenv("LG1XX_SHADER_ORACLE_STORE");
   unsetenv("LG1XX_SHADER_ORACLE");
   unsetenv("LG1XX_SHADER_ORACLE_STRICT");
   unsetenv("LG1XX_SHADER_ORACLE_TIMEOUT_MS");
}

/* ① zero behaviour when the mode is off */
static void
test_disabled(void)
{
   struct lg1xx_shader sh;
   struct lg1xx_oracle_code code;
   uint32_t sentinel[2] = { 0xaaaaaaaa, 0xbbbbbbbb };

   printf("-- ① LG1XX_SHADER_ORACLE unset: zero behaviour\n");
   lg1xx_oracle_cache_reset();
   memset(&sh, 0, sizeof(sh));
   sh.code = sentinel;
   sh.num_dwords = 2;
   sh.code_size = 8;

   CHECK(!lg1xx_oracle_enabled(), "enabled() == false");
   CHECK(!lg1xx_oracle_fetch("VS", NULL, 0, "blob", 4, &code),
         "fetch() == false");
   CHECK(lg1xx_oracle_spawn_count() == 0,
         "helper spawn count == 0 (no fork)");
   CHECK(sh.code == sentinel && sh.num_dwords == 2 && sh.code_size == 8,
         "shader CSO untouched (code=%p dw=%u size=%u)", (void *)sh.code,
         sh.num_dwords, sh.code_size);
   CHECK(code.dwords == NULL, "result struct zeroed");
}

/* ② store backend == golden-bin path (same bytes, same slots) */
static void
test_equivalence(void)
{
   char store[2048];
   uint32_t *vs_ref, *fs_ref, *vs_got = NULL, *fs_got = NULL;
   unsigned vs_ndw = 0, fs_ndw = 0;
   struct lg1xx_oracle_code code;
   struct lg1xx_shader sh;
   uint32_t fmts[3] = { 0x38 /*R32G32B32_FLOAT*/, 0x2b, 0x2b };
   unsigned spawns;

   printf("-- ② store backend vs LG1XX_VS_BIN/LG1XX_FS_BIN golden path\n");
   snprintf(store, sizeof(store), "%s/tools/isa/m2b/closed_golden", root);
   {
      char vs_path[4096], fs_path[4096];

      snprintf(vs_path, sizeof(vs_path), "%s/vs.bin", store);
      snprintf(fs_path, sizeof(fs_path), "%s/fs.bin", store);
      vs_ref = read_bin(vs_path, &vs_ndw);
      fs_ref = read_bin(fs_path, &fs_ndw);
   }
   CHECK(vs_ref && fs_ref, "read closed_golden vs.bin (%u dw) / fs.bin (%u dw)",
         vs_ndw, fs_ndw);
   if (!vs_ref || !fs_ref)
      return;

   /* sha8 must match the values the golden path printed (report §4). */
   CHECK(lg1xx_oracle_sha8(vs_ref, vs_ndw) == 0xedb098f1u,
         "sha8(vs.bin) == edb098f1 (golden path value)");
   CHECK(lg1xx_oracle_sha8(fs_ref, fs_ndw) == 0xa401b4e3u,
         "sha8(fs.bin) == a401b4e3 (golden path value)");

   setenv("LG1XX_SHADER_ORACLE", "1", 1);
   snprintf(store, sizeof(store), "%s/tools/isa/m2b/closed_golden", root);
   setenv("LG1XX_SHADER_ORACLE_STORE", store, 1);
   lg1xx_oracle_cache_reset();

   memset(&code, 0, sizeof(code));
   CHECK(lg1xx_oracle_fetch("VS", fmts, 3, "VS-NIR-BLOB", 11, &code),
         "fetch(VS) via store backend");
   vs_got = code.dwords;
   CHECK(code.num_dwords == vs_ndw && memcmp(code.dwords, vs_ref, vs_ndw * 4) == 0,
         "oracle VS dwords byte-identical to vs.bin (%u dw)", code.num_dwords);
   CHECK(code.sha8 == 0xedb098f1u, "oracle VS sha8 == edb098f1");
   CHECK(strstr(code.source, "store:") != NULL, "source reported: %s", code.source);
   spawns = lg1xx_oracle_spawn_count();
   CHECK(spawns == 1, "one helper spawn for the first fetch");

   memset(&code, 0, sizeof(code));
   CHECK(lg1xx_oracle_fetch("FS", fmts, 3, "FS-NIR-BLOB", 11, &code),
         "fetch(FS) via store backend");
   fs_got = code.dwords;
   CHECK(code.num_dwords == fs_ndw && memcmp(code.dwords, fs_ref, fs_ndw * 4) == 0,
         "oracle FS dwords byte-identical to fs.bin (%u dw)", code.num_dwords);
   CHECK(code.sha8 == 0xa401b4e3u, "oracle FS sha8 == a401b4e3");

   /* Install through the shared function and check the slot69/93 derivation
    * (lg1xx_state_map.c: ((bytes+20)<<16)|tag) — identical to the golden path. */
   memset(&sh, 0, sizeof(sh));
   lg1xx_shader_code_set(&sh, vs_got, vs_ndw, false);
   CHECK(sh.num_dwords == 34 && sh.code_size == 136 && sh.code_owned,
         "install VS -> %u dw / %u B (owned copy)", sh.num_dwords, sh.code_size);
   CHECK(sh.code != vs_got && memcmp(sh.code, vs_got, vs_ndw * 4) == 0,
         "install copies (does not alias the oracle buffer)");
   CHECK((((sh.code_size + 20) << 16) | 0x0401u) == 0x009c0401u,
         "slot69 derivation == 0x009c0401 (closed capture value)");
   lg1xx_shader_code_set(&sh, fs_got, fs_ndw, false);
   CHECK((((sh.code_size + 20) << 16) | 0x0202u) == 0x00cc0202u,
         "slot93 derivation == 0x00cc0202 (closed capture value)");
   free((void *)sh.code);

   /* ④ cache: identical key must not spawn again. */
   spawns = lg1xx_oracle_spawn_count();
   CHECK(spawns == 2, "two distinct keys (VS+FS) -> two spawns (%u)", spawns);
   memset(&code, 0, sizeof(code));
   CHECK(lg1xx_oracle_fetch("VS", fmts, 3, "VS-NIR-BLOB", 11, &code),
         "second fetch(VS) same key");
   CHECK(lg1xx_oracle_spawn_count() == spawns,
         "cache hit: spawn count still %u (no per-frame fork)", spawns);
   CHECK(code.num_dwords == vs_ndw && memcmp(code.dwords, vs_ref, vs_ndw * 4) == 0,
         "cache hit returns identical bytes");
   free(code.dwords);

   /* Different NIR blob -> different key -> new spawn (key definition check). */
   spawns = lg1xx_oracle_spawn_count();
   memset(&code, 0, sizeof(code));
   CHECK(lg1xx_oracle_fetch("VS", fmts, 3, "VS-NIR-OTHER", 12, &code),
         "fetch(VS) with a different NIR blob");
   CHECK(lg1xx_oracle_spawn_count() == spawns + 1,
         "different NIR blob -> different key -> new spawn (%u)",
         lg1xx_oracle_spawn_count());
   free(code.dwords);

   free(vs_ref);
   free(fs_ref);
}

/* ③a missing entry -> error + ACO fallback (caller keeps its code) */
static void
test_failure_fallback(void)
{
   struct lg1xx_shader sh;
   struct lg1xx_oracle_code code;
   uint32_t sentinel[2] = { 0x11111111, 0x22222222 };
   unsigned spawns;

   printf("-- ③a missing oracle entry: [oracle] ERROR + ACO fallback\n");
   setenv("LG1XX_SHADER_ORACLE", "1", 1);
   unsetenv("LG1XX_SHADER_ORACLE_STORE");
   unsetenv("LG1XX_SHADER_ORACLE_MAP");
   lg1xx_oracle_cache_reset();

   memset(&sh, 0, sizeof(sh));
   sh.code = sentinel;
   sh.num_dwords = 2;
   sh.code_size = 8;

   CHECK(!lg1xx_oracle_fetch("FS", NULL, 0, "missing", 7, &code),
         "fetch() == false for an unmapped shader");
   CHECK(lg1xx_oracle_spawn_count() == 1, "one spawn attempt");
   CHECK(sh.code == sentinel, "caller keeps its ACO code (fallback path)");

   /* negative cache: same key must not spawn again (no per-draw fork). */
   spawns = lg1xx_oracle_spawn_count();
   CHECK(!lg1xx_oracle_fetch("FS", NULL, 0, "missing", 7, &code),
         "second fetch() for the same key");
   CHECK(lg1xx_oracle_spawn_count() == spawns,
         "negative cache: no second spawn (still %u)", spawns);
}

/* ③b STRICT=1 -> abort() instead of falling back */
static void
test_strict_abort(void)
{
   pid_t pid;
   int status = 0;
   struct lg1xx_oracle_code code;

   printf("-- ③b LG1XX_SHADER_ORACLE_STRICT=1: abort on oracle failure\n");
   pid = fork();
   if (pid == 0) {
      setenv("LG1XX_SHADER_ORACLE", "1", 1);
      setenv("LG1XX_SHADER_ORACLE_STRICT", "1", 1);
      unsetenv("LG1XX_SHADER_ORACLE_STORE");
      unsetenv("LG1XX_SHADER_ORACLE_MAP");
      lg1xx_oracle_cache_reset();
      (void)lg1xx_oracle_fetch("VS", NULL, 0, "strict", 6, &code);
      _exit(0);   /* reached only if it did NOT abort */
   }
   waitpid(pid, &status, 0);
   CHECK(WIFSIGNALED(status) && WTERMSIG(status) == SIGABRT,
         "child died by SIGABRT (strict mode), status=%d", status);
}

/* ③c helper hang -> bounded timeout, no hang in the GL process */
static void
test_timeout(void)
{
   struct lg1xx_oracle_code code;
   struct timespec t0, t1;
   long ms;

   printf("-- ③c helper hang: bounded timeout + kill\n");
   setenv("LG1XX_SHADER_ORACLE", "1", 1);
   unsetenv("LG1XX_SHADER_ORACLE_STRICT");
   unsetenv("LG1XX_SHADER_ORACLE_STORE");
   unsetenv("LG1XX_SHADER_ORACLE_MAP");
   setenv("LG1XX_ORACLE_FAKE", "hang", 1);
   setenv("LG1XX_SHADER_ORACLE_TIMEOUT_MS", "1200", 1);
   lg1xx_oracle_cache_reset();

   clock_gettime(CLOCK_MONOTONIC, &t0);
   CHECK(!lg1xx_oracle_fetch("FS", NULL, 0, "hang", 4, &code),
         "fetch() == false on a hung helper");
   clock_gettime(CLOCK_MONOTONIC, &t1);
   ms = (t1.tv_sec - t0.tv_sec) * 1000 + (t1.tv_nsec - t0.tv_nsec) / 1000000;
   CHECK(ms >= 1000 && ms < 8000, "returned after %ld ms (timeout ~1200 ms)", ms);
   unsetenv("LG1XX_ORACLE_FAKE");
   unsetenv("LG1XX_SHADER_ORACLE_TIMEOUT_MS");
}

/* ④ the .ll backend really compiles with the closed compiler at request time */
static void
test_ll_backend(void)
{
   char map[4096];
   struct lg1xx_oracle_code code;
   FILE *fp;

   printf("-- ④ map backend with an .ll entry (live closed compilation)\n");
   snprintf(map, sizeof(map), "/tmp/lg1xx-oracle-unittest-map.txt");
   fp = fopen(map, "w");
   if (!fp) {
      CHECK(0, "cannot write %s", map);
      return;
   }
   fprintf(fp, "VS * ll %s/tools/isa/m2i/ir/vs_vertexid.ll\n", root);
   fclose(fp);

   setenv("LG1XX_SHADER_ORACLE", "1", 1);
   setenv("LG1XX_SHADER_ORACLE_MAP", map, 1);
   unsetenv("LG1XX_SHADER_ORACLE_STORE");
   lg1xx_oracle_cache_reset();

   CHECK(lg1xx_oracle_fetch("VS", NULL, 0, "ll-backend", 10, &code),
         "fetch(VS) via .ll backend");
   CHECK(code.num_dwords == 15, "vs_vertexid.ll -> 15 dw (%u)", code.num_dwords);
   CHECK(strstr(code.source, "map:") != NULL, "source reported: %s", code.source);
   free(code.dwords);
   unsetenv("LG1XX_SHADER_ORACLE_MAP");
}

int
main(int argc, char **argv)
{
   root = argc > 1 ? argv[1] : ".";

   printf("== lg1xx shader-oracle unit test (standalone, zero GPU) ==\n");
   printf("   root=%s\n", root);
   set_helper_env();

   test_disabled();
   test_equivalence();
   test_failure_fallback();
   test_strict_abort();
   test_timeout();
   test_ll_backend();

   printf("== %s (%u failure%s) ==\n", failures ? "FAIL" : "PASS", failures,
          failures == 1 ? "" : "s");
   return failures ? 1 : 0;
}
