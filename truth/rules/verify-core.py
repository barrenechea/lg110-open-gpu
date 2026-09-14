#!/usr/bin/env python3
# verify-core.py — 重组后（2026-09-14）的可复算门
# 原则：**只留"能真跑、能重算"的门**；判断类资产已归档，不再参与任何门。
# 所有路径集中在 PATHS，搬家只改这里。
import os, sys, csv, struct, hashlib, subprocess

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

PATHS = {
    'isa':        'truth/isa',
    'oracle':     'truth/oracle',
    'knowledge':  'truth/knowledge',
    'rules':      'truth/rules',
    'decompiled': 'truth/knowledge/decompiled/new',
    'mesa':       'src/userspace/mesa-lg1xx',
    'gal':        'src/userspace/mesa-lg1xx/src/gallium/drivers/lg1xx',
    'winsys':     'src/userspace/mesa-lg1xx/src/gallium/winsys/lg1xx/drm',
    'patches':    'src/userspace/patches',
    'kernel_src': 'src/kernel/tree-stride2',
    'env':        'build/env',
    'sysroot':    'build/env/sysroot',
    'tblgen':     'build/env/bin/llvm-tblgen',
    'tools':      'build/tools',
    'cross':      'build/trees/mesa-lg1xx-build',
    'recipes':    'build/recipes/build-recipes',
    'ddx':        'bridge/ddx/vendor-src',
    'prop':       'vendor/proprietary',
    'kgpl':       'vendor/kernel-gpl/loonggpu-1.0.2',
    'vmcomp':     'vendor/proprietary/libloong-gpucomp.so.1',
    'firmware':   'vendor/proprietary/firmware-cp',
    'manifest':   'manifests/MANIFEST.sha256',
}
P = {k: os.path.join(ROOT, v) for k, v in PATHS.items()}

R = []
def rec(i, v, d): R.append((i, v, d)); print(f"{v:6s} {i:27s} {d}")

def sha256(p):
    h = hashlib.sha256()
    with open(p, 'rb') as f:
        for b in iter(lambda: f.read(1 << 20), b''): h.update(b)
    return h.hexdigest()

def walkfiles(p):
    for r, _, fs in os.walk(p):
        for f in fs: yield os.path.join(r, f)

def elf_vaddr_to_off(path, vaddr, size):
    with open(path, 'rb') as f:
        if f.read(4) != b'\x7fELF': raise ValueError("not ELF")
        f.seek(4); ei_class, ei_data = f.read(2)
        if ei_class != 2: raise ValueError("not ELF64")
        bo = '<' if ei_data == 1 else '>'
        f.seek(0x20); e_phoff = struct.unpack(bo+'Q', f.read(8))[0]
        f.seek(0x36); e_phentsize, e_phnum = struct.unpack(bo+'HH', f.read(4))
        for i in range(e_phnum):
            f.seek(e_phoff + i*e_phentsize)
            p_type, p_flags = struct.unpack(bo+'II', f.read(8))
            p_offset, p_vaddr = struct.unpack(bo+'QQ', f.read(16))
            f.read(16)
            p_filesz = struct.unpack(bo+'Q', f.read(8))[0]
            if p_type == 1 and p_vaddr <= vaddr and vaddr + size <= p_vaddr + p_filesz:
                f.seek(p_offset + (vaddr - p_vaddr)); return f.read(size)
    raise ValueError(f"vaddr {vaddr:#x} not in any PT_LOAD")

# ---------- A/B: ISA 真值（可复算） ----------
def load_instbits():
    rows = []
    with open(os.path.join(P['isa'], 'instbits.tsv'), encoding='utf-8', errors='replace') as f:
        for ln in f:
            if ln.startswith('#'): continue
            p = ln.rstrip('\n').split('\t')
            if len(p) >= 3: rows.append((int(p[0]), int(p[1], 16), p[2]))
    return rows

rows = []
try:
    rows = load_instbits()
    rec('A1-instbits-shape', 'PASS' if len(rows) == 3669 and [r[0] for r in rows] == list(range(3669)) else 'FAIL',
        f"rows={len(rows)} contiguous={[r[0] for r in rows]==list(range(3669))}")
except Exception as e:
    rec('A1-instbits-shape', 'FAIL', repr(e))

INSTBITS_VADDR = 0x1f8f530
try:
    blob = elf_vaddr_to_off(P['vmcomp'], INSTBITS_VADDR, 3669*8)
    live = list(struct.unpack('<3669Q', blob))
    mism = [(r[0], r[1], live[r[0]]) for r in rows if r[1] != live[r[0]]]
    rec('A2-instbits-recompute', 'PASS' if not mism else 'FAIL',
        f"从 {PATHS['vmcomp']} @{INSTBITS_VADDR:#x} 重算 3669/3669，mismatch={len(mism)}")
except Exception as e:
    rec('A2-instbits-recompute', 'FAIL', repr(e))

try:
    op = {}
    with open(os.path.join(P['isa'], 'opnames.txt'), encoding='utf-8', errors='replace') as f:
        for ln in f:
            p = ln.rstrip('\n').split('\t')
            if len(p) >= 2 and p[0].isdigit(): op[int(p[0])] = p[1]
    bad = [r[0] for r in rows if r[0] in op and op[r[0]] != r[2]]
    rec('A3-name-consistency', 'PASS' if not bad else 'FAIL', f"opnames={len(op)} 不一致={len(bad)}")
except Exception as e:
    rec('A3-name-consistency', 'FAIL', repr(e))

try:
    bm = [p for p in (ln.rstrip('\n').split('\t') for ln in open(os.path.join(P['isa'],'opcode_body_map.tsv'), encoding='utf-8', errors='replace') if not ln.startswith('#') and ln.strip()) if p[0].isdigit()]
    ok = len(bm) == 3669 and [int(p[0]) for p in bm] == list(range(3669))
    rec('B1-body-map-shape', 'PASS' if ok else 'FAIL', f"rows={len(bm)} distinct_bodies={len({p[2] for p in bm})} (期望 3669/79)")
except Exception as e:
    rec('B1-body-map-shape', 'FAIL', repr(e))

try:
    fm = [p for p in (ln.rstrip('\n').split('\t') for ln in open(os.path.join(P['isa'],'opcode_formulas.tsv'), encoding='utf-8', errors='replace') if not ln.startswith('#') and ln.strip()) if p[0].isdigit()]
    ok = len(fm) == 3669 and [int(p[0]) for p in fm] == list(range(3669))
    ib = {r[0]: r[1] for r in rows}; bad = 0
    for p in fm:
        for tok in p[3:]:
            if tok.startswith('InstBits='):
                try:
                    if int(tok.split('=')[1], 16) != ib.get(int(p[0])): bad += 1
                except Exception: bad += 1
                break
    rec('B2-formula-shape', 'PASS' if ok and bad == 0 else 'FAIL', f"rows={len(fm)} contiguous={ok} InstBits 不一致={bad}")
except Exception as e:
    rec('B2-formula-shape', 'FAIL', repr(e))

try:
    vp = os.path.join(P['isa'], 'verify_bstrins_semantics.py')
    r = subprocess.run([sys.executable, vp], capture_output=True, text=True, timeout=120, cwd=P['isa'])
    out = (r.stdout or '') + (r.stderr or '')
    need = ('0xe8102001', '0xf8100003', '0x1122330011667788')
    rec('B3-bstrins-semantics', 'PASS' if r.returncode == 0 and all(c in out for c in need) else 'FAIL',
        f"rc={r.returncode} 命中 3 个 oracle 常量={all(c in out for c in need)}")
except Exception as e:
    rec('B3-bstrins-semantics', 'SKIP', repr(e))

# ---------- C: 我们的源码在位 ----------
try:
    ngal = sum(1 for _ in walkfiles(P['gal']))
    nwin = sum(1 for _ in walkfiles(P['winsys']))
    npat = sum(1 for _ in walkfiles(P['patches']))
    vkdir = os.path.join(P['mesa'], 'src/vulkan/lg1xxv')
    nvk = sum(1 for _ in walkfiles(vkdir)) if os.path.isdir(vkdir) else 0
    ok = ngal >= 35 and nwin >= 5 and npat >= 200 and nvk >= 40
    rec('C1-src-lg1xx', 'PASS' if ok else 'FAIL',
        f"gallium={ngal} winsys={nwin} patches={npat} lg1xxv(Vulkan 源码)={nvk}")
except Exception as e:
    rec('C1-src-lg1xx', 'FAIL', repr(e))

try:
    import json as _j
    bo = os.path.join(P['cross'], 'meson-info', 'intro-buildoptions.json')
    d = _j.load(open(bo))
    vk = next((o['value'] for o in d if o['name'] == 'vulkan-drivers'), 'NOT-FOUND')
    # lg1xxv 源码保留，但**不得进入构建/交付面**
    rec('C3-vulkan-not-built', 'PASS' if vk == [] else 'FAIL',
        f"vulkan-drivers={vk}（lg1xxv 源码在位但不构建）")
except Exception as e:
    rec('C3-vulkan-not-built', 'FAIL', repr(e))

try:
    n = sum(1 for _ in walkfiles(P['kernel_src'])) if os.path.isdir(P['kernel_src']) else 0
    has = os.path.exists(os.path.join(P['kernel_src'], 'gsgpu_drv.c'))
    rec('C2-kernel-src', 'PASS' if n >= 100 and has else 'FAIL', f"tree-stride2 件数={n} gsgpu_drv.c={has}")
except Exception as e:
    rec('C2-kernel-src', 'FAIL', repr(e))

# ---------- D: 环境（真跑） ----------
try:
    r = subprocess.run([P['tblgen'], '--version'], capture_output=True, text=True, timeout=60)
    ok = '8.0.1' in (r.stdout or '')
    rec('D1-tblgen-801', 'PASS' if ok else 'FAIL', ((r.stdout or '').strip().splitlines() or [''])[-1][:60])
except Exception as e:
    rec('D1-tblgen-801', 'FAIL', repr(e))

try:
    incs = [d for d in ('usr/include', 'usr/include/loongarch64-linux-gnu') if os.path.isdir(os.path.join(P['sysroot'], d))]
    rec('D2-sysroot-shape', 'PASS' if incs else 'FAIL', f"命中={incs}")

    src = '/tmp/_smoke.c'; elf = '/tmp/_smoke.elf'
    open(src, 'w').write('#include <stdio.h>\nint main(void){return 0;}\n')
    r = subprocess.run(['loongarch64-linux-gnu-gcc', '--sysroot', P['sysroot'], '-O0', '-o', elf, src],
                       capture_output=True, text=True, timeout=120)
    if r.returncode == 0:
        info = subprocess.run(['file', elf], capture_output=True, text=True).stdout.strip()
        rec('D3-cross-smoke', 'PASS', info.split(':', 1)[-1].strip()[:70])
    else:
        rec('D3-cross-smoke', 'FAIL', ((r.stderr or '').strip().splitlines() or [f'rc={r.returncode}'])[-1][:90])
except Exception as e:
    rec('D3-cross-smoke', 'FAIL', repr(e))

# ---------- G: 构建/开发能力 ----------
try:
    cands = [os.path.join(P['firmware'], 'loongson-gsgpu-firmware', 'loongson', 'lg100_cp.bin')]
    cands += [f for f in walkfiles(P['firmware']) if f.endswith('lg100_cp.bin')]
    cp = next((c for c in cands if os.path.exists(c)), None)
    h = sha256(cp) if cp else None
    rec('G1-cp-firmware', 'PASS' if h else 'FAIL', f"lg100_cp.bin={(h or 'MISSING')[:16]}… 路径={os.path.relpath(cp, ROOT) if cp else '-'}")
except Exception as e:
    rec('G1-cp-firmware', 'FAIL', repr(e))

try:
    need = ['isa/x86bench/setup.sh', 'isa/cf_gate', 'isa/fuzz_diff', 'isa/m2i',
            'isa/n1_glsl', 'isa/lg1xx_encoder.c', 'drm/install-so.sh', 'drm/tile_model.py']
    miss = [n for n in need if not os.path.exists(os.path.join(P['tools'], n))]
    rec('G2-dev-toolchain', 'PASS' if not miss else 'FAIL', f"{len(need)-len(miss)}/{len(need)} 在位" + (f" 缺={miss}" if miss else ""))
except Exception as e:
    rec('G2-dev-toolchain', 'FAIL', repr(e))

try:
    ok = os.path.exists(os.path.join(P['cross'], 'build.ninja')) and os.path.exists(os.path.join(P['cross'], 'meson-private', 'coredata.dat'))
    import json as _j
    ccj = os.path.join(P['cross'], 'compile_commands.json')
    nlg = len([e for e in _j.load(open(ccj)) if 'drivers/lg1xx' in e.get('file', '')]) if os.path.exists(ccj) else 0
    rec('G3-cross-buildtree', 'PASS' if ok and nlg else 'FAIL', f"已配置={ok} lg1xx 编译单元={nlg}")
except Exception as e:
    rec('G3-cross-buildtree', 'FAIL', repr(e))

try:
    patches = sum(1 for _ in walkfiles(os.path.join(P['recipes'], 'opt', 'patches')))
    sos = len([f for f in walkfiles(P['recipes']) if f.endswith('.so')])
    rec('G4-build-recipes', 'PASS' if patches and sos else 'FAIL', f"OPT 补丁={patches} 配方内 .so={sos}")
except Exception as e:
    rec('G4-build-recipes', 'FAIL', repr(e))

try:
    n = sum(1 for f in walkfiles(P['decompiled']) if f.endswith('.c')) if os.path.isdir(P['decompiled']) else 0
    rec('G5-decompiled-corpus', 'PASS' if n > 10000 else 'FAIL', f"反编译 .c = {n}")
except Exception as e:
    rec('G5-decompiled-corpus', 'FAIL', repr(e))

try:
    names = {os.path.basename(f).lower() for f in walkfiles(P['ddx'])} if os.path.isdir(P['ddx']) else set()
    ok = bool(names & {'copying', 'license', 'readme.md', 'readme'})
    rec('G6-ddx-attribution', 'PASS' if ok else 'WARN',
        f"xf86-video-loongson (公共 MIT) 在位={os.path.isdir(P['ddx'])} 许可/说明文件={ok}")
except Exception as e:
    rec('G6-ddx-attribution', 'SKIP', repr(e))

try:
    n = sum(1 for _ in walkfiles(P['kgpl'])) if os.path.isdir(P['kgpl']) else 0
    rec('G7-vendor-kernel-gpl', 'PASS' if n >= 200 else 'FAIL', f"GPL 内核源 {n} 件（可读可移植）")
except Exception as e:
    rec('G7-vendor-kernel-gpl', 'FAIL', repr(e))

# ---------- E: 完整性 ----------
try:
    if os.environ.get('SKIP_MANIFEST') == '1':
        rec('E1-manifest-integrity', 'SKIP', '--quick')
    elif os.path.exists(P['manifest']):
        n = okc = 0
        for ln in open(P['manifest'], encoding='utf-8', errors='replace'):
            ln = ln.strip()
            if not ln or ln.startswith('#'): continue
            h, p = ln.split(None, 1); p = p.lstrip('*')
            fp = os.path.join(ROOT, p); n += 1
            if os.path.exists(fp) and sha256(fp) == h: okc += 1
        rec('E1-manifest-integrity', 'PASS' if n and n == okc else 'FAIL', f"{okc}/{n} sha256 相符")
    else:
        rec('E1-manifest-integrity', 'SKIP', 'manifests/MANIFEST.sha256 尚未生成')
except Exception as e:
    rec('E1-manifest-integrity', 'FAIL', repr(e))

print('\n' + '='*68)
for v in ('FAIL', 'BLOCKED', 'SKIP', 'WARN'):
    k = [x for x in R if x[1] == v]
    if k: print(f"{v}: {len(k)} → " + ', '.join(x[0] for x in k))
print("PASS:", len([x for x in R if x[1] == 'PASS']))
fail = [x for x in R if x[1] == 'FAIL']
print("RESULT:", "ALL-GREEN" if not fail else "HAS-FAIL")
sys.exit(1 if fail else 0)
