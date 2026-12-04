# Mesa Rust probe

Checks that Mesa's own meson build can link a Rust crate from `rust/` into the lg1xx Gallium driver for LoongArch. This is the P0 Mesa check of the Rust port.

Run it on the build host, after `build/recipes/dev-env/setup.sh`, once per Rust toolchain. Besides what `setup.sh` installs, it needs:

- rustup, with each toolchain and its `loongarch64-unknown-linux-gnu` target.
- bindgen on `PATH`, which Mesa requires whenever Rust is on. Mesa 26.3.1 accepts 0.71.1 or newer except 0.72.0, 0.73.0 and 0.73.1 (its `meson.build`). The 2026-12-03 run used 0.73.2 from `cargo install bindgen-cli`.

```bash
rustup target add loongarch64-unknown-linux-gnu --toolchain 1.85.0
rustup target add loongarch64-unknown-linux-gnu --toolchain 1.100.1
bash build/recipes/mesa-rust-probe/probe.sh 1.85.0
bash build/recipes/mesa-rust-probe/probe.sh 1.100.1
```

Run the two toolchains one after the other, not at the same time: both rebuild the same scratch source tree.

What it does:

1. Copies `build/trees/mesa-lg1xx-src` to `build/trees/mesa-rust-probe-src` and turns on Mesa's Rust support for lg1xx (`with_gallium_lg1xx` in `with_any_rust`).
2. Adds two Rust static libraries to `src/gallium/drivers/lg1xx/meson.build`, both with `rust_std=2024` and Mesa's Rust lint arguments: `lg1xx_uapi` (the unchanged `rust/crates/lg1xx-uapi/src`) and `lg1xx_rs` (two C functions over it). `liblg1xx` links `lg1xx_rs`, and `lg1xx_screen_create` calls it behind `LG1XX_RS_PROBE`, so the code lands in `libgallium`.
3. Cross-builds Mesa with the dev env options and `rust_ld` set to the dev env gcc wrapper.
4. Reports the `libgallium` size, and fails unless there are no rustc warnings, both lg1xx Rust targets use edition 2024, the probe symbols are the 3 local (`t`) ones, and there are no exported symbol differences or new `NEEDED` libraries against `build/trees/mesa-lg1xx-build`. Then it runs a probe binary under QEMU that compares the Rust ioctl number and struct size with Mesa's C `loonggpu_drm.h`, and fails on a mismatch.

Result on 2026-12-03 (meson 1.12.1, bindgen 0.73.2, Mesa 26.3.1, GCC 16.2):

| Check | rustc 1.85.0 | rustc 1.100.1 |
|---|---|---|
| meson setup with Rust on, bindgen accepted | yes | yes |
| rustc warnings | 0 | 0 |
| `--edition=2024` on both Rust targets | yes | yes |
| Probe symbols in `libgallium` | 3, all local (`t`) | 3, all local (`t`) |
| Exported symbol differences vs the dev env build | 0 | 0 |
| New `NEEDED` libraries | 0 | 0 |
| `libgallium` size vs the dev env build (105817072 bytes) | +5864 bytes | +14208 bytes |
| Probe under QEMU | `ioctl=0xc0206440 size=32 MATCH` | same |
