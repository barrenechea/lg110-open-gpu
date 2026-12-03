# KNOWN-ISSUES — LG110/7A2000 开源栈当前已知缺陷

> 时点：2026-09-15 导出。所有结论 = 命令 + sha256；标 `UNVERIFIED` = 尚未定案。
> 证据文件在 `demos/`（本仓）或内部证据库（未导出，sha 在此留档）。
> 测试环境：LG110/7A2000，内核 6.6.52，Mesa 26.3.0-devel git-86158b8c74，X 为 llvmpipe 桌面。

## 总表

| # | 现象（肉眼） | 归因层 | 关键证据 | 状态 |
|---|---|---|---|---|
| KI-1 | 模型上下颠倒 | 默认 FB 渲染写入层 Y 反转 | S4/CORNER/GLSHIM 三判据 | 定位完成 |
| KI-2 | 视口只画中间段，其余黑带 | 视口/裁剪/坐标层 | sent-*.ppm 行分析 | UNVERIFIED |
| KI-3 | 索引绘制不工作 | IBO 取指未实现 → 顶点序列回退 | 驱动 reject 日志 ×6 | 定位完成 |
| KI-4 | 重负载 GPU fault 146 风暴 | GPU 页表缺有效 PTE 的取指 | 内核指名 pid | 可复现 |
| KI-5 | 板条箱纹理填充不正确 | 纹理采样/行序层 | 肉眼 + softpipe 对照 | 未细分 |
| KI-6 | line 场景不正确 | 光栅化/坐标族 | 肉眼 | 未细分 |
| — | （不是缺陷）X11/Xorg 无责 | 同帧字节校验 | XVERIFY 147/147 | 已证明 |

---

## KI-1 默认 framebuffer Y 镜像

**现象**：glmark2 中马/全部模型上下颠倒；离屏 harness 中请求画在 y=100..299 的矩形出现在 y=500..699。

**机器判据（三条独立）**：
1. **S4**（默认 FB 800×800）：请求 GL(100,100)–(299,299) 红矩形，PPM 判 dy=+400、dx=0 → 关于垂直中心 (y=400) 的纯镜像。同 readback 约定的 **S4c（FBO 256×256）GREEN 无镜像** → 排除读回/翻转约定层。
2. **CORNER**（双臂角点探针，`demos/CORNER.c`，bin sha `588c7bac…`）：默认 FB `GL(0,0)=蓝`（期望红）、`GL(0,799)=红`（期望蓝）——恰反转；FBO 臂正确 → 镜像在**默认 FB surface 的坐标变换层**，与 readPixels 通用层无关。
3. **GLSHIM 用户观察**（真实 GL 负载）：马倒立。回填翻转链自证正确（GL→X 翻一次且 XVERIFY 全同）。

**归因**：GPU 写默认 FB 时 GL→物理 Y 关于 h/2 反转；FBO 无此反转。代码级定位（哪个 slot/bit）在收尾时未完成。

---

## KI-2 默认 FB 部分行未绘制（视口黑带）

**现象**：800×600 窗口中内容只占中间约 1/3–1/2 行，其余黑；黑带高度随场景（模型）变化。

**机器判据**：
- `sent-to-X-build-scene.png`（源 `sent-v7b.ppm` sha `3267ca55…`）：内容行仅 **181–415**/600；纹理场景 **103–438**/600（`sent-texture.ppm` sha `7ef8dc3d…`）。
- 带=「仅模型剪影所在行有像素，背景/全屏 quad 未画」——带高随模型几何变化，**不是固定裁剪**。
- 时间线（重要修正）：黑带在 **146 风暴开始之前**就已存在（风暴前 build/texture 100–206 fps 画面已带黑带）⇒ **fault 中断批次解释降级为次要**。

**候选（未定案，UNVERIFIED）**：
1. 视口/scissor/坐标变换层错误（主嫌疑）；
2. 特定绘制类型（全屏背景 quad）在其提交路径上未产生有效写入。

**定案实验（未做，收尾中止）**：在同一 run 内抓「无故障窗口」帧——若背景完整 ⇒ 候选 2 排除。

---

## KI-3 IBO（索引绘制）取指未实现

**驱动自身日志**（gm2hw6.stderr sha `485b0725…`，≥6 次）：

```
[lg1xx-reject] indexed-draw: index_size=2 count=18 -> IBO 取指未实现
（按顶点序列发射 + clamp 到 VBO 容量） (T-INDEXED-DRAW)
```

**后果**：ideas 等重度索引场景以顶点序列模拟，帧率骤降（该场景停留约 3 分钟）。几何保序（不产生镜像），但负载放大。

---

## KI-4 真实负载 GPU fault 146 风暴

**时间线（同一 boot，journalctl -k）**：

| 时刻 | 事件 |
|---|---|
| 04:36 | glmark2 硬件 run 启动（GLSHIM v6），多数场景 100–206 fps |
| **04:46:07** | **首条 146，内核指名 `for process glmark2-es2 pid 492681`**（vmid 1 pasid 32770） |
| 04:47+ | 抓窗全黑（ideas 场景，叠加 KI-3） |
| 05:00 | 客户端被杀；风暴以 `pid 0` 遗留重试 |
| 05:01:03 | 风暴自停。计数 **61**（历史 41 + 本次 +20） |
| 05:03 / 05:06 | 复跑两次（v7/v7b，build+texture）每次 +10 → **101**，画面有内容但黑带依旧 |

**结论**：
- 146 与**负载类型强相关**：简单 clear/矩形 harness（S4/CORNER/SHOW）全程零新增；真实混合负载（shader/纹理/多 draw）**必现**。
- 历史上的 41 条源自更早的 kwin 首帧自停（已结案）；本栈新产生 +60。
- 语义：GPU 取指到页表无有效 PTE 的地址（与 [spy] `VBO 全零 —— shader 前端没取指` 同现）。
- 风暴不炸机器：进程死后 ~15 分钟自停，桌面/合成器全程存活（sddm active、kwin 在、DZ=0）。

---

## KI-5 纹理填充不正确

板条箱（`[texture]` 场景）肉眼观察纹理填充错误。同窗口 softpipe 对照正确 ⇒ 归因 lg1xx 纹理采样/行序层。未做单变量细分。

## KI-6 line 场景不正确

肉眼观察 `[grid]`-line 族线段渲染错误。疑与 KI-1/KI-2 同为坐标/光栅化族。未细分。

---

## X（X11/Xorg）无责判定

**方法**：GLSHIM 在每次 `XPutImage → XFlush` 后立即 `XGetImage` 逐像素回读比对（800×600=47.0 万像素/帧）。

**结果**：`gm2v7b.stderr`（脱敏后 `demos/SHOW-GLMARK2.cn.md` 所引）中 **147 条 XVERIFY 全部 `diffs=0`、bad=0** —— X 服务器对发出的字节 1:1 无损显示。

**推论**：镜像/黑带/全黑/纹理错误全部存在于「发给 X 之前的 GPU 输出像素」里；黑带与全黑亦在 sent-*.ppm 原始字节中确认。桌面合成器全程正常。

---

## 复现入口

```bash
# 节点（lg1xx 前缀 env 就绪后）：
DISPLAY=:0 LD_PRELOAD=/path/glshim.so GLSHIM_W=800 GLSHIM_H=600 \
  GLSHIM_SHOW=1 GLSHIM_VERIFY=1 glmark2-es2 --size 800x600
# 对照（同机软渲染基线）：
glmark2-es2 --size 800x600   # 不装 shim → softpipe
# 146 计数：
sudo journalctl -k | grep -c "GPU fault detected"
```

详细操作手册：`demos/README.md`。
