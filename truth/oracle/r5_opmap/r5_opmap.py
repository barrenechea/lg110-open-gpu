#!/usr/bin/env python3
"""R5 补采剩余缺口结论表（offline gpucomp + 闭源捕获 + 反汇编，2026-09-08）。

本文件是「R5 补采剩余缺口」的新增结论模块，只落 R5 本轮**定谳**与**新增**的
opcode，供 r5_opmap 单测与报告引用。**不合并**进 lg1xx_opmap.py / lg1xx_asm.py /
lg1xx_encoder.h（K 子代理占用，主代理最终合并）。

R5 与 R4 的区别：R4 的 4 个硬阻塞中，interp.p1/p2 与 buffer_format_xyz 本轮
改由**闭源捕获 + 反汇编**定谳（不再靠 gpucomp，因为 gpucomp 对二者分别
Cannot select / SIGSEGV）；gpucomp 本轮专攻「其它可补」（VOP3-only 剩余 /
DS 剩余 / SOPP 变体）。

位级布局沿用 lg1xx_opmap.py 的定论（小端 byte3[31:24]..byte0[7:0]）。
"""
import struct

# ---------------------------------------------------------------------------
# 1. VINTRP —— interp.p1/p2 闭源捕获定谳（fs_text.bin）
# ---------------------------------------------------------------------------
# 来源：tools/drm/capture/textured_closed/fs_text.bin（真实闭源驱动 gsgpu_dri.so
# 产出的像素着色器 .text）。4 条权威字节：
#   0xdc000002 = v_interp_p1_f32 v2, v0, attr0.x   （I 重心坐标 = v0）
#   0xdc010003 = v_interp_p1_f32 v3, v0, attr0.y
#   0xdd000102 = v_interp_p2_f32 v2, v1, attr0.x   （J 重心坐标 = v1）
#   0xdd010103 = v_interp_p2_f32 v3, v1, attr0.y
# 位级布局（1 字）：
#   [31:26]=110111b（固定前缀，0xDC..0xDF）
#   [25:24]=子操作码：00=p1(0xDC) / 01=p2(0xDD) / 10=mov(0xDE) / 11=保留(0xDF)
#   [23:18]=attr(6b)  [17:16]=chan(x=0/y=1/z=2/w=3)
#   [15:8] =VSRC_or_slot：p1/p2 = 重心坐标 I/J 的 VGPR；mov = slot(0=p10/1=p20/2=p0)
#   [7:0]  =vdst
# 与 R4 推断的唯一差异：p1/p2 的 [15:8] 是 **VGPR 号**（v0=I、v1=J），不是 slot
# 选择器。R4 测试里 enc_vintrp('p1',3,'x','p10','v1') 借 p10→0 巧合产生正确字节，
# 但语义错误（p1 无 slot 概念）；本表改按 VSRC 语义。
VINTRP_SUBOP = {'p1': 0xDC, 'p2': 0xDD, 'mov': 0xDE}
VINTRP_CHAN = {'x': 0, 'y': 1, 'z': 2, 'w': 3}
VINTRP_MOV_SLOT = {'p10': 0, 'p20': 1, 'p0': 2}

# ---------------------------------------------------------------------------
# 2. MUBUF format —— buffer_load/store_format_xyz 定谳（0x02/0x06）
# ---------------------------------------------------------------------------
# gpucomp 对 <3 x float> format 触发 SIGSEGV（fork bug，非 Cannot select）；改由
# (a) 闭源捕获 vs_text.bin 的 buffer_load_format_xy(0x01) 证实 MUBUF format 布局
#     word0 = 0xF8 | (offset<<8) | op；
# (b) 反汇编 libloong-gpucomp.so.1：.rodata 的 (prefix<<24|opcode) 结构表含
#     0xf8000002 / 0xf8000006（prefix 0xF8=MUBUF，opcode 0x02/0x06）。
# format 族 0x00-0x07 在 GCN SI 与 VI 编号完全一致（无 SI/VI 歧义），且
# gpucomp 已实证 0x00/0x01/0x03/0x04/0x05/0x07，0x02/0x06 是唯一自洽的连续值。
MUBUF_FMT_OP = {
    'buffer_load_format_x': 0x00, 'buffer_load_format_xy': 0x01,
    'buffer_load_format_xyz': 0x02, 'buffer_load_format_xyzw': 0x03,
    'buffer_store_format_x': 0x04, 'buffer_store_format_xy': 0x05,
    'buffer_store_format_xyz': 0x06, 'buffer_store_format_xyzw': 0x07,
}

# ---------------------------------------------------------------------------
# 3. VOP3-only 剩余（本轮 gpucomp 实证，全部满足 V = GCN_VI_opcode - 0x100）
# ---------------------------------------------------------------------------
# 16 位 opcode = byte2<<8 | byte1 of word0；word0 = 0xE8000000|op|flags。
VOP3_NEW = {
    # op: (16 位码, GCN_VI, 证据 word0 word1)
    'v_med3_f32':       (0x1D60, 0x1d6, 'e81d6049 02040302'),
    'v_cubeid_f32':     (0x1C40, 0x1c4, 'e81c4049 02040302'),
    'v_cubema_f32':     (0x1C70, 0x1c7, 'e81c7049 02040302'),
    'v_cubesc_f32':     (0x1C50, 0x1c5, 'e81c5049 02040302'),
    'v_cubetc_f32':     (0x1C60, 0x1c6, 'e81c6049 02040302'),
    'v_sad_u32':        (0x1D90, 0x1d9, 'e81d9048 02030204'),
    'v_msad_u8':        (0x1E40, 0x1e4, 'e81e4048 02030204'),
    'v_lerp_u8':        (0x1CD0, 0x1cd, 'e81cd048 02030204'),
    'v_readlane_b32':   (0x2890, 0x289, 'e8289001 02008000'),
    'v_writelane_b32':  (0x28A0, 0x28a, 'e828a000 03008700'),
}

# v_readfirstlane_b32 走 VOP1 **e32**（非 e64）：opcode=0x02 verbatim（与
# v_mov_b32=0x01、v_nop=0x00 同段；0x37+ 才走 GCN-0x0C）。dst 是 SGPR。
VOP1_READFIRSTLANE_B32 = 0x02

# ---------------------------------------------------------------------------
# 4. DS 剩余 —— ds_bpermute_b32 定谳 + 15 条 verbatim 转正
# ---------------------------------------------------------------------------
# ds_bpermute_b32 = 0x3f（gpucomp 实证 e400003f 02000001）。⚠️ 该值 == VI/GFX8
# 编号（与 MUBUF 同源）；既有 lg1xx_opmap DS_OP 记 ds_ordered_count=0x3F 是
# **SI** 编号，二者冲突——fork 的 DS 在 0x3F+ 区间走 VI，ds_ordered_count 应
# 不在 0x3F（见报告 §3.2 旗帜）。
DS_NEW = {
    'ds_bpermute_b32': (0x3F, 'e400003f 02000001  (vdst<<24 | src<<8 | addr)'),
}

# 本轮转正（全部 = 既有 lg1xx_opmap DS_OP verbatim，零差异）
DS_CONFIRM = {
    'ds_sub_u32': 0x01, 'ds_min_i32': 0x05, 'ds_max_u32': 0x08,
    'ds_and_b32': 0x09, 'ds_or_b32': 0x0A,
    'ds_write_b8': 0x1E, 'ds_write_b16': 0x1F,
    'ds_sub_rtn_u32': 0x21, 'ds_min_rtn_i32': 0x25,
    'ds_max_rtn_u32': 0x28, 'ds_and_rtn_b32': 0x29, 'ds_or_rtn_b32': 0x2A,
    'ds_wrxchg_rtn_b32': 0x2D,
}

# ---------------------------------------------------------------------------
# 5. SOPP 变体 —— verbatim 转正
# ---------------------------------------------------------------------------
SOPP_CONFIRM = {'s_barrier': 0x0A, 's_waitcnt': 0x0C}


# ---------------------------------------------------------------------------
# 最小编码器（供 r5_opmap 单测重编码，与 oracle 逐字互证）
# ---------------------------------------------------------------------------
_SPECIAL = {'m0': 0x7C}


def _reg(r):
    if r in _SPECIAL:
        return _SPECIAL[r]
    assert r[0] in 'sv', f"bad reg {r!r}"
    body = r[1:]
    if body.startswith('['):
        body = body[1:-1].split(':')[0]
    return int(body)


def _field(x):
    if isinstance(x, int):
        if 0 <= x <= 64:
            return 0x80 + x
        if -16 <= x <= -1:
            return 0xC0 + (-x)
        return 0xFF
    return _reg(x)


def _is_vgpr(x):
    return isinstance(x, str) and x.startswith('v')


def _flags(src0, src1, src2):
    return ((1 if _is_vgpr(src0) else 0) | (8 if _is_vgpr(src1) else 0) |
            (0x40 if (src2 is not None and _is_vgpr(src2)) else 0))


def enc_vintrp(subop, attr, chan, operand, vdst):
    """VINTRP 1 字。operand: p1/p2=VSRC('vN')；mov=slot('p10'/'p20'/'p0')。"""
    so = VINTRP_SUBOP[subop] if isinstance(subop, str) else subop
    ch = VINTRP_CHAN[chan] if isinstance(chan, str) else chan
    if subop in ('p1', 'p2', 0xDC, 0xDD):
        op = _reg(operand)          # VSRC：重心坐标 VGPR
    else:
        op = VINTRP_MOV_SLOT[operand] if isinstance(operand, str) else operand
    return struct.pack('<I', (so << 24) | (attr << 18) | (ch << 16) | (op << 8) | _reg(vdst))


def enc_mubuf(op, vdata, srsrc, offset=0, soffset=0):
    w0 = 0xF8000000 | ((offset & 0xFF) << 8) | MUBUF_FMT_OP[op]
    sf = _reg(soffset) if isinstance(soffset, str) else (soffset & 0xFF)
    w1 = 0x80000000 | (_reg(srsrc) << 16) | (_reg(vdata) << 8) | sf
    return struct.pack('<II', w0, w1)


def enc_vop3(op16, src0, src1, src2, vdst):
    w0 = 0xE8000000 | ((op16 >> 8) << 16) | ((op16 & 0xFF) << 8) | _flags(src0, src1, src2)
    w1 = (_reg(vdst) << 24) | ((_field(src2) if src2 is not None else 0) << 16) \
        | ((_field(src1) if src1 is not None else 0) << 8) \
        | (_field(src0) if src0 is not None else 0)
    return struct.pack('<II', w0, w1)


def enc_vop1_e32(op, src0, vdst, src0_vgpr):
    """VOP1 e32（1 字）：[31:24]=0xD8|src0_is_VGPR [23:16]=op [15:8]=src0 [7:0]=vdst。"""
    w = (0xD8 | (1 if src0_vgpr else 0)) << 24 | (op << 16) | (_field(src0) << 8) | _reg(vdst)
    return struct.pack('<I', w)


def enc_ds(op, addr, vdst=None, data=None):
    """DS 2 字。read: vdst<<24|addr；write: data<<8|addr；atomic/bpermute: vdst<<24|data<<8|addr。"""
    o = DS_NEW[op][0] if op in DS_NEW else DS_CONFIRM[op]
    w0 = 0xE4000000 | o
    if vdst is None:
        w1 = (_field(data) << 8) | _field(addr)
    elif data is None:
        w1 = (_reg(vdst) << 24) | _field(addr)
    else:
        w1 = (_reg(vdst) << 24) | (_field(data) << 8) | _field(addr)
    return struct.pack('<II', w0, w1)


def enc_sopp(op, imm16=0):
    o = SOPP_CONFIRM[op]
    return struct.pack('<I', 0xE0000000 | ((imm16 & 0xFFFF) << 8) | o)


def _words(b):
    return [struct.unpack('<I', b[i:i + 4])[0] for i in range(0, len(b), 4)]
