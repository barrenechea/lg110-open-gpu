# lg1xx_aco: ACO skeleton (LG1xx encoding layer replacement)

> English translation of [README.cn.md](README.cn.md), the Chinese original. If they differ, the original wins.

M2a deliverable: structurally replicate the "NIR→GCN SSA / instruction selection / scheduling / RA" semantic layer of `src/amd/compiler/` (ACO)
inside the LG1xx driver, and swap out the whole encoding layer for `lg1xx_encoder`.

## Directory structure (mapped to ACO)

| This directory | ACO counterpart | Role |
|---|---|---|
| `lg1xx_aco_ir.h/.cpp` | `aco_ir.h/.cpp` | Semantic SSA IR (opcode/operand/block/program) |
| `instruction_selection/` | `instruction_selection/` | Instruction selection (NIR→semantic IR, currently a validation stub) |
| `lg1xx_aco_scheduler.*` | `aco_scheduler*.cpp` | Scheduling (currently identity order) |
| `lg1xx_aco_ra.*` | `aco_register_allocation.cpp` | Register allocation (currently identity allocation) |
| `lg1xx_aco_assembler.*` | `aco_assembler.cpp` | **Encoding layer: semantic op → `lg1xx_enc_*()`** |
| `lg1xx_aco_pipeline.*` | `aco_interface.cpp` | Pipeline glue: isel→sched→ra→assemble |
| `INTERFACE-SPLIT.cn.md` | - | Three lists: reusable / must replace / encoder interface |

## Boundaries

- The semantic layer (IR/isEL/sched/RA) **contains no bit layouts at all**. Only `lg1xx_aco_assembler.cpp`
  touches encoding, and it delegates all of it to `lg1xx_encoder.c` (byte-identical in origin to `tools/isa/lg1xx_asm.py`).
- Self-contained: depends only on `<cstdint>`/`<vector>`/`<cstdio>` and `lg1xx_encoder.h`,
  with no Mesa/NIR/AMD headers. It can be compiled standalone or linked into `liblg1xx.a`.
- Compiled into the build: see `drivers/lg1xx/meson.build` (`files_lg1xx_aco`).

## Next steps

- **M2b**: fill in the NIR→semantic op mapping in `instruction_selection/` (per `逆向/参考/ISA映射表补全.md`).
- **M2c**: replace `lg1xx_aco_ra.*` with real RA and `lg1xx_aco_scheduler.*` with real scheduling (waitcnt/NOP).
- **M2d**: beyond `exp`/`interp_mov`, add interpolation (barycentric slow path) and texture (MUBUF format) selection.
