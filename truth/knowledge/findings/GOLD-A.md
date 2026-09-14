# 09-gold-a — LG110/7A2000 开源驱动「离线门禁 + 逆向取证 + ISA/ACO 工具链」金标层（doclist part1）

本层抽取自 `09-gold.part1.tsv` 100 篇：54 份 offline-gate 快照、3 份 h6-offline 回归、h10-viewport gate/gate4、h6-review present-gate、4 篇 RESULT/DONE、5 篇 T-SAN ISA README、1 份 meson PLAN、26 篇同源 `lg1xx_aco` README 与 5 篇 vendored mesa 上游 README。核心结论：**离线门禁已收敛全绿，逆向成果定谳（decode/pcrel/sext20），但真机 GPU 路径仍未闭环**。

## Xianzhuang

- 离线门禁最新快照 `20260910-070422`：9/9 全 PASS（`baseline-fingerprint`/`slots-zero-regress`/`src-tag-audit`/`srd-word4-zero-regress`/`src-compile`/`tfbo-35`/`tile-model`/`lab-19-modes`/`h6-judge`），首行 token 全为 PASS。
- `baseline-fingerprint` 恒定「基线源码指纹与冻结金标一致（39 文件）」；`slots-zero-regress` 恒定「候选 == 基线，3225 行逐字节相同」。二者在 57 份含该行的门禁快照中全 PASS。
- `src-compile` 已修复：`PASS=16 FAIL=0 ENV=0 SKIP=0`，build-dir=`/home/lionude/lg110-cross/build-ts`；历史上有 INSUFFICIENT（042222）与 1 例 FAIL（062943，`lg1xx_context.c:5136`）均已翻绿。
- h10-viewport `r14/gate` 的 `src-tag-audit` FAIL 已由 `r14/gate4` PASS 取代；h6-review `verify3/present-gate` 则 `slots-zero-regress`+`src-tag-audit` 双 FAIL（该候选未过门）。
- 逆向定谳：`verdict=DECODE_EXTENT_AUDIT_OK`；B/BL 解码 648214/648214 正确；pc-relative 抽取 1677761/1677761 与 objdump 一致；sext20 修复自证 93248/93248（dri 22831/22831、gpucomp 70417/70417）。
- 重反编译刷新完成：14771 个函数中 233 个（1.58%）反编译字节变化，其中 224 个含 `bstrins`。
- ISA/ACO 工具链可运行：`lg1xx_aco` 为自包含 C++ 骨架（M2a 交付），`m2i` 8/8 语料双路编译，`cf_gate` 14 例 P2 基线 29/7，`fuzz_diff` 金标语料 PASS。
- 像素覆盖工具 INST-0035 迁移完成：`pixel_coverage.py` 自证 PASS 15/15，与权威 `analyze_vis.py` 交叉核对 Δ=0.000000。
- A19 gem 元数据补丁 7/7 PASS（3225 行 dump_slots 逐字节相同、288 B 字段与闭源 `capture.log:59` 逐字段一致）。

## Panju

- `refs/closed/gsgpu_dri.so` sha256=`aff7101ab877db0026fa0f8274e03a579f1b4fd2c16fabe2478d08f224d0da0a`（`runs/scratch/re-dri-refresh/RESULT.md` L11）。
- 重反编译词表：unchanged 14538 / truncation-fix 45 / bitorder-fix 10 / other 178 / only-new 0 / only-old 0，共 14771 文件（RESULT.md L51-L58）→ 变化 233 函数 = 1.58 %（L60）。
- 变化函数指令内容：bstrins+bstrpick 187、bstrins only 37、bstrpick only 8、neither 1（RESULT.md §2.1 表）⇒ 224/233 含 bstrins。
- 旧词法代理低估：仅 177 文件含 `>> 0x20`、84 文件含 `0xffffffff00000000`（RESULT.md L61-62）。
- `FUN_ram_002855b0`：`bstrpick.d a2,a2,21,21` 由 `(param_3 & 0xfffffffffffffffe)==0` 修成 `(param_3 & 0xffffffffffdfffff)==0`（RESULT.md L85-88）。
- `FUN_ram_005150b0`（0x4150b0/168 B）：`*param_4 = 0` → `0x3f0000003f000000`，单函数复现确定性一致（RESULT.md L90-93）。
- `FUN_ram_0027f3a8`（`gsgpu_drawcall_set_pipe_state`, ELF 0x17f3a8）：CB 打包 mask `0xfffffff000000000`+`>>4` → `0xffffff000000000f`+`<<4`，即 `bstrins.d rd,rj,39,4`，保留 bit0-3（RESULT.md L103-L107）。
- `FUN_ram_002912d8`：`& 0xfffffffe` → `& 0xffffbfff`（改清 bit14，非 bit0）（RESULT.md L105）。
- 8 个 slot writer 中 DRI 侧 6 个仅 1 个（0x17f3a8）受影响（RESULT.md L121）。
- gpucomp 侧 15 个 `decode_*` 全变、`getBinaryCodeForInstr` 1815 diff 行（RESULT.md L128-L133）。
- DONE 交付物 sha256：`SUMMARY.md`=`dc2c8e233cd844560ac21d3ea76506236d81428afdaa199dc38f44716819d434`；`BODY-EXTENT-AUDIT.tsv`=`506d35a689003793376bfa973645035e68f9494030157976ae1606b559d1d20d`；`BRANCH-DECODE-AUDIT.tsv`=`cf0cc69bea09fcb201cc2929d2b7e7c8aa61e6cebd0ac5a71c88567f719b280e`；`CLASSIFICATION.tsv`=`0972af68a827ad41fb7820d8925f98448339f8f198705e3c30149dbe63fce058`（`DONE-DECODE-EXTENT-AUDIT.txt` L13-L16）。
- body 扫描 1350 行 = 1335 OK / 6 SIZE_BYTES_UNAVAILABLE / 3 CONTAMINATED_SUSPECT / 6 CONTAMINATED_SUSPECT_HIGH_RISK（同上 L10）；B/BL 13 个 decode 站点、Ghidra 调用点 10 个（L11-L12）。
- 9 个 `restricted=null`（未裁剪）簇 1225 行零 over-extent；唯一裁剪的簇即唯一过扩的簇（同上 L39-L40）。
- R1-XREF-SEXT20 补丁文件 sha：PREFIX=`ee851171fd584028d0c30426d650e163a61861b9600153f3ceda9d36c094c8fc`，POSTFIX=`22ac751db61fab9a661069f93d04313ed223f61ed3608f501443af8e64e0c74e`（同上 L68-69）。
- 真阴性：prefix 误算 0x1005b6040（位移恰 +0x100000000），postfix 命中 0x5b6040；gpucomp 1403 个 pcalau12i PC 变化、1759 对、Δ 恒为 -0x100000000（同上 L62-L67）。
- 消费面审计：NEEDS-REGEN=EMPTY；最大 gpucomp 产物 `C5 full-text-disasm.txt` 385 MB / 93116 个 pcalau12i / 0 行 xref（同上 L80-82）；vendor `loonggpu_dri.so` sha 前缀 `265fa78a`（L84）。
- `pixel_coverage.py` sha256=`dc4b81f23bf74306619bfde4ccd2a2bb345cce52fc21ac29b3d416a421483841`（v1.1.0）、size 40988 B、`cmp` 逐字节等价装入 `store/tools/run/pixel_coverage.py`（`roles/D2-g/RESULT.md` L4-L5）。
- D2-g 交叉核对：C_desktop_r1/window2.xwd `nz_vis=0.774075`、`distinct_vis=6584`（两法 Δ=+0.000000/0）；W_desktop_r1 `nz_vis=0.000000`、distinct 0（L30-L33）；`analyze_vis.py@764fb82c2f3a`（L26）。
- D2-g 门禁：validate `records=28266 entry_fail=0 global_errors=0 PASS=28266 INVALID=0`；verify-integrity `9 checks, 2 failed`（I2 `CLM-1000`、I3 `M-0039`/`M-0040`，属 D3 写路径，外报未修）（L36-L38）。
- A19：`3225` 行 dump_slots 逐字节相同；`288 B` == 闭源 `capture.log:59`；env 门 14/14；patch -R 与基线逐字节相同；untagged=0 orphan=0（`A19-RESULTS.txt` L1-L7）。
- 离线门禁固定读数：`tfbo-35`=35 CHECK(S) PASSED；`tile-model` cell4_add2 sep=0.9375、grid4x4_16gray sep=0.7500；`lab-19-modes`=19/19；`h6-judge` ours=`H6-BUG-INTERP-VARYING` / closed=`H6-OK-SYSVAL`。
- h6-offline 回归：`slots-3225`/`tfbo-35`/`srd-word4`/`n1-corpus-110`(110 例)/`lab-19-modes`(19/19)/`h6-judge`/`h6-matrix` 全 PASS；`r9-isa`「合成=1 真机阴性=0 我方产物=0 ⇒ PASS」（`h6-offline/out/regress/20260910-052843/results.tsv` L1-L11）。
- cf_gate：14 例，P0/P1 `n1_glsl` 基线 21/15 → P2 29/7；`gm_loop_for_uniform/const.vert` 由 REJECT(blocks=6 loop=1 phi≥2) 转 ACCEPT；`min_loop_break.vert` 仍 REJECT（`cf_gate/README.md` L23-L38）。
- captured_v2 金标：`DONE programs=40 ok=38`、REF 847、shader VA 窗口 163；distinct bodies 47、VS/FS 23/24、`endpgm_ok`/`length_match` 76/76、`window_short=0`、`va_reused=0`；配对修正丢 IB#35 得分 38.0（次优 36.0）（`fuzz_diff/golden/captured_v2/README.md` L6-L55）。
- m2i：8/8 全部编译；唯一 P0 语义错 = VOPC 浮点比较组字节 `0x0C` vs `0x04`（`m2i/README.md` L46-L50）。
- r5_opmap：interp.p1/p2 = `0xdc000002/0xdc010003/0xdd000102/0xdd010103`，布局 `[31:26]=110111b [25:24]=subop [23:18]=attr [17:16]=chan [15:8]=VSRC [7:0]=vdst`；buffer_format_xyz=`0xf8000002`/`0xf8000006`（0xF8=MUBUF，0x02/0x06）；补 12 个新 opcode + 15 条 verbatim（`r5_opmap/README.md` L10-L19）。
- meson PLAN：`refs/mesa-modern` 安装计划含 12 个 header + 1 个 data（`00-mesa-defaults.conf`），`targets` 为空（`intro-install_plan.json`）。
- 26 份 `lg1xx_aco/README.md`（含 `roles/**` 与 `T-SAN/tools/isa/n1_glsl/**` 快照）sha256 全同为 `dde4f416f1a3653631e3d562f7609a721b7df1385e0d850156752f9abcb23cb2`（同源副本）。

## Zichan

必须保留的权威路径（相对 `<RETIRED-OLD-WORKSPACE>/lg110-work`）：

- `refs/closed/gsgpu_dri.so`（逆向主二进制，sha `aff7101a…`）；`refs/closed/ghidra-proj/lg110full.{gpr,rep}`（Ghidra 工程）。
- `refs/mesa-modern/`（meson 安装源，含 `src/util/00-mesa-defaults.conf` 与 GL/GLES/KHR 头）。
- `runs/scratch/branch-decode-audit/`（DONE + `SUMMARY.md` + `BODY-EXTENT-AUDIT.tsv` + `BRANCH-DECODE-AUDIT.tsv` + `CLASSIFICATION.tsv` + `evidence/`）。
- `runs/scratch/re-dri-refresh/`（`RESULT.md`、`REFRESH-DIFF.tsv` 233 行、`new/` 14771 个刷新 .c、`logs/dri_disasm.txt`、`scripts/diff_corpus.py`）。
- `runs/scratch/closed-decomp/dri/`（旧语料 14771 个 .c，未删，作对照基线）。
- `runs/scratch/R1/o3c/loong_xref.py`（sext20 修复后脚本）；`runs/scratch/branch-decode-audit/evidence/r1x/`（R1X 全套证据）。
- `runs/scratch/roles/offline-gate/out/`（门禁证据目录，最新 `20260910-070422`）；`runs/scratch/roles/h6-offline/out/regress/`；`runs/scratch/roles/h10-viewport/work/r14/{gate,gate4}/`；`runs/scratch/roles/h6-review/verify3/present-gate/`。
- `store/tools/run/pixel_coverage.py`（sha `dc4b81f2…`）、`store/instruments/INST-0035-pixel-coverage.yaml`。
- `runs/experiments/phase_r1_scene1/analyze_vis.py`（像素权威，ref `764fb82c2f3a`）；D2-g 的 `neg{1,2,3}.out`、`make_all.log`、`selftest_tmp/`。
- `runs/scratch/roles/gem-metadata/a19-out/A19-RESULTS.txt` 及 gem 元数据补丁/patchwork 树。
- `runs/scratch/T-SAN/tools/isa/{cf_gate,fuzz_diff/golden/captured_v2,m2i,n1_glsl,r5_opmap}/`；`runs/scratch/T-SAN/mesa-build-dbg/meson-info/intro-install_plan.json`。
- `src/gallium/drivers/lg1xx/lg1xx_aco/`（ACO 骨架源码，README 与 `接口切分说明.md`）；`lg1xx_encoder.{c,h}`；`drivers/lg1xx/meson.build`。
- `answers/decomp_priority_fixed/`（刷新后 gpucomp 反编译，优先于 `answers/decomp_priority/`）。
- `runs/scratch/RU/a611/debian/mesa-24.0.5/`（vendored mesa 24.0.5 参考树，含 `include/winddk/README.txt`、`src/{android_stub,freedreno/afuc,gallium/tools/trace,panfrost/compiler}/README*`）。

## Weijue

- `+0x135`（`num_input_vgprs`）仍 UNKNOWN：加宽到 `+0x134..+0x137` 扫全 `.text` 后仅命中无关 LLVM 函数，无 `LGXX*` 族写入点（RESULT.md L146-L150）。
- `LGXXTargetLowering::LowerFormalArguments @0x1b35420` 反编译预算提到 3600 s 后仍在跑，结论未定。
- 三处旧结论必须按新反编译复核：`analyze-capture/RESULT.md` §3.3/§3.4 与 `CONV-0152-slot49_cb_rect.yaml`（`FUN_ram_0027f3a8`）、`verify-f3f4/RESULT.md`（`FUN_ram_002912d8`）、slot40 链（`FUN_ram_00277530`）。
- `loongson_drv.so` 两个 `ddx_*` slot writer 未用修好的 `.sla` 刷新；今后凡从该库族建语料须先重建 `.sla`（RESULT.md L162-L166）。
- C12 `C12Decomp.java:150-157` 的 clip 施加到错误上界（前一 target 的 end，否则 v+0x4000），8 行过扩全部算术复现 ⇒ **C12 RERUN REQUIRED**（DONE L32-L34）。
- `knob-on-alias` = GAP：混合探针已判 H6-ALIAS，修法 A 未覆盖，上真机前须限定验收范围或先修（031355 L9）。
- `d4-index` = GAP：驱动无 IBO 取指（已知）；`sv-audit` = GAP：审计 8 项 DEFECT=8（`STATE-VALIDATION-AUDIT.md`）；`v0-ia` = GAP：IA 槽（0,2,4,5,6,7,8,86,87）无差异（052843 L9-L11）。
- 待复现/待审：`h6-review/verify3/present-gate` 的 `slots-zero-regress`+`src-tag-audit` 双 FAIL 未闭环；`offline-gate/20260910-062943` 的二进制化 results.tsv（UTF-8 截断出错字节，`lg1xx_context.c:5136`）需重生成。
- gpucomp fork bug：`<3 x float>` 触发 SIGSEGV；非精确十进制浮点字面量被拒；phi 循环在 `EmitToFile` 挂死（`m2i/README.md` L55-L57、`r5_opmap/README.md` L14）。
- m2i 唯一 P0 语义错 VOPC 浮点比较组（0x0C vs 0x04）未修；ACO 侧其余差为融合/RA/常量序等预期差。
- `cf_gate` 的 `min_loop_break.vert` 在 P2 仍 REJECT；uniform-only MVP 的安全边界未扩。
- 两处路径不一致需归一：门禁证据字符串写作 `scratch/roles/...`（缺 `runs/` 前缀）而实际路径为 `runs/scratch/roles/...`；仓根无 `roles/` 前缀（DONE L48-L52 的 TS-CORRECTION）。
- 下一步（具体）：重读并修 §3.3/§3.4、verify-f3f4、slot40 链；跑 C12 rerun；刷新 ddx_* writer；补 `num_input_vgprs` 线索；在真机前把 H6-ALIAS、D4、SV 8 DEFECT 纳入验收范围。

## Weishenme

- 金标冻结在源码指纹粒度（39 文件）+ 逐字节产物（3225 行 slots、8 dword SRD），因此门禁可判定「旋钮默认关时输出零变化」——`srd-word4-zero-regress` 正是靠这条抓出早期 031143/031245 的默认偏离（后翻绿）。
- 解码器安全设计：DONE 显示「未裁剪（restricted=null）簇零过扩，唯一裁剪簇反而过扩」，故裁剪切分点是 bug 源而非保护；`C12` 的 clip 用到前一 target 的 end 属于边界传参错误。
- 逆向链路的真实风险是**陈旧 `.sla` 产物**：词法代理只报 177/84，实际字节差 233；`bstrpick` 自 09-10 备份起源码已正确，旧语料却错 ⇒ 一律「先从源码重建 `.sla` 再反编译」。
- 证据链要求可独立复算：sext20 修复给出 prefix 误算 → postfix 命中 + 真阴性位移恰 +0x100000000，并证明 dri 侧字节不变、gpucomp 侧 1403 PC 全 Δ=-0x100000000。
- 工具分层：语义层（IR/isel/sched/RA）不碰位布局，只有 assembler 委托 `lg1xx_encoder.c`，使 `lg1xx_aco` 可脱离 Mesa 独立编译并作 standalone harness 注入，这是 m2i 双路对拍可行的原因。
- 迁移/门禁一致用「拷贝不动原件」：`refs/closed/**` 只读、旧语料保留、Ghidra 工程复制到 runs；门禁同时产出负例（D2-g 8 个 INSTRUMENT-INVALID 必须 exit≠0，fail-closed）。
- ISA 缺口按「闭源捕获 + gpucomp dump + 反汇编」三源交叉定谳（interp.p1/p2 与 MUBUF format xyz），不能只靠单一来源。
- 历史失败留痕：金标语料初版按 IB 顺序配对导致 20 行整体错位，且旧门禁全绿、人工只查 7 行 ⇒ 后加 `pair_consistency.py` 语义门禁与 `pair_source` 留痕；`h6-judge` 用「ours vs closed」双读法固定判定词。
