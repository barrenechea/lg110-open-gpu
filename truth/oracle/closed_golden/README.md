# closed_golden —— 闭源 nouniform golden 纯代码区二进制

> 来源：`tools/drm/capture/attr3_nouniform_closed/init_swap/`（闭源 `attr3_cube_nouniform_closed` 真渲染
> MATCH，GL_RENDERER=LoongGPU(TM) LG110 LLVM 8.0.1，readback 65536/65536 center 纯绿）。
> 提取口径：**纯代码区 = 首 dword 到 `s_endpgm`(0xe0000001)（含）**；之后是常量/填充，不算代码。

## 文件

| 文件 | 来源 BO | 代码区 | 字节 | slot 派生 | 前 16 dw sha256 |
|---|---|---|---|---|---|
| `vs.bin` | `bo_h19_off105208000.bin`（VS .text @0x105208000） | 34 dw（s_endpgm @dw[33]） | 136 B | slot69 = `((136+20)<<16)\|0x0401` = **`0x009c0401`**（capture.log 实测一致） | `21cba6e2…` |
| `fs.bin` | `bo_h20_off10520c000.bin`（FS .text @0x10520c000） | 46 dw（s_endpgm @dw[45]） | 184 B | slot93 = `((184+20)<<16)\|0x0202` = **`0x00cc0202`**（capture.log 实测一致） | `8a3f95f6…` |

> ⚠ 注意：VS 代码区是 **34 dw**（非某处口述的「40 dw」）。capture.log IB 权威字节
> `0530: … 0x00000c10 0x009c0401`（slot68/69）坐实 VS=136B→0x009c0401、FS=184B→0x00cc0202。
> 40dw 是旧 uniform 客户端（attr3_cube_closed）VS 的长度，与 nouniform 混淆。

## 提取命令

```bash
dd if=.../bo_h19_off105208000.bin of=vs.bin bs=4 count=34
dd if=.../bo_h20_off10520c000.bin of=fs.bin bs=4 count=46
```

## VS 前 16 dw（vs.bin，34 dw）

```
c9000802 00000000  c9040802 00000010  e8119011 07000a00  c9080802 00000020
d801f208 e000000c  f8200003 80000007  e000000c f8200003  80040307 e0000000
```
（取指 prologue：attr0/attr1 SRD → s[0:3]/s[4:7]、v_add v7、attr2 SRD → s[8:11]、每条 load 后 s_waitcnt、
VADDR=v7、dest v0/v3/v6；`d801f208`=v_mov 常量。）

## FS 前 16 dw（fs.bin，46 dw）

```
d4017e04 d4077e7e  d400097c c9080603  00000000 c9000602  00000030 dc000002
dc010003 dd000102  dd010103 a6047efe  e000000c d4008010  d4007e10 d400ff7e
```
（WQM setup、image SRD s_load_dwordx8 → s[8:15]、sampler SRD s_load_dwordx4 → s[0:3]、v_interp_p1/p2、
MIMG image_sample ×4 `f4800f00 00080202`、exp mrt0。）

## 用途

`LG1XX_VS_BIN=<path>` / `LG1XX_FS_BIN=<path>`（`lg1xx_context.c` env 门控直塞）：把本目录 `vs.bin`/`fs.bin`
原样替换进我方驱动 DRAW#2 的 shader 代码（绕开 ACO 编译器），做「着色器字节 vs 驱动状态/执行环境」隔离实验 A。
