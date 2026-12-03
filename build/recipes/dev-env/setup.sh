#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
case "$repo" in
  *[\'\"\$\`\\]*) echo "unsupported checkout path (quote, dollar, backtick or backslash): $repo" >&2; exit 1 ;;
esac
env_dir="$repo/build/env"
trees="$repo/build/trees"
sysroot="$env_dir/sysroot"
cross_prefix="$env_dir/bin/loongarch64-linux-gnu-"
toolchain="$env_dir/toolchain"
mesa_overlay="$repo/src/userspace/mesa-lg1xx"
mesa_base="$(cat "$mesa_overlay/base-commit.txt")"
mesa_src="$trees/mesa-lg1xx-src"
mesa_build="$trees/mesa-lg1xx-build"
libdrm_src="$repo/bridge/libdrm-gsgpu"
libdrm_build="$trees/libdrm-gsgpu-build"
venv="$env_dir/venv"
jobs="${JOBS:-16}"
gcc_major=16
llvm_version=8.0.1
llvm_sha256=44787a6d02f7140f145e2250d56c9f849334e11f9ae379827510ed72f12b75e7
debian_keyring=/usr/share/keyrings/debian-archive-keyring.gpg
debian_snapshot=20261203T000000Z
debian_source="deb [check-valid-until=no] https://snapshot.debian.org/archive/debian/$debian_snapshot unstable main"
sysroot_pkgs=(libc6-dev "libstdc++-$gcc_major-dev" libdrm-dev libexpat1-dev zlib1g-dev libzstd-dev libudev-dev
  libx11-dev libx11-xcb-dev libxext-dev libxfixes-dev libxrandr-dev libxxf86vm-dev libxshmfence-dev
  libxcb1-dev libxcb-glx0-dev libxcb-shm0-dev libxcb-dri2-0-dev libxcb-dri3-dev libxcb-present-dev
  libxcb-sync-dev libxcb-xfixes0-dev libxcb-randr0-dev libxcb-keysyms1-dev libelf-dev libcunit1-dev)
toolchain_pkgs=("gcc-$gcc_major-loongarch64-linux-gnu" "g++-$gcc_major-loongarch64-linux-gnu"
  binutils-loongarch64-linux-gnu)
mesa_options_file="$repo/build/recipes/dev-env/mesa-options.txt"
mapfile -t mesa_options <"$mesa_options_file"
python_tools=(meson==1.12.1 mako==1.4.3 markupsafe==3.0.4 pyyaml==6.0.4 packaging==26.4)
tblgen_cmake_args=(-G Ninja -DCMAKE_BUILD_TYPE=Release -DCMAKE_POLICY_VERSION_MINIMUM=3.5
  -DLLVM_TARGETS_TO_BUILD=AMDGPU -DLLVM_INCLUDE_TESTS=OFF -DLLVM_INCLUDE_BENCHMARKS=OFF
  -DLLVM_ENABLE_TERMINFO=OFF -DLLVM_ENABLE_ZLIB=OFF "-DCMAKE_CXX_FLAGS=-include cstdint -include limits -include string")
libdrm_options=(-Dgsgpu=enabled -Dintel=disabled -Dvalgrind=disabled -Dcairo-tests=disabled
  -Dman-pages=disabled)

log() { printf '== %s\n' "$*"; }

install_host_packages() {
  local pkgs=(mmdebstrap debian-archive-keyring cmake ninja-build bison flex python3-venv file
    libgmp10 libisl23 libmpc3 libmpfr6 libzstd1 zlib1g g++ pkgconf qemu-user curl git)
  local arch installed pkg missing=()
  arch="$(dpkg --print-architecture)"
  installed="$(dpkg-query -W -f='${binary:Package} ${db:Status-Abbrev}\n' "${pkgs[@]}" 2>/dev/null || true)"
  for pkg in "${pkgs[@]}"; do
    grep -qxF -e "$pkg ii " -e "$pkg:$arch ii " <<<"$installed" || missing+=("$pkg")
  done
  [ "${#missing[@]}" -eq 0 ] && return
  log "host packages"
  sudo -n apt-get update -qq
  sudo -n apt-get install -y -qq "${pkgs[@]}" >/dev/null
}

install_python_tools() {
  local stamp
  stamp="$({ python3 -c 'import sys; print(sys.version)'; printf '%s\n' "${python_tools[@]}"; declare -f install_python_tools; } | sha256sum | cut -d' ' -f1)"
  [ "$(cat "$venv/.complete" 2>/dev/null)" = "$stamp" ] && return
  log "python tools venv"
  rm -rf "${venv:?}"
  python3 -m venv "$venv"
  "$venv/bin/pip" install -q "${python_tools[@]}"
  printf '%s\n' "$stamp" >"$venv/.complete"
}

extract_debian() {
  local arch="$1" root="$2"
  shift 2
  local stamp
  stamp="$({ printf '%s\n' "$arch" "$debian_source" "$@"; declare -f extract_debian fix_absolute_symlinks; } | sha256sum | cut -d' ' -f1)"
  [ "$(cat "$root/.complete" 2>/dev/null)" = "$stamp" ] && return
  log "Debian unstable $debian_snapshot $arch packages into ${root#"$repo"/}"
  sudo -n rm -rf "${root:?}"
  sudo -n mmdebstrap --mode=root --variant=extract --arch="$arch" --keyring="$debian_keyring" --aptopt='Acquire::Retries "5"' \
    --include="$(IFS=,; printf '%s' "$*")" unstable "$root" "$debian_source"
  sudo -n chown -R "$(id -u):$(id -g)" "$root"
  fix_absolute_symlinks "$root"
  printf '%s\n' "$stamp" >"$root/.complete"
}

fix_absolute_symlinks() {
  local root="$1"
  find "$root" -type l -lname '/*' -print0 | while IFS= read -r -d '' link; do
    local target
    target="$(readlink "$link")"
    ln -sfn "$(realpath -m -s --relative-to="$(dirname "$link")" "$root$target")" "$link"
  done
}

build_sysroot() {
  extract_debian loong64 "$sysroot" "${sysroot_pkgs[@]}"
  local dir
  for dir in bin sbin lib lib64; do
    [ -e "$sysroot/$dir" ] || [ -L "$sysroot/$dir" ] || ln -s "usr/$dir" "$sysroot/$dir"
  done
}

build_toolchain() {
  extract_debian amd64 "$toolchain" "${toolchain_pkgs[@]}"
  local libs="$toolchain/binutils-libs"
  mkdir -p "$libs" "$env_dir/bin"
  find "$toolchain/usr/lib/x86_64-linux-gnu" -maxdepth 1 \
    \( -name 'libbfd-*' -o -name 'libctf*' -o -name 'libsframe*' -o -name 'libopcodes-*' \) \
    -exec ln -sfn {} "$libs/" \;
  local tool
  for tool in gcc g++ cpp; do
    write_wrapper "$tool" "$toolchain/usr/bin/loongarch64-linux-gnu-$tool-$gcc_major" "--sysroot=$sysroot"
  done
  for tool in ar nm strip ld objdump readelf; do
    write_wrapper "$tool" "$toolchain/usr/bin/loongarch64-linux-gnu-$tool"
  done
}

write_wrapper() {
  local name="$cross_prefix$1" command="\"$2\""
  [ -z "${3:-}" ] || command+=" \"$3\""
  cat >"$name" <<WRAP
#!/bin/sh
LD_LIBRARY_PATH="$toolchain/binutils-libs\${LD_LIBRARY_PATH:+:\$LD_LIBRARY_PATH}" exec $command "\$@"
WRAP
  chmod +x "$name"
}

write_cross_file() {
  local cross="$env_dir/loongarch64-cross.txt"
  cat >"$cross.new" <<CROSS
[binaries]
c = '${cross_prefix}gcc'
cpp = '${cross_prefix}g++'
ar = '${cross_prefix}ar'
nm = '${cross_prefix}nm'
strip = '${cross_prefix}strip'
ld = '${cross_prefix}ld'
pkg-config = 'pkg-config'

[host_machine]
system = 'linux'
cpu_family = 'loongarch64'
cpu = 'loongarch64'
endian = 'little'

[properties]
sys_root = '$sysroot'
pkg_config_libdir = '$sysroot/usr/lib/loongarch64-linux-gnu/pkgconfig:$sysroot/usr/share/pkgconfig'
needs_exe_wrapper = true
CROSS
  if cmp -s "$cross.new" "$cross"; then
    rm "${cross:?}.new"
  else
    log "cross file"
    mv "$cross.new" "$cross"
  fi
}

build_tblgen() {
  local src="$env_dir/llvm-$llvm_version.src" build="$env_dir/llvm-$llvm_version.build" stamp
  stamp="$({ printf '%s\n' "$llvm_sha256" "${tblgen_cmake_args[@]}"; declare -f build_tblgen; } | sha256sum | cut -d' ' -f1)"
  [ -x "$env_dir/bin/llvm-tblgen" ] && [ "$(cat "$build/.complete" 2>/dev/null)" = "$stamp" ] && return
  log "llvm-tblgen $llvm_version"
  if [ "$(cat "$src/.sha256" 2>/dev/null)" != "$llvm_sha256" ]; then
    local tmp
    tmp="$(mktemp -d "$env_dir/llvm.XXXXXX")"
    trap "rm -rf -- $(printf %q "${tmp:?}")" EXIT
    curl -fsSL -o "$tmp/llvm.tar.xz" \
      "https://github.com/llvm/llvm-project/releases/download/llvmorg-$llvm_version/llvm-$llvm_version.src.tar.xz"
    echo "$llvm_sha256  $tmp/llvm.tar.xz" | sha256sum -c --quiet
    tar -xJf "$tmp/llvm.tar.xz" -C "$tmp"
    rm -rf "${src:?}"
    mv "$tmp/llvm-$llvm_version.src" "$src"
    printf '%s\n' "$llvm_sha256" >"$src/.sha256"
    rm -rf "${tmp:?}"
    trap - EXIT
  fi
  rm -rf "${build:?}"
  cmake -S "$src" -B "$build" "${tblgen_cmake_args[@]}" >/dev/null
  ninja -C "$build" -j "$jobs" llvm-tblgen >/dev/null
  install -D "$build/bin/llvm-tblgen" "$env_dir/bin/llvm-tblgen"
  printf '%s\n' "$stamp" >"$build/.complete"
}

toolchain_stamp() {
  "${cross_prefix}gcc" --version
  cat "$sysroot/.complete" "$toolchain/.complete" "$env_dir/loongarch64-cross.txt" "$cross_prefix"*
}

overlay_files() (
  cd "$mesa_overlay" || exit 1
  git ls-files -z --cached --others --exclude-standard -- "$@" | while IFS= read -r -d '' file; do
    if [ -e "$file" ] || [ -L "$file" ]; then printf '%s\0' "$file"; fi
  done
)

hash_files_with_modes() {
  xargs -0 -r sh -c 'sha256sum "$@" && for f; do if [ -x "$f" ]; then printf "x %s\n" "$f"; fi; done' sh
}

mesa_stamp() {
  {
    printf '%s\n' "$mesa_base"
    declare -f assemble_mesa overlay_files mesa_src_state hash_files_with_modes
    overlay_files plumbing.patch src include | LC_ALL=C sort -z | (cd "$mesa_overlay" && hash_files_with_modes)
  } | sha256sum | cut -d' ' -f1
}

mesa_src_state() (
  cd "$mesa_src" || exit 1
  { git diff-index -p HEAD; git ls-files -z --others --exclude=.complete --exclude=__pycache__ |
    hash_files_with_modes; } |
    sha256sum | cut -d' ' -f1
)

assemble_mesa() {
  local stamp
  stamp="$(mesa_stamp)"
  [ "$(cat "$mesa_src/.complete" 2>/dev/null)" = "$stamp $(mesa_src_state 2>/dev/null)" ] && return
  log "mesa source at $mesa_base with the lg1xx overlay"
  rm -rf "${mesa_src:?}" "${mesa_build:?}"
  git init -q "$mesa_src"
  git -C "$mesa_src" fetch -q --depth 1 https://gitlab.freedesktop.org/mesa/mesa.git "$mesa_base"
  git -C "$mesa_src" checkout -q FETCH_HEAD
  overlay_files src include | (cd "$mesa_overlay" && tar --null -T - -cf -) | tar -xf - -C "$mesa_src"
  git -C "$mesa_src" apply "$mesa_overlay/plumbing.patch"
  printf '%s %s\n' "$stamp" "$(mesa_src_state)" >"$mesa_src/.complete"
}

configure_build() {
  local build="$1" src="$2" stamp="$3"
  shift 3
  if [ "$(cat "$build/.stamp" 2>/dev/null)" != "$stamp $(sha256sum 2>/dev/null <"$build/meson-private/cmd_line.txt")" ]; then
    rm -rf "${build:?}"
  fi
  [ -f "$build/build.ninja" ] && return
  PATH="$venv/bin:$PATH" meson setup "$build" "$src" --cross-file "$env_dir/loongarch64-cross.txt" "$@"
  printf '%s %s\n' "$stamp" "$(sha256sum <"$build/meson-private/cmd_line.txt")" >"$build/.stamp"
}

build_mesa() {
  log "mesa cross build (options from ${mesa_options_file#"$repo"/})"
  local stamp
  stamp="$({ printf '%s\n' "${mesa_options[@]}" "${python_tools[@]}"; declare -f build_mesa configure_build; toolchain_stamp; } | sha256sum | cut -d' ' -f1)"
  configure_build "$mesa_build" "$mesa_src" "$stamp" "${mesa_options[@]}"
  PATH="$venv/bin:$PATH" ninja -C "$mesa_build" -j "$jobs"
}

build_libdrm() {
  log "libdrm-gsgpu cross build"
  local stamp
  stamp="$({ printf '%s\n' "${libdrm_options[@]}" "${python_tools[@]}"; declare -f build_libdrm configure_build; toolchain_stamp; } | sha256sum | cut -d' ' -f1)"
  configure_build "$libdrm_build" "$libdrm_src" "$stamp" "${libdrm_options[@]}"
  PATH="$venv/bin:$PATH" ninja -C "$libdrm_build" -j "$jobs"
  [ -x "$libdrm_build/tests/gsgpu/gsgpu_test" ] || { echo "gsgpu_test was not built (CUnit missing from the sysroot?)" >&2; exit 1; }
  local checks=(gsgpu-symbols-check core-symbols-check)
  PATH="$venv/bin:$PATH" meson test -C "$libdrm_build" "${checks[@]}"
  python3 - "$libdrm_build/meson-logs/testlog.json" "${checks[@]}" <<'PY'
import json, sys
results = {t['name'].split(':')[-1]: t['result'] for t in map(json.loads, open(sys.argv[1]))}
wanted = {name: 'OK' for name in sys.argv[2:]}
sys.exit(0 if results == wanted else f"symbols checks not all OK: {results}")
PY
}

setup_digest() (
  cd "$repo" && sha256sum build/recipes/dev-env/setup.sh "${mesa_options_file#"$repo"/}"
)

main() {
  local digest
  digest="$(setup_digest)"
  mkdir -p "$env_dir" "$trees"
  rm -f "${env_dir:?}/.setup.sha256"
  install_host_packages
  install_python_tools
  build_sysroot
  build_toolchain
  write_cross_file
  build_tblgen
  assemble_mesa
  build_mesa
  build_libdrm
  printf '%s\n' "$digest" >"$env_dir/.setup.sha256"
  log "done"
}

main "$@"
