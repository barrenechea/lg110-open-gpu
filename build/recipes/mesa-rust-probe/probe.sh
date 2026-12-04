#!/usr/bin/env bash
set -euo pipefail
repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
env_dir="$repo/build/env"
src="$repo/build/trees/mesa-rust-probe-src"
toolchain="${1:?usage: probe.sh <rust toolchain, for example 1.85.0>}"
case "$toolchain" in
  *[!A-Za-z0-9._-]* | .*) echo "usage: probe.sh <rust toolchain, for example 1.85.0>" >&2; exit 2 ;;
esac
build="$repo/build/trees/mesa-rust-probe-build-$toolchain"
jobs="${JOBS:-16}"
drv="$src/src/gallium/drivers/lg1xx"

python3 "$repo/truth/rules/verify-core.py" G9 G10 >/dev/null || { echo "run build/recipes/dev-env/setup.sh first" >&2; exit 1; }
rm -rf "${src:?}"
cp -a "$repo/build/trees/mesa-lg1xx-src" "$src"
sed -i 's/^with_any_rust = \[$/with_any_rust = [\n  with_gallium_lg1xx,/' "$src/meson.build"
grep -A1 -x 'with_any_rust = \[' "$src/meson.build" | grep -qx '  with_gallium_lg1xx,'
mkdir -p "$drv/rust/lg1xx_uapi"
cp -a "$repo/rust/crates/lg1xx-uapi/src/." "$drv/rust/lg1xx_uapi/"
cat >"$drv/rust/lg1xx_rs_probe.rs" <<'RS'
#[unsafe(no_mangle)]
pub extern "C" fn lg1xx_rs_gem_create_ioctl() -> u32 {
    lg1xx_uapi::DRM_IOCTL_GSGPU_GEM_CREATE
}

#[unsafe(no_mangle)]
pub extern "C" fn lg1xx_rs_gem_create_in_size() -> usize {
    size_of::<lg1xx_uapi::GemCreateIn>()
}
RS
cat >"$drv/lg1xx_rs_probe.c" <<'C'
#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include "drm-uapi/loonggpu_drm.h"
#include "lg1xx_rs_probe.h"

int lg1xx_rs_probe_check(void)
{
   int ok = lg1xx_rs_gem_create_ioctl() == (uint32_t)DRM_IOCTL_LOONGGPU_GEM_CREATE &&
            lg1xx_rs_gem_create_in_size() == sizeof(struct drm_loonggpu_gem_create_in);
   printf("lg1xx_rs_probe: ioctl=0x%08x size=%zu %s\n", lg1xx_rs_gem_create_ioctl(),
          lg1xx_rs_gem_create_in_size(), ok ? "MATCH" : "MISMATCH");
   return ok ? 0 : 1;
}
C
cat >"$drv/lg1xx_rs_probe.h" <<'H'
#include <stdint.h>
#include <stddef.h>
uint32_t lg1xx_rs_gem_create_ioctl(void);
size_t lg1xx_rs_gem_create_in_size(void);
int lg1xx_rs_probe_check(void);
H
cat >"$drv/lg1xx_rs_probe_main.c" <<'C'
#include "lg1xx_rs_probe.h"
int main(void) { return lg1xx_rs_probe_check(); }
C
python3 - "$drv/meson.build" "$drv/lg1xx_screen.c" <<'PY'
import sys
meson, screen = sys.argv[1], sys.argv[2]
s = open(meson).read()
rust_block = """
_liblg1xx_uapi_rs = static_library(
  'lg1xx_uapi',
  files('rust/lg1xx_uapi/lib.rs'),
  gnu_symbol_visibility : 'hidden',
  rust_abi : 'rust',
  rust_args : [rust_global_args, rust_2024_lint_args],
  override_options : ['rust_std=2024'],
)

liblg1xx_rs = static_library(
  'lg1xx_rs',
  files('rust/lg1xx_rs_probe.rs'),
  gnu_symbol_visibility : 'hidden',
  rust_abi : 'c',
  rust_args : [rust_global_args, rust_2024_lint_args],
  override_options : ['rust_std=2024'],
  link_with : [_liblg1xx_uapi_rs],
)

"""
assert "liblg1xx = static_library(" in s
s = s.replace("liblg1xx = static_library(", rust_block + "liblg1xx = static_library(", 1)
assert "  'lg1xx_public.h',\n)" in s
s = s.replace("  'lg1xx_public.h',\n)", "  'lg1xx_public.h',\n  'lg1xx_rs_probe.c',\n)", 1)
assert "  link_with : [liblg1xxwinsys]," in s
s = s.replace("  link_with : [liblg1xxwinsys],", "  link_with : [liblg1xxwinsys, liblg1xx_rs],", 1)
s += """
lg1xx_rs_probe = executable(
  'lg1xx_rs_probe',
  files('lg1xx_rs_probe_main.c', 'lg1xx_rs_probe.c'),
  include_directories : [inc_include],
  link_with : [liblg1xx_rs],
)
"""
open(meson, 'w').write(s)
c = open(screen).read()
assert '#include "lg1xx_screen.h"' in c
c = c.replace('#include "lg1xx_screen.h"', '#include "lg1xx_screen.h"\n#include "lg1xx_rs_probe.h"', 1)
anchor = "   struct pipe_screen *pscreen;\n"
assert anchor in c
c = c.replace(anchor, anchor + "\n   if (getenv(\"LG1XX_RS_PROBE\"))\n      lg1xx_rs_probe_check();\n", 1)
open(screen, 'w').write(c)
PY
grep -q 'LG1XX_RS_PROBE' "$drv/lg1xx_screen.c"

cross="$build.cross.txt"
mkdir -p "$(dirname "$build")"
sed -e "/^\[binaries\]/a rust = ['rustc', '+$toolchain', '--target', 'loongarch64-unknown-linux-gnu']" \
  -e "/^\[binaries\]/a rust_ld = '$env_dir/bin/loongarch64-linux-gnu-gcc'" \
  "$env_dir/loongarch64-cross.txt" >"$cross"
grep -qF "rust = ['rustc', '+$toolchain', '--target', 'loongarch64-unknown-linux-gnu']" "$cross" || { echo "cross file $cross is missing the rust line" >&2; exit 1; }
grep -qF "rust_ld = '$env_dir/bin/loongarch64-linux-gnu-gcc'" "$cross" || { echo "cross file $cross is missing the rust_ld line" >&2; exit 1; }

rm -rf "${build:?}"
echo "== meson setup ($toolchain)"
mapfile -t mesa_options <"$repo/build/recipes/dev-env/mesa-options.txt"
setup_log="$build.setup.log"
if ! PATH="$env_dir/venv/bin:$PATH" meson setup "$build" "$src" --cross-file "$cross" "${mesa_options[@]}" >"$setup_log" 2>&1; then
  tail -40 "$setup_log"
  exit 1
fi
grep -iE 'rust|bindgen|error|warning' "$setup_log" || true
echo "== ninja ($toolchain)"
log="$build.ninja.log"
if ! PATH="$env_dir/venv/bin:$PATH" ninja -C "$build" -j "$jobs" >"$log" 2>&1; then
  tail -40 "$log"
  exit 1
fi
echo "== results ($toolchain)"
failed=()
report() {
  echo "$1: $2"
  [ "$2" = "$3" ] || failed+=("$1 is $2, want $3")
}
report "rustc warnings" "$(grep -c '^warning' "$log" || true)" 0
report "editions of the lg1xx Rust targets" "$(grep -F -- '--crate-name lg1xx_' "$build/build.ninja" | grep -o -- '--edition=[0-9]*' | sort | uniq -c | awk '{print $1 " x " $2}' | paste -sd' ' || true)" "2 x --edition=2024"
nm="$env_dir/bin/loongarch64-linux-gnu-nm"
lib="$(find "$build" -name 'libgallium-*.so' | head -1)"
base="$(find "$repo/build/trees/mesa-lg1xx-build" -name 'libgallium-*.so' | head -1)"
echo "libgallium: ${lib#"$repo"/} ($(stat -c %s "$lib") bytes, dev env build $(stat -c %s "$base"))"
exported() { "$nm" -D --defined-only "$1" | awk '{print $2, $3}' | sort; }
base_exported="$(exported "$base")"
lib_exported="$(exported "$lib")"
report "exported symbol differences vs the dev env build" "$(diff <(printf '%s\n' "$base_exported") <(printf '%s\n' "$lib_exported") | grep -c '^[<>]' || true)" 0
needed() { "$env_dir/bin/loongarch64-linux-gnu-readelf" -d "$1" | grep -F '(NEEDED)' | sort; }
base_needed="$(needed "$base")"
lib_needed="$(needed "$lib")"
report "new NEEDED libraries vs the dev env build" "$(comm -13 <(printf '%s\n' "$base_needed") <(printf '%s\n' "$lib_needed") | grep -c . || true)" 0
probe_symbols="$("$nm" "$lib" | grep -E ' lg1xx_rs_' || true)"
printf '%s\n' "$probe_symbols"
report "probe symbols in libgallium, by nm type" "$(printf '%s\n' "$probe_symbols" | awk 'NF {print $2}' | sort | uniq -c | awk '{print $1 $2}' | paste -sd' ')" 3t
qemu_line="$(qemu-loongarch64 -L "$env_dir/sysroot" "$build/src/gallium/drivers/lg1xx/lg1xx_rs_probe" || true)"
echo "$qemu_line"
report "probe under QEMU" "${qemu_line##* }" MATCH
if [ "${#failed[@]}" -gt 0 ]; then
  printf 'FAIL: %s\n' "${failed[@]}" >&2
  exit 1
fi
