#!/usr/bin/env python3
"""P4 变体 shader 生成器 —— 定位 p1/p2 (0xDC/0xDD) 慢 ~6s + 零像素的根因。

本脚本只做字节生成 + 自测 + 落盘（纯离线，零 GPU）。为每个变体生成独立
FS .bin + .txt；VS 复用 vs_interp_p1p2.bin（无需 VS 改动）。

编码布局（与 p4_gen.py 完全一致，R3-c 定论）：
  VINTRP 1 字：[31:26]=110111b  [25:24]=子操作码(p1=0/p2=1/mov=2)
               [23:18]=attr(6b)  [17:16]=chan(2b)  [15:8]=VSRC/槽  [7:0]=vdst
  interp.mov 的 [15:8] 是槽位(0=p10/1=p20/2=p0)；interp.p1/p2 的 [15:8] 是源 VGPR（方案 A）。

变体矩阵（判读逻辑见配套报告）：
  V0  常量对照   ：FS 无任何 VINTRP，输出 0.5 灰。证 DRAW#2 管线本身能出像素。
  V1  mov 对照   ：interp.mov 读 slot=2(p0) attr0.xyzw（== 闭源 h14 逐字节），flat 红。
  V2  字段对调   ：p1/p2 的 VSRC 移 [7:0]、vdst 移 [15:8]（方案 B 重编码）。
  V3  VGPR 换号  ：I=v1,J=v0 对调（方案 B：barycentric 输入 VGPR 布局）。
  V3b VGPR 偏移  ：I=v2,J=v3（barycentric 后移 2 个 VGPR），单通道红。
  V4  priming    ：先 interp_mov(slot=2) 预热再单通道 p1/p2（pull-model 假说，低置信）。
"""
import os
import struct

INLINE_FIMM = {0.5: 0xF0, -0.5: 0xF1, 1.0: 0xF2, -1.0: 0xF3,
               2.0: 0xF4, -2.0: 0xF5, 4.0: 0xF6, -4.0: 0xF7}


def _reg(name):
    if name == "m0":
        return 0x7C
    assert name[0] in "sv", name
    rest = name[1:]
    i = 0
    while i < len(rest) and not rest[i].isdigit():
        i += 1
    j = i
    while j < len(rest) and rest[j].isdigit():
        j += 1
    n = int(rest[i:j])
    assert 0 <= n < 0x67, name
    return n


def _fimm(v):
    assert v in INLINE_FIMM, v
    return INLINE_FIMM[v]


def vop1(op, src_f, vdst):
    return (0xD8 << 24) | (op << 16) | (src_f << 8) | _reg(vdst)


def sop1(op, src_f, sdst):
    return (0xD4 << 24) | (op << 16) | (src_f << 8) | _reg(sdst)


def sopp(op, imm16=0):
    return (0xE0 << 24) | ((imm16 & 0xFFFF) << 8) | op


def exp(tgt, en, done, vm, s0, s1, s2, s3):
    w0 = 0xF0000000 | ((tgt & 0x3F) << 4) | ((1 if done else 0) << 11) | \
         ((1 if vm else 0) << 12) | (en & 0xF)
    w1 = (_reg(s3) << 24) | (_reg(s2) << 16) | (_reg(s1) << 8) | _reg(s0)
    return [w0, w1]


def vintrp(subop, attr, chan, vsrc, vdst):
    """方案 A：subop 0=p1/1=p2/2=mov；[15:8]=vsrc（p1/p2 的源 VGPR，mov 的槽位）。"""
    return (0xDC << 24) | (subop << 24) | ((attr & 0x3F) << 18) | \
           ((chan & 0x3) << 16) | ((vsrc & 0xFF) << 8) | _reg(vdst)


# 操作码常量
VOP1_MOV = 0x01
SOP1_MOV = 0x00
SOPP_ENDPGM = 0x01
SUB_P1, SUB_P2, SUB_MOV = 0, 1, 2

# m0 = s9（interp 参数/prim mask；闭源 h14 同款，slot 109=0 → m0=0）
M0 = sop1(SOP1_MOV, _reg("s9"), "m0")                       # 0xd400097c
# exp mrt0 done=1 vm=1 en=0xF（闭源 h14/h16 + builder our_fs 实证）
EXP_DONE = (0xF0000000 | (1 << 11) | (1 << 12) | 0xF)       # 0xf000180f
ENDPGM = sopp(SOPP_ENDPGM)                                   # 0xe0000001


def exp_mrt(s0, s1, s2, s3):
    return [EXP_DONE, (_reg(s3) << 24) | (_reg(s2) << 16) | (_reg(s1) << 8) | _reg(s0)]


# ---------------------------------------------------------------------------
# 变体定义（每项 = (id, 标题, 期望值说明, 助记符列表, 字节列表)）
# ---------------------------------------------------------------------------

VARIANTS = []


def _add(vid, title, expect, asm, words):
    VARIANTS.append({"id": vid, "title": title, "expect": expect,
                     "asm": asm, "words": words})


# ---- V0 常量对照：无任何 VINTRP，输出 0.5 灰（0xFF808080） ----
_add("v0_const", "常量对照（无 VINTRP）",
     "整个三角形 flat 灰 0xFF808080（~32768 px，其余为 DRAW#1 清屏色 0xff336699）",
     [
         "s_mov_b32 m0, s9",
         "v_mov_b32_e32 v0, 0.5",
         "v_mov_b32_e32 v1, 0.5",
         "v_mov_b32_e32 v2, 0.5",
         "v_mov_b32_e32 v3, 1.0",
         "exp mrt0 v0, v1, v2, v3   ; tgt=0 done=1 vm=1",
         "s_endpgm",
     ],
     [M0,
      vop1(VOP1_MOV, _fimm(0.5), "v0"),
      vop1(VOP1_MOV, _fimm(0.5), "v1"),
      vop1(VOP1_MOV, _fimm(0.5), "v2"),
      vop1(VOP1_MOV, _fimm(1.0), "v3"),
      ] + exp_mrt("v0", "v1", "v2", "v3") + [ENDPGM])

# ---- V1 mov 对照：interp.mov slot=2(p0) attr0.xyzw（== 闭源 h14 逐字节） ----
_add("v1_mov", "interp.mov slot=2(p0) 对照（== 闭源 h14 逐字节）",
     "flat 红 0xFFFF0000（slot2=p0=顶点0=R）；若 slot 语义不同则绿/蓝，仍判 mov 管线通",
     [
         "s_mov_b32 m0, s9",
         "v_interp_mov_f32 v0, p0, attr0.x   ; slot=2",
         "v_interp_mov_f32 v1, p0, attr0.y",
         "v_interp_mov_f32 v2, p0, attr0.z",
         "v_interp_mov_f32 v3, p0, attr0.w",
         "exp mrt0 v0, v1, v2, v3",
         "s_endpgm",
     ],
     [M0,
      vintrp(SUB_MOV, 0, 0, 2, "v0"),
      vintrp(SUB_MOV, 0, 1, 2, "v1"),
      vintrp(SUB_MOV, 0, 2, 2, "v2"),
      vintrp(SUB_MOV, 0, 3, 2, "v3"),
      ] + exp_mrt("v0", "v1", "v2", "v3") + [ENDPGM])

# ---- V2 字段对调：p1/p2 的 VSRC 移 [7:0]、vdst 移 [15:8] ----
def _vintrp_swap(subop, attr, chan, vdst, vsrc):
    """方案 B 重编码：[15:8]=vdst，[7:0]=源 VGPR。"""
    return (0xDC << 24) | (subop << 24) | ((attr & 0x3F) << 18) | \
           ((chan & 0x3) << 16) | (_reg(vdst) << 8) | _reg(vsrc)


_add("v2_swap", "p1/p2 VSRC 字段对调（[15:8]<->[7:0]）",
     "若方案 B 为真 → 标准重心混合（中心 0xFF404080 + 顶点 R/G/B）；否则垃圾/挂死",
     [
         "s_mov_b32 m0, s9",
         "v_interp_p1_f32 v2, v0, attr0.x   ; [15:8]=vdst2 [7:0]=I0",
         "v_interp_p2_f32 v2, v1, attr0.x   ; [15:8]=vdst2 [7:0]=J1",
         "v_interp_p1_f32 v3, v0, attr0.y",
         "v_interp_p2_f32 v3, v1, attr0.y",
         "v_interp_p1_f32 v4, v0, attr0.z",
         "v_interp_p2_f32 v4, v1, attr0.z",
         "v_mov_b32_e32 v5, 1.0",
         "exp mrt0 v2, v3, v4, v5",
         "s_endpgm",
     ],
     [M0,
      _vintrp_swap(SUB_P1, 0, 0, "v2", "v0"),
      _vintrp_swap(SUB_P2, 0, 0, "v2", "v1"),
      _vintrp_swap(SUB_P1, 0, 1, "v3", "v0"),
      _vintrp_swap(SUB_P2, 0, 1, "v3", "v1"),
      _vintrp_swap(SUB_P1, 0, 2, "v4", "v0"),
      _vintrp_swap(SUB_P2, 0, 2, "v4", "v1"),
      vop1(VOP1_MOV, _fimm(1.0), "v5"),
      ] + exp_mrt("v2", "v3", "v4", "v5") + [ENDPGM])

# ---- V3 VGPR 换号：I=v1, J=v0（对调） ----
_add("v3_vgpr", "p1/p2 源 VGPR 对调（I=v1, J=v0）",
     "若 I/J 实为 v1/v0 对调 → 标准重心混合（中心 0xFF404080）；否则垃圾",
     [
         "s_mov_b32 m0, s9",
         "v_interp_p1_f32 v2, v1, attr0.x   ; I=v1",
         "v_interp_p2_f32 v2, v0, attr0.x   ; J=v0",
         "v_interp_p1_f32 v3, v1, attr0.y",
         "v_interp_p2_f32 v3, v0, attr0.y",
         "v_interp_p1_f32 v4, v1, attr0.z",
         "v_interp_p2_f32 v4, v0, attr0.z",
         "v_mov_b32_e32 v5, 1.0",
         "exp mrt0 v2, v3, v4, v5",
         "s_endpgm",
     ],
     [M0,
      vintrp(SUB_P1, 0, 0, 1, "v2"),
      vintrp(SUB_P2, 0, 0, 0, "v2"),
      vintrp(SUB_P1, 0, 1, 1, "v3"),
      vintrp(SUB_P2, 0, 1, 0, "v3"),
      vintrp(SUB_P1, 0, 2, 1, "v4"),
      vintrp(SUB_P2, 0, 2, 0, "v4"),
      vop1(VOP1_MOV, _fimm(1.0), "v5"),
      ] + exp_mrt("v2", "v3", "v4", "v5") + [ENDPGM])

# ---- V3b VGPR 偏移：I=v2, J=v3（单通道红，6 VGPR 内） ----
_add("v3b_vgpr_shift", "p1/p2 源 VGPR 偏移（I=v2, J=v3，单通道红）",
     "若 I/J 实为 v2/v3 → 红色梯度（中心 0xFF404040，顶点 0xFFFFFFFF/0xFF000000/0xFF000000）；否则垃圾",
     [
         "s_mov_b32 m0, s9",
         "v_interp_p1_f32 v4, v2, attr0.x   ; I=v2",
         "v_interp_p2_f32 v4, v3, attr0.x   ; J=v3",
         "v_mov_b32_e32 v5, 1.0",
         "exp mrt0 v4, v4, v4, v5           ; 红通道复制到 RGB",
         "s_endpgm",
     ],
     [M0,
      vintrp(SUB_P1, 0, 0, 2, "v4"),
      vintrp(SUB_P2, 0, 0, 3, "v4"),
      vop1(VOP1_MOV, _fimm(1.0), "v5"),
      ] + exp_mrt("v4", "v4", "v4", "v5") + [ENDPGM])

# ---- V4 priming：先 interp_mov(slot=2) 预热，再单通道 p1/p2 ----
_add("v4_priming", "interp.mov 预热 + 单通道 p1/p2（pull-model 假说）",
     "若 p1/p2 需 mov 预热 → 红色梯度（中心 0xFF400000）；否则垃圾/挂死（低置信，最后试）",
     [
         "s_mov_b32 m0, s9",
         "v_interp_mov_f32 v5, p0, attr0.x  ; 预热（slot=2，输出丢弃）",
         "v_interp_p1_f32 v2, v0, attr0.x   ; I=v0",
         "v_interp_p2_f32 v2, v1, attr0.x   ; J=v1",
         "v_mov_b32_e32 v3, 0",
         "v_mov_b32_e32 v4, 0",
         "v_mov_b32_e32 v5, 1.0",
         "exp mrt0 v2, v3, v4, v5",
         "s_endpgm",
     ],
     [M0,
      vintrp(SUB_MOV, 0, 0, 2, "v5"),
      vintrp(SUB_P1, 0, 0, 0, "v2"),
      vintrp(SUB_P2, 0, 0, 1, "v2"),
      vop1(VOP1_MOV, 0x80 + 0, "v3"),   # v3 = 0（整数内联 0）
      vop1(VOP1_MOV, 0x80 + 0, "v4"),   # v4 = 0
      vop1(VOP1_MOV, _fimm(1.0), "v5"),
      ] + exp_mrt("v2", "v3", "v4", "v5") + [ENDPGM])

# ---------------------------------------------------------------------------
# 规范期望字节（手推，供自测 + C 互证；顺序 = 变体定义顺序）
# ---------------------------------------------------------------------------
EXPECT = {
    "v0_const": [0xd400097c, 0xd801f000, 0xd801f001, 0xd801f002, 0xd801f203,
                 0xf000180f, 0x03020100, 0xe0000001],
    "v1_mov": [0xd400097c, 0xde000200, 0xde010201, 0xde020202, 0xde030203,
               0xf000180f, 0x03020100, 0xe0000001],
    "v2_swap": [0xd400097c, 0xdc000200, 0xdd000201, 0xdc010300, 0xdd010301,
                0xdc020400, 0xdd020401, 0xd801f205, 0xf000180f, 0x05040302,
                0xe0000001],
    "v3_vgpr": [0xd400097c, 0xdc000102, 0xdd000002, 0xdc010103, 0xdd010003,
                0xdc020104, 0xdd020004, 0xd801f205, 0xf000180f, 0x05040302,
                0xe0000001],
    "v3b_vgpr_shift": [0xd400097c, 0xdc000204, 0xdd000304, 0xd801f205,
                       0xf000180f, 0x05040404, 0xe0000001],
    "v4_priming": [0xd400097c, 0xde000205, 0xdc000002, 0xdd000102, 0xd8018003,
                   0xd8018004, 0xd801f205, 0xf000180f, 0x05040302, 0xe0000001],
}


def _write_bin(path, words):
    with open(path, "wb") as fp:
        for x in words:
            fp.write(struct.pack("<I", x))


def _write_txt(path, vid, title, expect, asm, words):
    lines = []
    lines.append("# LG110 shader binary: fs_%s  (P4 variant)" % vid)
    lines.append("# %s" % title)
    lines.append("# .text = %d bytes (%d words)" % (len(words) * 4, len(words)))
    lines.append("#")
    lines.append("# 期望像素值（判读）：%s" % expect)
    lines.append("#")
    lines.append("## Assembly (LG1xx 助记符)")
    for a in asm:
        lines.append("    " + a)
    lines.append("")
    for i, x in enumerate(words):
        lines.append("  [%2d] %08x" % (i, x))
    with open(path, "w") as fp:
        fp.write("\n".join(lines) + "\n")


def _self_test():
    here = os.path.dirname(os.path.abspath(__file__))
    allwords = []
    order = []
    for v in VARIANTS:
        assert v["words"] == EXPECT[v["id"]], \
            ("%s mismatch" % v["id"],
             [hex(x) for x in v["words"]], [hex(x) for x in EXPECT[v["id"]]])
        fn = "fs_%s.bin" % v["id"]
        _write_bin(os.path.join(here, fn), v["words"])
        _write_txt(os.path.join(here, "fs_%s.txt" % v["id"]),
                   v["id"], v["title"], v["expect"], v["asm"], v["words"])
        allwords += v["words"]
        order.append(v["id"])
        print("  OK   fs_%s (%d words, %d bytes)" % (v["id"], len(v["words"]), len(v["words"]) * 4))
    _write_bin(os.path.join(here, "p4_variants_py.bin"), allwords)
    # 顺序清单（供 Makefile / test_p4_variants.c 对齐）
    with open(os.path.join(here, "variants_order.txt"), "w") as fp:
        fp.write("\n".join(order) + "\n")
    print("P4 variants py self-test: OK (%d variants)" % len(VARIANTS))
    print("  combined p4_variants_py.bin = %d bytes" % (len(allwords) * 4))


if __name__ == "__main__":
    _self_test()
