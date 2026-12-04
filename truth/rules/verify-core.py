#!/usr/bin/env python3
import os, sys, struct, hashlib, subprocess, filecmp, glob, json, shutil, tempfile, configparser
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from gate_hashes import sha256, blob_entry

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

PATHS = {
    'isa':        'truth/isa',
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
    'mesa_src':   'build/trees/mesa-lg1xx-src',
    'cross_gcc':  'build/env/bin/loongarch64-linux-gnu-gcc',
    'mesa_opts':  'build/recipes/dev-env/mesa-options.txt',
    'libdrm':     'bridge/libdrm-gsgpu',
    'recipes':    'build/recipes/build-recipes',
    'ddx':        'bridge/ddx/vendor-src',
    'kgpl':       'vendor/kernel-gpl/loonggpu-1.0.2',
    'vmcomp':     'vendor/proprietary/libloong-gpucomp.so.1',
    'firmware':   'firmware',
    'manifest':   'manifests/MANIFEST.sha256',
}
P = {k: os.path.join(ROOT, v) for k, v in PATHS.items()}

R = []
def rec(i, v, d): R.append((i, v, d)); print(f"{v:6s} {i:27s} {d}")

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
    bo = os.path.join(P['cross'], 'meson-info', 'intro-buildoptions.json')
    d = json.load(open(bo))
    vk = next((o['value'] for o in d if o['name'] == 'vulkan-drivers'), 'NOT-FOUND')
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

try:
    r = subprocess.run([P['tblgen'], '--version'], capture_output=True, text=True, timeout=60)
    ok = '8.0.1' in (r.stdout or '')
    rec('D1-tblgen-801', 'PASS' if ok else 'FAIL', ((r.stdout or '').strip().splitlines() or [''])[-1][:60])
except Exception as e:
    rec('D1-tblgen-801', 'FAIL', repr(e))

try:
    incs = [d for d in ('usr/include', 'usr/include/loongarch64-linux-gnu') if os.path.isdir(os.path.join(P['sysroot'], d))]
    rec('D2-sysroot-shape', 'PASS' if incs else 'FAIL', f"found={incs}")

    with tempfile.TemporaryDirectory() as tmp:
        src, elf = os.path.join(tmp, 'smoke.c'), os.path.join(tmp, 'smoke.elf')
        open(src, 'w').write('#include <stdio.h>\nint main(void){return 0;}\n')
        r = subprocess.run([P['cross_gcc'], '-O0', '-o', elf, src],
                           capture_output=True, text=True, timeout=120)
        info = subprocess.run(['file', elf], capture_output=True, text=True).stdout.strip() if r.returncode == 0 else ''
    if r.returncode == 0:
        rec('D3-cross-smoke', 'PASS' if 'LoongArch' in info else 'FAIL', info.split(':', 1)[-1].strip()[:70])
    else:
        rec('D3-cross-smoke', 'FAIL', ((r.stderr or '').strip().splitlines() or [f'rc={r.returncode}'])[-1][:90])
except Exception as e:
    rec('D3-cross-smoke', 'FAIL', repr(e))

# Loongson's firmware-loongson-graphics 1.0.2-lnd25.1 loong64 package, sha256 a04f0166df9d9849917b0281b88b90439cf64d7c2e2a5949b45ac46106253453.
FIRMWARE_PACKAGE = {
    'lg100_cp.bin': '026f8de8bf47e8d539b0e2b30b01186961c6d4cc24a49e264f240f61a003031a',
    'lg200_cp.bin': 'cd48796484ae3ff2f31c858eb16191b2df414b21e2898cb0a2dab3b504a00ad5',
    'LOONGGPU-firmware-EULA.txt': '67c75fec135d107170b6f0b798d908a9c356c803f77f9e79465df50d9b4eb26a',
    'changelog.Debian.gz': 'b7cbcff1f4e2fd6e142f4fda25439c832dec5cc7ffdfc106be49b6798ec56857',
}
try:
    def git_firmware(*args):
        return subprocess.run(['git', *args], cwd=P['firmware'], check=True, capture_output=True).stdout

    def firmware_off(entries):
        return sorted(f for f in entries.keys() | FIRMWARE_PACKAGE.keys() if entries.get(f) != ('100644', FIRMWARE_PACKAGE.get(f)))

    worktree = {}
    for rel in filter(None, git_firmware('ls-files', '-z', '--cached', '--others', '--exclude-standard', '--', '.').decode().split('\0')):
        path = os.path.join(P['firmware'], rel)
        worktree[rel] = (blob_entry(path)[0], sha256(path)) if os.path.lexists(path) else None
    index = {}
    for entry in filter(None, git_firmware('ls-files', '-z', '--stage', '--', '.').decode().split('\0')):
        info, rel = entry.split('\t', 1)
        mode, oid = info.split()[:2]
        index[rel] = (mode, hashlib.sha256(git_firmware('cat-file', 'blob', oid)).hexdigest())
    off_tree, off_index = firmware_off(worktree), firmware_off(index)
    rec('G1-cp-firmware', 'PASS' if not off_tree and not off_index else 'FAIL',
        f"firmware/ holds the data files of firmware-loongson-graphics byte for byte, off in the working tree={off_tree} in the index={off_index}")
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
    ccj = os.path.join(P['cross'], 'compile_commands.json')
    nlg = len([e for e in json.load(open(ccj)) if 'drivers/lg1xx' in e.get('file', '')]) if os.path.exists(ccj) else 0
    rec('G3-cross-buildtree', 'PASS' if ok and nlg else 'FAIL', f"configured={ok} lg1xx compile units={nlg}")
except Exception as e:
    rec('G3-cross-buildtree', 'FAIL', repr(e))

try:
    patches = sum(1 for _ in walkfiles(os.path.join(P['recipes'], 'opt', 'patches')))
    rec('G4-build-recipes', 'PASS' if patches else 'FAIL', f"OPT patches={patches}")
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

# Root tree id of `git rev-parse libdrm-2.4.134^{tree}` in https://gitlab.freedesktop.org/mesa/drm (commit e984d448).
LIBDRM_2_4_134_TREE = '0baa2035715253d5dd38584266ae40b572f31fe4'
try:
    def tree_id(entries):
        subdirs, items = {}, []
        for rel, entry in entries.items():
            head, _, rest = rel.partition('/')
            if rest: subdirs.setdefault(head, {})[rest] = entry
            else: items.append((head, *entry))
        items += [(name, '40000', tree_id(sub)) for name, sub in subdirs.items()]
        items.sort(key=lambda it: it[0] + ('/' if it[1] == '40000' else ''))
        body = b''.join(f'{mode} {name}'.encode() + b'\0' + bytes.fromhex(sha) for name, mode, sha in items)
        return hashlib.sha1(b'tree %d\0' % len(body) + body).hexdigest()

    def libdrm_problems(root, listed):
        """Lists how the libdrm tree under root strays from libdrm-2.4.134 plus the gsgpu patch."""
        libdrm = os.path.join(root, PATHS['libdrm'])
        libdrm_patches = glob.glob(os.path.join(libdrm, '0001-*.patch'))
        if len(libdrm_patches) != 1:
            raise ValueError(f"expected exactly one 0001-*.patch in the libdrm tree, found {len(libdrm_patches)}")
        libdrm_patch = libdrm_patches[0]
        upstream = {}
        for ln in open(os.path.join(libdrm, 'UPSTREAM.tree')):
            mode, blob, rel = ln.rstrip('\n').split(' ', 2)
            upstream[rel] = (mode, blob)
        new_files, patched, new_modes, file_path, new_mode, unsupported = set(), set(), {}, None, None, False
        for ln in open(libdrm_patch, encoding='utf-8', errors='replace'):
            if ln.startswith('diff --git '): new_mode = None
            elif ln.startswith('new file mode '): new_mode = ln.split()[-1]
            elif ln.startswith(('rename from ', 'rename to ')) or ln.startswith('+++ /dev/null'):
                unsupported = True
            elif ln.startswith('--- '): file_path = ln[4:].strip()
            elif ln.startswith('+++ b/'):
                (new_files if file_path == '/dev/null' else patched).add(ln[6:].strip())
                if file_path == '/dev/null': new_modes[ln[6:].strip()] = new_mode
        tree = {os.path.relpath(rel, PATHS['libdrm']) for rel in listed if rel and os.path.lexists(os.path.join(root, rel))}
        ours = {os.path.basename(libdrm_patch), 'UPSTREAM.tree'}
        with tempfile.TemporaryDirectory() as tmp:
            for rel in patched:
                os.makedirs(os.path.dirname(os.path.join(tmp, rel)), exist_ok=True)
                shutil.copy(os.path.join(libdrm, rel), os.path.join(tmp, rel))
            unpatched = subprocess.run(['git', 'apply', '-R'] + [f'--include={rel}' for rel in sorted(patched)] + [libdrm_patch],
                                       cwd=tmp, capture_output=True)
            reverted = {rel: blob_entry(os.path.join(tmp, rel)) for rel in patched} if unpatched.returncode == 0 else {}
            repatched = subprocess.run(['git', 'apply'] + [f'--include={rel}' for rel in sorted(patched)] + [libdrm_patch],
                                       cwd=tmp, capture_output=True)
            round_trip = unpatched.returncode == 0 and repatched.returncode == 0 and all(
                filecmp.cmp(os.path.join(tmp, rel), os.path.join(libdrm, rel), shallow=False) for rel in patched)
        applied = subprocess.run(['git', 'apply', '-R', '--check', '--directory=' + PATHS['libdrm'], libdrm_patch],
                                 cwd=root, capture_output=True)
        problems = {
            'UPSTREAM.tree is not the libdrm-2.4.134 tag tree': [] if tree_id(upstream) == LIBDRM_2_4_134_TREE else ['UPSTREAM.tree'],
            'differing from libdrm-2.4.134': sorted(
                rel for rel, entry in upstream.items()
                if (reverted.get(rel) if rel in patched else
                    (blob_entry(os.path.join(libdrm, rel)) if os.path.lexists(os.path.join(libdrm, rel)) else None)) != entry),
            'files outside upstream and patch': sorted(tree - set(upstream) - new_files - ours),
            'patch new files missing': sorted(new_files - tree),
            'new file modes off the patch': sorted(rel for rel in new_files & tree
                                                   if blob_entry(os.path.join(libdrm, rel))[0] != new_modes[rel]),
            'patch does not round-trip': [] if applied.returncode == 0 and round_trip else [os.path.basename(libdrm_patch)],
            'patch has unsupported deletion or rename hunks': [] if not unsupported else [os.path.basename(libdrm_patch)],
        }
        return {name: paths[:3] for name, paths in problems.items() if paths}

    def git_list(*args):
        return [rel for rel in subprocess.run(['git', 'ls-files', '-z', *args, '--', PATHS['libdrm']], cwd=ROOT, check=True,
                                              capture_output=True).stdout.decode().split('\0') if rel]

    worktree = libdrm_problems(ROOT, git_list('--cached', '--others', '--exclude-standard'))
    cached = git_list('--cached')
    with tempfile.TemporaryDirectory() as export:
        subprocess.run(['git', 'checkout-index', '-z', '--stdin', '--prefix=' + export + '/'], cwd=ROOT, check=True,
                       input='\0'.join(cached).encode(), capture_output=True)
        index = libdrm_problems(export, cached)
    rec('G8-libdrm-patch-tree', 'PASS' if not worktree and not index else 'FAIL',
        f"working tree={worktree or 'libdrm-2.4.134 plus the patch'} index={index or 'libdrm-2.4.134 plus the patch'}")
except Exception as e:
    rec('G8-libdrm-patch-tree', 'FAIL', repr(e))

MESA_SRC_NOT_COPIES = ('.complete', '__pycache__')
try:
    built = glob.glob(os.path.join(P['cross'], 'src', 'gallium', 'targets', 'dri', 'libgallium-*.so'))
    cmd_line = configparser.ConfigParser(interpolation=None)
    cmd_line.optionxform = str
    cmd_line.read(os.path.join(P['cross'], 'meson-private', 'cmd_line.txt'))
    configured = [f"-D{name}={value}" for name, value in cmd_line['options'].items()]
    options_match = sorted(configured) == sorted(open(P['mesa_opts']).read().splitlines())
    assembled = os.path.getmtime(os.path.join(P['mesa_src'], '.complete'))
    targets = json.load(open(os.path.join(P['cross'], 'meson-info', 'intro-targets.json')))
    unbuilt = sorted(os.path.relpath(f, P['cross']) for t in targets if t['build_by_default'] for f in t['filename']
                     if not os.path.exists(f) or os.path.getmtime(f) < assembled)
    base = open(os.path.join(P['mesa'], 'base-commit.txt')).read().strip()
    head = subprocess.run(['git', '-C', P['mesa_src'], 'rev-parse', 'HEAD'], check=True, capture_output=True, text=True).stdout.strip()
    overlay_tops = {'src', 'include', 'plumbing.patch', 'base-commit.txt', 'README.md', 'README.cn.md'}
    overlay_entries = subprocess.run(['git', 'ls-files', '-z', '--cached', '--others', '--exclude-standard'],
                                     cwd=P['mesa'], check=True, capture_output=True).stdout.decode().split('\0')
    unknown_tops = sorted({rel.split('/')[0] for rel in overlay_entries if rel and os.path.lexists(os.path.join(P['mesa'], rel))} - overlay_tops)
    overlay = {rel for rel in subprocess.run(['git', 'ls-files', '-z', '--cached', '--others', '--exclude-standard', '--', 'src', 'include'],
                                             cwd=P['mesa'], check=True, capture_output=True).stdout.decode().split('\0')
               if rel and os.path.lexists(os.path.join(P['mesa'], rel))}
    setup_sh = open(os.path.join(ROOT, 'build', 'recipes', 'dev-env', 'setup.sh')).read()
    excludes_as_setup = ' '.join(['git ls-files -z --others', *(f'--exclude={name}' for name in MESA_SRC_NOT_COPIES), '|']) in setup_sh
    copied = set(filter(None, subprocess.run(['git', '-C', P['mesa_src'], 'ls-files', '-z', '--others',
                                              *(f'--exclude={name}' for name in MESA_SRC_NOT_COPIES)],
                                             check=True, capture_output=True).stdout.decode().split('\0')))
    missing = sorted(overlay - copied)
    leftover = sorted(copied - overlay)
    stale = [rel for rel in sorted(overlay & copied)
             if not filecmp.cmp(os.path.join(P['mesa'], rel), os.path.join(P['mesa_src'], rel), shallow=False)
             or blob_entry(os.path.join(P['mesa'], rel))[0] != blob_entry(os.path.join(P['mesa_src'], rel))[0]]
    def patch_id(diff): return subprocess.run(['git', 'patch-id', '--verbatim'], input=diff, capture_output=True).stdout.split()[:1]
    applied_diff = subprocess.run(['git', '-C', P['mesa_src'], 'diff-index', '-p', '--src-prefix=a/', '--dst-prefix=b/', 'HEAD'],
                                  check=True, capture_output=True).stdout
    wanted_id = patch_id(open(os.path.join(P['mesa'], 'plumbing.patch'), 'rb').read())
    plumbed = bool(wanted_id) and patch_id(applied_diff) == wanted_id
    ok = options_match and built and not unbuilt and head == base and not unknown_tops and not stale and not missing and not leftover and plumbed and excludes_as_setup
    rec('G9-dev-env-mesa', 'PASS' if ok else 'FAIL',
        f"options as recipe={options_match} default targets missing or older than the source={unbuilt[:3]} base={head[:12]} (want {base[:12]}) unknown overlay entries={unknown_tops} "
        f"overlay copies stale={stale[:3]} missing={missing[:3]} left over={leftover[:3]} skip list as setup.sh={excludes_as_setup} "
        f"plumbing applied={plumbed} build output={os.path.relpath(built[0], ROOT) if built else 'MISSING'}")
except Exception as e:
    rec('G9-dev-env-mesa', 'FAIL', repr(e))

try:
    digest = os.path.join(P['env'], '.setup.sha256')
    recorded = [ln.split(None, 1) for ln in open(digest).read().splitlines()] if os.path.exists(digest) else []
    changed = sorted(rel for h, rel in recorded if not os.path.exists(os.path.join(ROOT, rel)) or sha256(os.path.join(ROOT, rel)) != h)
    rec('G10-dev-env-current', 'PASS' if recorded and not changed else 'FAIL',
        f"build/env/.setup.sha256 present={bool(recorded)} files changed since the last setup.sh run={changed}")
except Exception as e:
    rec('G10-dev-env-current', 'FAIL', repr(e))

try:
    if os.path.exists(P['manifest']):
        n = okc = 0
        for ln in open(P['manifest'], encoding='utf-8', errors='replace'):
            ln = ln.strip()
            if not ln or ln.startswith('#'): continue
            h, p = ln.split(None, 1); p = p.lstrip('*')
            fp = os.path.join(ROOT, p); n += 1
            if os.path.exists(fp) and sha256(fp) == h: okc += 1
        rec('E1-manifest-integrity', 'PASS' if n and n == okc else 'FAIL', f"{okc}/{n} sha256 match")
    else:
        rec('E1-manifest-integrity', 'SKIP', f"{PATHS['manifest']} not generated yet")
except Exception as e:
    rec('E1-manifest-integrity', 'FAIL', repr(e))

print('\n' + '='*68)
for v in ('FAIL', 'BLOCKED', 'SKIP', 'WARN'):
    k = [x for x in R if x[1] == v]
    if k: print(f"{v}: {len(k)} → " + ', '.join(x[0] for x in k))
print("PASS:", len([x for x in R if x[1] == 'PASS']))
fail = [x for x in R if x[1] == 'FAIL']
print("RESULT:", "ALL-GREEN" if not fail else "HAS-FAIL")
required = set(sys.argv[1:])
if required:
    passed = {x[0].split('-')[0] for x in R if x[1] == 'PASS'}
    sys.exit(0 if required <= passed else f"required gates not passing: {sorted(required - passed)}")
sys.exit(1 if fail else 0)
