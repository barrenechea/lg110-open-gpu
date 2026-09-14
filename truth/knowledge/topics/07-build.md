# 07-build - LG110/7A2000 构建层：LoongArch64 交叉编译配方、安装计划、验收门与产物失败史

## Xianzhuang（现状：能跑通什么）

- 交叉构建配方已闭环：`meson setup` + `ninja`，产出 `libgallium-26.3.0-devel.so`；本次候选构建 ninja **967/967** targets、exit 0（`CHAIN/03-mesa-lg1xx/build-recipe/ninja.hardon.log` 末行；RESULT §4.2）。
- 由当前 canonical 源 + 工具链默许 hardening 复现出候选体 `b7ff1a88…`，**111,338,920 B**，102 定义导出 / 305 JUMP_SLOT，已 scp 到节点 `~/tmp/7a2000/incoming/` 并 sha 回验；本地产物双份保存在 `CHAIN/03-mesa-lg1xx/build-recipe/candidate-b7ff1a88.so`（RESULT §4.1/§4.3）。
- 安装面：四棵交叉构建树的 `intro-install_plan.json` 目标集合完全一致，共 8 个 runtime target（libgallium / libEGL / libGL / libGLESv1_CM / libGLESv2 / libgbm / `dri/libdril_dri.so` / `gbm/dri_gbm.so`），另含 8 个 pkgconfig、26 个头文件。
- 验收门结果分层明确：`buildA2` 与 `final` **GATE=PASS**（导出集 102 vs 基线 102，缺 0 多 0）；`20260910-000401` **GATE=FAIL**（117 导出，多 15）；`hardoff` **GATE=FAIL**（仅 `.data` 12246 vs 12262）；`validate-c2` 复验同一 117 产物判 **PASS（WARN）**（`accept-summary.txt` / `accept.log`）。
- 重编译确定性成立：`20260910-000401` 同路径重编两次 sha 均 `f060ba12…`（IDENTICAL，12s）；`buildA2` 两次均 `056305b6…`（`accept.log` §2）。
- `lg1xxv`（独立 Vulkan ICD 骨架）**不接入 mesa 主构建**，自带 Makefile/meson 双路可编译；`nm -D --defined-only` 恰好 **3** 个 ICD 符号；离线 `make check`（smoke_test + clear_selftest）通过，金样 `px0=0xff336699`（`.../lg1xxv/README.md` §3/§5）。
- `lg1xx_aco` 骨架自包含（只依赖 `<cstdint>/<vector>/<cstdio>` + `lg1xx_encoder.h`），经 `drivers/lg1xx/meson.build` 的 `files_lg1xx_aco` 编译进 `liblg1xx.a`（`.../lg1xx_aco/README.md` §边界）。

## Panju（决定性证据：数字 + 单位 + sha256，逐行标源）

- deployed `e7514c41c8e8478981e1fdaf7c0b78f703e2e7f3b6a5a844b8ceda0947530c22`：**111,312,120 B**、**141** 导出、**367** JUMP_SLOT、`.text` 10,145,100 B、`.plt` 0x1710（`CHAIN/03-mesa-lg1xx/build-recipe/RESULT.md` §1/§2.3）。
- 候选 `b7ff1a88db78e71b7081250b30e588b9216a6b6348a314bc21f855d437885212`：**111,338,920 B**、**102** 导出、**305** JUMP_SLOT、`.text` 10,145,232 B（RESULT §4.1；实测 `.so` 复算一致）。
- 四路 relink 矩阵（RESULT §2.3）：neither **111,339,512 B** `063495c4…`（141/367，导出集 == deployed）；no-version-script **111,339,016 B** `207e542e…`（141/305）；no-dynamic-list **111,339,176 B** `42f54979…`（102/338）⇒ 旧树两个 linker 探测都为 false。
- hardening 足迹 **≈1,252,768 B**：hardoff 显式 `-U_FORTIFY_SOURCE -D_FORTIFY_SOURCE=0 -fno-stack-protector`（`CHAIN/03-mesa-lg1xx/cross-accept/hardoff/build-cross/meson-private/cmd_line.txt:115-116`）；deployed 含 `__stack_chk_fail` + 18 个 `__*_chk`，hardoff `.plt` 0x12c0 vs deployed 0x1710（RESULT §2.2/§3.1）。
- hardoff 首轮验收 `c28ba746c4e46e0ad07a67a150fc40139f6af4282bd73d2c93c3e02ab39cc7c8` / **108,269,016 B** / 102 导出 / GATE=FAIL（`CHAIN/03-mesa-lg1xx/cross-accept/hardoff/accept-summary.txt:6-10`）。
- `buildA2`/`final` `056305b69132c5060a1c540376057f40f25093112b6ec77da821b2b4a74caa0b` / **109,921,880 B** / 102 导出 / `.text` 10,059,528 B / GATE=PASS（`CHAIN/03-mesa-lg1xx/cross-accept/buildA2/accept-summary.txt:6-10`、`accept.log:79-80/108`）。
- `20260910-000401`/`validate-c2` `f060ba128b535c8a801c0d1482b64c7d8950732433a02df2371433e77baea856` / **109,922,376 B** / **117** 导出；多出的 15 个是 13 个 `_ZNSt*` 弱模板 + `_mesa_glapi_get_context` + `_mesa_glapi_get_dispatch`（`CHAIN/03-mesa-lg1xx/cross-accept/validate-c2/cross.extra.syms`；`accept.log:72`）。
- 冻结源快照：39 文件，清单 sha `66e57166bf8d22c3eaecfbef17f0c71220ba293b011b20de6d6361cdefc638a0`，tar sha `7f83810074f14f043e3852d666824f70490d1a9015d6afc2f8e1ea4fd66cc89b`，isel sha `d55f78d11e13d0d52550b8a933a21afd999042fac02f2f4db954cfeb2c9bf0ca`（`accept.log:9-10,23`）。
- 工具链 `loongarch64-linux-gnu-gcc-16` / Ubuntu `16-20260322-1ubuntu1` 16.0.1；Mesa commit `86158b8c74`、VERSION 26.3.0-devel（`accept.log:25`；RESULT §2.1）。
- 配方选项（VERIFIED/INFERRED 见 §2.4）：`-Dgallium-drivers=lg1xx,softpipe -Dllvm=disabled -Dglvnd=false -Dplatforms=x11 -Dgallium-va=disabled -Dvulkan-drivers=`，`buildtype=debugoptimized optimization=2 debug=True`（`accept.log:31`；hardoff `intro-install_plan.json`）。
- 交叉文件：c/cpp=`loongarch64-linux-gnu-gcc/g++-16`，`needs_exe_wrapper=true`，`sys_root=/home/lionude/lg110-cross/accept/hardoff/sysroot`（`CHAIN/03-mesa-lg1xx/cross-accept/hardoff/loongarch64-cross.txt`）。
- 链接器探测机制在 `meson.build:1826-1838`（`with_ld_version_script` / `with_ld_dynamic_list`），在 `meson.build:27-33` 注入 `--version-script` / `--dynamic-list`；hardoff 与 buildA2 均报 **YES/YES**。
- `lg1xxv` 导出面 3 符号：`vk_icdGetInstanceProcAddr` / `vk_icdGetPhysicalDeviceProcAddr` / `vk_icdNegotiateLoaderICDInterfaceVersion`；设备串 `deviceName=LG110 (lg1xxv)`、`vendorID=0x0014`、`deviceID=0x7A25`、`apiVersion=1.0.0`（`.../lg1xxv/README.md` §3/§4/§5）。
- 节点 native 对照体 105,276,152 B `c8ccb65d…`（GCC Loongnix 14.2.0）⇒ deployed 不是节点本机构建（RESULT §1/§2.1）。
- 导出差构成：deployed 141 − candidate 102 = **39**，其中 2 个 shared-glapi + 37 个弱 libstdc++ 模板（RESULT §7.1）；`meson-info` 选项 diff 仅 3/196 不同（c_args、cpp_args、pkg_config_path）。

## Zichan（重建时必须保留的权威路径）

- `CHAIN/03-mesa-lg1xx/build-recipe/RESULT.md` —— 构建配方与 sha 对照的唯一权威结论书。
- `CHAIN/03-mesa-lg1xx/build-recipe/candidate-b7ff1a88.so`、`relink-neither-063495c4.so`、`relink-noversion-script-207e542e.so`、`relink-nodyn-42f54979.so`、`link_cmd.txt`、`loongarch64-cross.txt`、`meson_setup.hardon.log`、`ninja.hardon.log`。
- `MANIFEST.tsv`、`libgallium-26.3.0-devel.n1pp-008-007-009v2-e7514c41.so`、`ref-3b29883d.so`。
- `CHAIN/03-mesa-lg1xx/cross-accept/hardoff/mesa-src/`（构建源树 + `meson.build` + `meson.build` + `build-support/conftest.{map,dyn}`）、`CHAIN/03-mesa-lg1xx/cross-accept/hardoff/build-cross/meson-private/cmd_line.txt`、`CHAIN/03-mesa-lg1xx/cross-accept/hardoff/loongarch64-cross.txt`。
- `CHAIN/03-mesa-lg1xx/cross-accept/hardoff/snapshot/driver-snapshot/`（39 文件冻结快照）与各 accept 目录的 `accept.log` / `accept-summary.txt` / `intro-install_plan.json`。
- `CHAIN/03-mesa-lg1xx/cross-accept/final/libgallium-26.3.0-devel.cross.so`（PASS 产物）。
- `build.sh`、`ninja-01-n1pp.log`、`apply-n1pp.log`（N1″ 构建入口与 `e7514c41` 出处）。
- `CHAIN/03-mesa-lg1xx/cross-accept/hardoff/mesa-src/src/vulkan/lg1xxv/{README.md,RUNBOOK.md}` 与 `README.md`。
- ``（N1″ 39 文件驱动源唯一留存）、`build-cross.log`（历史失败样本）。
- `.x86-build-CHAIN/08-re/tools/bin/{meson,ninja}`、`CHAIN/07-build/x86-build-tools/sysroot/usr/bin`、`.x86-build-CHAIN/08-re/tools/sysroot`。

## Weijue（未决问题 / 阻塞 / 下一步）

- **FAIL: 未复现字节级 `e7514c41…`**：旧源树 `scratch/build-cross-fix/src` 与旧 `cmd_line.txt` 都不存在，`` 只保留 39 个驱动文件 ⇒ 只能复现"配方/形态"（RESULT §5.1）。
- **旧树两个 linker 探测为何都 false = UNKNOWN**：现存 `conftest.{map,dyn}` 在当前工具链上探测均 YES，只能用手工 relink 复现 141/367 形态（RESULT §2.3/§5.2）。
- **110 MB 级 accept 产物 vs 111.3 MB 级 build-recipe 产物差 ≈1.4 MB 未归因**：buildA2 声明 hardening 默认开启却只有 109,921,880 B、`.text` 10,059,528 B，与候选 111,338,920 B/10,145,232 B 不符，现有文档未解释（潜在 CONFLICT）。
- **`.x86-build-CHAIN/08-re/tools/env.sh` 现已缺失**，而 `build.sh:4` 仍 `source` 它 ⇒ 该历史入口当前不可直接重跑。
- **并发改写未冻结**：`CHAIN/03-mesa-lg1xx/cross-accept/hardoff/build-cross/.../libgallium-26.3.0-devel.so` 实测已变 `9478c673…`/110,232,720 B（RESULT 记录为 `df3c4441→f4a990c0→511591af`）；`CHAIN/03-mesa-lg1xx/build-recipe/build-hardon/...` 实测 `3c8119fa…`/111,388,464 B（RESULT 记录 `6da725d9…`/111,339,368 B）。
- **141 导出备选未上机**：结构最忠实的 `relink-neither-063495c4.so` 未 staged（节点写预算仅 1 文件），需 L0 决策是否补 staged（RESULT §4.4 注/§7.3）。
- **L0 的 `.text` 绝对值无法复现**：L0 报 REF 7,619,904 / NEW 7,485,120，本处实测 10,145,100 / 10,014,824，疑为不同 section 解析口径（RESULT §7.4）。
- 下一步：候选 `install-so.sh install` 已判 symbol-safe（8 个 prefix DSO 缺 0），但真机 dump-only 三门对拍与 regression gate 3/3 尚未执行（hardoff `accept.log` §6 步骤 B/C）。

## Weishenme（设计理由与失败史，简）

- **为什么不直接装 hardoff 产物**：hardoff 是"归因实验"（刻意关 hardening，非默认口径），GATE=FAIL 于 `.data` 12246≠12262；它只用于证明 1.25 MB 体积差来自 hardening，不是发布件（`hardoff/accept.log:27`；RESULT §3.1）。
- **为什么 buildA2/final 是 PASS 基准**：`20260910-000401` 117 导出被 C2 判 FAIL、`validate-c2` 同产物降级为 WARN，buildA2 通过 version-script 归位到 102 导出并与基线逐项对齐，故 final 复用它（`accept.log` §4/§5）。
- **为什么版本脚本是导出面的开关**：deployed 141 导出是旧树两个 linker 探测失败的副产物；`local: *` 生效时多出的 39 个弱符号被本地化，因此"候选 102 导出"对当前 prefix 是超集、symbol-safe（RESULT §7.1/§7.3）。
- **为什么 lg1xxv 独立构建**：红线要求零 GPU/零 `/dev/dri`/零 commit，且不改 `**`、不接入 mesa 主 meson.build，故自带最小 Khronos 头 + 独立 Makefile/meson（`.../lg1xxv/README.md` §1/§2）。
- **失败史**：GOV-0012 删除 9.15G 可再生构建目录 → 直接导致 `e7514c41` 不可字节复现；`build-cross.log` 记录旧绝对路径 `.x86-build-CHAIN/08-re/tools/bin/meson: not found` 导致 `build.ninja` 重生成 `[code=127]`（RESULT §5.4）。

## ⚠ 2026-09-14 验收白名单收紧（`F001620`）

- **`F001620`（PROVEN-A）**：Xorg `(EE)` 白名单**仅 1 条**（`os/log.c` 无条件打印的日志级别图例行，附复核命令）；文件内**显式列出绝不可加入白名单的反例**（`AIGLX: reverting to software rendering`／`gsgpu: failed to set mode`／缺设备等）。**C9 比 `accept-v2` T4(≤2) 更严：增量必须 0**（`F001554` 已交叉引用）。

## ⚠ 2026-09-14 工具链口径更正（`F001629`）

- **PROVEN-B**："必须 gcc-15、绝不能用 gcc-16"**只适用于内核 KO**（`R_LARCH_CALL36`(110) 被内核拒收）；**Mesa 用户态 `.so` 无此约束**，硬门是逐字节复现在役件 —— 在役 `91dcbd64…` 的 `.comment` = `GCC 16.0.1`（本席 `strings -a` 实测）。已同步限定 `F001602`（faultdiag KO，规则仍适用）与 `F001624`。

