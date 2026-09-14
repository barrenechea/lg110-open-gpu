# 09-gold-b - LG110 开源驱动 part2：ACO 骨架、编码器/ISA 定谳、离线门与真机 runbook 的证据基线

本层覆盖 `09-gold.part2.tsv` 的 100 份输入（2 份 RESULT.md、1 份 RUNBOOK、1 份 PLAN、7 份工具
README、27 份同 sha 的 `lg1xx_aco/README.md`、上mesa README、60+ 份 `results.tsv`）。核心两条
权威线：**GFX8 寄存器权威**（`gfx8-authority/RESULT.md`）与**闭源编译器 `libloong-gpucomp.so.1`
的字节级 ISA/编码器真值**（`re-gpucomp-full/RESULT.md`）。离线门以 `results.tsv` 的机器判词为
准；真机 P4 只有 runbook，本层不得运行。

## Xianzhuang (what works now; cite verdict tokens and readings)

- **ISA 生成锚定 PASS**：本芯片 3D 块判定为 `GFX8-derived (same-number-same-name)`；共享寄存器名
  1196 个，其中 1193 个满足 `abs(mm×4)==sid.h`（99.75%），仅 3 处 mismatch，均非本项目锚点。
  ⇒ GFX8 头文件可作为命名/编号/位域的合法权威（`gfx8-authority/RESULT.md:15,25-30,49,53`）。
- **K2 冲突重判 PASS**：10 条 `GFX8-NUMBER-DIFFERS`、3 条 `CONFIRMED-IN-GFX8`、2 条
  `BARE-ABS-RESOLVES-TO`、4 条 `NAME-ABSENT-IN-GFX8`；17 个原 UNKNOWN 槽位重新可解
  （`RESULT.md:65-70,85`）。
- **闭源编译器编码器定谳 PASS**：`getBinaryCodeForInstr@0x1b7a540` 的二分派发 + 两张 opcode
  跳表被完整重放，**3669/3669 opcode → case body（79 个不同 body），3669/3669 逐 opcode Value
  公式**，0 未解（`re-gpucomp-full/RESULT.md:32-36,216-218`）。
- **Ghidra `bstrins.d` 语义修复 PASS**：根因是上游 Ghidra issue #9434；本轮把三处半修彻底改为
  `local repl:8 = RJsrc & mask;`，重建 4 个 `.sla`，在新 JVM 上复现闭源自身字节
  （`decode_VOP3`→`0xe8102001 0x00000200`、`decode_MUBUF`→`0xf8100003 0x08040100`）
  （`RESULT.md:18-28,125-160,174-181`）。
- **驱动新增编码 helper 位级一致 PASS**：`lg1xx_enc_mubuf_ex` / `lg1xx_enc_vop3_mod` /
  `lg1xx_enc_sopk` 三条均 CONFIRMED；VOPC e64 走 VOP3（`0xE8` 前缀）正确，无需改动
  （`RESULT.md:473,587-597`）。
- **离线门主流全绿 PASS**：`h10-viewport/r14/gate2` 与 `h6-offline/20260910-054628` 同时给出
  `slots-zero-regress`（3225 行逐字节）、`srd-word4`（image SRD 8 dword 逐字节）、
  `src-compile`（PASS=16 FAIL=0）、`tfbo-35`（35 CHECK）、`lab-19-modes`（19/19 逐字节）、
  `h6-judge` PASS（`ours=H6-BUG-INTERP-VARYING / closed=H6-OK-SYSVAL`）（gate2 L1-L9；
  054628 L1-L7）。
- **R9/R91 判定链可用**：`r9-isa` PASS（合成=1 真机阴性=0 我方产物=0）；`20260910-110357`
  给出 `R91-SLOTS PASS`、`R91-TFBO PASS`、`R91-PROBE PASS`（054628 L8；110357 L2,L6）。
- **ACO 骨架 M2a 交付**：27 份 `lg1xx_aco/README.md` 逐字节同 sha（`dde4f416…3cb2`），语义层
  自包含、编码层全委托 `lg1xx_encoder.c`（`…/lg1xx_aco/README.md`，目录结构表）。
- **工具层 README 结论已入库**：`h_extract`（低 16 位提取编码）、`m4`（v_mbcnt/EXP/SOP1 位）、
  `shaders`（5 编译器 + 2 手编探针）、`fuzz_diff`（离线差分 oracle）均给出一句话定谳与字节。

## Panju (decisive evidence: numbers + units + sha256; each line names its source file)

- `gfx8-authority/RESULT.md` `sha256=645871c2…b19d`：`gfx_8_0_d.h mm* = 2633`、`sid.h R_* = 1222`、
  共享名 1196、命中 1193、mismatch 3，比例 `99.75%`（L23-30）。
- 同文件 L37-45：`SPI_PS_INPUT_ENA abs=0x286CC / mm=0xa1b3`、`SPI_SHADER_PGM_RSRC1_PS=0x00B028
  / 0x2c0a`、`SPI_SHADER_USER_DATA_VS_0=0x00B130 / 0x2c4c`，均 `SAME-NUMBER-SAME-NAME`。
- 同文件 L76-83：`CB_COLOR0_PITCH=0x28C64`、`CB_COLOR0_SLICE=0x28C68`、`CB_COLOR0_INFO=0x28C70`、
  `DB_DEPTH_INFO=0x2803C`、`DB_Z_INFO=0x28040`、`DB_Z_READ_BASE=0x28048`、`DB_Z_WRITE_BASE=0x28050`、
  `PA_CL_VPORT_XSCALE=0x2843C`、`SPI_SHADER_PGM_RSRC3_VS=0xB118`、`SPI_PS_INPUT_CNTL_0=0x28644`。
- 同文件 L116：`grep -rn 'WAIT_REG_MEM|VM_INVALIDATE|PFP_SYNC_ME' refs/closed/… → 0 hits`；L106 我方
  不做 GPU TLB invalidate（内核 `loonggpu_ib.c:146` 每个 job 调 `loonggpu_vm_flush`），L121 KCD 为
  `mb(); /* TODO */` + 硬编码 vmid 4-7。
- `re-gpucomp-full/RESULT.md` `sha256=79ca6d42…b253`：`Opcode→case body 3669/3669`、`Value 公式
  3669/3669`、`distinct bodies 79`、`分析函数 56392`、`body>4B 55820`（L214-218）。
- 同文件 L332-336,373,397 的闭源 oracle（闭源 `closed_lib_sha256=f8651e…2d99`）：
  `s_mov_b32 s8,0→0xd4008008`、`v_mov_b32_e32 v0,s2→0xd8010200`、
  `v_sub_f32_e64 v0,v0,s2→0xe8102001 0x00000200`、
  `buffer_load_format_xyzw v[1:4],v0,s[4:7],s8 offen→0xf8100003 0x08040100`，全部 exact match。
- 同文件 L417-428,431：内联常量字段值 **PROVEN**：整数 `0x80+v`、负整数 `0xC0-v`、
  `0xF0=0.5/0xF1=-0.5/0xF2=1.0/0xF8=1/2π`、literal `0xFF`；SGPR→`n`、VGPR→`0x100|n`。
- 同文件 L503：`EmitProgramInfoLGXX@0x1a52e00` 发出的 `.LoongGPU.config` tag 流
  `0xb848/0xb84c/0xb860/4/8` 与驱动 `lg1xx_shader_config[10]` 完全一致；L568
  `LG1XX_VOP3_FMA_F32 = 0x1CB0` 正确（byte1 bit0 实为 src2-NEG，即 word0 bit8）。
- 同文件 L543-557：`+0xd8/+0xdc/+0xe8/+0xf4/+0xf8` 归属 `LGXXMachineFunctionInfo`（0x1d8 字节，
  ctor `0x1b461c0`）；语义标签仍 INFERRED，`+0x135` **UNKNOWN（全 .text 无此 store）**。
- `fuzz_diff/README.md` `sha256=fd66632c…c863`：固定 96 条 IR probe、glmark2 真实语料 67 个、
  全量差分 111 用例；首轮 4 个未实证 opcode 全部定谳 `EXP:0x0021`、`VOP3:0x1110 v_ashrrev_i32`、
  `VOP3:0x1600 v_exp_f32`、`VOP3:0x1610 v_log_f32`；前置修正：闭源 `.so` 只是 LLVM 后端、无
  GLSL/TGSI/NIR 前端（§0，`nm -D | grep -iE 'nir|glsl|tgsi'` 为空）。
- `h_extract/README.md` `sha256=24861fbd…d99ac`：`s_mov_b32 s0,0xffff → d400ff00 0000ffff`、
  `v_and_b32_e64 v3,v1,s0 → e8113001 03000001`；结论 `0xffff` **不能**当 32 位字面量塞 VOP3 src。
- `m4/README.md` `sha256=644fd5b1…07c4`：`v_mbcnt_lo=0x28C0`、`v_mbcnt_hi=0x28D0`；VOP3 源类型
  `bit0=src0 VGPR / bit3=src1 VGPR / bit6=src2 VGPR`；EXP `compr=bit10 / done=bit11 / vm=bit12`；
  `s_barrier=0xe000000a`；MUBUF soffset 不被 fork 内建暴露（恒 0）。
- `shaders/README.md` `sha256=8f63675c…9f78`：5 个编译器 shader `.text` 20–76 字节、`.LoongGPU.config`
  40 字节、`.note desc="loonggpu----gfx700"`；EXP 目标 `12=pos0 / 32=param0 / 0=mrt0`；
  `vs_triangle` 76 B 三顶点 `(-1,-1)/(1,-1)/(0,1)`；顶点属性取指 `llvm.loonggpu.init.exec.*`
  皆 `Cannot select`；store 探针目标 VA `0x1_00118000`、SRD format `0x0005f22c`。
- `p4/runbook.md` `sha256=b759de25…29a1`：VS `124B/31dw`、FS `44B/11dw`；中心像素锚点
  `0xFF404080`（R=64,G=64,B=128）；6 个 FS 变体 V0..V4；红线 `每窗≤3 跑 / 跑间≥60s / 120s 看门狗`。
- `h10-viewport/work/r14/gate2/results.tsv` `sha256=4bc3123d…1cd6`：9 项全 PASS，含
  `tile-model cell4_add2=PASS(sep=0.9375) grid4x4_16gray=PASS(sep=0.7500)`（L7）。
- `glmark2-impact/out/diff-gate-run/results.tsv` `sha256=31bb6b80…d0aa`：`vbofetch-1attr FAIL MUST=3`、
  `glmark2-shading-3attr FAIL MUST=1`，其余 8 项 `PASS-TRIAGE`（MUST=0），1 项 SKIP。
- `window13-selftest-bad/results.tsv` `sha256=8419151a…cc89`：`manifest-1 FAIL 147/148`、
  `tier12-offscreen FAIL`（期望 `00ff00/0000ff/ff0000`，实测 `0000ff/0000ff/ff0000`）、
  `tier12-env-diff PASS 唯一差异=LG1XX_CB_OFFSCREEN_SURF`。
- `window14-selftest-bad/results.tsv` `sha256=a127a021…908f`：`tier1-fbo FAIL`（OFF=ON 皆
  `0000ff/0000ff/ff0000`）、`redline-submissions PASS 3/3`、`redline-intervals PASS 552/65/81s`、
  `redline-health FAIL fault_total=[6,6,6]`。
- `window18-20260910-041435/results.tsv` `sha256=5fa300c0…b685`：`window18-evidence INSUFFICIENT
  （证据目录不存在）`、`src-compile FAIL lg1xx_context.c:3157 errors=1`。
- `20260910-110357/results.tsv` `sha256=650a4e97…a4e9`：`R91-SLOTS/R91-TFBO/R91-PROBE PASS`
  （旧朝向 6 条 `test_tfbo.c` 硬编码失败属有意变更），`src-tag-audit FAIL 存在无标签改动 hunk`。

## Zichan (authoritative paths that MUST be kept in the rebuilt workspace)

- `runs/scratch/gfx8-authority/RESULT.md`（GFX8 权威判定 + 寄存器修正）。
- `runs/scratch/re-gpucomp-full/RESULT.md`（编码器/解码器真值 + bstrins 修复，本层最高价值）。
- `runs/scratch/roles/h10-viewport/work/r14/gate2/results.tsv`（当前全绿离线门基线）。
- `runs/scratch/roles/h6-offline/out/regress/20260910-054628/results.tsv`（含 GAP 清单的完整门）。
- `runs/scratch/roles/h6-review/verify3/present-gate2/results.tsv`（基线漂移失败样本，用于对照）。
- `runs/scratch/roles/glmark2-impact/out/diff-gate-run/results.tsv`（slot 级 ABI/SRD 缺口）。
- `runs/scratch/roles/offline-gate/out/{window13,window14}-selftest-bad/`、`window16-20260910-034359/`、
  `window17-20260910-035832/`、`window18-20260910-041435/`、`b3-repro/`、`20260910-110357/`。
- `runs/scratch/T-SAN/tools/isa/{fuzz_diff,h_extract,m4,shaders}/README.md`、`p4/runbook.md`
  （工具层定谳与真机执行手册）。
- `runs/scratch/T-SAN/tools/isa/m4/{m4_sampler.py,m4_decode_probe.py}`（采样脚本，README 指定）。
- `runs/scratch/T-SAN/tools/isa/shaders/{compile_shaders.py,encode_store_probes.py,patch_store_probes.py}`
  + 各 `.bin/.txt`（可嵌入 IB 的真实机器码）。
- `runs/scratch/T-SAN/tools/isa/p4/{p4_harness.c,vs_interp_p1p2.bin,fs_interp_p1p2.bin,
  fs_v{0,1,2,3,3b,4}_*.bin,expected_model.md,Makefile,p4_variants.py,test_p4_variants.c}`。
- `vendor/…/Loongarch/data/languages/loongarch64_instructions.sinc` + 4 个重建 `.sla`
  （bstrins 修复的唯一落点，备份 `.bak-bstrins{,-v2}` 必须保留）。
- `refs/amdgpu-kernel/{gfx_v8_0.c,gfx_8_0_d.h,gfx_8_0_sh_mask.h,gfx_8_0_enum.h}`、
  `refs/closed/dkms-src/usr/src/loonggpu-1.0.2/**`、`refs/closed/libloong-gpucomp.so.1`、
  `refs/mesa-modern/**`（只读权威，本层未改动）。
- lg1xx 驱动树（27 份同 sha 的 ACO 骨架副本之一即可）：
  `src/gallium/drivers/lg1xx/lg1xx_aco/` 与 `lg1xx_encoder.{c,h}`、`lg1xx_shader.h`。

## Weijue (open questions / blockers / next actions)

- **真机 P4 未跑**：`p4/runbook.md` 明确“本会话禁止运行”；0xDC/0xDD（interp p1/p2）编码只有在
  真机闭环中心色 `0xFF404080` 才算定谳（runbook §2B/§4）。下一步：按 V0→V1→V2→V3→V3b→V4
  顺序，每跑前复核门、每窗≤3 跑、跑间≥60s。
- **基线指纹冲突**：`h6-review/verify3/present-gate2` 报 `baseline-fingerprint FAIL 漂移` 与
  `slots-zero-regress FAIL 基线已漂移`，而同代 `h10-viewport/r14/gate2` 报 39 文件一致 PASS ⇒
  需判定哪个基线快照是当前权威（二者不可同时为 ACTIVE 金标）。
- **`+0x135 = num_input_vgprs` UNKNOWN**：全 `.text` 无该 store，疑为 dword 内位域；`+0xd8/+0xdc/
  +0xe8/+0xf4/+0xf8` 语义标签仍 INFERRED（`re-gpucomp-full/RESULT.md:548-557`）。
- **`LowerFormalArguments@0x1b35420` 仍 DECOMP_FAILED timeout**（尺寸问题非语义），全量
  `DecompileAll` 产出 0 文件、卡在首个病态函数（`RESULT.md:220,529`）。下一步：加函数尺寸
  预过滤/`--skip-large` 后再重跑。
- **内核 VM flush 缺口未证伪**：闭源 `gfx_ring_emit_vm_flush` 缺 `WAIT_REG_MEM(VM_INVALIDATE_REQUEST)`
  与 `PFP_SYNC_ME`，grep 0 hits；C2 只需现有 16 条 fault 记录的 faulting IP/block，C3 只需
  `LG1XX_VA_FREE=1` A/B（`gfx8-authority/RESULT.md:124-133`）。
- **驱动缺口（已知 GAP，非本层可解）**：`d4-index`（驱动无 IBO 取指）、`sv-audit`（DEFECT=8）、
  `isa-audit`（助记符缺失 50、dummy/stale 全零 3）、`knob-on-alias`（H6-ALIAS，修法 A 未覆盖）。
- **glmark2 slot 级 ABI/SRD 不等**：`vbofetch-1attr MUST=3`、`shading-3attr MUST=1` 尚未定谳。
- **窗口证据缺失**：`window16`（`<RETIRED-OLD-WORKSPACE>/lg110-work/scratch/window16`）、`window18` 证据
  目录不存在 ⇒ 相关门只能 INSUFFICIENT/SKIP，不可猜。
- **`src-compile` 冲突**：window18 失败 `lg1xx_context.c:3157 errors=1`，而 gate2/window16
  `PASS=16 FAIL=0`；需确认是否不同源码树/分支（window18 用 `driver-smith/tree`）。

## Weishenme (design rationale and failure history, brief)

- **为何以 GFX8 为权威**：同号同名 1193/1196 + 9/9 命名锚点证明这是同一寄存器映射，省掉反编译
  与猜测；命名对齐不等于语义证明（slot10 的闭源 writer 是属性表，不是 `SPI_PS_INPUT_CNTL`）。
- **为何以闭源编译器字节为准**：`libisaconv.so` 不存在，嵌入式 `LoongGPUComp_isa_conv` 是唯一
  权威；ELF 反汇编(Ghidra 无关) 得到的公式再经闭源自身输出字节验证，证据等级 PROVEN-A+B。
- **Ghidra 失败史**：旧报告归因“导入无分析导致 1 字节函数体”是错的——真因是上游 #9434
  `bstrins.d` 取源位区间错误；09-12 03:39 的第一次修复只改了 `RD` 行仍取 `rj[msb:lsb]`，
  本轮改为 `repl = RJsrc & mask` 并重建 `.sla` 才在新 JVM 通过；语言变更对已运行的
  `analyzeHeadless` 无效，必须重启 JVM。
- **exp 目标纠正**：任务简报给 VS `exp(i32 32)`（param0/varying），实测 `tgt=12` 才是 pos0
  （顶点位置）；`vs_passthrough/vs_attr` 已按 12 生成，真要点亮首帧必须导 pos0。
- **MUBUF/SRD 教训**：store 探针 v1 用错 dword1/2/3 语义致真机丢弃，v2 起改回真机 VBO 的
  GCN SRD 四元组 `{base_lo, base_hi|stride<<16, num_records, format}`；整 BO 替换丢掉 `.text`
  后 5 个 NOP 安全垫（`0xbf9f0000`）会被判“未生效”，故 harness 改为 `.text + 5-NOP 垫` 写入。
- **离线门设计**：`slots/srd/tag/compile/tfbo/tile/lab/h6-judge` 八件套把“改了什么”与“是否回归”
  分离；`PASS-TRIAGE` 用于 auto-triage 后的可接受差异（MUST=0）；`GAP` 明示已知未闭合面，
  不伪装成 PASS。
