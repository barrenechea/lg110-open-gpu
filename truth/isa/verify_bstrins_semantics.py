#!/usr/bin/env python3
# verify_bstrins_semantics.py — prove the correct BSTRINS.D semantics from the closed
# compiler's own emitted bytes (independent of Ghidra).
#
# Ghidra issue #9434: bstrins.w/d must replace rd[msb:lsb] with rj[msb-lsb:0]  (low source bits).
#   correct : repl = RJsrc & mask;               RD = (RD & ~(mask<<lsb)) | (repl<<lsb)
#   L0 fix  : repl = (RJsrc >> lsb) & mask;      RD = ...            <-- takes rj[msb:lsb], WRONG
#
# decode_* assemble the 64-bit result as:  a0=0; bstrins.d a0,lo,31,0; bstrins.d a0,hi,63,32
# so with the correct semantics  result = (hi & 0xffffffff) << 32 | (lo & 0xffffffff).

M64 = (1 << 64) - 1

def bstrins_correct(rd, rj, msb, lsb):
    mask = (1 << (msb + 1 - lsb)) - 1
    repl = rj & mask
    return (rd & ~(mask << lsb)) | (repl << lsb) & M64

def bstrins_l0fix(rd, rj, msb, lsb):
    mask = (1 << (msb + 1 - lsb)) - 1
    repl = (rj >> lsb) & mask
    return (rd & ~(mask << lsb)) | (repl << lsb) & M64

def decode_VOP3(w, w1):
    """decode_VOP3 @0x1a4b5c8 (objdump-derived), then the standard bstrins tail."""
    lo = 0xE8000000
    lo |= (w >> 9 & 1) << 1
    lo |= (w1 >> 8 & 1) << 0
    lo |= (w1 >> 27 & 3) << 9
    lo |= (w1 >> 26 & 1) << 6
    lo |= (w1 >> 30 & 1) << 5
    lo |= (w1 >> 17 & 1) << 3
    lo |= (w1 >> 29 & 1) << 2
    lo |= (w1 >> 31 & 1) << 8
    lo |= ((w >> 16) & 0x3ff) << 12
    lo |= (w >> 15 & 1) << 11
    lo |= (w >> 10 & 1) << 7
    lo |= (w >> 9 & 1) << 4
    hi = (w1 & 0xff) | (((w1 >> 9) & 0xff) << 8) | (((w1 >> 18) & 0xff) << 16) \
         | ((w & 0xff) << 24)
    return lo & 0xffffffff, hi & 0xffffffff

def decode_MUBUF(w, w1):
    """decode_MUBUF @0x1a4b6b8 (objdump-derived)."""
    lo = 0xF8000000 | ((w & 0xfff) << 8) | ((w >> 18) & 0x7f) \
         | ((w >> 12 & 1) << 20) | ((w >> 13 & 1) << 21)
    hi = ((w1 >> 24 & 0xff) << 24) | (((((w1 << 11) & 0xffffffff) >> 27)) << 18) \
         | ((w1 >> 8 & 0xff) << 8) | (w1 & 0xff)
    return lo & 0xffffffff, hi & 0xffffffff

def assemble(lo, hi, sem):
    a0 = 0
    a0 = sem(a0, lo, 31, 0)
    a0 = sem(a0, hi, 63, 32)
    return a0

# --- oracle sample 1: v_sub_f32_e64 v0, v0, s2 -> 0xe8102001 0x00000200 -------------
# encoder formula (opcode_formulas.tsv): Value = InstBits | (op0&0xff) | (op2&0x1ff)<<32 |
#   (op4&0x1ff)<<41 | (op2 is src0) ; here w1 = 0x500 (src0 v0 -> 0x100, src1 s2 -> 2<<9)
w = 0xd1020000
w1 = 0x500
lo, hi = decode_VOP3(w, w1)
got_c = assemble(lo, hi, bstrins_correct)
got_l = assemble(lo, hi, bstrins_l0fix)
print('decode_VOP3 v_sub_f32_e64 v0,v0,s2 (oracle 0xe8102001 0x00000200)')
print('  correct bstrins -> 0x%08x 0x%08x' % (got_c & 0xffffffff, got_c >> 32))
print('  previous .sla  -> 0x%08x 0x%08x' % (got_l & 0xffffffff, got_l >> 32))

# --- oracle sample 2: buffer_load_format_xyzw v[1:4],v0,s[4:7],s8 offen -> 0xf8100003 0x08040100
# encoder Value = InstBits(0xe00c1000) | (op4&0xfff) | (op0&0xff)<<40 | (op1&0xff)<<32
#                 | (op2&0x7c)<<46 | (op3)<<56
w = 0xe00c1000 | 0                      # lo32
w1 = (8 << 24) | ((4 & 0x7c) << 14) | (1 << 8)   # op3=8, op2=4, op0=1
lo, hi = decode_MUBUF(w, w1)
got_c = assemble(lo, hi, bstrins_correct)
got_l = assemble(lo, hi, bstrins_l0fix)
print('decode_MUBUF buffer_load_format_xyzw ... offen (oracle 0xf8100003 0x08040100)')
print('  correct bstrins -> 0x%08x 0x%08x' % (got_c & 0xffffffff, got_c >> 32))
print('  previous .sla  -> 0x%08x 0x%08x' % (got_l & 0xffffffff, got_l >> 32))

# --- Ghidra issue #9434 worked example ------------------------------------------------
a0 = 0x1122334455667788
a1 = 0xaabbccddeeff0011
print('issue #9434 example bstrins.d a0,a1,40,24 (expected 0x1122330011667788)')
print('  correct -> 0x%016x' % bstrins_correct(a0, a1, 40, 24))
print('  previous .sla -> 0x%016x' % bstrins_l0fix(a0, a1, 40, 24))
