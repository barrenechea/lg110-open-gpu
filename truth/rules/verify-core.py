#!/usr/bin/env python3
# verify-core.py: the reproducible gates after the 2026-09-14 reorganisation.
# Principle: keep only gates that really run and recompute. Judgement-based assets are archived and take part in no gate.
# All paths live in PATHS, so a move only changes them there.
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
    'patches':    'src/userspace/mesa-integration-patch',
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
    'firmware':   'firmware',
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

# ---------- A/B: ISA truth (recomputable) ----------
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
    rec('A2-instbits-recompute', 'PASS' if len(rows) == 3669 and not mism else 'FAIL',
        f"recomputed {len(rows)}/3669 from {PATHS['vmcomp']} @{INSTBITS_VADDR:#x}, mismatch={len(mism)}")
except Exception as e:
    rec('A2-instbits-recompute', 'FAIL', repr(e))

try:
    op = {}
    with open(os.path.join(P['isa'], 'opnames.txt'), encoding='utf-8', errors='replace') as f:
        for ln in f:
            p = ln.rstrip('\n').split('\t')
            if len(p) >= 2 and p[0].isdigit(): op[int(p[0])] = p[1]
    missing = [r[0] for r in rows if r[0] not in op]
    bad = [r[0] for r in rows if r[0] in op and op[r[0]] != r[2]]
    rec('A3-name-consistency', 'PASS' if len(rows) == 3669 and not missing and not bad else 'FAIL', f"rows={len(rows)} opnames={len(op)} missing={len(missing)} mismatched={len(bad)}")
except Exception as e:
    rec('A3-name-consistency', 'FAIL', repr(e))

try:
    bm = [p for p in (ln.rstrip('\n').split('\t') for ln in open(os.path.join(P['isa'],'opcode_body_map.tsv'), encoding='utf-8', errors='replace') if not ln.startswith('#') and ln.strip()) if p[0].isdigit()]
    ok = len(bm) == 3669 and [int(p[0]) for p in bm] == list(range(3669)) and len({p[2] for p in bm}) == 79
    rec('B1-body-map-shape', 'PASS' if ok else 'FAIL', f"rows={len(bm)} distinct_bodies={len({p[2] for p in bm})} (expected 3669/79)")
except Exception as e:
    rec('B1-body-map-shape', 'FAIL', repr(e))

try:
    fm = [p for p in (ln.rstrip('\n').split('\t') for ln in open(os.path.join(P['isa'],'opcode_formulas.tsv'), encoding='utf-8', errors='replace') if not ln.startswith('#') and ln.strip()) if p[0].isdigit()]
    ok = len(fm) == 3669 and [int(p[0]) for p in fm] == list(range(3669))
    ib = {r[0]: r[1] for r in rows}; bad = 0; notok = 0
    for p in fm:
        seen = False
        for tok in p[3:]:
            if tok.startswith('InstBits='):
                seen = True
                try:
                    if int(tok.split('=')[1], 16) != ib.get(int(p[0])): bad += 1
                except Exception: bad += 1
                break
        if not seen: notok += 1
    rec('B2-formula-shape', 'PASS' if ok and bad == 0 and notok == 0 else 'FAIL', f"rows={len(fm)} contiguous={ok} InstBits mismatched={bad} missing_token={notok}")
except Exception as e:
    rec('B2-formula-shape', 'FAIL', repr(e))

try:
    vp = os.path.join(P['isa'], 'verify_bstrins_semantics.py')
    r = subprocess.run([sys.executable, vp], capture_output=True, text=True, timeout=120, cwd=P['isa'])
    out = (r.stdout or '') + (r.stderr or '')
    need = ('0xe8102001', '0xf8100003', '0x1122330011667788')
    rec('B3-bstrins-semantics', 'PASS' if r.returncode == 0 and all(c in out for c in need) else 'FAIL',
        f"rc={r.returncode} all 3 oracle constants found={all(c in out for c in need)}")
except Exception as e:
    rec('B3-bstrins-semantics', 'FAIL', repr(e))

# ---------- C: our sources are present ----------
try:
    ngal = sum(1 for _ in walkfiles(P['gal']))
    nwin = sum(1 for _ in walkfiles(P['winsys']))
    patch = os.path.join(P['patches'], 'MESA-SRC-DIRTY-FULL-20260913.patch')
    patch_ok = os.path.exists(patch) and sha256(patch) == '4b0dd794c6ae786762cf68f2a4154295da03d7d8ba876069f5c4c6f6427c923e'
    vkdir = os.path.join(P['mesa'], 'src/vulkan/lg1xxv')
    nvk = sum(1 for _ in walkfiles(vkdir)) if os.path.isdir(vkdir) else 0
    ok = ngal >= 35 and nwin >= 5 and patch_ok and nvk >= 40
    rec('C1-src-lg1xx', 'PASS' if ok else 'FAIL',
        f"gallium={ngal} winsys={nwin} integration-patch-sha={patch_ok} lg1xxv(Vulkan sources)={nvk}")
except Exception as e:
    rec('C1-src-lg1xx', 'FAIL', repr(e))

try:
    import json as _j
    bo = os.path.join(P['cross'], 'meson-info', 'intro-buildoptions.json')
    d = _j.load(open(bo))
    vk = next((o['value'] for o in d if o['name'] == 'vulkan-drivers'), 'NOT-FOUND')
    # The lg1xxv sources are kept, but must not enter the build or the deliverables.
    rec('C3-vulkan-not-built', 'PASS' if vk == [] else 'FAIL',
        f"vulkan-drivers={vk} (lg1xxv sources present but not built)")
except Exception as e:
    rec('C3-vulkan-not-built', 'FAIL', repr(e))

try:
    n = sum(1 for _ in walkfiles(P['kernel_src'])) if os.path.isdir(P['kernel_src']) else 0
    has = os.path.exists(os.path.join(P['kernel_src'], 'gsgpu_drv.c'))
    rec('C2-kernel-src', 'PASS' if n >= 100 and has else 'FAIL', f"tree-stride2 files={n} gsgpu_drv.c={has}")
except Exception as e:
    rec('C2-kernel-src', 'FAIL', repr(e))

# ---------- D: environment (really runs) ----------
try:
    r = subprocess.run([P['tblgen'], '--version'], capture_output=True, text=True, timeout=60)
    ok = '8.0.1' in (r.stdout or '')
    rec('D1-tblgen-801', 'PASS' if ok else 'FAIL', ((r.stdout or '').strip().splitlines() or [''])[-1][:60])
except Exception as e:
    rec('D1-tblgen-801', 'FAIL', repr(e))

try:
    incs = [d for d in ('usr/include', 'usr/include/loongarch64-linux-gnu') if os.path.isdir(os.path.join(P['sysroot'], d))]
    rec('D2-sysroot-shape', 'PASS' if incs else 'FAIL', f"found={incs}")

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

# ---------- G: build and development capability ----------
try:
    cands = [f for f in walkfiles(P['firmware']) if f.endswith('lg100_cp.bin')]
    cp = next((c for c in cands if os.path.exists(c)), None)
    h = sha256(cp) if cp else None
    rec('G1-cp-firmware', 'PASS' if h == '026f8de8bf47e8d539b0e2b30b01186961c6d4cc24a49e264f240f61a003031a' else 'FAIL', f"lg100_cp.bin={(h or 'MISSING')[:16]}… path={os.path.relpath(cp, ROOT) if cp else '-'}")
except Exception as e:
    rec('G1-cp-firmware', 'FAIL', repr(e))

try:
    need = ['isa/x86bench/setup.sh', 'isa/cf_gate', 'isa/fuzz_diff', 'isa/m2i',
            'isa/n1_glsl', 'isa/lg1xx_encoder.c', 'drm/install-so.sh', 'drm/tile_model.py']
    if not os.path.isdir(P['tools']):
        rec('G2-dev-toolchain', 'SKIP', f"{PATHS['tools']} not in the public export, provide it to run this gate")
    else:
        miss = [n for n in need if not os.path.exists(os.path.join(P['tools'], n))]
        rec('G2-dev-toolchain', 'PASS' if not miss else 'FAIL', f"{len(need)-len(miss)}/{len(need)} present" + (f" missing={miss}" if miss else ""))
except Exception as e:
    rec('G2-dev-toolchain', 'FAIL', repr(e))

try:
    ok = os.path.exists(os.path.join(P['cross'], 'build.ninja')) and os.path.exists(os.path.join(P['cross'], 'meson-private', 'coredata.dat'))
    import json as _j
    ccj = os.path.join(P['cross'], 'compile_commands.json')
    nlg = len([e for e in _j.load(open(ccj)) if 'drivers/lg1xx' in e.get('file', '')]) if os.path.exists(ccj) else 0
    rec('G3-cross-buildtree', 'PASS' if ok and nlg else 'FAIL', f"configured={ok} lg1xx compile units={nlg}")
except Exception as e:
    rec('G3-cross-buildtree', 'FAIL', repr(e))

try:
    patches = sum(1 for _ in walkfiles(os.path.join(P['recipes'], 'opt', 'patches')))
    import glob as _g, json as _j
    built = _g.glob(os.path.join(P['cross'], 'src', 'gallium', 'targets', 'dri', 'libgallium-*.so'))
    opts = {o['name']: o['value'] for o in _j.load(open(os.path.join(P['cross'], 'meson-info', 'intro-buildoptions.json')))}
    recipe_ok = opts.get('gallium-drivers') == ['lg1xx', 'softpipe'] and opts.get('llvm') == 'disabled'
    rec('G4-build-recipes', 'PASS' if patches and built and recipe_ok else 'FAIL',
        f"OPT patches={patches} recipe options={recipe_ok} build output={os.path.relpath(built[0], ROOT) if built else 'MISSING'}")
except Exception as e:
    rec('G4-build-recipes', 'FAIL', repr(e))

try:
    if not os.path.isdir(P['decompiled']):
        rec('G5-decompiled-corpus', 'SKIP', f"{PATHS['decompiled']} is derived from closed binaries and not in the public export, provide it to run this gate")
    else:
        n = sum(1 for f in walkfiles(P['decompiled']) if f.endswith('.c'))
        rec('G5-decompiled-corpus', 'PASS' if n > 10000 else 'FAIL', f"decompiled .c = {n}")
except Exception as e:
    rec('G5-decompiled-corpus', 'FAIL', repr(e))

try:
    names = {os.path.basename(f).lower() for f in walkfiles(P['ddx'])} if os.path.isdir(P['ddx']) else set()
    ok = bool(names & {'copying', 'license', 'readme.md', 'readme'})
    rec('G6-ddx-attribution', 'PASS' if ok else 'WARN',
        f"xf86-video-loongson (public MIT) present={os.path.isdir(P['ddx'])} licence/notice files={ok}")
except Exception as e:
    rec('G6-ddx-attribution', 'SKIP', repr(e))

try:
    n = sum(1 for _ in walkfiles(P['kgpl'])) if os.path.isdir(P['kgpl']) else 0
    rec('G7-vendor-kernel-gpl', 'PASS' if n >= 200 else 'FAIL', f"GPL kernel sources: {n} files (readable and portable)")
except Exception as e:
    rec('G7-vendor-kernel-gpl', 'FAIL', repr(e))

# ---------- E: integrity ----------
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
        rec('E1-manifest-integrity', 'PASS' if n and n == okc else 'FAIL', f"{okc}/{n} sha256 match")
    else:
        rec('E1-manifest-integrity', 'SKIP', 'manifests/MANIFEST.sha256 not generated yet')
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
