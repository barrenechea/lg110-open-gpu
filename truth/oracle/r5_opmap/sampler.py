#!/usr/bin/env python3
"""r5_opmap -- R5 补采剩余缺口：VOP3-only 剩余 / DS 剩余 / SOPP 变体。

Drives /usr/lib/loongarch64-linux-gnu/libloong-gpucomp.so.1 (closed-source
LLVM 8.0.1 fork, LG1xx backend) via its renamed LLVM-C API, same recipe as
tools/isa/r4_opmap/sampler.py:
ParseIRInContext -> TargetMachineEmitToFile(filetype=0=.s, 1=ELF object) ->
parse ELF -> extract .text dwords.  Pure CPU, never touches /dev/dri.

R5 与 R4 的区别：R4 的硬阻塞（interp.p1/p2、buffer_format_xyz）本轮改由
闭源捕获 + 反汇编定谳（见 r5_opmap.py 与报告），本采样器专攻「gpucomp 还能
补多少」：VOP3-only 剩余（med3/cube*/sad/msad/class/lerp/read*_lane/writelane/
cvt_pk*）、DS 剩余（permute/bpermute/swizzle + atomic 更多 + write_b8/b16）、
SOPP 变体（s_barrier/s_waitcnt）。

Usage:
    python3 sampler.py [name ...]     # empty = all kernels
Outputs:
    out/gpucomp/<name>.s     assembly (GCN mnemonics)
    out/gpucomp/<name>.text  one .text dword per line (8 lowercase hex)
    out/gpucomp/<name>.err   Cannot-select / parse / emit 失败信息
"""
import ctypes as C
import os
import struct
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ISA = os.path.dirname(HERE)  # tools/isa
sys.path.insert(0, ISA)

import gpucomp_drive as G  # noqa: E402

lib = G.lib


def f(name, restype=C.c_void_p, *argtypes):
    fn = getattr(lib, "LoongGPUComp_LLVM" + name, None)
    assert fn, name
    fn.restype = restype
    fn.argtypes = list(argtypes)
    return fn


EmitToFile = f("TargetMachineEmitToFile", C.c_int, C.c_void_p, C.c_void_p,
               C.c_char_p, C.c_int, C.POINTER(C.c_char_p))


def extract_text(obj: bytes):
    e_shoff = struct.unpack('<Q', obj[0x28:0x30])[0]
    e_shentsize = struct.unpack('<H', obj[0x3A:0x3C])[0]
    e_shnum = struct.unpack('<H', obj[0x3C:0x3E])[0]
    e_shstrndx = struct.unpack('<H', obj[0x3E:0x40])[0]
    secs = []
    for i in range(e_shnum):
        off = e_shoff + i * e_shentsize
        name, _t, _f, _a, shoff, size = struct.unpack('<IIQQQQ', obj[off:off + 40])
        secs.append((name, shoff, size))
    shstr = obj[secs[e_shstrndx][1]:secs[e_shstrndx][1] + secs[e_shstrndx][2]]
    words = []
    for name, shoff, size in secs:
        e = shstr.find(b'\0', name)
        nm = shstr[name:e].decode(errors='replace')
        if nm == '.text':
            for i in range(0, size, 4):
                words.append(struct.unpack('<I', obj[shoff + i:shoff + i + 4])[0])
    return words


def compile_ir(text: str, name: str):
    """Compile IR -> (asm_text, [dwords]).  Returns (None, err) on failure."""
    ctx = G.ContextCreate()
    buf = G.CreateMemoryBufferWithMemoryRangeCopy(text.encode(), len(text), name.encode())
    mod = C.c_void_p()
    err = C.c_char_p()
    r = G.ParseIRInContext(ctx, buf, C.byref(mod), C.byref(err))
    if r != 0 or not mod.value:
        return None, f"PARSE FAIL: {err.value}"
    tgt = C.c_void_p()
    e2 = C.c_char_p()
    G.GetTargetFromTriple(b"loonggpu", C.byref(tgt), C.byref(e2))
    tm = G.CreateTargetMachine(tgt, b"loonggpu", b"", b"", 2, 0, 0)
    em = C.c_char_p()
    sp = f"/tmp/r5_{name}.s".encode()
    op = f"/tmp/r5_{name}.o".encode()
    r1 = EmitToFile(tm, mod, sp, 0, C.byref(em))
    r2 = EmitToFile(tm, mod, op, 1, C.byref(em))
    if r1 != 0 or r2 != 0:
        return None, f"EMIT FAIL r1={r1} r2={r2} err={em.value}"
    asm = open(f"/tmp/r5_{name}.s").read()
    obj = open(f"/tmp/r5_{name}.o", "rb").read()
    return asm, extract_text(obj)


# ---------------------------------------------------------------------------
# Kernel helpers.  Loads through addrspace(1) + fadd(1.0) force values into
# VGPRs so the backend picks VOP* not S*.
# ---------------------------------------------------------------------------
def vf3(expr, declare=""):
    """3 VGPR float -> 1 float (VOP3-only 3-operand float ops)."""
    return f"""
define amdgpu_kernel void @k(float addrspace(1)* %o, float addrspace(1)* %a) {{
entry:
  %x0 = load float, float addrspace(1)* %a
  %p1 = getelementptr float, float addrspace(1)* %a, i32 1
  %x1 = load float, float addrspace(1)* %p1
  %p2 = getelementptr float, float addrspace(1)* %a, i32 2
  %x2 = load float, float addrspace(1)* %p2
  %x = fadd float %x0, 1.0
  %y = fadd float %x1, 1.0
  %z = fadd float %x2, 1.0
{expr}
  store float %r, float addrspace(1)* %o
  ret void
}}
{declare}
"""


def vi3(expr, declare=""):
    """3 VGPR i32 -> 1 i32 (VOP3 integer ops: sad/msad/lerp)."""
    return f"""
define amdgpu_kernel void @k(i32 addrspace(1)* %o, float addrspace(1)* %a) {{
entry:
  %x0 = load float, float addrspace(1)* %a
  %p1 = getelementptr float, float addrspace(1)* %a, i32 1
  %x1 = load float, float addrspace(1)* %p1
  %p2 = getelementptr float, float addrspace(1)* %a, i32 2
  %x2 = load float, float addrspace(1)* %p2
  %x = bitcast float %x0 to i32
  %y = bitcast float %x1 to i32
  %z = bitcast float %x2 to i32
{expr}
  store i32 %r, i32 addrspace(1)* %o
  ret void
}}
{declare}
"""


def vi1(expr, declare=""):
    """1 VGPR i32 -> 1 i32 (readfirstlane / readlane 等)."""
    return f"""
define amdgpu_kernel void @k(i32 addrspace(1)* %o, float addrspace(1)* %a) {{
entry:
  %fx = load float, float addrspace(1)* %a
  %fv = fadd float %fx, 1.0
  %x = bitcast float %fv to i32
{expr}
  store i32 %r, i32 addrspace(1)* %o
  ret void
}}
{declare}
"""


CASES = {}

# ===========================================================================
# 1. VOP3-only 剩余（3 操作数 float）
# ===========================================================================
CASES["v_med3_f32"] = vf3(
    "  %r = call float @llvm.loonggpu.fmed3.f32(float %x, float %y, float %z)",
    "declare float @llvm.loonggpu.fmed3.f32(float, float, float)")
CASES["v_cubeid_f32"] = vf3(
    "  %r = call float @llvm.loonggpu.cubeid(float %x, float %y, float %z)",
    "declare float @llvm.loonggpu.cubeid(float, float, float)")
CASES["v_cubema_f32"] = vf3(
    "  %r = call float @llvm.loonggpu.cubema(float %x, float %y, float %z)",
    "declare float @llvm.loonggpu.cubema(float, float, float)")
CASES["v_cubesc_f32"] = vf3(
    "  %r = call float @llvm.loonggpu.cubesc(float %x, float %y, float %z)",
    "declare float @llvm.loonggpu.cubesc(float, float, float)")
CASES["v_cubetc_f32"] = vf3(
    "  %r = call float @llvm.loonggpu.cubetc(float %x, float %y, float %z)",
    "declare float @llvm.loonggpu.cubetc(float, float, float)")

# ===========================================================================
# 2. VOP3-only 剩余（整数）
# ===========================================================================
CASES["v_sad_u32"] = vi3(
    "  %r = call i32 @llvm.loonggpu.sad.u8(i32 %x, i32 %y, i32 %z)",
    "declare i32 @llvm.loonggpu.sad.u8(i32, i32, i32)")
CASES["v_msad_u8"] = vi3(
    "  %r = call i32 @llvm.loonggpu.msad.u8(i32 %x, i32 %y, i32 %z)",
    "declare i32 @llvm.loonggpu.msad.u8(i32, i32, i32)")
CASES["v_lerp_u8"] = vi3(
    "  %r = call i32 @llvm.loonggpu.lerp(i32 %x, i32 %y, i32 %z)",
    "declare i32 @llvm.loonggpu.lerp(i32, i32, i32)")

# class.f32: (float, i32) -> i32
CASES["v_class_f32"] = """
define amdgpu_kernel void @k(i32 addrspace(1)* %o, float addrspace(1)* %a) {
entry:
  %fx = load float, float addrspace(1)* %a
  %fv = fadd float %fx, 1.0
  %r = call i32 @llvm.loonggpu.class(float %fv, i32 0)
  store i32 %r, i32 addrspace(1)* %o
  ret void
}
declare i32 @llvm.loonggpu.class(float, i32)
"""

# readfirstlane: (i32) -> i32
CASES["v_readfirstlane_b32"] = vi1(
    "  %r = call i32 @llvm.loonggpu.readfirstlane(i32 %x)",
    "declare i32 @llvm.loonggpu.readfirstlane(i32)")
# readlane: (i32, i32) -> i32
CASES["v_readlane_b32"] = vi1(
    "  %r = call i32 @llvm.loonggpu.readlane(i32 %x, i32 0)",
    "declare i32 @llvm.loonggpu.readlane(i32, i32)")
# writelane: (i32, i32, i32) -> i32
CASES["v_writelane_b32"] = vi1(
    "  %r = call i32 @llvm.loonggpu.writelane(i32 %x, i32 7, i32 3)",
    "declare i32 @llvm.loonggpu.writelane(i32, i32, i32)")

# cvt_pkrtz_f16_f32: (float, float) -> i32
CASES["v_cvt_pkrtz_f16_f32"] = """
define amdgpu_kernel void @k(i32 addrspace(1)* %o, float addrspace(1)* %a) {
entry:
  %x0 = load float, float addrspace(1)* %a
  %p1 = getelementptr float, float addrspace(1)* %a, i32 1
  %x1 = load float, float addrspace(1)* %p1
  %x = fadd float %x0, 1.0
  %y = fadd float %x1, 1.0
  %r = call i32 @llvm.loonggpu.cvt.pkrtz.f16.f32(float %x, float %y)
  store i32 %r, i32 addrspace(1)* %o
  ret void
}
declare i32 @llvm.loonggpu.cvt.pkrtz.f16.f32(float, float)
"""

# div.fixup: (float, float, float) -> float
CASES["v_div_fixup_f32"] = vf3(
    "  %r = call float @llvm.loonggpu.div.fixup(float %x, float %y, float %z)",
    "declare float @llvm.loonggpu.div.fixup(float, float, float)")

# ===========================================================================
# 3. DS 剩余：permute / bpermute / swizzle
# ===========================================================================
def ds_permute(intr, name):
    return f"""
define amdgpu_kernel void @k(i32 addrspace(1)* %o, i32 addrspace(3)* %l) {{
entry:
  %addr = ptrtoint i32 addrspace(3)* %l to i32
  %r = call i32 @{intr}(i32 %addr, i32 1)
  store i32 %r, i32 addrspace(1)* %o
  ret void
}}
declare i32 @{intr}(i32, i32)
"""


CASES["ds_permute_b32"] = ds_permute("llvm.loonggpu.ds.permute", "ds_permute_b32")
CASES["ds_bpermute_b32"] = ds_permute("llvm.loonggpu.ds.bpermute", "ds_bpermute_b32")
CASES["ds_swizzle_b32"] = ds_permute("llvm.loonggpu.ds.swizzle", "ds_swizzle_b32")

# ===========================================================================
# 4. DS 剩余：atomicrmw 更多（no-rtn + rtn 各态）
# ===========================================================================
def ds_atomic(op, rtn):
    stmt = ("  %old = atomicrmw " + op +
            " i32 addrspace(3)* %l, i32 5 seq_cst\n" +
            "  store i32 %old, i32 addrspace(1)* %o\n") if rtn else \
           ("  %old = atomicrmw " + op +
            " i32 addrspace(3)* %l, i32 5 seq_cst\n  ret void\n")
    return f"""
define amdgpu_kernel void @k(i32 addrspace(1)* %o, i32 addrspace(3)* %l) {{
entry:
{stmt}
  ret void
}}
"""


CASES["ds_sub_rtn_u32"] = ds_atomic("sub", True)
CASES["ds_and_rtn_b32"] = ds_atomic("and", True)
CASES["ds_or_rtn_b32"] = ds_atomic("or", True)
CASES["ds_min_rtn_i32"] = ds_atomic("min", True)
CASES["ds_max_rtn_u32"] = ds_atomic("umax", True)
CASES["ds_wrxchg_rtn_b32"] = ds_atomic("xchg", True)
CASES["ds_sub_u32_nortn"] = ds_atomic("sub", False)
CASES["ds_and_u32_nortn"] = ds_atomic("and", False)
CASES["ds_or_u32_nortn"] = ds_atomic("or", False)
CASES["ds_min_i32_nortn"] = ds_atomic("min", False)
CASES["ds_max_u32_nortn"] = ds_atomic("umax", False)

# ds_write_b8 / b16（store i8/i16 到 addrspace(3)）
CASES["ds_write_b8"] = """
define amdgpu_kernel void @k(i8 addrspace(1)* %o, i8 addrspace(3)* %l) {
entry:
  %v = load i8, i8 addrspace(1)* %o
  store i8 %v, i8 addrspace(3)* %l
  ret void
}
"""
CASES["ds_write_b16"] = """
define amdgpu_kernel void @k(i16 addrspace(1)* %o, i16 addrspace(3)* %l) {
entry:
  %v = load i16, i16 addrspace(1)* %o
  store i16 %v, i16 addrspace(3)* %l
  ret void
}
"""

# ===========================================================================
# 5. SOPP 变体
# ===========================================================================
CASES["s_barrier"] = """
define amdgpu_kernel void @k(i32 addrspace(1)* %o) {
entry:
  call void @llvm.loonggpu.s.barrier()
  store i32 1, i32 addrspace(1)* %o
  ret void
}
declare void @llvm.loonggpu.s.barrier()
"""
CASES["s_waitcnt"] = """
define amdgpu_kernel void @k(i32 addrspace(1)* %o) {
entry:
  call void @llvm.loonggpu.s.waitcnt(i32 0)
  store i32 1, i32 addrspace(1)* %o
  ret void
}
declare void @llvm.loonggpu.s.waitcnt(i32)
"""


# ---------------------------------------------------------------------------
# runner: each case in a subprocess ("Cannot select" -> report_fatal_error -> exit)
# ---------------------------------------------------------------------------
_CHILD = (
    "import sys, json\n"
    "sys.path.insert(0, sys.argv[2])\n"
    "import sampler as S\n"
    "name = sys.argv[1]\n"
    "asm, words = S.compile_ir(S.CASES[name], name)\n"
    "if not isinstance(asm, str):\n"
    "    print(json.dumps({'name': name, 'error': str(words)})); sys.exit(0)\n"
    "insns = []\n"
    "for l in asm.splitlines():\n"
    "    if l.startswith(chr(9)) and not l.startswith(chr(9)+'.'):\n"
    "        insns.append(l.strip())\n"
    "print(json.dumps({'name': name, 'full_asm': asm, 'insns': insns, 'words': words}))\n"
)


def run_case(name):
    import subprocess
    import json
    r = subprocess.run([sys.executable, "-c", _CHILD, name, HERE],
                       capture_output=True, text=True, timeout=180)
    last = ""
    for ln in (r.stdout or "").splitlines():
        if ln.lstrip().startswith('{'):
            last = ln
    if last:
        d = json.loads(last)
        if 'error' in d:
            return {'name': name, 'error': d['error'][:300]}
        return d
    err = (r.stderr or "").strip().splitlines()
    # 取首条有意义行（"LLVM ERROR: Cannot select/Not supported ..."），而非 DAG dump 尾巴
    head = next((l for l in err if ('Cannot select' in l or 'Not supported' in l
                                    or 'ERROR' in l)), err[-1] if err else "?")
    return {'name': name, 'error': head[:300]}


def main():
    names = sys.argv[1:]
    if not names:
        names = list(CASES)
    outdir = os.path.join(HERE, "out", "gpucomp")
    os.makedirs(outdir, exist_ok=True)
    ok = 0
    for n in names:
        if n not in CASES:
            print(f"unknown kernel: {n} (available: {', '.join(CASES)})", file=sys.stderr)
            continue
        d = run_case(n)
        if 'error' in d:
            print(f"\n########## {d['name']} ##########")
            print(f"  ERROR: {d['error']}")
            open(os.path.join(outdir, n + ".err"), "w").write(d['error'] + "\n")
            continue
        ok += 1
        errp = os.path.join(outdir, n + ".err")
        if os.path.exists(errp):
            os.remove(errp)
        open(os.path.join(outdir, n + ".s"), "w").write(d['full_asm'])
        with open(os.path.join(outdir, n + ".text"), "w") as fp:
            for w in d['words']:
                fp.write("%08x\n" % w)
        print(f"\n########## {d['name']} ##########")
        for l in d['insns']:
            print("  " + l)
        print(f"words ({len(d['words'])}):")
        for i, w in enumerate(d['words']):
            print(f"  [{i:2d}] {w:08x}")
    print(f"\n== {ok}/{len(names)} cases emitted OK ==")


if __name__ == "__main__":
    main()
