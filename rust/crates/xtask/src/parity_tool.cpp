/*
 * The parity corpus tool: the C++ half of the gate and the seed capture.
 *
 *   parity_tool capture <outdir>
 *       Build each seed fixture as a minimal hand-built NIR shader, serialize
 *       it with nir_serialize (the lg1xx_nir_serialize form, strip=false,
 *       lg1xx_compiler.c:992) and write <name>.nirbin to outdir.
 *
 *   parity_tool <blob> [attr-src-formats-hex-csv]
 *       The default mode. Deserialize the blob with zeroed options (the
 *       lg1xx_nir_load form, lg1xx_compiler.c:1020 to :1069), compile it
 *       through the C++ ACO compiler (lg1xx_aco_compile_nir) and print the
 *       dwords and the register counts, one line each, for the xtask to diff
 *       against the Rust half.
 *
 * The seed fixtures mirror the p4 test shapes: one entrypoint function, one
 * empty block. Every exec_list the serializer walks is initialized because
 * exec_list_length and the foreach walks dereference the sentinels, and
 * impl->structured is set because the ACO isel walks blocks through
 * nir_block_cf_tree_next (nir.c:1958), which asserts it. Real driver shaders
 * are structured (nir_function_impl_create_bare, nir.c:679).
 *
 * The minimal shapes do not pass nir_validate_shader (no subgroup size, no
 * jump terminator, no end_block index), and nir_deserialize validates and
 * aborts on failure (nir_serialize.c:2391), so the xtask sets
 * NIR_DEBUG=novalidate for both halves. Validation is read-only, so the
 * deserialized graph and the dwords are unchanged.
 */
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <vector>

#include "compiler/nir/nir.h"
#include "compiler/nir/nir_serialize.h"
#include "lg1xx_aco/lg1xx_aco_pipeline.h"

struct Fixture {
   const char *name;
   mesa_shader_stage stage;
};

/* The seed fixtures, the same names the xtask manifest lists. A test pins the
 * two lists agree. */
static const Fixture FIXTURES[] = {
   { "p4-trivial-vs", MESA_SHADER_VERTEX },
   { "p4-trivial-fs", MESA_SHADER_FRAGMENT },
};

static struct nir_shader *make_trivial_shader(mesa_shader_stage stage)
{
   struct nir_shader *s = (struct nir_shader *)calloc(1, sizeof(*s));
   s->info.stage = stage;
   exec_list_make_empty(&s->variables);

   struct nir_function *f = (struct nir_function *)calloc(1, sizeof(*f));
   f->is_entrypoint = true;

   struct nir_function_impl *impl =
       (struct nir_function_impl *)calloc(1, sizeof(*impl));
   impl->cf_node.type = nir_cf_node_function;
   f->impl = impl;
   impl->function = f;

   exec_list_make_empty(&s->functions);
   exec_list_push_tail(&s->functions, &f->node);

   exec_list_make_empty(&impl->body);
   struct nir_block *b = (struct nir_block *)calloc(1, sizeof(*b));
   b->cf_node.type = nir_cf_node_block;
   b->cf_node.parent = &impl->cf_node;
   exec_list_make_empty(&b->instr_list);
   exec_list_push_tail(&impl->body, &b->cf_node.node);

   exec_list_make_empty(&impl->locals);
   impl->structured = true;
   return s;
}

static int write_blob(const struct nir_shader *nir, const char *path)
{
   struct blob b;
   blob_init(&b);
   nir_serialize(&b, nir, false /* strip: keep variables for replay */);
   void *buf = NULL;
   size_t size = 0;
   blob_finish_get_buffer(&b, &buf, &size);
   FILE *fp = fopen(path, "wb");
   if (!fp) {
      free(buf);
      return -1;
   }
   if (size != 0 && fwrite(buf, 1, size, fp) != size) {
      fclose(fp);
      free(buf);
      return -1;
   }
   fclose(fp);
   free(buf);
   return 0;
}

static int run_capture(const char *outdir)
{
   for (const Fixture &fx : FIXTURES) {
      char path[512];
      snprintf(path, sizeof(path), "%s/%s.nirbin", outdir, fx.name);
      struct nir_shader *nir = make_trivial_shader(fx.stage);
      if (write_blob(nir, path) != 0) {
         fprintf(stderr, "capture: cannot write %s\n", path);
         return 1;
      }
      printf("captured %s\n", fx.name);
   }
   return 0;
}

/* Parses the attr_src_formats spec the xtask renders (comma-separated
 * lowercase hex, no whitespace). Mirrors the Rust replay parse_formats
 * (parity/src/lib.rs): split on ',', trim, strip an optional 0x or 0X
 * prefix, parse base 16, skip an empty token, reject a non-hex or
 * overflowing one. No cap on the entry count. */
static bool parse_formats(const char *spec, std::vector<uint32_t> &formats)
{
   const char *p = spec;
   for (;;) {
      const char *comma = strchr(p, ',');
      size_t len = comma ? (size_t)(comma - p) : strlen(p);
      while (len > 0 && (*p == ' ' || *p == '\t')) {
         ++p;
         --len;
      }
      while (len > 0 && (p[len - 1] == ' ' || p[len - 1] == '\t'))
         --len;
      if (len > 0) {
         const char *digits = p;
         size_t dlen = len;
         if (dlen >= 2 && digits[0] == '0' &&
             (digits[1] == 'x' || digits[1] == 'X')) {
            digits += 2;
            dlen -= 2;
         }
         if (dlen == 0)
            return false;
         char *end = nullptr;
         unsigned long value = strtoul(digits, &end, 16);
         if (end != digits + dlen || value > 0xFFFFFFFFul)
            return false;
         formats.push_back((uint32_t)value);
      }
      if (!comma)
         break;
      p = comma + 1;
   }
   return true;
}

static int run_replay(const char *blob_path, const char *formats)
{
   FILE *fp = fopen(blob_path, "rb");
   if (!fp) {
      fprintf(stderr, "replay: cannot open %s\n", blob_path);
      return 1;
   }
   if (fseek(fp, 0, SEEK_END) != 0) {
      fclose(fp);
      return 1;
   }
   long len = ftell(fp);
   if (len < 0) {
      fclose(fp);
      return 1;
   }
   if (fseek(fp, 0, SEEK_SET) != 0) {
      fclose(fp);
      return 1;
   }
   uint8_t *data = (uint8_t *)malloc((size_t)len);
   if (!data) {
      fclose(fp);
      return 1;
   }
   if (len != 0 && fread(data, 1, (size_t)len, fp) != (size_t)len) {
      fclose(fp);
      free(data);
      return 1;
   }
   fclose(fp);

   static const nir_shader_compiler_options replay_options = { 0 };
   struct blob_reader reader;
   blob_reader_init(&reader, data, (size_t)len);
   struct nir_shader *nir = nir_deserialize(NULL, &replay_options, &reader);
   if (!nir) {
      fprintf(stderr, "replay: nir_deserialize failed on %s\n", blob_path);
      free(data);
      return 1;
   }

   std::vector<uint32_t> attr_formats;
   if (formats && formats[0] && !parse_formats(formats, attr_formats)) {
      fprintf(stderr, "replay: bad attr_src_formats %s\n", formats);
      free(data);
      return 1;
   }

   uint32_t *code = NULL;
   unsigned nd = 0, ns = 0, nv = 0, ss = 0;
   bool ok = lg1xx_aco_compile_nir(nir, &code, &nd, &ns, &nv, &ss,
                                   attr_formats.data(),
                                   (unsigned)attr_formats.size());
   if (!ok) {
      fprintf(stderr, "replay: compile failed\n");
      free(data);
      return 1;
   }
   printf("words %u", nd);
   for (unsigned i = 0; i < nd; i++)
      printf(" %08x", code[i]);
   printf("\n");
   printf("regs %u %u\n", ns, nv);

   free(data);
   free(code);
   return 0;
}

int main(int argc, char **argv)
{
   /* Unbuffered stdout so progress prints survive a crash under QEMU. */
   setvbuf(stdout, NULL, _IONBF, 0);

   if (argc >= 3 && strcmp(argv[1], "capture") == 0)
      return run_capture(argv[2]);
   if (argc >= 2)
      return run_replay(argv[1], argc >= 3 ? argv[2] : nullptr);

   fprintf(stderr,
           "usage: parity_tool capture <outdir> | <blob> [formats]\n");
   return 1;
}
