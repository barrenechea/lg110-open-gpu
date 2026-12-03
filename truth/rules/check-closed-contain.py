#!/usr/bin/env python3
# check-closed-contain.py: the closed-source boundary gate (machine-enforced, not left to memory).
#
# Three checks:
#   H1 Proprietary files may live only under vendor/proprietary/. A file with the same sha anywhere in the
#      areas listed in SCAN => FAIL.
#   H2 Our build files must not declare a dependency on a closed library
#      (libloong-gpucomp / libldrm / libgsgpu_glapi / libdrm_gsgpu).
#   H3 vendor/proprietary must be present and non-empty (guards against accidental deletion. It is the source
#      for the ISA recomputation and the truth targets).
#
# Note: C sources MAY name closed files in comments (that is attribution, required by the old RULES §14).
#       This gate only checks real dependency declarations (meson/make/shell build files) and same-sha binary copies.
import os, sys, hashlib

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

# Known sha256 of the 8 proprietary files (measured 2026-09-14)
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
CLOSED_LIBS = ('libloong-gpucomp', 'libldrm', 'libgsgpu_glapi', 'libdrm_gsgpu')
# H1 (same-sha binary leak) scans our own areas
SCAN = ['src', 'truth', 'bridge', 'docs', 'demos', 'firmware', 'retool', 'manifests',
        'build/tools', 'build/recipes']
# H2 (closed dependency declarations) scans only our deliverable sources.
#   Two kinds are excluded on purpose:
#   1. truth/ and build/tools/: their oracle probes (branch-decode-audit/*.py,
#      tools/re/gpucomp_oracle.*, tools/isa/gpucomp_*.py) call the closed compiler as input by design.
#      That is the legitimate development-time truth-target use, not a dependency of our driver on closed files.
#   2. */refs/: vendored reference sources.
#   bridge/libdrm-gsgpu is our libdrm_gsgpu source tree, and its build files naturally name it,
#   so only the libdrm_gsgpu name is exempt there. The other closed libraries are still checked.
SCAN_DEP = ['src', 'bridge']
SKIP_DEP_PARTS = ('/refs/',)
SELF_NAMED = {'bridge/libdrm-gsgpu': 'libdrm_gsgpu'}
BUILDISH = ('.build', '.mk', '.sh', '.py', '.meson', 'meson.build', 'Makefile', 'Makefile.am', 'Kbuild', 'CMakeLists.txt')

R = []
def rec(i, v, d): R.append((i, v, d)); print(f"{v:6s} {i:24s} {d}")

def sha256(p):
    h = hashlib.sha256()
    with open(p, 'rb') as f:
        for b in iter(lambda: f.read(1 << 20), b''): h.update(b)
    return h.hexdigest()

# ---- H1: no same-sha proprietary file in our own areas ----
hits, scanned = [], 0
for area in SCAN:
    base = os.path.join(ROOT, area)
    if not os.path.isdir(base): continue
    for r, _, fs in os.walk(base):
        for f in fs:
            fp = os.path.join(r, f)
            try:
                if os.path.getsize(fp) < 50 * 1024: continue
                scanned += 1
                h = sha256(fp)
            except OSError:
                continue
            if h in CLOSED_SHA:
                hits.append((os.path.relpath(fp, ROOT), CLOSED_SHA[h]))
rec('H1-closed-binary-leak', 'PASS' if not hits else 'FAIL',
    f"scanned {scanned} files >50KB, proprietary sha hits: {len(hits)}" + (f" → {hits[:3]}" if hits else ""))

# ---- H2: deliverable sources declare no closed dependency ----
dep, okscan = [], 0
for area in SCAN_DEP:
    base = os.path.join(ROOT, area)
    if not os.path.isdir(base): continue
    for r, _, fs in os.walk(base):
        rel_r = os.path.relpath(r, ROOT)
        if any(part in '/' + rel_r + '/' for part in SKIP_DEP_PARTS): continue
        own = {lib for tree, lib in SELF_NAMED.items() if (rel_r + '/').startswith(tree + '/')}
        for f in fs:
            if not (f.endswith(BUILDISH) or f in BUILDISH): continue
            fp = os.path.join(r, f)
            try:
                if os.path.getsize(fp) > 4 * 1024 * 1024: continue
                txt = open(fp, encoding='utf-8', errors='replace').read()
            except OSError:
                continue
            okscan += 1
            for lib in CLOSED_LIBS:
                if lib not in own and lib in txt:
                    dep.append((os.path.relpath(fp, ROOT), lib))
rec('H2-closed-dependency', 'PASS' if not dep else 'FAIL',
    f"scanned {okscan} build files under {'/'.join(SCAN_DEP)}, closed dependencies declared: {len(dep)}" + (f" → {dep[:3]}" if dep else ""))

# ---- H3: vendor/proprietary present and non-empty ----
prop = os.path.join(ROOT, 'vendor', 'proprietary')
nprop = sum(len(fs) for _, _, fs in os.walk(prop)) if os.path.isdir(prop) else 0
need = ['libloong-gpucomp.so.1', 'gsgpu_dri.so']
miss = [n for n in need if not os.path.exists(os.path.join(prop, n))]
rec('H3-proprietary-present', 'PASS' if nprop and not miss else 'FAIL',
    f"vendor/proprietary files={nprop} missing={miss}")

print('\n' + '=' * 68)
fail = [x for x in R if x[1] == 'FAIL']
print("PASS:", len([x for x in R if x[1] == 'PASS']), "| RESULT:", "ALL-GREEN" if not fail else "HAS-FAIL")
sys.exit(1 if fail else 0)
