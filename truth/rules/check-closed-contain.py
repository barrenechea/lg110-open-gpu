#!/usr/bin/env python3
# check-closed-contain.py — 闭源边界门禁（机器强制，不靠记性）
#
# 三条：
#   H1 专有件**只能**在 vendor/proprietary/ 下；我们的源码/判据/文档/bridge 区域出现同 sha 的文件 ⇒ FAIL
#   H2 我们的构建文件不得声明对闭源库的依赖（libloong-gpucomp / libldrm / libgsgpu_glapi / libdrm_gsgpu）
#   H3 vendor/proprietary 必须在位且非空（防误删；它是 ISA 重算与真值靶的来源）
#
# 说明：C 源码里**允许**在注释中提到闭源件名（那是出处标注，RULES §14 要求）；
#       本门只查"真正的依赖声明"（meson/make/shell 构建件）与"二进制同 sha 拷贝"。
import os, sys, hashlib

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

# 8 个专有件的已知 sha256（实测，2026-09-14）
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
# H1（二进制同 sha 外溢）扫"我们自己的区域"
SCAN = ['src', 'truth', 'bridge', 'docs', 'retool', 'manifests',
        'build/tools', 'build/recipes']
# H2（闭源依赖声明）只扫**我们的交付物源码**。
#   刻意排除两类：
#   ① truth/ 与 build/tools/ —— 那里的 oracle 探针（branch-decode-audit/*.py、
#      tools/re/gpucomp_oracle.*、tools/isa/gpucomp_*.py）按设计就要调用闭源编译器当输入，
#      那是"开发期真值靶"的合法用法，不是我们驱动对闭源件的依赖。
#   ② */refs/ —— vendored 参考源（如 bridge/refs/libdrm-gsgpu 本身就是 libdrm_gsgpu 的源码树，
#      它的 meson.build 当然会提到自己的名字）。
SCAN_DEP = ['src', 'bridge']
SKIP_DEP_PARTS = ('/refs/',)
BUILDISH = ('.build', '.mk', '.sh', '.py', '.meson', 'meson.build', 'Makefile', 'Makefile.am', 'Kbuild', 'CMakeLists.txt')

R = []
def rec(i, v, d): R.append((i, v, d)); print(f"{v:6s} {i:24s} {d}")

def sha256(p):
    h = hashlib.sha256()
    with open(p, 'rb') as f:
        for b in iter(lambda: f.read(1 << 20), b''): h.update(b)
    return h.hexdigest()

# ---- H1: 同 sha 的专有件不得出现在我们自己的区域 ----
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
    f"扫描 {scanned} 个 >50KB 文件，命中专有件 sha：{len(hits)}" + (f" → {hits[:3]}" if hits else ""))

# ---- H2: 交付物源码不得声明闭源依赖 ----
dep, okscan = [], 0
for area in SCAN_DEP:
    base = os.path.join(ROOT, area)
    if not os.path.isdir(base): continue
    for r, _, fs in os.walk(base):
        rel_r = os.path.relpath(r, ROOT)
        if any(part in '/' + rel_r + '/' for part in SKIP_DEP_PARTS): continue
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
                if lib in txt:
                    dep.append((os.path.relpath(fp, ROOT), lib))
rec('H2-closed-dependency', 'PASS' if not dep else 'FAIL',
    f"扫描 {'/'.join(SCAN_DEP)} 下 {okscan} 个构建件，声明闭源依赖：{len(dep)}" + (f" → {dep[:3]}" if dep else ""))

# ---- H3: vendor/proprietary 在位且非空 ----
prop = os.path.join(ROOT, 'vendor', 'proprietary')
nprop = sum(len(fs) for _, _, fs in os.walk(prop)) if os.path.isdir(prop) else 0
need = ['libloong-gpucomp.so.1', 'gsgpu_dri.so']
miss = [n for n in need if not os.path.exists(os.path.join(prop, n))]
rec('H3-proprietary-present', 'PASS' if nprop and not miss else 'FAIL',
    f"vendor/proprietary 件数={nprop} 缺={miss}")

print('\n' + '=' * 68)
fail = [x for x in R if x[1] == 'FAIL']
print("PASS:", len([x for x in R if x[1] == 'PASS']), "| RESULT:", "ALL-GREEN" if not fail else "HAS-FAIL")
sys.exit(1 if fail else 0)
