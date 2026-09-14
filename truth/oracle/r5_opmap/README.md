# r5_opmap — R5 补采剩余缺口（interp.p1/p2 · buffer_format_xyz · VOP3/DS/SOPP 剩余）

> 子代理产出（ISA 编码子代理，2026-09-08）。纯离线（gpucomp dump + 闭源捕获 +
> 反汇编），零 GPU、零 `/dev/dri`、零提交/复位。

## 一句话结论

R4 的 4 个硬阻塞中，**2 个本轮定谳**：

- **interp.p1/p2**：闭源捕获 `fs_text.bin` 给出 `0xdc000002/0xdc010003/0xdd000102/
  0xdd010103`，位级布局 = `[31:26]=110111b [25:24]=subop [23:18]=attr [17:16]=chan
  [15:8]=VSRC [7:0]=vdst`。p1/p2 的 `[15:8]` 是重心坐标 I/J 的 **VGPR**（v0=I、v1=J），
  非 slot。subop：00=p1(0xDC)/01=p2(0xDD)/10=mov(0xDE)。
- **buffer_load/store_format_xyz**：gpucomp 对 `<3 x float>` SIGSEGV（fork bug）；
  反汇编 `.so` 得 `.rodata` 的 `(prefix<<24|opcode)` 表含 `0xf8000002`/`0xf8000006`
  （prefix 0xF8=MUBUF，opcode 0x02/0x06），配合 gpucomp 已实证的 0x00/0x01/0x03/0x04/
  0x05/0x07 连续序列，定谳 **0x02/0x06**（format 族 SI==VI，无歧义）。

gpucomp 本轮再补 **12 个新 opcode**（VOP3-only 剩余 11 + DS 1）与 15 条 verbatim 转正
（DS 13 + SOPP 2）。详见 `驱动/M2/子代理报告/ISA-R5-opcode补采子代理报告.md`。

## 文件

| 文件 | 作用 |
|---|---|
| `sampler.py` | 离线采样器（32 用例，子进程隔离），落盘 `out/gpucomp/*.s/.text/.err` |
| `r5_opmap.py` | R5 结论表 + 自包含最小编码器（**不合并**进 lg1xx_opmap.py） |
| `test_r5.c` / `test_r5.py` | C/py 双侧单测：重编码并逐字断言权威机器字 |
| `Makefile` / `README.md` / `.gitignore` | 构建与说明 |

## 运行

```bash
cd tools/isa/r5_opmap
make test           # 构建 + C 单测 + py 单测
make dump           # 重新离线 dump（可选，纯 CPU，约 1 分钟）
```
