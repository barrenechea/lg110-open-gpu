English | [简体中文](https://github.com/barrenechea/lg110-open-gpu/wiki/Home-zh-CN)

# lg110-open-gpu: open-source GPU driver stack for the Loongson 7A2000 (LG110)

This project drives the LG110 GPU of the Loongson 7A2000 with an open-source stack: the `gsgpu` kernel driver, the Mesa `lg1xx` userspace driver and the in-house `lg1xx_aco` instruction compiler. It replaces the vendor's closed-source LoongGPU driver. The only closed-source part kept is the CP firmware: `firmware/` holds every data file of Loongson's firmware package byte for byte, and the driver loads `lg100_cp.bin` from it. Its license allows unmodified redistribution on Linux, with one open question recorded in the [wiki](https://github.com/barrenechea/lg110-open-gpu/wiki/Home#firmware-and-licensing).

The repository is an export of an intermediate research state. Real GPU submission works, and glmark2 runs on the hardware at 100-206 fps in most scenes. The image still has known defects, such as Y mirroring and missing rows. This is not an out-of-the-box driver. Every defect is located and documented in the [Known Issues](https://github.com/barrenechea/lg110-open-gpu/wiki/Known-Issues) wiki page.

## Repository layout

| Directory | Contents |
|---|---|
| `src/kernel/` | Open-source gsgpu kernel driver source in `tree-stride2/` (**in-service attributable source**) and `patches-upstream-adapt/` |
| `src/userspace/mesa-lg1xx/` | Mesa lg1xx GL driver + winsys + `lg1xx_aco` instruction compiler source |
| `src/userspace/mesa-integration-patch/` | Historical full diff of the Mesa tree (2026-09-13). `setup.sh` does not use it: the build comes from `src/userspace/mesa-lg1xx/` |
| `truth/isa/` | **ISA truth tables** (3669 InstBits entries, reproducible) |
| `truth/oracle/` | Golden targets (closed-source stack comparison baseline, ISA logs, r5/p4 recorder source) |
| `truth/rules/` + `truth/knowledge/` | Reproducible gate scripts + knowledge documents (topics/findings) |
| `bridge/ddx/` | DDX `xf86-video-loongson` (public MIT) + playbook scripts |
| `bridge/libdrm-gsgpu/` | libdrm + gsgpu API (glue layer, includes patch `0001-add-gsgpu-API-for-libdrm-2.4.134.patch`) |
| `rust/` | Rust port workspace: `lg1xx-compiler-core` (the semantic SSA IR of the compiler), `lg1xx-isa` (the LG110 ISA), `lg1xx-uapi` (gsgpu uAPI, checked against the kernel header) and `xtask` ([README](rust/README.md)) |
| `build/recipes/` | Build recipes, the dev environment script and a command archive |
| `firmware/` | Every data file of Loongson's `firmware-loongson-graphics` package, byte for byte: `lg100_cp.bin` (in service), `lg200_cp.bin`, license text (its `copyright` file), changelog |
| `demos/` | Real-hardware verification tools: `GLSHIM.c` · `CORNER.c` · `SHOW.c` + evidence images ([manual](https://github.com/barrenechea/lg110-open-gpu/wiki/Demos)) |
| `vendor/kernel-gpl/` | Vendor GPL kernel source (publicly redistributable, used with attribution) |
| `docs/` | The internal tree's rules (`RULES.md`, `RULES.cn.md`) and the `verify.sh` gate script |

## Build and verify

`setup.sh` needs passwordless `sudo`: it runs `sudo -n` to install host packages and to extract the Debian sysroot and toolchain.

```bash
bash build/recipes/dev-env/setup.sh   # builds the C reference environment on Ubuntu 26.04
bash docs/verify.sh                   # runs the gates
```

## Documentation

The narrative documents live in the wiki:

- [English wiki](https://github.com/barrenechea/lg110-open-gpu/wiki)
- [简体中文 Wiki](https://github.com/barrenechea/lg110-open-gpu/wiki/Home-zh-CN)

## License

| Part | License |
|---|---|
| Mesa lg1xx / lg1xx_aco (src/userspace) | MIT |
| Kernel gsgpu (src/kernel, vendor/kernel-gpl) | GPL-2.0 |
| DDX xf86-video-loongson (bridge/ddx) | Public MIT |
| Rust workspace (rust/) | MIT |
| firmware/ | Loongson EULA, the licence of Loongson's `firmware-loongson-graphics` package (Linux Exception allows unmodified redistribution, see `firmware/LOONGGPU-firmware-EULA.txt`) |

## Acknowledgements

Loongson (hardware and CP firmware), the Mesa/Gallium community, glmark2, llvmpipe (software comparison stack).
