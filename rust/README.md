# Rust workspace

The Rust port of the LG110 stack lives here. The C code in the rest of the repository is the reference it is checked against.

| Crate | What it is | Profile |
|---|---|---|
| `lg1xx-compiler-core` | The compiler core: the semantic SSA IR (blocks, instructions, typed operands), its structural validator, the identity-order scheduler with mul+add into mad fusion, the register allocator (linear-scan liveness with a CFG-liveness colouring fallback), the assembler, and the non-NIR pipeline that ties them together, `no_std` | `mesa` (see Rules) |
| `lg1xx-isa` | The LG110 ISA: opcode enums, typed operands, the encoder, the decoder and disassembler, tables generated from `truth/isa`, `no_std`. The generated `McOpcode` and `INSTBITS` tables are checked in. The rest is still to come | `mesa` (see Rules) |
| `lg1xx-uapi` | The gsgpu kernel uAPI (`gsgpu_drm.h`): ioctl numbers, argument structs and constants, `no_std` | `mesa` (see Rules) |
| `lg1xx-nir-bindings` | Generated Rust bindings for the Mesa NIR C surface (bindgen over the NIR headers), checked in, not hand-edited | `mesa` (see Rules) |
| `lg1xx-compiler-nir` | LG110 NIR instruction selection and the NIR compile pipeline (`compile_nir`) over the bindings crate, the `.LoongGPU.config` fill that encodes the register-allocation peaks, plus the `extern "C"` `lg1xx_aco_compile_nir` bridge the Gallium driver calls. In progress: unit 13d walks NIR into LG110 instructions. The isel foundation, the register-file bounds, the virtual temp allocation, constant materialization, the VS vertex fetch and the FS barycentric interpolation have landed. The texture, export and control-flow routes, the regular ALU single-op mappings and the lowering sequences for fmax, fmin, fsat, fabs, fdiv, flrp, fsign, isign, fdot3, fpow, fmod and frem have landed. The C reference B2 stub and the B3 non-ACO legacy walker, emitting dwords directly through lg1xx-isa, have landed | `mesa` (see Rules) |
| `lg1xx-hw` | The LG110 hardware state layer: the Gallium pipe state to slot map, the SRD encoders, the tiling and detiling and the readback scan, `no_std`. In progress: unit 14a lands the slot index constants and the state type mirrors, 14b lands the buffer, surface, sampler and image SRD encoders, and 14c lands the tiling permutation family and the detile buffer functions, each with a differential harness against the C reference | `mesa` (see Rules) |
| `xtask` | Build, lint and ABI checks | out of tree: Rust 1.100 |
| `lg1xx-parity` | The Rust half of the parity corpus gate: deserializes a serialized NIR blob and compiles it through the `lg1xx-compiler-nir` pipeline, printing the dwords and register counts the xtask diffs against the C++ replay. A standalone workspace root, so the workspace build does not link it | out of tree: Rust 1.100 |
| `lg1xx-hw-fuzz` | cargo-fuzz targets for the `lg1xx-hw` tiling and detile functions: arbitrary geometry and gates exercised against the C contract. A standalone workspace root outside `crates/*`, so the workspace build does not link it. `ci` runs a fmt, clippy and build step on it on the host | out of tree: Rust 1.100 |

## Prerequisites

- `rustup`. It installs the toolchain pinned in `rust-toolchain.toml`, with clippy, rustfmt and the `loongarch64-unknown-linux-gnu` target.
- The `mesa` profile toolchain (see Rules), with the `loongarch64-unknown-linux-gnu` target. `ci` tests the profile crates on the host and type-checks them for LoongArch on that toolchain. `build/recipes/mesa-rust-probe/probe.sh` builds for LoongArch on it too. Today that is `rustup toolchain install 1.85.0 --target loongarch64-unknown-linux-gnu`.
- `qemu-user`, for `qemu-loongarch64`.
- A host C compiler named `cc`.
- `build/recipes/dev-env/setup.sh`, run once. It provides the LoongArch cross compiler in `build/env/bin`, the sysroot in `build/env/sysroot` and libdrm's `drm.h` in that sysroot.

## Commands

Run them on the build host from this directory:

```bash
cargo xtask ci                  # fmt, clippy, tests, docs, profile toolchain tests and LoongArch checks, LoongArch clippy and tests under QEMU, gen-isa regeneration check, uapi-layout, encoder differential test, SRD differential test, tile differential test, detile differential test, CB surface differential test, apply differential test, fuzz crate fmt clippy and build, parity corpus
cargo xtask uapi-layout         # check the Rust uAPI against both C copies of gsgpu_drm.h
cargo xtask encoder-difftest    # compare the Rust lg1xx-isa family encoders against the C lg1xx_encoder.c, word for word, on the host
cargo xtask srd-difftest        # compare the Rust SRD encoders against the C lg1xx_state_map.c SRD encoders, word for word, on the host
cargo xtask tile-difftest       # compare the Rust tiling permutation family against the C lg1xx_state_map.c tiling functions, word for word, on the host
cargo xtask detile-difftest     # compare the Rust detile buffer functions against the C lg1xx_state_map.c detile functions, return value and dst bytes, on the host
cargo xtask cb-surface-difftest # compare the Rust cb_surface slot writer against the C lg1xx_state_map.c cb_surface, slot for slot, on the host
cargo xtask apply-difftest      # compare the Rust apply slot writer against the C lg1xx_state_map.c apply, slot for slot, on the host
cargo xtask parity-corpus       # compile the Rust and C++ compilers over the same serialized NIR blobs and compare the dwords and register counts
cargo xtask corpus-capture      # regenerate rust/corpus/ blobs and manifest.json from the seed fixtures
cargo xtask gen-isa             # regenerate the lg1xx-isa tables from truth/isa/instbits.tsv. Add --check to verify without writing
cargo xtask gen-nir             # regenerate the checked-in NIR intrinsic metadata from the Mesa build tree. Add --check to verify without writing
```

`ci` reads `cargo metadata`. Every crate must set `rust-version`. A crate whose `rust-version` differs from the workspace one is in a profile: `ci` tests it on that toolchain on the host and type-checks it on that toolchain for LoongArch, both with rustc warnings denied (`RUSTFLAGS=-D warnings`, which does not cover cargo's own warnings). It fails if it breaks a `mesa` profile rule (see Rules).

`uapi-layout` has two parts:

1. Completeness. It reads both C copies of `gsgpu_drm.h`: the kernel header `src/kernel/tree-stride2/kernel-staging/include/uapi/drm/gsgpu_drm.h` and the libdrm copy `bridge/libdrm-gsgpu/include/drm/gsgpu_drm.h`.
   - Each copy is preprocessed by `cc` and by the cross `gcc`. The two reads must give the same defines, enum constants, types and members, so code under `#ifdef __loongarch__` cannot hide.
   - Defines come from `-dM`, minus the macros of the `drm.h` the copy includes (the sysroot libdrm `drm.h` for the kernel copy, the sibling `bridge/libdrm-gsgpu/include/drm/drm.h` for the libdrm copy).
   - Types come from the struct, union and enum definitions in the copy itself, including members of anonymous structs and unions. The gate fails if the copy includes a file outside the include chain of that `drm.h`.
   - The scanner skips `__attribute__((...))`, `[[...]]`, `__extension__` and an enum's fixed type. It fails on syntax it does not understand: a `{` at file scope outside a struct, union or enum definition, a `{` inside a member, a `struct`, `union` or `enum` keyword not followed by a tag, `{` or an attribute, a struct or union definition without a tag at file scope, an unnamed bit-field, or a parenthesis before the member name (such as a function pointer member).
   - The gate fails if either copy has a define, enum constant, struct, union or member with no Rust mirror. Function-like macros must be on an allowlist. For the kernel header it also fails if Rust lists a type or member the header lacks.
2. Layout. Rust prints a `_Static_assert` for every constant, type size, alignment, field offset and field type. The host facts come from the host build. The LoongArch facts come from xtask built for LoongArch and run under QEMU. Each set is compiled with its own compiler (`cc`, then the cross `gcc`) against both copies.

The kernel header is the ABI the driver implements, so it wins. The libdrm copy differs from it, and `crates/xtask/src/uapi_layout.rs` lists each known difference:

- `LIBDRM_LACKS`: constants the libdrm copy does not define. The gate fails once the copy defines one.
- `LIBDRM_DIFFERS`: constants the libdrm copy defines with another value (`GSGPU_HW_IP_NUM` is 8 there and 9 in the kernel). Each entry stores the libdrm value, and the gate fails once the copy drops the constant or changes that value.
- `LIBDRM_ONLY`: defines, types and members only the libdrm copy has. The gate fails once one leaves the copy or Rust mirrors it.

Any difference not on these lists fails. Mesa's `loonggpu_drm.h` is another copy, not checked here.

## Rules

- The toolchain is pinned in `rust-toolchain.toml`. A test keeps its major.minor equal to the workspace `rust-version`. Workspace lints deny every clippy `all`, `pedantic` and `cargo` warning.
- Crates in the `mesa` profile set the `rust-version` that `MESA_RUST_VERSION` in `crates/xtask/src/ci.rs` names. They must build and pass their tests on that toolchain for the host, and type-check on it for LoongArch. They use edition 2024 for the package and every target, and have no build script, no normal dependency outside the workspace and no `[features]`. `ci` enforces each of those four rules. Whether Mesa's meson can build them later is checked by hand through `build/recipes/mesa-rust-probe/probe.sh`, not by `ci`.
- No `#[allow]`. Use `#[expect(lint, reason = "...")]` on the smallest item.
- The one exception is a generated-bindings crate. `lg1xx-nir-bindings` holds bindgen output, so it does not inherit the workspace lints and carries a crate-level `#![allow]` for the lints bindgen output trips, listed in `src/lib.rs`. Its `Cargo.toml` carries an empty `[lints]` table, cargo's marker for a deliberate opt-out, and no ci gate decides which crates may opt out, so that stays a convention: keep generated crates out of the strict set and hand-written crates in it.
- `lg1xx-parity` is a standalone workspace root outside `crates/*` with an empty `[workspace]`, so it cannot inherit the workspace lints at all. `ci` runs a default clippy and fmt step on it on the host. The workspace restriction lints (unwrap_used, expect_used, print_stdout) do not apply, and its replay bin prints to stdout by design.
