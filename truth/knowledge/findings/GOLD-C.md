# 09-gold-c — LG110 闭源编译器 ISA 真值 + 离线编译器 harness 基线 + H6 离线门禁落地（金标 c 组）

## Xianzhuang

- **闭源编码管线已分解到底层**：`getBinaryCodeForInstr`@0x1b7a540 只产 AMDGPU/SI-VI 的中间 64 位值（`InstBits` 3669 项 @0x1f8f530），`encodeInstruction`@0x1b80220 再经 `GSGPUISAConv`@0x1a4bd20（dlopen `libisaconv.so` 的 `isa_conv`，加载失败回退自带 `LoongGPUComp_isa_conv`@0x1a4b8c0，280 条指令），按 17 类跳表 @0x1f0eb80 逐族 `decode_*` 重写为 LG1XX 最终字，最后按 `MCInstrDesc::Size` 小端逐字节写出（`runs/scratch/gpucomp-align/RESULT.md` §1–§3）。
- **我方位级编码 7 族与闭源产物逐字节相同**：SOPP / SOP1 / SMEM / VOP1 / VOP2 / VOP3-SUBF32 / VINTRP（PROVEN-A+B；VINTRP 由 `decode_VINTRP` 独立证实 byte3=`0xDC|subop` 及 attr/chan/slot/vdst 字段角色）。
- **闭源 golden shader 字节冻结**：`attr3_nouniform_closed` VS=34 dw/136 B（slot69 `0x009c0401`，sha 前缀 `21cba6e2`）、FS=46 dw/184 B（slot93 `0x00cc0202`，sha 前缀 `8a3f95f6`）；真机 readback 65536/65536 全通过，`GL_RENDERER=LoongGPU(TM) LG110 LLVM 8.0.1`。
- **离线编译器 harness 工作台基线全绿**：`tools/isa/x86bench/test.sh` PASS 8 / FAIL 0 / TOTAL 8（2026-09-09 18:13 CST），含 m2b 74/74、p1_cf 38/38、n1_glsl ACCEPT=31 REJECT=5、cf_gate 14/14、fuzz_diff 111 例（ACCEPT=97 / REJECT=12 / ERROR=2）。
- **H6 离线门禁稳定 PASS**：offline-gate 9 门（baseline-fingerprint / slots-zero-regress / src-tag-audit / srd-word4-zero-regress / src-compile / tfbo-35 / tile-model / lab-19-modes / h6-judge）自 `20260910-054716` 起至 `20260910-070250` 连续 14 次全 PASS；`h10-viewport/work/r14/gate3` 与 `h6-review/verify3/present-gate3` 同 9 门全 PASS，互为独立复现。
- **ACO 骨架 M2a 已落地**：语义层（IR / isel / sched / RA）不含位布局，只有 `lg1xx_aco_assembler.cpp` 接触编码并全部委托 `lg1xx_encoder.c`（与 `tools/isa/lg1xx_asm.py` 字节级同源）。
- **RUN 成本入账打通**：`RUN-0001@53561c0c8227` / `RUN-0002@7a8ad57455f2` 由 `record.py` 在 flock 内分配 id 并提交，`make all` → validate `records=28298 errors=0`、INTEGRITY `9 checks, 0 failed`、`MAKEALL_EXIT=0`。

## Panju

- 闭源库身份：**38140048 B**，sha256 `f8651e3eae63ba76fe7684d3f4fdeb73cecfacc8e0baf3ca5fbb8561c6b82d99`（3 份字节相同副本；`RESULT.md` §1.1）。
- 导出面：**22094** 个已定义 FUNC dynsym（FUNC 总数 22427），其中 `LoongGPUComp_LLVM*` 1007、C++ mangled `_ZN12loonggpucomp…` 21081（`RESULT.md` §1.2）。
- `.text` vaddr `0x5149c0` size `0x1821338`；Ghidra BLOCK size **25301816 B**；**Ghidra 地址 = ELF vaddr + 0x100000**（`RESULT.md` L160、L163）。
- `InstBits` @`0x1f8f530` 共 **3669 × uint64**；`InstBits[S_NOP]=0xbf800000`、`[S_ENDPGM]=0xbf810000`、`[S_WAITCNT]=0xbf8c0000`、`S_MOV_B32_vi=0xbe800000`、`V_ADD_U32_e32_vi=0x32000000`（`RESULT.md` L252、L255、L259）。
- 各族最终字前缀：SOPP `0xE0000000`、SOPK `0x80000000`、SOPC `0xC0000000`、SOP1 `0xD4000000`、SOP2 `0xA0000000`、SMEM `0xC8000000`、VOP1 `0xD8000000`、VOPC `0xD0000000`、VINTRP `0xDC000000`、VOP3 `0xE8000000`、DS `0xE4000000`、EXP `0xF0000000`、MIMG `0xF4000000`、MUBUF `0xF8000000`、MTBUF `0xFC000000`（`RESULT.md` §3.2 表）。
- S_WAITCNT 位域掩码：Vmcnt `0x0F`（ISA≥9 `0x3F`）、Expcnt `0x7`、Lgkmcnt `0xF`、Waitcnt `0xF7F`（ISA≥9 `0xCF7F`）（`RESULT.md` L366-L369）。
- `isLG1XX3Encoding` = `(STI->FeatureBits[192] >> 59) & 1`，单 subtarget feature 位（`RESULT.md` L401）。
- 反汇编规模：`isa_conv` **280** 条指令 @`0x1a4b8c0`、`GSGPUISAConv` **60** 条 @`0x1a4bd20`、`predecode` **114** 条 @`0x1a4ad80`（`RESULT.md` L276、L289、L313）。
- **MUBUF 分歧 D1（最高优先）**：闭源 `buffer_load_format_xyzw` → `0xf8100003 0x08040100`（第二样本 word1 顶字节 `0x01`，可变域）；我方 `lg1xx_encoder.c:332-338` → `0xF8200003 0x80040100`。byte2 常量 0x20 vs 0x10，word1 顶字节硬编码 0x80（`RESULT.md` L455-L461）。
- **VOP3 修饰符分歧 D2**：闭源 `v_sub_f32_e64 v0,v0,s2` → `0xe8102001`，加 `|v0|` → `0xe8102003`，`v_fma_f32 v0,|v0|,v1,-s2` → `0xe81cb10b`；我方 flags 只编 `src0_vgpr<<0|src1_vgpr<<3|src2_vgpr<<6`，无 ABS/NEG 位（`RESULT.md` L473-L474、L480-L486）。
- **VOP3 FMA 待定 D3**：闭源字 `0xe81cb10b` 表观 opcode `0x1CB1`，我方 `LG1XX_VOP3_FMA_F32=0x1CB0`；差 1 位，可能是 CLAMP（`RESULT.md` L488）。
- VINTRP 定论 D4：`decode_VINTRP` @0x1a4b568 → `0xDC000000|w[17:16]<<24|w[15:10]<<18|w[9:8]<<16|w[7:0]<<8|w[25:18]`，与我方字段角色一致，**保持不改**（`RESULT.md` L495-L501）。
- R4 补采：**47** 条指令级样本 / **51** 用例 / **4** 例硬阻塞；`v_bcnt_u32_b32=0x28B0`、`v_alignbit_b32=0x1CE0`、`v_addc_u32=0x11C0`、`v_subb_u32=0x11D0`、`v_ldexp_f32=0x2880`（修正旧表误记 `0x11F0`）；VOPC f32 组 `0x04`、i32/u32 组 `0x0C`，18 逻辑条件坍缩为 16 个唯一 e64（`r4_opmap/README.md` L19-L27）。
- closed_golden 冻结：VS `bo_h19_off105208000.bin` @VA `0x105208000`，34 dw/136 B，slot69 `0x009c0401`，前 16 dw sha 前缀 `21cba6e2`；FS `bo_h20_off10520c000.bin` @VA `0x10520c000`，46 dw/184 B，slot93 `0x00cc0202`，sha 前缀 `8a3f95f6`（`m2b/closed_golden/README.md` L11-L12，并纠正口述「VS 40 dw」）。
- x86bench 基线（2026-09-09 18:13 CST）：m2b **74/74**、p1_cf **38/38**（字节判据 `e0000204`/`e0fffd05`/`e0ffff02`）、n1_glsl **ACCEPT=31 REJECT=5**（36 例）、cf_gate **14/14**、fuzz_diff **111 例 ACCEPT=97/REJECT=12/ERROR=2**（findings high=36 mid=11 info=9；`L3-fetch-format=0`、`L3-vaddr-clobber=0`）；`libnir.a` = **237 个对象**、8 个静态库、构建目录 92 MB（`x86bench/README.md` L63-L87）。
- n1_glsl 语料：24 个手写最小 GLSL + 10 个 glmark2 组装 = 基线 36 例；17 场景扩展 **73** 例（`n1_glsl/README.md` L26-L34）。
- cf_gate：P0 门禁 14 例、R1 负例门禁 **6/6**；R2 探针 `cf_li_loop` 在 `--ra=p3` 下 **0 truncation / 0 conflict**，P2-lite 下 1/1（`cf_gate/README-p3-p5.md` L3、L16、L33）。
- H6 离线门禁轮次：8 门时代（`...031154` 8/8 PASS）→ 加 `src-compile` 成 9 门（`...041424` 起）；失败轮次 5 次：`...031554`（tag-audit+srd-word4 FAIL）、`...031944`/`...032309`/`...045222`（slots-zero-regress FAIL）、`...032456`（slots+tag FAIL）、`...040712`/`...040933`/`...054520`（tag-audit FAIL）。
- 门禁判据读数：slots-zero-regress **3225 行逐字节相同**、srd-word4 **image SRD 8 dword 相同**、baseline-fingerprint **39 文件**、src-compile `PASS=16 FAIL=0 ENV=0 SKIP=0`、tfbo-35 `35 CHECK(S) PASSED`、tile-model `cell4_add2=0.9375 / grid4x4_16gray=0.7500`、lab-19-modes 19/19、h6-judge `ours=H6-BUG-INTERP-VARYING / closed=H6-OK-SYSVAL`（`h10-viewport/.../gate3/results.tsv` L1-L9）。
- H6 补丁审计复算：`diff slots_off.txt slots_on.txt | wc -l == 336`，按 **129 行/块**切分 block 0..4（256²）差异 **0**（`h6-offline/out/default-on-audit/README.txt` L3）。
- RUNBOOK 捕获口径：DRAW 包 GSPKT `op=0x89`，`slot69=((vs_bytes+20)<<16)|0x0401`、`slot93=((fs_bytes+20)<<16)|0x0202`；默认 40 program、单窗口 ≤3 提交、120 s 超时、成功率 ≥90%；VS 属性 fmt `0x15`=R32/`0x16`=RG/`0x17`=RGB/`0x18`=RGBA（`fuzz_diff/capture/RUNBOOK.md` L5-L6、L26、L51、L83、L109-L114）。
- RUN 成本：gate0 wall **84 s** / gpu_active **8.0 s** / 2 arms / submit ours **0**；coverage wall **149 s** / gpu_active **137.0 s** / 3 arms / submit ours **56**、gouraud **50**、closed `null`（`D2-f/README.md` L57-L61）。
- store 索引：`validate PASS records=28298 errors=0`；`claims=24841 refs=99717 verifies=6 evidence=2706 questions=637 runs=2`（`D2-f/README.md` L85-L86）。

## Zichan

- `runs/scratch/gpucomp-align/RESULT.md`（ISA 真值主档）+ `runs/scratch/gpucomp-align/{exports/instbits.tsv, exports/opnames.txt, exports/name_vaddr.txt, scripts/objdump_range.py, scripts/Lookup.java, disasm/enc_dispatch.txt, logs/batchA.log, logs/decoders.log}`
- `refs/closed/libloong-gpucomp.so.1`（sha `f8651e3e…2d99`）及其 2 份字节相同副本 `refs/loongarch-sysroot/usr/lib/loongarch64-linux-gnu/`、`refs/closed/dkms-src/usr/lib/loongarch64-linux-gnu/`；Ghidra 工程 `refs/closed/ghidra-proj/gpucomp.rep`
- `runs/scratch/T-SAN/lg1xx/lg1xx_aco/`（M2a 骨架，29 份副本字节相同，md5 `26802724e2569d5f7d43357e54af6bab`）；驱动源 `refs/mesa-modern/src/gallium/drivers/lg1xx/`（`lg1xx_encoder.c/.h`、`lg1xx_aco/lg1xx_aco_assembler.cpp`）
- `runs/scratch/T-SAN/tools/isa/x86bench/`（`setup.sh` / `build.sh` / `test.sh` / `common.sh`，构建目录 `refs/mesa-modern/build-lg1xx-x86/`）
- `runs/scratch/T-SAN/tools/isa/n1_glsl/`、`runs/scratch/T-SAN/tools/isa/r4_opmap/`、`runs/scratch/T-SAN/tools/isa/cf_gate/`、`runs/scratch/T-SAN/tools/isa/m2b/closed_golden/{vs.bin,fs.bin,README.md}`、`runs/scratch/T-SAN/tools/isa/fuzz_diff/capture/RUNBOOK.md`
- `runs/scratch/roles/offline-gate/out/20260910-070250/results.tsv`（最终 9 门 PASS）与 `runs/scratch/roles/offline-gate/out/20260910-031554|031944|032456|045222|054520/results.tsv`（失败档案）
- `runs/scratch/roles/h6-offline/out/regress/20260910-043529/results.tsv`（12 门含 r9-isa/d4-index/sv-audit）、`runs/scratch/roles/h6-offline/out/default-on-audit/`、`runs/scratch/roles/h10-viewport/work/r14/gate3/`、`runs/scratch/roles/h6-review/verify3/present-gate3/`
- `runs/scratch/roles/D2-f/` + `store/runs/`、`store/tools/record.py`、`_alloc/ledger.jsonl`
- 参考素材（上游 Mesa 24.0.5）：`runs/scratch/RU/a611/debian/mesa-24.0.5/src/drm-shim/README.md`、`.../src/amd/drm-shim/README.md`、`.../src/nouveau/drm-shim/README.md`、`.../src/freedreno/computerator/README.rst`、`.../docs/header-stubs/README.rst`

## Weijue

- **D1 MUBUF 格式字/顶字节规则仍未反解**：`decode_MUBUF` 公式已导出，但需从 `getBinaryCodeForInstr` 的 `BUFFER_LOAD_FORMAT_*` case 推逆映射；错误 MUBUF 字 = 真机错误 shader，列为第一优先。
- **D3 需一次判决样本**：补一个无修饰的 `v_fma_f32 a,b,c` oracle 编译，区分「我方 opcode 差 1」与「byte1 bit0 是 CLAMP」。
- **D5 VOPC 前缀未定**：库 `0xE8` 走 VOP3、`0xD0` 走 VOPC(类8)，语料无 `v_cmp_*` 样本；**在拿到样本前不得改我方 VOPC 编码**。
- **驱动缺 SOPK 全族**（库有 `0x80000000|…`），大标量立即数路径未覆盖。
- **MIMG opcode 号未证**：`image_sample` 暂用 SI `0x20`（VI 疑为 `0x1B`）；DS 64 位 pair flag、inline-constant 字段值（`0x80/0xC0/0xF0`）、特殊寄存器表（m0/vcc/exec/scc）均为 INFERRED 或 UNKNOWN。
- **反编译工具限制**：Ghidra 工程函数体只有 1 字节，C 输出会静默截断，所有 ISA 结论必须走 `loongarch64-linux-gnu-objdump`；`isInlineConstant`@0x1c01ec0 单次调用超时（rc=124）；25 MB `.text` 全量分析未完成；残留 `gpucomp.lock` 需删。
- **H6 已知缺口**：`knob-on-alias` 判 H6-ALIAS（修法 A 未覆盖，上真机前须限定验收范围或先修）；`d4-index` 驱动无 IBO 取指；`sv-audit` 审计 8 项 DEFECT；`cf_phi_const` 为 ISEL 缺口（`ctx_const_vgpr` 查表 miss）。
- **各向限制**：x86bench 无法重生成闭源真值表（无 loongarch 闭源 .so），闭源真值与真机执行必须设备侧；fuzz_diff 有 2 例 ERROR（`glmark2/light-basic-tex-bilinear.frag`、`glmark2/light-phong.vert`，n1_glsl 侧未产出）。
- **D2 VOP3 ABS/NEG 不可编**：库用修饰符位，我方只能靠 `v_xor_b32` 等补偿；需补 modifier bit map。

## Weishenme

- **闭源库 = 改名 LLVM + AMDGPU 派生后端**，真正使之为 LG1XX 的是 `encodeInstruction` 内那层独立转换（`isa_conv` + `decode_*` + 外部 `libisaconv.so`）；因此「TableGen 中间值为 verbatim GCN/SI-VI」与「最终字为 LG1XX」两件事必须分开对待，才能解释 7 族全同而 MUBUF/VOP3 有差。
- **不用手写 NIR**：历史两次踩中「合成 NIR ≠ 真实 GLSL 管线」（vec3 format 假阳性、`glsl_type` vs `src_format`），故 n1_glsl 一律用真实 GLSL 走 Mesa 前端 → `lg1xx_nir_prepare` → ACO，并设 T0/T1/T2/T3 实证等级区分真机证伪与推断。
- **离线优先的取舍**：ACO 语义层刻意不含位布局，编码全部收口到 `lg1xx_encoder.c`，与 ISA 表字节级同源，使 x86 侧可零 GPU 迭代实现+单测，闭源真值与 .so 链接/真机执行红线留在设备侧。
- **失败史**：(a) 旧提取器按同一快照逐条读 38 条 DRAW，误得全部 `.bin` 撞成同一段 54-dw VS/4-dw FS，根因是 shader BO 在同一 VA 被反复 map/unmap，现以 `va_reused`/`length_match`/`endpgm_ok` 三判据封堵；(b) 我第一遍把 `decode_VINTRP` 常量误算为 `0x70000000`，产生假分歧，Python 复算后转为 MATCH；(c) 离线门禁 5 轮 FAIL 分别来自无标签 hunk（src-tag-audit）与旋钮默认开时 slots/SRD 被改动，最终以零回归 + 标签审计 + 显式 env 门控收敛；(d) D2-f 首次 `make all` 因并发刷新 `INST-0002` sha（`1616c079`→`d4f1009f`）致 2 条遗留记录瞬时 INVALID，重跑即清，按「照登不静默」记录而非掩盖。
- **H6 默认开审计**：两补丁（T-CB-GEOM-ALIGN、T-VIEWPORT-DERIVE）在 256² 五个 block 上零差异，故小尺寸旋钮开关安全；H6-ALIAS 只在混合探针暴露，成为上真机的显式限缩条件。
