#!/usr/bin/env python3
"""R5 补采剩余缺口 —— py 侧单测。

用 r5_opmap.py（本轮新增、自包含的最小编码器）逐条重编码 R5 定谳/新增指令，
与权威机器字逐字比对：
- interp.p1/p2：oracle = 闭源捕获 tools/drm/capture/textured_closed/fs_text.bin
- buffer_format_xyz：oracle = 反汇编 .so 的 (prefix<<24|opcode) 表 + 连续序列
- VOP3/DS/SOPP：oracle = libloong-gpucomp.so.1 离线 dump（out/gpucomp/*.text）

运行：python3 test_r5.py
"""
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ISA = os.path.dirname(HERE)
sys.path.insert(0, HERE)
sys.path.insert(0, ISA)

import r5_opmap as R  # noqa: E402

failures = 0
total = 0


def check(name, got, exp):
    global failures, total
    total += 1
    got_w = R._words(got)
    ok = got_w == exp
    print(("  OK   " if ok else "  FAIL ") + name)
    if not ok:
        print(f"        got {[f'{w:08x}' for w in got_w]}")
        print(f"        exp {[f'{w:08x}' for w in exp]}")
        failures += 1


# ---------------------------------------------------------------------------
# 1. VINTRP —— interp.p1/p2 闭源捕获定谳（fs_text.bin）
# ---------------------------------------------------------------------------
def test_vintrp():
    # p1：I 重心坐标 = v0（VSRC），attr0.x/.y -> v2/v3
    check("v_interp_p1_f32 v2, v0, attr0.x", R.enc_vintrp('p1', 0, 'x', 'v0', 'v2'),
          [0xdc000002])
    check("v_interp_p1_f32 v3, v0, attr0.y", R.enc_vintrp('p1', 0, 'y', 'v0', 'v3'),
          [0xdc010003])
    # p2：J 重心坐标 = v1（VSRC），attr0.x/.y -> v2/v3
    check("v_interp_p2_f32 v2, v1, attr0.x", R.enc_vintrp('p2', 0, 'x', 'v1', 'v2'),
          [0xdd000102])
    check("v_interp_p2_f32 v3, v1, attr0.y", R.enc_vintrp('p2', 0, 'y', 'v1', 'v3'),
          [0xdd010103])
    # mov 再验证（gpucomp 实证，VSRC 字段对 mov 是 slot）
    check("v_interp_mov_f32 v1, p10, attr3.x", R.enc_vintrp('mov', 3, 'x', 'p10', 'v1'),
          [0xde0c0001])


# ---------------------------------------------------------------------------
# 2. MUBUF format —— buffer_load/store_format_xyz 定谳
# ---------------------------------------------------------------------------
def test_mubuf_fmt():
    check("buffer_load_format_xyz", R.enc_mubuf('buffer_load_format_xyz', 'v[0:2]', 's[0:3]'),
          [0xf8000002, 0x80000000])
    check("buffer_store_format_xyz", R.enc_mubuf('buffer_store_format_xyz', 'v[0:2]', 's[0:3]'),
          [0xf8000006, 0x80000000])
    assert R.MUBUF_FMT_OP['buffer_load_format_xyz'] == 0x02
    assert R.MUBUF_FMT_OP['buffer_store_format_xyz'] == 0x06


# ---------------------------------------------------------------------------
# 3. VOP3-only 剩余（gpucomp 实证，V = GCN_VI - 0x100）
# ---------------------------------------------------------------------------
def test_vop3_new():
    # 3 操作数 float（src0=v2 src1=v3 src2=v4 -> flags 0x49）
    for mn, op16, w0 in [
        ('v_med3_f32', 0x1D60, 0xe81d6049),
        ('v_cubeid_f32', 0x1C40, 0xe81c4049),
        ('v_cubema_f32', 0x1C70, 0xe81c7049),
        ('v_cubesc_f32', 0x1C50, 0xe81c5049),
        ('v_cubetc_f32', 0x1C60, 0xe81c6049),
    ]:
        check(f"{mn} v2,v2,v3,v4", R.enc_vop3(op16, 'v2', 'v3', 'v4', 'v2'),
              [w0, 0x02040302])
    # 整数 3 操作数（src0=s4 src1=v2 src2=v3 -> flags 0x48）
    check("v_sad_u32 v2,s4,v2,v3", R.enc_vop3(R.VOP3_NEW['v_sad_u32'][0], 's4', 'v2', 'v3', 'v2'),
          [0xe81d9048, 0x02030204])
    check("v_msad_u8 v2,s4,v2,v3", R.enc_vop3(R.VOP3_NEW['v_msad_u8'][0], 's4', 'v2', 'v3', 'v2'),
          [0xe81e4048, 0x02030204])
    check("v_lerp_u8 v2,s4,v2,v3", R.enc_vop3(R.VOP3_NEW['v_lerp_u8'][0], 's4', 'v2', 'v3', 'v2'),
          [0xe81cd048, 0x02030204])
    # readlane / writelane
    check("v_readlane_b32 s2,v0,0", R.enc_vop3(R.VOP3_NEW['v_readlane_b32'][0], 'v0', 0, None, 's2'),
          [0xe8289001, 0x02008000])
    check("v_writelane_b32 v3,s0,7", R.enc_vop3(R.VOP3_NEW['v_writelane_b32'][0], 's0', 7, None, 'v3'),
          [0xe828a000, 0x03008700])
    # readfirstlane：VOP1 e32（opcode=0x02 verbatim，dst=SGPR）
    check("v_readfirstlane_b32 s2,v0", R.enc_vop1_e32(R.VOP1_READFIRSTLANE_B32, 'v0', 's2', True),
          [0xd9020002])


# ---------------------------------------------------------------------------
# 4. DS 剩余 —— ds_bpermute_b32（新）+ 15 条 verbatim 转正
# ---------------------------------------------------------------------------
def test_ds():
    check("ds_bpermute_b32 v2,v1,v0", R.enc_ds('ds_bpermute_b32', 'v1', 'v2', 'v0'),
          [0xe400003f, 0x02000001])
    for op, exp0 in [
        ('ds_sub_rtn_u32', 0xe4000021), ('ds_min_rtn_i32', 0xe4000025),
        ('ds_max_rtn_u32', 0xe4000028), ('ds_and_rtn_b32', 0xe4000029),
        ('ds_or_rtn_b32', 0xe400002a), ('ds_wrxchg_rtn_b32', 0xe400002d),
    ]:
        check(f"{op} v2,v1,v0", R.enc_ds(op, 'v1', 'v2', 'v0'), [exp0, 0x02000001])
    for op, exp0 in [
        ('ds_sub_u32', 0xe4000001), ('ds_min_i32', 0xe4000005),
        ('ds_max_u32', 0xe4000008), ('ds_and_b32', 0xe4000009),
        ('ds_or_b32', 0xe400000a), ('ds_write_b8', 0xe400001e),
        ('ds_write_b16', 0xe400001f),
    ]:
        check(f"{op} v1,v0", R.enc_ds(op, 'v1', None, 'v0'), [exp0, 0x00000001])


# ---------------------------------------------------------------------------
# 5. SOPP 变体
# ---------------------------------------------------------------------------
def test_sopp():
    check("s_barrier", R.enc_sopp('s_barrier'), [0xe000000a])
    check("s_waitcnt 0", R.enc_sopp('s_waitcnt', 0), [0xe000000c])


# ---------------------------------------------------------------------------
# 6. 与共享 lg1xx_opmap.py / lg1xx_asm.py 交叉互证
# ---------------------------------------------------------------------------
def test_cross_check():
    import lg1xx_opmap as O
    # DS verbatim 转正与既有表一致
    for op, v in R.DS_CONFIRM.items():
        assert O.DS_OP[op] == v, f"{op} 与 lg1xx_opmap 不一致"
    print("  OK   DS_CONFIRM 13 条 == lg1xx_opmap.DS_OP verbatim")
    # DS VI 编号修正已合并进 lg1xx_opmap（原冲突：ds_ordered_count=0x3F(SI) vs
    # ds_bpermute_b32=0x3F(VI)；现已按 VI 表修正，见 opmap 修正子代理报告）
    assert O.DS_OP.get('ds_bpermute_b32') == 0x3F
    assert O.DS_OP.get('ds_permute_b32') == 0x3E
    assert O.DS_OP.get('ds_swizzle_b32') == 0x3D
    assert O.DS_OP.get('ds_ordered_count') == 0xBF
    assert O.DS_OP.get('ds_append') == 0xBE
    assert O.DS_OP.get('ds_consume') == 0xBD
    assert R.DS_NEW['ds_bpermute_b32'][0] == 0x3F
    print("  OK   ds_bpermute_b32=0x3F 已合并；ordered_count/append/consume 迁 VI m0 形态 0xBF/0xBE/0xBD；swizzle=0x3D")


if __name__ == "__main__":
    print("[r5_opmap] py-side authoritative machine-word checks")
    test_vintrp()
    test_mubuf_fmt()
    test_vop3_new()
    test_ds()
    test_sopp()
    test_cross_check()
    if failures == 0:
        print(f"\n=== r5_opmap py self-test PASSED ({total} checks) ===")
        sys.exit(0)
    print(f"\n=== r5_opmap py self-test: {failures}/{total} FAILED ===")
    sys.exit(1)
