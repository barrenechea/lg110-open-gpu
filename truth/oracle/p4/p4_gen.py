#!/usr/bin/env python3
"""P4 —— interp.p1/p2（0xDC/0xDD）真机功能验证：shader 字节生成器 + 自测。

生成一对最小 VS/FS：
  VS  : 顶点着色器，v0=vertex_id(0/1/2) → 全屏三角形 3 顶点位置 + 3 顶点颜色
        （R/G/B 三基色，经 param0 作为重心插值 attribute 下发）。
  FS  : 片段着色器，用 interp.p1(0xDC) 读重心坐标 I、interp.p2(0xDD) 采 attribute
        完成两段式重心插值（GCN P0 + I*P10 + J*P20），3 个通道 x/y/z 各一对 p1/p2，
        结果写 MRT0 → CB。

编码布局（R3-c 定论 + GCN gfx700 语义，见 逆向/参考/ISA参考.md §4.11、
驱动/M2/子代理报告/ISA补采-纹理插值子代理报告.md §2.1）：
  VINTRP 1 字： [31:26]=110111b  [25:24]=子操作码(p1=0/p2=1/mov=2)
               [23:18]=attr  [17:16]=chan  [15:8]=VSRC/槽  [7:0]=vdst
  interp.mov 的 [15:8] 是槽位(0=p10/1=p20/2=p0)；interp.p1/p2 的 [15:8] 是源 VGPR
  （p1 源 = 重心坐标 I，p2 源 = 重心坐标 J）。p1/p2 子操作码 0xDC/0xDD 为高置信推断。

本脚本只做字节生成 + 自测 + 落盘；与树内 C 编码器（test_p4.c）逐字节互证见 Makefile。
"""
import os
import struct

# ---------------------------------------------------------------------------
# 最小编码器（自足实现；位布局与树内 lg1xx_encoder.c / lg1xx_vintrp_mimg.py 一致）
# ---------------------------------------------------------------------------

# 内联常量：整数 0..64 → 0x80+v；-1..-16 → 0xC0+(-v)；浮点内联见 INLINE_FIMM
INLINE_FIMM = {0.5: 0xF0, -0.5: 0xF1, 1.0: 0xF2, -1.0: 0xF3,
               2.0: 0xF4, -2.0: 0xF5, 4.0: 0xF6, -4.0: 0xF7}


def _reg(name):
    """寄存器名 → 8 位字段（m0=0x7C、s/v<n>、s/v[n:m] 取基址 n）。"""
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


def _imm(v):
    """整数立即数 → (字段, 字面量 or None)。"""
    if 0 <= v <= 64:
        return (0x80 + v, None)
    if -16 <= v <= -1:
        return (0xC0 + (-v), None)
    return (0xFF, v & 0xFFFFFFFF)


def _fimm(v):
    """浮点立即数 → (字段, 字面量 or None)。"""
    if v in INLINE_FIMM:
        return (INLINE_FIMM[v], None)
    return (0xFF, struct.unpack("<I", struct.pack("<f", v))[0])


def _op(kind, val):
    if kind == "reg":
        return (_reg(val), None)
    if kind == "imm":
        return _imm(val)
    if kind == "fimm":
        return _fimm(val)
    raise ValueError(kind)


def _emit_literals(words, ops):
    for f, lit in ops:
        if lit is not None:
            words.append(lit)


def vop1(op, src, vdst):
    f, lit = _op(*src)
    w = (0xD8 << 24) | (op << 16) | (f << 8) | _reg(vdst)
    out = [w]
    _emit_literals(out, [(f, lit)])
    return out


def sop1(op, src, sdst):
    f, lit = _op(*src)
    w = (0xD4 << 24) | (op << 16) | (f << 8) | _reg(sdst)
    out = [w]
    _emit_literals(out, [(f, lit)])
    return out


def sopp(op, imm16):
    return [(0xE0 << 24) | ((imm16 & 0xFFFF) << 8) | op]


def vopc(cond, is_unsigned, src0, src1, sdst):
    cc = cond | (8 if is_unsigned else 0)
    f0, lit0 = _op(*src0)
    f1, lit1 = _op(*src1)
    flags = (1 if src0[0] == "reg" and src0[1][0] == "v" else 0) | \
            (8 if src1[0] == "reg" and src1[1][0] == "v" else 0)
    w0 = (0xE8 << 24) | (0x0C << 16) | ((cc << 4) << 8) | flags
    w1 = (_reg(sdst) << 24) | (f1 << 8) | f0
    out = [w0, w1]
    _emit_literals(out, [(f0, lit0), (f1, lit1)])
    return out


def vop3(op, src0, src1, src2, vdst):
    f0, lit0 = _op(*src0)
    f1, lit1 = _op(*src1)
    f2, lit2 = _op(*src2)
    flags = (1 if src0[0] == "reg" and src0[1][0] == "v" else 0) | \
            (8 if src1[0] == "reg" and src1[1][0] == "v" else 0)
    w0 = (0xE8 << 24) | ((op >> 8) << 16) | ((op & 0xFF) << 8) | flags
    w1 = (_reg(vdst) << 24) | (f2 << 16) | (f1 << 8) | f0
    out = [w0, w1]
    _emit_literals(out, [(f0, lit0), (f1, lit1), (f2, lit2)])
    return out


def exp(tgt, en, done, vm, s0, s1, s2, s3):
    """EXP 导出。word0 含 done/vm 位（闭源 h13/h14 与 builder our_vs/our_fs 实证）：
    VS exp pos0 done=1、param0 done=0；FS exp mrt0 done=1,vm=1。"""
    w0 = 0xF0000000 | ((tgt & 0x3F) << 4) | ((1 if done else 0) << 11) | \
         ((1 if vm else 0) << 12) | (en & 0xF)
    w1 = (_reg(s3) << 24) | (_reg(s2) << 16) | (_reg(s1) << 8) | _reg(s0)
    return [w0, w1]


def vintrp(subop, attr, chan, vsrc, vdst):
    """VINTRP 1 字：subop 0=p1(0xDC)/1=p2(0xDD)/2=mov(0xDE)。"""
    return [(0xDC << 24) | (subop << 24) | ((attr & 0x3F) << 18) |
            ((chan & 0x3) << 16) | ((vsrc & 0xFF) << 8) | _reg(vdst)]


# 操作码常量
VOP1_MOV = 0x01
SOP1_MOV = 0x00
SOPP_ENDPGM = 0x01
VOPC_EQ, VOPC_NE = 2, 5
VOP3_CNDMASK = 0x1000

# ---------------------------------------------------------------------------
# shader 定义
# ---------------------------------------------------------------------------

# VS：v0 = vertex_id（DRAW 派发的 VGPR 输入，0/1/2）
# 三角形顶点（NDC，与 m0b_invivo_b VBO 配方一致）：
#   vid0=(-1,-1) 颜色 R=(1,0,0)   vid1=(1,-1) 颜色 G=(0,1,0)   vid2=(0,1) 颜色 B=(0,0,1)
# 颜色经 param0（attr0.xyz）下发，FS 用 p1/p2 重心插值。
# 寄存器：v0=vid→y, v1=w(1.0), v2=z(0), v3=x, v5=r, v6=g, v7=b（8 VGPR）
def build_vs():
    w = []
    w += vop1(VOP1_MOV, ("fimm", 1.0), "v1")              # v1 = 1.0 (w)
    w += vop1(VOP1_MOV, ("imm", 0), "v2")                 # v2 = 0   (z)
    # r = (vid==0) ? 1.0 : 0.0
    w += vopc(VOPC_EQ, 1, ("reg", "v0"), ("imm", 0), "s[0:1]")
    w += vop3(VOP3_CNDMASK, ("imm", 0), ("fimm", 1.0), ("reg", "s[0:1]"), "v5")
    # g = (vid==1) ? 1.0 : 0.0
    w += vopc(VOPC_EQ, 1, ("reg", "v0"), ("imm", 1), "s[0:1]")
    w += vop3(VOP3_CNDMASK, ("imm", 0), ("fimm", 1.0), ("reg", "s[0:1]"), "v6")
    # b = (vid==2) ? 1.0 : 0.0
    w += vopc(VOPC_EQ, 1, ("reg", "v0"), ("imm", 2), "s[0:1]")
    w += vop3(VOP3_CNDMASK, ("imm", 0), ("fimm", 1.0), ("reg", "s[0:1]"), "v7")
    # x_t = (vid==1) ? 1.0 : 0.0
    w += vopc(VOPC_EQ, 1, ("reg", "v0"), ("imm", 1), "s[0:1]")
    w += vop3(VOP3_CNDMASK, ("imm", 0), ("fimm", 1.0), ("reg", "s[0:1]"), "v3")
    # x = (vid==0) ? -1.0 : x_t   （LG1xx cndmask 语义 = GCN 反向：dst = vcc ? src1 : src0）
    w += vopc(VOPC_NE, 1, ("reg", "v0"), ("imm", 0), "s[0:1]")
    w += vop3(VOP3_CNDMASK, ("fimm", -1.0), ("reg", "v3"), ("reg", "s[0:1]"), "v3")
    # y = (vid==2) ? 1.0 : -1.0
    w += vopc(VOPC_EQ, 1, ("reg", "v0"), ("imm", 2), "s[0:1]")
    w += vop3(VOP3_CNDMASK, ("fimm", -1.0), ("fimm", 1.0), ("reg", "s[0:1]"), "v0")
    # 导出：位置（tgt=12 POS0，done=1）+ 颜色（tgt=32 PARAM0）
    w += exp(12, 0xF, True, False, "v3", "v0", "v2", "v1")
    w += exp(32, 0xF, False, False, "v5", "v6", "v7", "v1")
    w += sopp(SOPP_ENDPGM, 0)
    return w


# FS：v0 = 重心坐标 I、v1 = 重心坐标 J（GCN 约定，透视 barycentric 落前两个 FS 输入 VGPR）
# 两段式插值（GCN P0 + I*P10 + J*P20）：
#   p1: vDst = P0 + I*P10 ；p2: vDst = vDst + J*P20
# 3 通道 x/y/z 各一对 p1/p2，输出 (r,g,b) 到 MRT0。
# m0 = s9（interp 参数/prim mask，闭源 FS1 h14 同款，slot 109=0）。
def build_fs():
    w = []
    w += sop1(SOP1_MOV, ("reg", "s9"), "m0")             # s_mov_b32 m0, s9
    w += vintrp(0, 0, 0, 0, "v2")     # p1 attr0.x: v2 = P0 + I*P10  (0xDC000002)
    w += vintrp(1, 0, 0, 1, "v2")     # p2 attr0.x: v2 = v2 + J*P20  (0xDD000102)
    w += vintrp(0, 0, 1, 0, "v3")     # p1 attr0.y                         (0xDC010003)
    w += vintrp(1, 0, 1, 1, "v3")     # p2 attr0.y                         (0xDD010103)
    w += vintrp(0, 0, 2, 0, "v4")     # p1 attr0.z                         (0xDC020004)
    w += vintrp(1, 0, 2, 1, "v4")     # p2 attr0.z                         (0xDD020104)
    w += vop1(VOP1_MOV, ("fimm", 1.0), "v5")             # v5 = 1.0 (alpha)
    w += exp(0, 0xF, True, True, "v2", "v3", "v4", "v5")  # exp mrt0 (done=1, vm=1)
    w += sopp(SOPP_ENDPGM, 0)
    return w


# ---------------------------------------------------------------------------
# 逐字说明（.txt）
# ---------------------------------------------------------------------------

VS_TXT = """# LG110 shader binary: vs_interp_p1p2  (P4)
# VS, triangle 3 vertices (vertex_id v0) -> position (pos0) + color varying (param0)
# .text = 124 bytes (31 words)
#
# 顶点（NDC，同 m0b_invivo_b VBO 配方）：
#   vid0 = (-1,-1) 颜色 R=(1,0,0)   vid1 = (1,-1) 颜色 G=(0,1,0)   vid2 = (0,1) 颜色 B=(0,0,1)
#
## Assembly (LG1xx 助记符；v_cndmask 语义 = GCN 反向：dst = vcc ? src1 : src0)
    v_mov_b32_e32 v1, 1.0          ; w
    v_mov_b32_e32 v2, 0            ; z
    v_cmp_eq_u32_e64 s[0:1], v0, 0
    v_cndmask_b32_e64 v5, 0, 1.0, s[0:1]      ; r = (vid==0)?1.0:0.0
    v_cmp_eq_u32_e64 s[0:1], v0, 1
    v_cndmask_b32_e64 v6, 0, 1.0, s[0:1]      ; g = (vid==1)?1.0:0.0
    v_cmp_eq_u32_e64 s[0:1], v0, 2
    v_cndmask_b32_e64 v7, 0, 1.0, s[0:1]      ; b = (vid==2)?1.0:0.0
    v_cmp_eq_u32_e64 s[0:1], v0, 1
    v_cndmask_b32_e64 v3, 0, 1.0, s[0:1]      ; x_t = (vid==1)?1.0:0.0
    v_cmp_ne_u32_e64 s[0:1], v0, 0
    v_cndmask_b32_e64 v3, -1.0, v3, s[0:1]    ; x = (vid==0)?-1.0:x_t
    v_cmp_eq_u32_e64 s[0:1], v0, 2
    v_cndmask_b32_e64 v0, -1.0, 1.0, s[0:1]   ; y = (vid==2)?1.0:-1.0
    exp pos0 v3, v0, v2, v1                   ; tgt=12 done=1
    exp param0 v5, v6, v7, v1                 ; tgt=32 (attr0.xyz = color)
    s_endpgm
"""

FS_TXT = """# LG110 shader binary: fs_interp_p1p2  (P4)
# FS, interp.p1(0xDC) 读重心坐标 I + interp.p2(0xDD) 采 attribute（两段式插值）
# .text = 44 bytes (11 words)
#
# GCN gfx700 两段式插值（P0 + I*P10 + J*P20）：
#   v_interp_p1_f32 dst, I, attr.chan : dst = P0 + I*P10   (0xDC)
#   v_interp_p2_f32 dst, J, attr.chan : dst = dst + J*P20  (0xDD，dst 兼累加器)
# v0 = 重心坐标 I、v1 = 重心坐标 J（GCN 约定，透视 barycentric 落前两个 FS 输入 VGPR）。
# m0 = s9（interp 参数/prim mask；闭源 FS1 h14 同款，slot 109=0）。
#
## Assembly (LG1xx 助记符)
    s_mov_b32 m0, s9
    v_interp_p1_f32 v2, v0, attr0.x        ; 0xDC000002
    v_interp_p2_f32 v2, v1, attr0.x        ; 0xDD000102
    v_interp_p1_f32 v3, v0, attr0.y        ; 0xDC010003
    v_interp_p2_f32 v3, v1, attr0.y        ; 0xDD010103
    v_interp_p1_f32 v4, v0, attr0.z        ; 0xDC020004
    v_interp_p2_f32 v4, v1, attr0.z        ; 0xDD020104
    v_mov_b32_e32 v5, 1.0                  ; alpha
    exp mrt0 v2, v3, v4, v5                ; tgt=0 done=1 vm=1
    s_endpgm
"""


def _write_bin(path, words):
    with open(path, "wb") as fp:
        for x in words:
            fp.write(struct.pack("<I", x))


def _write_txt(path, header, words):
    lines = [header.rstrip("\n"), ""]
    for i, x in enumerate(words):
        lines.append("  [%2d] %08x" % (i, x))
    with open(path, "w") as fp:
        fp.write("\n".join(lines) + "\n")


# 规范期望字节（手推 + 与 vs_triangle.txt 逐字对照；供自测 + C 互证）
EXPECT_VS = [
    0xd801f201, 0xd8018002,
    0xe80ca001, 0x00008000, 0xe8100000, 0x0500f280,
    0xe80ca001, 0x00008100, 0xe8100000, 0x0600f280,
    0xe80ca001, 0x00008200, 0xe8100000, 0x0700f280,
    0xe80ca001, 0x00008100, 0xe8100000, 0x0300f280,
    0xe80cd001, 0x00008000, 0xe8100008, 0x030003f3,
    0xe80ca001, 0x00008200, 0xe8100000, 0x0000f2f3,
    0xf00008cf, 0x01020003,
    0xf000020f, 0x01070605,
    0xe0000001,
]
EXPECT_FS = [
    0xd400097c,
    0xdc000002, 0xdd000102,
    0xdc010003, 0xdd010103,
    0xdc020004, 0xdd020104,
    0xd801f205,
    0xf000180f, 0x05040302,
    0xe0000001,
]


def _self_test():
    vs = build_vs()
    fs = build_fs()
    assert vs == EXPECT_VS, ("VS mismatch", [hex(x) for x in vs])
    assert fs == EXPECT_FS, ("FS mismatch", [hex(x) for x in fs])
    here = os.path.dirname(os.path.abspath(__file__))
    _write_bin(os.path.join(here, "vs_interp_p1p2.bin"), vs)
    _write_bin(os.path.join(here, "fs_interp_p1p2.bin"), fs)
    _write_bin(os.path.join(here, "p4_py_shaders.bin"), vs + fs)
    _write_txt(os.path.join(here, "vs_interp_p1p2.txt"), VS_TXT, vs)
    _write_txt(os.path.join(here, "fs_interp_p1p2.txt"), FS_TXT, fs)
    print("P4 py self-test: OK (VS %d words, FS %d words)" % (len(vs), len(fs)))
    print("  interp.p1 = 0x%08x  interp.p2 = 0x%08x" % (0xdc000002, 0xdd000102))


if __name__ == "__main__":
    _self_test()
