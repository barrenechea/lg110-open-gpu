# lg1xx_aco — ACO 骨架（LG1xx 编码层替换）

[English](README.md) | 简体中文

M2a 交付：把 `src/amd/compiler/`（ACO）的「NIR→GCN SSA/指令选择/调度/RA」语义层
结构复刻到 LG1xx 驱动内，编码层整块换成 `lg1xx_encoder`。

## 目录结构（对应 ACO）

| 本目录 | 对应 ACO | 角色 |
|---|---|---|
| `lg1xx_aco_ir.h/.cpp` | `aco_ir.h/.cpp` | 语义 SSA IR（opcode/operand/block/program） |
| `instruction_selection/` | `instruction_selection/` | 指令选择（NIR→语义 IR，现为验证桩） |
| `lg1xx_aco_scheduler.*` | `aco_scheduler*.cpp` | 调度（现为恒等序） |
| `lg1xx_aco_ra.*` | `aco_register_allocation.cpp` | 寄存器分配（现为恒等分配） |
| `lg1xx_aco_assembler.*` | `aco_assembler.cpp` | **编码层：语义 op → `lg1xx_enc_*()`** |
| `lg1xx_aco_pipeline.*` | `aco_interface.cpp` | 管线胶水：isel→sched→ra→assemble |
| `INTERFACE-SPLIT.cn.md` | - | 可复用/必换/编码器接口三清单 |

## 边界

- 语义层（IR/isEL/sched/RA）**不含任何位布局**；只有 `lg1xx_aco_assembler.cpp`
  接触编码，且全部委托给 `lg1xx_encoder.c`（与 `tools/isa/lg1xx_asm.py` 字节级同源）。
- 自包含：仅依赖 `<cstdint>`/`<vector>`/`<cstdio>` 与 `lg1xx_encoder.h`，
  无 Mesa/NIR/AMD 头。可独立编译，也可链接进 `liblg1xx.a`。
- 编译进构建：见 `drivers/lg1xx/meson.build`（`files_lg1xx_aco`）。

## 后续

- **M2b**：`instruction_selection/` 填实 NIR→语义 op 映射（按 `逆向/参考/ISA映射表补全.md`）。
- **M2c**：`lg1xx_aco_ra.*` 换真 RA + `lg1xx_aco_scheduler.*` 换真调度（waitcnt/NOP）。
- **M2d**：`exp`/`interp_mov` 之外补插值（重心坐标慢路径）与纹理（MUBUF format）选择。
