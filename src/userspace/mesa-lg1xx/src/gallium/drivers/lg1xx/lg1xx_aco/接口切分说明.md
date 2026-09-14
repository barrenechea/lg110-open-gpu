# lg1xx_aco 接口切分说明

> M2a 交付物。本目录是 `src/amd/compiler/`（ACO）的 **LG1xx 骨架切分**：语义层
> （SSA/指令选择/调度/RA）结构与接口按 ACO 复刻，编码层整块换成 `lg1xx_encoder`。
> 与 B5 结论（`驱动/调研/LG1xx编译器后端选型.md` §2/§4）逐条对齐。

## 一、可复用清单（语义层，位编码无关）

ACO 的**语义层**操作的是「哪种指令、哪些操作数、哪些寄存器」——与位编码无关，
LG1xx 整块复用（B5 §2.1）。本骨架已落成的对应模块：

| ACO 源 | 本目录对应 | 复用结论 |
|---|---|---|
| `aco_ir.h` / `aco_ir.cpp`（SSA IR） | `lg1xx_aco_ir.h/.cpp` | ✅ 复刻语义 IR（opcode/operand/block/program），**零位布局** |
| `instruction_selection/aco_select_nir*.cpp` | `instruction_selection/lg1xx_aco_isel.h/.cpp` | ✅ 复用「NIR→语义 IR」分层（现为验证通过桩，M2b 填实） |
| `aco_scheduler*.cpp` | `lg1xx_aco_scheduler.h/.cpp` | ✅ 复用调度分层（现为恒等序，M2c 填实） |
| `aco_register_allocation.cpp` / `aco_spill.cpp` | `lg1xx_aco_ra.h/.cpp` | ✅ 复用 SGPR/VGPR 分离 RA 语义（wave32 更简单，无 hi 半） |
| `aco_lower_subdword.cpp` | ——（骨架不引入） | ✅ 直接关闭（LG1xx 无 SDWA，走 gfx6/7 no-subdword 路径） |

**复用前提（B5 §3.8 已实证）**：SGPR/VGPR 统一编号、EXEC/VCC（wave32=32-bit）、
SMEM/MUBUF/EXP/VINTRP 族、`s_waitcnt`（vmcnt/expcnt/lgkmcnt）依赖语义均与 GCN 同源，
故语义层可原样移植。

## 二、必换清单（位布局 + ABI 桥）

| 项 | ACO 源 | 替换方式 | 状态 |
|---|---|---|---|
| **编码层（位打包）** | `aco_assembler.cpp` | 换成 `lg1xx_aco_assembler.cpp`：语义 op→`lg1xx_enc_*()` 调用族 | ✅ 已落 |
| **opcode 表** | `aco_opcodes.py`（gfx6/gfx7 编号） | 换成 `lg1xx_encoder.h` 的 LG1xx 编号表（SOP1=GCN−3、SOP2=0x140\|压缩、VOP3=0x1000\|V<<4、MUBUF=VI、DS/SOPC/SMEM/SOPP=GCN） | ✅ 已落（R3-b delta） |
| **格式选择** | `aco_lower_to_hw_instr.cpp`（e32/e64/VOP3 选择） | LG1xx 几乎全走 e64/VOP3（仅整数 add/sub/subrev carry 族有 e32）；骨架在 assembler 内按 op 直接定格式 | ✅ 骨架按 op 直选 |
| **ABI 桥** | `aco_interface.cpp` + `aco_shader_args.*` + `radeon_info` | 换成精简 `lg1xx_shader_args`（VS/FS only）+ `.LoongGPU.config`（M2d 落，暂不在骨架） | ⏳ M2d |
| **f16 / legacy-clamp / interp.p1/p2 / image** | gfx8+ / AMD 特有 | 定论不支持：f16 lower 到 f32；interp 仅 `interp.mov`；纹理走 MUBUF format（R3-b 结论） | ⏳ M2b/M2d |

## 三、编码器接口（组装边界 = `lg1xx_encoder` 的 emit 族）

编译器产出「语义指令流」，编码器负责「语义→字节」（B5 §4 设计原则）。本骨架的
assembler 是两者之间的**唯一接口点**，逐族调用如下：

| 语义族 | `lg1xx_aco` Opcode | 调用的 `lg1xx_enc_*` | 操作数约定 |
|---|---|---|---|
| SOPP | `s_endpgm/s_branch/s_waitcnt` | `lg1xx_enc_sopp(out, op, imm16)` | `aux[0]=imm16` |
| SMEM | `s_load_dword/dwordx4` | `lg1xx_enc_smem(out, op, sdst, sbase, imm)` | `dst`=sdst(S)、`src[0]`=sbase(S)、`aux[0]`=imm |
| SOP1 | `s_mov_b32` | `lg1xx_enc_sop1(out, op, src0, sdst)` | `src[0]`=S/imm、`dst`=S |
| SOP2 | `s_add_i32/s_and_b32/s_and_b64/s_mul_i32/s_lshl_b32` | `lg1xx_enc_sop2(out, op, src0, src1, sdst)` | `src[0..1]`=S/imm、`dst`=S |
| VOP1 | `v_mov_b32` | `lg1xx_enc_vop1(out, op, src0, vdst)` | `src[0]`=S/V/imm、`dst`=V |
| VOP3 | `v_add_f32/v_mul_f32/v_sin_f32/v_cos_f32/v_cvt_f32_ubyte0/v_mul_i32_i24/v_mul_u32_u24/v_mul_hi_i32` | `lg1xx_enc_vop3(out, op, src0, src1, src2, vdst)` | `src[0..2]`、`dst`=V |
| VOPC | `v_cmp` | `lg1xx_enc_vopc(out, cond, is_unsigned, src0, src1, sdst)` | `aux[0]`=cond(1..6)、`aux[1]`=unsigned |
| EXP | `exp` | `lg1xx_enc_exp(out, tgt, en, done, vm, s0..s3)` | `src[0..3]`=V、`aux[0]`=tgt、`aux[1]`=en、`aux[2]`=done、`aux[3]`=vm |
| MUBUF | `buffer_load_dword/dwordx4/format_xyzw/store_format_xyzw` | `lg1xx_enc_mubuf(out, op, vdata, srsrc, offset, vaddr)` | `src[0]`=vdata(V)、`src[1]`=srsrc(S)、`src[2]`=VADDR(V，IDXEN 索引)、`aux[0]`=offset |
| DS | `ds_read_*/ds_write_b32/ds_*_rtn_*` | `lg1xx_enc_ds(out, op, addr, vdst, data)` | `src[0]`=addr(V)；read 用 `dst`、write 用 `src[1]`、atomic 用两者 |
| VINTRP | `interp_mov` | `lg1xx_enc_interp_mov(out, attr, chan, vdst, param)` | `aux[0]`=attr、`aux[1]`=chan、`aux[2]`=param、`dst`=V |

**关键约束（编码器已内建，编译器只认助记符）**：
- MUBUF 走 IDXEN+VADDR（`src[2]`=索引 VGPR）；soffset 恒为内联 0（`lg1xx_enc_mubuf` 不接 soffset），需要真实 soffset 时须改走 `lg1xx_enc_mubuf_ex()`（当前无汇编器调用点）；
- VOP 默认发 VOP3（e64），仅进位族特判 e32；
- 64 位对在 SALU 用 base 寄存器 + 变体位（enum 内建），在 DS word1 **不置 0x80**；
- 内联常量/字面量解析（0x80+/0xC1−/0xF0+float/0xFF）由 `resolve_operand` 统一处理。

## 四、验证

- `tools/isa/m2a/test_m2a` 手工构造极小 IR → `lg1xx_aco::compile_program` →
  与 `tools/isa/lg1xx_asm.py` 的 `r3b_vop3` / `r3b_ds` / `r3b_mubuf_fmt` / `exp`
  自测样本**逐字一致**。
- 编码器本身：`tools/isa/test_encoder`（45 例）+ `lg1xx_asm.py` 全自测，全绿。
