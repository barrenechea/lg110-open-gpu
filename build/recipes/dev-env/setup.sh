#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
env_dir="$repo/build/env"
trees="$repo/build/trees"
sysroot="$env_dir/sysroot"
mesa_base="$(cat "$repo/src/userspace/mesa-lg1xx/base-commit.txt")"
mesa_src="$trees/mesa-lg1xx-src"
mesa_build="$trees/mesa-lg1xx-build"
venv="$env_dir/venv"
jobs="${JOBS:-12}"
llvm_sha256=44787a6d02f7140f145e2250d56c9f849334e11f9ae379827510ed72f12b75e7
mesa_options=(-Dgallium-drivers=lg1xx,softpipe -Dllvm=disabled -Dglvnd=disabled -Dplatforms=x11
  -Dgallium-va=disabled -Dvulkan-drivers=)

log() { printf '== %s\n' "$*"; }

install_host_packages() {
  local pkgs=(mmdebstrap debian-archive-keyring cmake ninja-build bison flex python3-venv
    gcc-loongarch64-linux-gnu g++-loongarch64-linux-gnu
    gcc-15-loongarch64-linux-gnu g++-15-loongarch64-linux-gnu file)
  dpkg -s "${pkgs[@]}" >/dev/null 2>&1 && return
  log "host packages"
  sudo -n apt-get update -qq
  sudo -n apt-get install -y -qq "${pkgs[@]}" >/dev/null
}

install_python_tools() {
  [ -x "$venv/bin/meson" ] && return
  log "meson venv"
  python3 -m venv "$venv"
  "$venv/bin/pip" install -q meson==1.12.1 mako pyyaml packaging
}

build_sysroot() {
  [ -f "$sysroot/.complete" ] && return
  log "loong64 sysroot (Debian unstable, extract only)"
  sudo -n rm -rf "${sysroot:?}"
  local pkgs=(libc6-dev libstdc++-15-dev libdrm-dev libexpat1-dev zlib1g-dev libzstd-dev libudev-dev
    libx11-dev libx11-xcb-dev libxext-dev libxfixes-dev libxrandr-dev libxxf86vm-dev libxshmfence-dev
    libxcb1-dev libxcb-glx0-dev libxcb-shm0-dev libxcb-dri2-0-dev libxcb-dri3-dev libxcb-present-dev
    libxcb-sync-dev libxcb-xfixes0-dev libxcb-randr0-dev libxcb-keysyms1-dev libelf-dev)
  local include
  include="$(IFS=,; printf '%s' "${pkgs[*]}")"
  sudo -n mmdebstrap --mode=root --variant=extract --arch=loong64 --keyring=/usr/share/keyrings/debian-archive-keyring.gpg \
    --include="$include" unstable "$sysroot" "deb http://deb.debian.org/debian unstable main"
  sudo -n chown -R "$(id -u):$(id -g)" "$sysroot"
  fix_absolute_symlinks
  touch "$sysroot/.complete"
}

fix_absolute_symlinks() {
  find "$sysroot" -type l -lname '/*' -print0 | while IFS= read -r -d '' link; do
    local target
    target="$(readlink "$link")"
    ln -sfn "$(realpath -m --relative-to="$(dirname "$link")" "$sysroot$target")" "$link"
  done
}

write_cross_file() {
  local cross="$env_dir/loongarch64-cross.txt"
  cat >"$cross.new" <<CROSS
[binaries]
c = 'loongarch64-linux-gnu-gcc-15'
cpp = 'loongarch64-linux-gnu-g++-15'
ar = 'loongarch64-linux-gnu-ar'
strip = 'loongarch64-linux-gnu-strip'
ld = 'loongarch64-linux-gnu-ld'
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
    rm "$cross.new"
  else
    log "cross file"
    mv "$cross.new" "$cross"
  fi
}

build_tblgen() {
  [ -x "$env_dir/bin/llvm-tblgen" ] && return
  log "llvm-tblgen 8.0.1"
  local src="$env_dir/llvm-8.0.1.src"
  if [ ! -d "$src" ]; then
    local tmp
    tmp="$(mktemp -d "$env_dir/llvm.XXXXXX")"
    trap 'rm -rf "$tmp"; trap - RETURN' RETURN
    curl -fsSL -o "$tmp/llvm.tar.xz" \
      https://github.com/llvm/llvm-project/releases/download/llvmorg-8.0.1/llvm-8.0.1.src.tar.xz
    echo "$llvm_sha256  $tmp/llvm.tar.xz" | sha256sum -c --quiet
    tar -xJf "$tmp/llvm.tar.xz" -C "$tmp"
    mv "$tmp/llvm-8.0.1.src" "$src"
  fi
  cmake -S "$src" -B "$env_dir/llvm-8.0.1.build" -G Ninja -DCMAKE_BUILD_TYPE=Release -DCMAKE_POLICY_VERSION_MINIMUM=3.5 \
    -DLLVM_TARGETS_TO_BUILD=AMDGPU -DLLVM_INCLUDE_TESTS=OFF -DLLVM_INCLUDE_BENCHMARKS=OFF \
    -DLLVM_ENABLE_TERMINFO=OFF -DLLVM_ENABLE_ZLIB=OFF \
    -DCMAKE_CXX_FLAGS="-include cstdint -include limits -include string" >/dev/null
  ninja -C "$env_dir/llvm-8.0.1.build" -j "$jobs" llvm-tblgen >/dev/null
  install -D "$env_dir/llvm-8.0.1.build/bin/llvm-tblgen" "$env_dir/bin/llvm-tblgen"
}

mesa_stamp() {
  local overlay="$repo/src/userspace/mesa-lg1xx"
  {
    printf '%s\n' "$mesa_base" "${mesa_options[@]}"
    cd "$overlay" && find . -type f ! -name MANIFEST.sha256 -print0 | sort -z | xargs -0 sha256sum
  } | sha256sum | cut -d' ' -f1
}

assemble_mesa() {
  local stamp
  stamp="$(mesa_stamp)"
  [ "$(cat "$mesa_src/.complete" 2>/dev/null)" = "$stamp" ] && return
  log "mesa source at $mesa_base with the lg1xx overlay"
  rm -rf "${mesa_src:?}" "${mesa_build:?}"
  git init -q "$mesa_src"
  git -C "$mesa_src" fetch -q --depth 1 https://gitlab.freedesktop.org/mesa/mesa.git "$mesa_base"
  git -C "$mesa_src" checkout -q FETCH_HEAD
  local overlay="$repo/src/userspace/mesa-lg1xx"
  cp -a "$overlay/src/gallium/drivers/lg1xx" "$mesa_src/src/gallium/drivers/"
  cp -a "$overlay/src/gallium/winsys/lg1xx" "$mesa_src/src/gallium/winsys/"
  cp -a "$overlay/src/vulkan/lg1xxv" "$mesa_src/src/vulkan/"
  cp -a "$overlay/include/drm-uapi/loonggpu_drm.h" "$mesa_src/include/drm-uapi/"
  git -C "$mesa_src" apply "$overlay/plumbing.patch"
  printf '%s\n' "$stamp" >"$mesa_src/.complete"
}

build_mesa() {
  log "mesa cross build (recipe options from build/recipes/mesa-build-recipe/RESULT.md)"
  if [ ! -f "$mesa_build/build.ninja" ]; then
    PATH="$venv/bin:$PATH" meson setup "$mesa_build" "$mesa_src" --cross-file "$env_dir/loongarch64-cross.txt" \
      "${mesa_options[@]}"
  fi
  PATH="$venv/bin:$PATH" ninja -C "$mesa_build" -j "$jobs"
}

main() {
  mkdir -p "$env_dir" "$trees"
  install_host_packages
  install_python_tools
  build_sysroot
  write_cross_file
  build_tblgen
  assemble_mesa
  build_mesa
  log "done"
}

main "$@"
