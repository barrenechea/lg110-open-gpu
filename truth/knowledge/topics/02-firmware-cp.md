# 02-firmware-cp — CP 固件（全链路唯一非自由件）

## 现状

- **CP 固件是本项目唯一非自由件**，其余各层（内核 `gsgpu`·Mesa `lg1xx`·GLVND 供应商·DDX `modesetting`·KWin）全部开源。
- **只有 3D 需要它**：DC 显示路径**完全不需要固件**。
- 内核只请求 **一个** 文件名：`loongson/lg100_cp.bin`（`gsgpu_cp.c:63-64`）。
- 用户令：**直接复用**（EULA 允许未修改二进制再分发，同 AMD/NVIDIA 固件惯例）。

## 判据

- 件名 `lg100_cp.bin`，大小 **41 600 B**，sha256 **`026f8de8bf47e8d539b0e2b30b01186961c6d4cc24a49e264f240f61a003031a`**
  （节点 `/lib/firmware/loongson/lg100_cp.bin`；`CHAIN/02-firmware-cp/firmware-pinned/`）。
- 变体集合另存 `CHAIN/02-firmware-cp/firmware-versions/`（97 件，含 `lg200_cp.bin`）。

## 资产（必须保留）

- `CHAIN/02-firmware-cp/firmware-pinned/` — 冻结固件（`loongson-firmware` 上游固定版）
- `CHAIN/02-firmware-cp/firmware-versions/`
- 节点落位：`/lib/firmware/loongson/lg100_cp.bin`（**⛔ 不可动**）

## 未决

- `lg200_cp.bin`（54 208 B）是否被任何 7A2000 路径请求：**UNVERIFIED**（当前内核只请求 lg100）。

## 为什么

- 上游开源 `gsgpu` 的 CP 加载器（`gsgpu_cp.c`）在 3D 初始化时必须 `request_firmware("loongson/lg100_cp.bin")`；
  闭源 CP 微码是**未逆向**的（handover 明载"only proprietary pieces = CP firmware"）。
- 因此"除 CP 固件外全链路开源"是本项目的**终态口径**；把 CP 固件排除在"开源化"目标之外是**用户裁定**。
