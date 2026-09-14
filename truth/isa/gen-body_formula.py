#!/usr/bin/env python3
# body_formula.py — symbolically execute a getBinaryCodeForInstr case body and print the
# accumulated TableGen Value as an expression:  InstBits | (opN & M) << S | ...
#
# Usage: body_formula.py --dis <objdump> --names <opnames> --instbits <tsv> --op <opcode|name>...
import argparse, sys
from enc_dispatch import parse_dis, Machine, imm, reg

MASK64 = (1 << 64) - 1

# ---------- expression trees ----------
def mk_const(v):
    return ('const', v & MASK64)

def mk_and(a, m):
    m &= MASK64
    if isinstance(a, tuple) and a[0] == 'const':
        return mk_const(a[1] & m)
    if m == MASK64:
        return a
    if m == 0:
        return mk_const(0)
    if isinstance(a, tuple) and a[0] == 'and':
        return mk_and(a[1], a[2] & m)
    if isinstance(a, tuple) and a[0] == 'shl':
        if (m & ((1 << a[2]) - 1)) == 0:
            return mk_shl(mk_and(a[1], m >> a[2]), a[2])
    return ('and', a, m)

def mk_shl(a, s):
    if s == 0:
        return a
    if isinstance(a, tuple) and a[0] == 'const':
        return mk_const(a[1] << s)
    if isinstance(a, tuple) and a[0] == 'shl':
        return mk_shl(a[1], a[2] + s)
    return ('shl', a, s)

def mk_or(a, b):
    if a is None:
        return b
    if b is None:
        return a
    if isinstance(a, tuple) and a[0] == 'const' and a[1] == 0:
        return b
    if isinstance(b, tuple) and b[0] == 'const' and b[1] == 0:
        return a
    return ('or', a, b)

def mk_op(i):
    return ('op', i)

def fmt(e):
    if e is None:
        return '?'
    t = e[0]
    if t == 'const':
        return '0x%x' % e[1]
    if t == 'op':
        return 'op%d' % e[1]
    if t == 'instbits':
        return 'InstBits'
    if t == 'and':
        return '(%s & 0x%x)' % (fmt(e[1]), e[2])
    if t == 'shl':
        return '(%s << %d)' % (fmt(e[1]), e[2])
    if t == 'or':
        return '(%s | %s)' % (fmt(e[1]), fmt(e[2]))
    if t == 'add':
        return '(%s + %s)' % (fmt(e[1]), fmt(e[2]))
    if t == 'unk':
        return 'UNK(%s)' % e[1]
    return str(e)

# ---------- symbolic machine ----------
class Sym:
    def __init__(self):
        self.r = {}
        self.stack = {}
        self.cur_op = 0
        self.opbase = None

    def v(self, name):
        return self.r.get(name)

    def set(self, name, val):
        self.r[name] = val

def num(v):
    return v[1] if (isinstance(v, tuple) and v[0] == 'const') else None

def run_body(M, start, opcode, instbits):
    s = Sym()
    s.set('$s5', ('instbits', opcode))
    s.set('$zero', mk_const(0))
    pc = start
    for _ in range(400):
        if pc not in M.insns:
            return None, 'fell off'
        mnem, ops, tgt = M.insns[pc]
        nxt = pc + 4

        def O(i):
            return reg(ops[i]) if i < len(ops) else None

        def G(i):
            return s.v(reg(ops[i])) if i < len(ops) else None
        if mnem == 'move':
            s.set(O(0), G(1)); pc = nxt; continue
        if mnem == 'addi.d':
            a = G(1) or mk_const(0)
            if a[0] == 'opbase':
                s.set(O(0), ('opbase', a[1] + imm(ops[2]))); pc = nxt; continue
            if num(a) is not None:
                s.set(O(0), mk_const(num(a) + imm(ops[2]))); pc = nxt; continue
            s.set(O(0), ('add', a, mk_const(imm(ops[2])))); pc = nxt; continue
        if mnem == 'addi.w':
            a = G(1) or mk_const(0)
            s.set(O(0), mk_const((num(a) or 0) + imm(ops[2])) if num(a) is not None
                  else ('add', a, mk_const(imm(ops[2]))))
            pc = nxt; continue
        if mnem == 'add.d':
            a, b = G(1), G(2)
            s.set(O(0), mk_const(num(a) + num(b)) if (num(a) is not None and num(b) is not None)
                  else ('add', a, b)); pc = nxt; continue
        if mnem == 'ori':
            a = G(1) or mk_const(0)
            s.set(O(0), mk_const(num(a) | imm(ops[2])) if num(a) is not None
                  else ('or', a, mk_const(imm(ops[2])))); pc = nxt; continue
        if mnem == 'andi':
            s.set(O(0), mk_and(G(1) or mk_const(0), imm(ops[2]))); pc = nxt; continue
        if mnem == 'and':
            a, b = G(1), G(2)
            if num(a) is not None:
                s.set(O(0), mk_and(b, num(a))); pc = nxt; continue
            if num(b) is not None:
                s.set(O(0), mk_and(a, num(b))); pc = nxt; continue
            s.set(O(0), ('and', a, mk_const(0))); pc = nxt; continue
        if mnem == 'or':
            s.set(O(0), mk_or(G(1), G(2))); pc = nxt; continue
        if mnem in ('slli.d', 'slli.w'):
            s.set(O(0), mk_shl(G(1) or mk_const(0), imm(ops[2]))); pc = nxt; continue
        if mnem in ('srli.d', 'srli.w'):
            a = G(1)
            s.set(O(0), mk_const(num(a) >> imm(ops[2])) if num(a) is not None
                  else ('shr', a, imm(ops[2]))); pc = nxt; continue
        if mnem == 'sll.d':
            a, b = G(1), G(2)
            s.set(O(0), mk_shl(a or mk_const(0), num(b) or 0)); pc = nxt; continue
        if mnem == 'lu12i.w':
            v = (imm(ops[1]) & 0xfffff) << 12
            if v & 0x80000000: v -= 0x100000000
            s.set(O(0), mk_const(v)); pc = nxt; continue
        if mnem == 'lu32i.d':
            a = num(G(0)) or 0
            v = (a & 0xffffffff) | ((imm(ops[1]) & 0xfffff) << 32)
            if v & 0x8000000000000000: v -= 0x10000000000000000
            s.set(O(0), mk_const(v)); pc = nxt; continue
        if mnem == 'lu52i.d':
            a = num(G(1)) or 0
            im = imm(ops[2]) & 0xfff
            if im & 0x800: im -= 0x1000
            s.set(O(0), mk_const((a & 0x0fffffffffffffff) | (im << 52))); pc = nxt; continue
        if mnem in ('bstrpick.d', 'bstrpick.w'):
            a = G(1)
            msb, lsb = imm(ops[2]), imm(ops[3])
            width = msb - lsb + 1
            m = (1 << width) - 1
            x = a if lsb == 0 else (('shr', a, lsb) if num(a) is None else mk_const(num(a) >> lsb))
            s.set(O(0), mk_and(x, m)); pc = nxt; continue
        if mnem in ('ld.d', 'ldptr.d', 'ldx.d', 'ld.w', 'ldptr.w'):
            if O(1) == '$s0' and imm(ops[2]) == 16 and mnem == 'ld.d':
                s.set(O(0), ('opbase', 0)); pc = nxt; continue
            if O(1) == '$sp':
                s.set(O(0), s.stack.get(imm(ops[2]), ('unk', 'stack')))
                pc = nxt; continue
            s.set(O(0), ('unk', 'load')); pc = nxt; continue
        if mnem in ('st.d', 'st.w', 'st.b'):
            if O(1) == '$sp':
                s.stack[imm(ops[2])] = s.v(O(0))
            pc = nxt; continue
        if mnem == 'jirl':
            # getMachineOpValue on the operand selected by $a2
            a2 = s.v('$a2')
            idx = a2[1] // 16 if (isinstance(a2, tuple) and a2[0] == 'opbase') else None
            s.set('$a0', mk_op(idx) if idx is not None else ('unk', 'call'))
            pc = nxt; continue
        if mnem == 'bl':
            s.set('$a0', ('unk', 'bl')); pc = nxt; continue
        if mnem == 'b':
            pc = tgt; continue
        if mnem in ('bltu', 'bgeu', 'beq', 'bne', 'bnez', 'beqz'):
            # body-internal conditional branch (typically the __stack_chk canary test):
            # follow fall-through (correct when the guard passes)
            pc = nxt; continue
        if mnem in ('ret', 'jr'):
            # epilogue does: move $a0,$s5 ; restore $s5 ; ret   => result is in $a0
            r = s.v('$a0')
            return (r if r is not None else s.v('$s5')), None
        if mnem == 'pcalau12i':
            s.set(O(0), ('unk', 'pc')); pc = nxt; continue
        if mnem == 'alsl.d':
            s.set(O(0), ('unk', 'alsl')); pc = nxt; continue
        # default: unknown dest
        if ops and reg(ops[0]).startswith('$') and reg(ops[0]) != '$zero':
            s.set(reg(ops[0]), ('unk', mnem))
        pc = nxt
    return s.v('$s5'), 'loop'

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--dis', required=True)
    ap.add_argument('--names', required=True)
    ap.add_argument('--instbits', required=True)
    ap.add_argument('--bin', default='/home/lionude/lg110-dev/vendor/proprietary/libloong-gpucomp.so.1')
    ap.add_argument('--op', nargs='+', required=True)
    a = ap.parse_args()
    insns, order = parse_dis(a.dis)
    M = Machine(insns, order, a.bin)
    names, rev, instb = {}, {}, {}
    for line in open(a.names):
        if '\t' in line:
            i, n = line.rstrip('\n').split('\t', 1); names[int(i)] = n; rev.setdefault(n, int(i))
    for line in open(a.instbits):
        if line.startswith('#'): continue
        p = line.rstrip('\n').split('\t')
        if len(p) >= 3: instb[int(p[0])] = int(p[1], 16)
    for spec in a.op:
        op = rev[spec] if spec in rev else int(spec, 0)
        try:
            fb = M.find_body(op)
            b = None
            if fb:
                b, regs = fb
                ti = regs.get('$t0', op)
                ti = ti if M.is_known(ti) else op
                b = M.resolve_table(b, ti)
            e, err = (None, 'nobody')
            if b is not None and b in insns:
                e, err = run_body(M, b, op, instb.get(op, 0))
        except Exception as ex:
            b, e, err = None, None, 'exc:%s' % ex
        print('%d\t%s\t0x%x\tInstBits=0x%016x\t%s' % (op, names.get(op, '?'), b or 0,
                                                       instb.get(op, 0), fmt(e) if e else ('ERR:' + str(err))))

if __name__ == '__main__':
    main()
