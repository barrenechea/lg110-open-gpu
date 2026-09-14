/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 *
 * lg1xx shader-oracle injection (LG1XX_SHADER_ORACLE=1) — see lg1xx_oracle.h.
 *
 * Why a subprocess: the only offline closed-source compiler on this machine is
 * libloong-gpucomp.so.1 (an LLVM 8.0.1 fork, `namespace loonggpucomp`, renamed
 * LLVM-C API).  dlopen()ing a second LLVM into a Mesa 26.3 process would put two
 * incompatible LLVM/CommandLine/ManagedStatic universes in one address space
 * (symbol interposition on LLVM* names, double initialization of LLVM's static
 * registries, one fatal_error handler for both) — the helper process keeps that
 * universe separate and also lets us kill a hung gpucomp (the fork is known to
 * hang on phi loops in EmitToFile) without taking the GL client down.
 *
 * Protocol v1 (binary-safe, one request per helper spawn):
 *   driver -> helper : "LG1XX-ORACLE-REQ 1 stage=<VS|FS> key=<16 hex>
 *                       nfmts=<n> fmts=<8hex,..> nir=<bytes>\n" + <bytes> raw
 *   helper -> driver : "LG1XX-ORACLE-OK ndw=<n> sha8=<8 hex> source=<str>\n"
 *                       + n*4 raw bytes
 *                      or "LG1XX-ORACLE-ERR msg=<no-space-token>\n"
 *
 * No Mesa/NIR dependency: the caller passes the already-serialized NIR blob
 * (lg1xx_nir_serialize), which keeps this file unit-testable offline.
 */

#include "lg1xx_oracle.h"
#include "lg1xx_shader.h"

#include <errno.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

#ifdef LG1XX_ORACLE_STANDALONE
/* Provided by the standalone unit-test shim (tools/isa/oracle/test_shim.c). */
const char *os_get_option(const char *name);
#else
#include "util/os_misc.h"
#endif

#define ORACLE_DEFAULT_HELPER "tools/isa/oracle/lg1xx_oracle_helper.py"
#define ORACLE_DEFAULT_TIMEOUT_MS 10000
#define ORACLE_MAX_DWORDS (256u * 1024u)     /* 1 MiB .text cap (sanity) */
#define ORACLE_CACHE_MAX 32
#define ORACLE_LINE_MAX 4096

/* ------------------------------------------------------------------ */
/* env gate                                                            */
/* ------------------------------------------------------------------ */

static bool
oracle_env_truthy(const char *v)
{
   return v && v[0] && strcmp(v, "0") != 0;
}

bool
lg1xx_oracle_enabled(void)
{
   return oracle_env_truthy(os_get_option("LG1XX_SHADER_ORACLE"));
}

bool
lg1xx_oracle_strict(void)
{
   return oracle_env_truthy(os_get_option("LG1XX_SHADER_ORACLE_STRICT"));
}

static const char *
oracle_helper_path(void)
{
   const char *p = os_get_option("LG1XX_SHADER_ORACLE_HELPER");

   if (p && p[0])
      return p;
   return ORACLE_DEFAULT_HELPER;
}

static unsigned
oracle_timeout_ms(void)
{
   const char *v = os_get_option("LG1XX_SHADER_ORACLE_TIMEOUT_MS");

   if (v && v[0]) {
      long ms = strtol(v, NULL, 10);

      if (ms > 0 && ms <= 600000)
         return (unsigned)ms;
   }
   return ORACLE_DEFAULT_TIMEOUT_MS;
}

static bool
oracle_verbose(void)
{
   return oracle_env_truthy(os_get_option("LG1XX_SHADER_ORACLE_VERBOSE"));
}

/* ------------------------------------------------------------------ */
/* hashing (shared with the LG1XX_VS_BIN/LG1XX_FS_BIN evidence line)   */
/* ------------------------------------------------------------------ */

static uint64_t
fnv1a64_bytes(uint64_t h, const void *data, size_t size)
{
   const uint8_t *p = (const uint8_t *)data;

   for (size_t i = 0; i < size; i++) {
      h ^= (uint64_t)p[i];
      h *= 1099511628211ull;
   }
   return h;
}

static uint32_t
fnv1a32_bytes(uint32_t h, const void *data, size_t size)
{
   const uint8_t *p = (const uint8_t *)data;

   for (size_t i = 0; i < size; i++) {
      h ^= (uint32_t)p[i];
      h *= 16777619u;
   }
   return h;
}

uint32_t
lg1xx_oracle_sha8(const uint32_t *dw, unsigned ndw)
{
   if (!dw || ndw == 0)
      return 2166136261u;
   /* Hash the dwords' little-endian bytes: identical to the FNV-1a-32 loop the
    * golden-bin override used, so vs.bin -> edb098f1 / fs.bin -> a401b4e3. */
   return fnv1a32_bytes(2166136261u, dw, (size_t)ndw * 4);
}

uint64_t
lg1xx_oracle_key(const char *stage, const uint32_t *fmts, unsigned nfmts,
                 const void *blob, size_t blob_size)
{
   static const char tag[] = "LG1XX-ORACLE";
   uint64_t h = 14695981039346656037ull;   /* FNV-1a-64 basis */
   uint32_t v;
   unsigned i;

   h = fnv1a64_bytes(h, tag, sizeof(tag));          /* includes the NUL */
   h = fnv1a64_bytes(h, stage, strlen(stage));
   v = (uint32_t)nfmts;
   h = fnv1a64_bytes(h, &v, sizeof(v));
   for (i = 0; i < nfmts; i++)
      h = fnv1a64_bytes(h, &fmts[i], sizeof(fmts[i]));
   if (blob && blob_size)
      h = fnv1a64_bytes(h, blob, blob_size);
   return h;
}

/* ------------------------------------------------------------------ */
/* install path shared with the golden-bin override                    */
/* ------------------------------------------------------------------ */

void
lg1xx_shader_code_set(struct lg1xx_shader *sh, const uint32_t *src, unsigned ndw,
                      bool take_ownership)
{
   uint32_t *dst;

   if (!sh || !src || ndw == 0 || ndw > ORACLE_MAX_DWORDS)
      return;

   if (take_ownership) {
      dst = (uint32_t *)src;
   } else {
      dst = (uint32_t *)malloc((size_t)ndw * 4);
      if (!dst)
         return;
      memcpy(dst, src, (size_t)ndw * 4);
   }

   if (sh->code && sh->code_owned)
      free((void *)sh->code);
   sh->code = dst;
   sh->code_owned = true;
   sh->num_dwords = ndw;
   sh->code_size = ndw * 4;
}

/* ------------------------------------------------------------------ */
/* in-process cache (per shader key; avoids one fork per draw)         */
/* ------------------------------------------------------------------ */

struct oracle_cache_entry {
   bool used;
   bool negative;
   uint64_t key;
   uint32_t *dwords;
   unsigned num_dwords;
   uint32_t sha8;
   char source[LG1XX_ORACLE_SOURCE_MAX];
};

static struct oracle_cache_entry oracle_cache[ORACLE_CACHE_MAX];
static unsigned oracle_cache_next;
static unsigned oracle_spawns;

static struct oracle_cache_entry *
oracle_cache_lookup(uint64_t key)
{
   for (unsigned i = 0; i < ORACLE_CACHE_MAX; i++)
      if (oracle_cache[i].used && !oracle_cache[i].negative &&
          oracle_cache[i].key == key)
         return &oracle_cache[i];
   for (unsigned i = 0; i < ORACLE_CACHE_MAX; i++)
      if (oracle_cache[i].used && oracle_cache[i].negative &&
          oracle_cache[i].key == key)
         return &oracle_cache[i];
   return NULL;
}

static void
oracle_cache_insert(uint64_t key, const uint32_t *dw, unsigned ndw,
                    uint32_t sha8, const char *source, bool negative)
{
   struct oracle_cache_entry *e;
   unsigned slot = oracle_cache_next;

   /* Prefer a free slot; otherwise evict round-robin (diagnostic mode: the
    * working set is a handful of shaders). */
   for (unsigned i = 0; i < ORACLE_CACHE_MAX; i++) {
      unsigned s = (oracle_cache_next + i) % ORACLE_CACHE_MAX;

      if (!oracle_cache[s].used) {
         slot = s;
         break;
      }
   }
   e = &oracle_cache[slot];
   free(e->dwords);
   memset(e, 0, sizeof(*e));
   e->used = true;
   e->negative = negative;
   e->key = key;
   e->sha8 = sha8;
   if (source)
      snprintf(e->source, sizeof(e->source), "%s", source);
   if (!negative && dw && ndw) {
      e->dwords = (uint32_t *)malloc((size_t)ndw * 4);
      if (e->dwords) {
         memcpy(e->dwords, dw, (size_t)ndw * 4);
         e->num_dwords = ndw;
      } else {
         e->used = false;
      }
   }
   oracle_cache_next = (slot + 1) % ORACLE_CACHE_MAX;
}

void
lg1xx_oracle_cache_reset(void)
{
   for (unsigned i = 0; i < ORACLE_CACHE_MAX; i++) {
      free(oracle_cache[i].dwords);
      memset(&oracle_cache[i], 0, sizeof(oracle_cache[i]));
   }
   oracle_cache_next = 0;
   oracle_spawns = 0;
}

unsigned
lg1xx_oracle_spawn_count(void)
{
   return oracle_spawns;
}

/* ------------------------------------------------------------------ */
/* pipe plumbing                                                       */
/* ------------------------------------------------------------------ */

static bool
oracle_write_all(int fd, const void *data, size_t size, unsigned timeout_ms)
{
   const uint8_t *p = (const uint8_t *)data;
   size_t off = 0;

   while (off < size) {
      struct pollfd pfd = { .fd = fd, .events = POLLOUT };
      int r = poll(&pfd, 1, (int)timeout_ms);
      ssize_t n;

      if (r <= 0)
         return false;
      n = write(fd, p + off, size - off);
      if (n < 0) {
         if (errno == EINTR || errno == EAGAIN)
            continue;
         return false;
      }
      off += (size_t)n;
   }
   return true;
}

/* Read one '\n'-terminated line (without the newline) into buf. */
static bool
oracle_read_line(int fd, char *buf, size_t cap, unsigned timeout_ms)
{
   size_t off = 0;

   if (cap == 0)
      return false;
   for (;;) {
      struct pollfd pfd = { .fd = fd, .events = POLLIN };
      char c;
      ssize_t n;

      if (poll(&pfd, 1, (int)timeout_ms) <= 0)
         return false;
      n = read(fd, &c, 1);
      if (n < 0) {
         if (errno == EINTR || errno == EAGAIN)
            continue;
         return false;
      }
      if (n == 0)
         return false;              /* EOF before newline */
      if (c == '\n') {
         buf[off] = '\0';
         return true;
      }
      if (off + 1 >= cap)
         return false;
      buf[off++] = c;
   }
}

static bool
oracle_read_all(int fd, void *data, size_t size, unsigned timeout_ms)
{
   uint8_t *p = (uint8_t *)data;
   size_t off = 0;

   while (off < size) {
      struct pollfd pfd = { .fd = fd, .events = POLLIN };
      ssize_t n;

      if (poll(&pfd, 1, (int)timeout_ms) <= 0)
         return false;
      n = read(fd, p + off, size - off);
      if (n < 0) {
         if (errno == EINTR || errno == EAGAIN)
            continue;
         return false;
      }
      if (n == 0)
         return false;
      off += (size_t)n;
   }
   return true;
}

/* ------------------------------------------------------------------ */
/* helper spawn / request / reply                                      */
/* ------------------------------------------------------------------ */

static int
oracle_spawn(const char *helper, int *wfd_out, int *rfd_out)
{
   int req[2], rep[2];
   pid_t pid;

   if (pipe(req) != 0)
      return -1;
   if (pipe(rep) != 0) {
      close(req[0]);
      close(req[1]);
      return -1;
   }

   pid = fork();
   if (pid < 0) {
      close(req[0]);
      close(req[1]);
      close(rep[0]);
      close(rep[1]);
      return -1;
   }

   if (pid == 0) {
      /* child: stdin = request pipe read end, stdout = reply pipe write end.
       * stderr is inherited so helper diagnostics land in the client's log. */
      if (dup2(req[0], STDIN_FILENO) < 0 || dup2(rep[1], STDOUT_FILENO) < 0)
         _exit(127);
      close(req[0]);
      close(req[1]);
      close(rep[0]);
      close(rep[1]);
      /* Prefer the script's own shebang; fall back to `python3 <script>` so the
       * helper needs no +x bit (deployment-friendly). */
      execl(helper, helper, (char *)NULL);
      execlp("python3", "python3", helper, (char *)NULL);
      _exit(127);
   }

   close(req[0]);
   close(rep[1]);
   *wfd_out = req[1];
   *rfd_out = rep[0];
   return (int)pid;
}

static void
oracle_reap(int pid, int wfd, int rfd, bool kill_first)
{
   if (wfd >= 0)
      close(wfd);
   if (rfd >= 0)
      close(rfd);
   if (pid <= 0)
      return;
   if (kill_first)
      kill(pid, SIGKILL);
   while (waitpid(pid, NULL, 0) < 0 && errno == EINTR)
      ;
}

static bool
oracle_token(const char *line, const char *name, const char **value)
{
   size_t nlen = strlen(name);
   const char *p = line;

   while (p && *p) {
      if (strncmp(p, name, nlen) == 0 && p[nlen] == '=') {
         *value = p + nlen + 1;
         return true;
      }
      p = strchr(p, ' ');
      if (p)
         p++;
   }
   return false;
}

static void
oracle_report_failure(const char *stage, uint64_t key, const char *reason,
                      bool strict_abort)
{
   fprintf(stderr,
           "[oracle] ERROR stage=%s key=%016llx reason=%s -> %s\n",
           stage ? stage : "?", (unsigned long long)key,
           reason ? reason : "?", strict_abort ? "aborting (STRICT)" : "falling back to ACO");
   fflush(stderr);
   if (strict_abort)
      abort();
}

bool
lg1xx_oracle_fetch(const char *stage, const uint32_t *fmts, unsigned nfmts,
                   const void *nir_blob, size_t nir_size,
                   struct lg1xx_oracle_code *out)
{
   const char *helper;
   char *req = NULL;
   char line[ORACLE_LINE_MAX];
   char fmts_str[512];
   unsigned timeout_ms;
   uint64_t key;
   struct oracle_cache_entry *hit;
   int pid = -1, wfd = -1, rfd = -1;
   bool ok = false;
   uint32_t *dw = NULL;
   unsigned ndw = 0;
   uint32_t sha8 = 0;
   char source[LG1XX_ORACLE_SOURCE_MAX] = "";

   if (out)
      memset(out, 0, sizeof(*out));
   if (!out || !stage)
      return false;
   if (!lg1xx_oracle_enabled())
      return false;

   key = lg1xx_oracle_key(stage, fmts, nfmts, nir_blob, nir_size);

   hit = oracle_cache_lookup(key);
   if (hit && !hit->negative) {
      dw = (uint32_t *)malloc((size_t)hit->num_dwords * 4);
      if (!dw) {
         oracle_report_failure(stage, key, "oom", lg1xx_oracle_strict());
         return false;
      }
      memcpy(dw, hit->dwords, (size_t)hit->num_dwords * 4);
      out->dwords = dw;
      out->num_dwords = hit->num_dwords;
      out->code_size = hit->num_dwords * 4;
      out->key = key;
      out->sha8 = hit->sha8;
      snprintf(out->source, sizeof(out->source), "%s", hit->source);
      fprintf(stderr,
              "[oracle] %s cache-hit key=%016llx bytes=%u sha8=%08x source=%s\n",
              stage, (unsigned long long)key, out->code_size, out->sha8,
              out->source);
      return true;
   }
   if (hit && hit->negative) {
      if (oracle_verbose())
         fprintf(stderr, "[oracle] %s negative-cache skip key=%016llx\n", stage,
                 (unsigned long long)key);
      return false;
   }

   helper = oracle_helper_path();
   timeout_ms = oracle_timeout_ms();

   /* request header */
   {
      size_t off = 0;

      fmts_str[0] = '\0';
      for (unsigned i = 0; i < nfmts && i < 16 && off + 12 < sizeof(fmts_str); i++)
         off += (size_t)snprintf(fmts_str + off, sizeof(fmts_str) - off,
                                 i ? ",%08x" : "%08x", fmts[i]);
   }
   req = (char *)malloc(ORACLE_LINE_MAX);
   if (!req) {
      oracle_report_failure(stage, key, "oom", lg1xx_oracle_strict());
      return false;
   }
   snprintf(req, ORACLE_LINE_MAX,
            "LG1XX-ORACLE-REQ 1 stage=%s key=%016llx nfmts=%u fmts=%s nir=%zu\n",
            stage, (unsigned long long)key, nfmts, fmts_str, nir_size);

   pid = oracle_spawn(helper, &wfd, &rfd);
   if (pid < 0) {
      free(req);
      oracle_cache_insert(key, NULL, 0, 0, "spawn-failed", true);
      oracle_report_failure(stage, key, "helper spawn failed", lg1xx_oracle_strict());
      return false;
   }
   oracle_spawns++;

   if (!oracle_write_all(wfd, req, strlen(req), timeout_ms) ||
       (nir_size && !oracle_write_all(wfd, nir_blob, nir_size, timeout_ms))) {
      snprintf(source, sizeof(source), "write-timeout");
      goto out;
   }

   if (!oracle_read_line(rfd, line, sizeof(line), timeout_ms)) {
      snprintf(source, sizeof(source), "read-timeout-or-eof");
      goto out;
   }

   if (strncmp(line, "LG1XX-ORACLE-OK", 15) == 0) {
      const char *v_ndw, *v_sha, *v_src;

      if (!oracle_token(line, "ndw", &v_ndw) || !oracle_token(line, "sha8", &v_sha)) {
         snprintf(source, sizeof(source), "bad-ok-line");
         goto out;
      }
      ndw = (unsigned)strtoul(v_ndw, NULL, 10);
      sha8 = (uint32_t)strtoul(v_sha, NULL, 16);
      if (oracle_token(line, "source", &v_src))
         snprintf(source, sizeof(source), "%s", v_src);
      if (ndw == 0 || ndw > ORACLE_MAX_DWORDS) {
         snprintf(source, sizeof(source), "bad-ndw");
         goto out;
      }
      dw = (uint32_t *)malloc((size_t)ndw * 4);
      if (!dw) {
         snprintf(source, sizeof(source), "oom");
         goto out;
      }
      if (!oracle_read_all(rfd, dw, (size_t)ndw * 4, timeout_ms)) {
         snprintf(source, sizeof(source), "payload-timeout");
         goto out;
      }
      ok = true;
   } else if (strncmp(line, "LG1XX-ORACLE-ERR", 16) == 0) {
      const char *v_msg;

      if (oracle_token(line, "msg", &v_msg))
         snprintf(source, sizeof(source), "err:%s", v_msg);
      else
         snprintf(source, sizeof(source), "err");
   } else {
      snprintf(source, sizeof(source), "bad-reply-magic");
   }

out:
   oracle_reap(pid, wfd, rfd, !ok);
   free(req);

   if (!ok) {
      free(dw);
      oracle_cache_insert(key, NULL, 0, 0, source[0] ? source : "helper-failed", true);
      oracle_report_failure(stage, key, source[0] ? source : "helper-failed",
                            lg1xx_oracle_strict());
      return false;
   }

   /* Cross-check: the helper reports the sha8 it computed; a mismatch means the
    * transport mangled the payload -> refuse to inject (never inject silently
    * corrupted bytes). */
   if (lg1xx_oracle_sha8(dw, ndw) != sha8) {
      free(dw);
      oracle_cache_insert(key, NULL, 0, 0, "sha8-mismatch", true);
      oracle_report_failure(stage, key, "sha8 mismatch (payload corruption)",
                            lg1xx_oracle_strict());
      return false;
   }

   oracle_cache_insert(key, dw, ndw, sha8, source, false);

   out->dwords = dw;
   out->num_dwords = ndw;
   out->code_size = ndw * 4;
   out->key = key;
   out->sha8 = sha8;
   snprintf(out->source, sizeof(out->source), "%s", source);

   fprintf(stderr,
           "[oracle] %s fetched key=%016llx bytes=%u sha8=%08x source=%s\n",
           stage, (unsigned long long)key, out->code_size, out->sha8,
           out->source);
   return true;
}

void
lg1xx_oracle_code_release(struct lg1xx_oracle_code *code)
{
   if (!code)
      return;
   free(code->dwords);
   memset(code, 0, sizeof(*code));
}
