#!/usr/bin/env python3
import os, re, subprocess, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from gate_hashes import sha256, blob_entry

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

CLOSED_SHA = {
    'aff7101ab877db0026fa0f8274e03a579f1b4fd2c16fabe2478d08f224d0da0a': 'gsgpu_dri.so',
    'b04f00255f9d04a482342ef0c1394546f1fb8851fbbc8ba315143a78f7894ae7': 'libgsgpu_glapi.so.0.0.0',
    'f6fc789dfc60a9a2a53a9ba893768961caac24603aaff0d631219dd3333b537f': 'libEGL_gsgpu.so.0.0.0',
    'dd468d5a7c1b2f09a18af4f6538030117de27108e615862eecd8bf95f9042e89': 'libGLX_gsgpu.so.0.0.0',
    'e6534898cfcffa42ffbaf123646ab9221a4b7fa3288ad7c149c4427a6514c7e0': 'gsgpu_gbm.so',
    '0dbd85421a036636b814c6748f9a9fd26280e242d2984e424d7cb477660508cf': 'libdrm_gsgpu.so.1.0.0',
    '55dfc197cf88575542121f13a7932a18a4a2eb6e51a918deae86efe1049995f6': 'libldrm.so.1.0.0',
    'f8651e3eae63ba76fe7684d3f4fdeb73cecfacc8e0baf3ca5fbb8561c6b82d99': 'libloong-gpucomp.so.1',
}
# libdrm_gsgpu.so.1.0.0 has no copy in vendor/proprietary, so it has no blob id here.
CLOSED_BLOB = {
    'a49a34273ea4fa39e52888ac5b6580ca87e1bcae': 'gsgpu_dri.so',
    'b40f2b75c25c712fbfa8085760a883e8042c90db': 'libgsgpu_glapi.so.0.0.0',
    'e2c2eb015f7995385b6bfb89df2cb804c56faaca': 'libEGL_gsgpu.so.0.0.0',
    'ce3d1c0be789f856c7f94005ce02fcb18a2ee62e': 'libGLX_gsgpu.so.0.0.0',
    '0b1844efc1efb02b3212fbf736429a2c8d14591c': 'gsgpu_gbm.so',
    'f74cd8beb44ab9bcf482f5139d16afb8831ef9f4': 'libldrm.so.1.0.0',
    '3d490be80c9e62b5b4f9d2c7125dfa319a7c22c3': 'libloong-gpucomp.so.1',
}
CLOSED_LIBS = ('loong-gpucomp', 'ldrm', 'gsgpu_glapi', 'drm_gsgpu', 'EGL_gsgpu', 'GLX_gsgpu', 'gsgpu_dri', 'gsgpu_gbm')
CLOSED_LIB_RE = {lib: re.compile(r'(?:lib|-l|(?<![\w-]))' + re.escape(lib) + r'(?![\w])') for lib in CLOSED_LIBS}
# truth/ is left out of H2 because its oracle probes run the closed compiler as a truth target, not as a driver dependency.
SCAN_DEP = ['src', 'bridge', 'demos', 'rust', 'build/recipes/dev-env', 'build/recipes/mesa-rust-probe']
# bridge/libdrm-gsgpu is an open libdrm_gsgpu under the closed library's name, and the DDX links it.
SELF_NAMED = {'bridge/libdrm-gsgpu': 'drm_gsgpu', 'bridge/ddx/vendor-src': 'drm_gsgpu'}
BUILDISH = ('.build', '.mk', '.sh', '.py', '.meson', '.rs', '.toml', '.pc', '.pc.in', 'Makefile', 'Makefile.am',
            'Kbuild', 'CMakeLists.txt', 'configure.ac', 'plumbing.patch')
SCAN_ALL = 'build/recipes/dev-env/'

R = []
def rec(i, v, d): R.append((i, v, d)); print(f"{v:6s} {i:24s} {d}")


committable = None
try:
    committable = subprocess.run(['git', '-C', ROOT, 'ls-files', '-z', '--cached', '--others', '--exclude-standard'],
                                 check=True, capture_output=True).stdout.decode().split('\0')
    hits, scanned = [], 0
    for rel in filter(None, committable):
        fp = os.path.join(ROOT, rel)
        if not os.path.isfile(fp): continue
        scanned += 1
        h = sha256(fp)
        if h in CLOSED_SHA:
            hits.append((rel, CLOSED_SHA[h]))
    indexed = subprocess.run(['git', '-C', ROOT, 'ls-files', '-z', '--stage'], check=True, capture_output=True).stdout.decode().split('\0')
    for entry in filter(None, indexed):
        info, rel = entry.split('\t', 1)
        if info.split()[1] in CLOSED_BLOB: hits.append((rel + ' (index)', CLOSED_BLOB[info.split()[1]]))
    history = subprocess.run(['git', '-C', ROOT, 'rev-list', '--objects', '--all', '--reflog'], check=True, capture_output=True, text=True).stdout
    for ln in history.splitlines():
        oid, _, rel = ln.partition(' ')
        if oid in CLOSED_BLOB: hits.append((rel + ' (history)', CLOSED_BLOB[oid]))
    rec('H1-closed-binary-leak', 'PASS' if not hits else 'FAIL',
        f"scanned {scanned} committable files against {len(CLOSED_SHA)} sha256, the index and history against {len(CLOSED_BLOB)} blob ids, hits: {len(hits)}"
        + (f" → {hits[:3]}" if hits else ""))
except Exception as e:
    rec('H1-closed-binary-leak', 'FAIL', repr(e))

try:
    dep, okscan = [], 0
    for rel in filter(None, committable):
        if not rel.startswith(tuple(area + '/' for area in SCAN_DEP)): continue
        f = os.path.basename(rel)
        if not (f.endswith(BUILDISH) or f in BUILDISH or rel.startswith(SCAN_ALL)): continue
        fp = os.path.join(ROOT, rel)
        if not os.path.isfile(fp) or os.path.getsize(fp) > 4 * 1024 * 1024: continue
        own = {lib for tree, lib in SELF_NAMED.items() if rel.startswith(tree + '/')}
        txt = open(fp, encoding='utf-8', errors='replace').read()
        okscan += 1
        dep += [(rel, lib) for lib in CLOSED_LIBS if lib not in own and CLOSED_LIB_RE[lib].search(txt)]
    rec('H2-closed-dependency', 'PASS' if not dep else 'FAIL',
        f"scanned {okscan} build files under {', '.join(SCAN_DEP)}, closed dependencies declared: {len(dep)}" + (f" → {dep[:3]}" if dep else ""))
except Exception as e:
    rec('H2-closed-dependency', 'FAIL', repr(e))

try:
    prop = os.path.join(ROOT, 'vendor', 'proprietary')
    nprop = sum(len(fs) for _, _, fs in os.walk(prop)) if os.path.isdir(prop) else 0
    need = ['libloong-gpucomp.so.1', 'gsgpu_dri.so']
    miss = [n for n in need if not os.path.exists(os.path.join(prop, n))]
    unpinned = []
    for r, _, fs in os.walk(prop):
        for f in fs:
            fp = os.path.join(r, f)
            with open(fp, 'rb') as fh:
                if fh.read(4) != b'\x7fELF': continue
            if CLOSED_SHA.get(sha256(fp)) != f or CLOSED_BLOB.get(blob_entry(fp)[1]) != f: unpinned.append(f)
    rec('H3-proprietary-present', 'PASS' if nprop and not miss and not unpinned else 'FAIL',
        f"vendor/proprietary files={nprop} missing={miss} not pinned by both sha256 and blob id={unpinned}")
except Exception as e:
    rec('H3-proprietary-present', 'FAIL', repr(e))

print('\n' + '=' * 68)
fail = [x for x in R if x[1] == 'FAIL']
print("PASS:", len([x for x in R if x[1] == 'PASS']), "| RESULT:", "ALL-GREEN" if not fail else "HAS-FAIL")
sys.exit(1 if fail else 0)
