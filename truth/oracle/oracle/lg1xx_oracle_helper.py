#!/usr/bin/env python3
"""lg1xx shader-oracle helper (LG1XX_SHADER_ORACLE=1) — out-of-process closed compiler.

The driver (refs/mesa-modern/.../lg1xx_oracle.c) spawns this script once per
uncached shader key, sends one request on stdin and reads one reply on stdout.
Running the closed LLVM 8.0.1 fork (libloong-gpucomp.so.1) in a separate process
keeps its LLVM universe out of the Mesa 26.3 address space and lets the driver
kill a hung backend (the fork is known to hang on phi loops in EmitToFile)
without taking the GL client down.

Protocol v1 (binary safe):
  in : b"LG1XX-ORACLE-REQ 1 stage=<VS|FS> key=<16hex> nfmts=<n> fmts=<hex,..> "
       b"nir=<bytes>\\n" + <bytes> raw serialized NIR
  out: b"LG1XX-ORACLE-OK ndw=<n> sha8=<8hex> source=<token>\\n" + n*4 raw bytes
       b"LG1XX-ORACLE-ERR msg=<token>\\n"

Backends (first match wins):
  1. LG1XX_SHADER_ORACLE_MAP=<file>   line based:  <stage> <key16|*> <ll|bin> <path>
       ll  -> compile that LLVM IR with the closed gpucomp *now* (real closed
              compilation; amdgpu_kernel CC + llvm.loonggpu.* intrinsics)
       bin -> read raw .text dwords (a previously captured/produced product)
  2. LG1XX_SHADER_ORACLE_STORE=<dir>  <dir>/<stage>_<key16>.bin then <dir>/<stage>.bin
  3. LG1XX_ORACLE_FAKE=ok:<bin>|err|hang   test hook for tools/isa/oracle/test_oracle

Evidence (always written, RUNBOOK requirement):
  $LG1XX_ORACLE_DIR/<stage>_<key16>/meta.txt    request + product provenance
  $LG1XX_ORACLE_DIR/<stage>_<key16>/request.nir serialized runtime NIR (canonical record)
  $LG1XX_ORACLE_DIR/<stage>_<key16>/shader.bin  injected dwords (on success)
  $LG1XX_ORACLE_DIR/<stage>_<key16>/shader.txt  hexdump + provenance (on success)
  $LG1XX_ORACLE_DIR/index.tsv                   append-only audit line

Offline self-test (no GPU, no /dev/dri):  python3 lg1xx_oracle_helper.py --selftest
"""

import binascii
import ctypes as C
import datetime
import hashlib
import os
import struct
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ISA = os.path.dirname(HERE)          # tools/isa
WORKSPACE = os.path.dirname(os.path.dirname(ISA))   # repo root

PROTO_VERSION = 1
REQ_MAGIC = b"LG1XX-ORACLE-REQ"
OK_MAGIC = b"LG1XX-ORACLE-OK"
ERR_MAGIC = b"LG1XX-ORACLE-ERR"
MAX_DWORDS = 256 * 1024

GPUCOMP_LIB = "/usr/lib/loongarch64-linux-gnu/libloong-gpucomp.so.1"


# --------------------------------------------------------------------------
# closed-source compiler (gpucomp) — LLVM IR -> LG1xx .text dwords
# --------------------------------------------------------------------------
_gpucomp = None


def gpucomp():
    """Lazy import of the existing LLVM-C bindings (tools/isa/gpucomp_drive.py)."""
    global _gpucomp
    if _gpucomp is None:
        if not os.path.exists(GPUCOMP_LIB):
            raise RuntimeError("gpucomp-missing:%s" % GPUCOMP_LIB)
        sys.path.insert(0, ISA)
        # gpucomp_drive prints init chatter on stdout; fd 1 is our protocol
        # channel, so silence the Python-level stdout while importing it.
        saved_stdout = sys.stdout
        sys.stdout = open(os.devnull, "w")
        try:
            import gpucomp_drive as G  # noqa: E402  (dlopens the closed lib)
        finally:
            sys.stdout.close()
            sys.stdout = saved_stdout
        _gpucomp = G
    return _gpucomp


def parse_elf_text(obj):
    """Return the .text section bytes of a gpucomp ELF64 object."""
    if obj[:4] != b"\x7fELF":
        raise RuntimeError("not-an-elf")
    e_shoff = struct.unpack("<Q", obj[0x28:0x30])[0]
    e_shentsize = struct.unpack("<H", obj[0x3A:0x3C])[0]
    e_shnum = struct.unpack("<H", obj[0x3C:0x3E])[0]
    e_shstrndx = struct.unpack("<H", obj[0x3E:0x40])[0]
    secs = []
    for i in range(e_shnum):
        off = e_shoff + i * e_shentsize
        name, _typ, _flags, _addr, shoff, size = struct.unpack("<IIQQQQ", obj[off:off + 40])
        secs.append((name, shoff, size))
    shstr = obj[secs[e_shstrndx][1]:secs[e_shstrndx][1] + secs[e_shstrndx][2]]
    for name, shoff, size in secs:
        end = shstr.find(b"\0", name)
        if shstr[name:end] == b".text":
            return obj[shoff:shoff + size]
    raise RuntimeError("no-.text-section")


def compile_ll(ir_text, name="oracle"):
    """Compile textual LLVM IR with the closed gpucomp -> .text bytes.

    Recipe identical to tools/isa/m2i/compile_gpucomp.py (validated there):
    ParseIRInContext -> GetTargetFromTriple("loonggpu") -> CreateTargetMachine
    -> TargetMachineEmitToFile(filetype=1, object) -> ELF .text.
    """
    G = gpucomp()
    lib = G.lib

    def f(name_, restype=C.c_void_p, *argtypes):
        fn = getattr(lib, "LoongGPUComp_LLVM" + name_, None)
        if fn is None:
            raise RuntimeError("missing-llvmc-symbol:%s" % name_)
        fn.restype = restype
        fn.argtypes = list(argtypes)
        return fn

    EmitToFile = f("TargetMachineEmitToFile", C.c_int, C.c_void_p, C.c_void_p,
                   C.c_char_p, C.c_int, C.POINTER(C.c_char_p))

    ctx = G.ContextCreate()
    buf = G.CreateMemoryBufferWithMemoryRangeCopy(ir_text.encode(), len(ir_text),
                                                  name.encode())
    mod = C.c_void_p()
    err = C.c_char_p()
    if G.ParseIRInContext(ctx, buf, C.byref(mod), C.byref(err)) != 0 or not mod.value:
        raise RuntimeError("parse-ir-failed:%s" % (err.value or b"?").decode(errors="replace"))
    tgt = C.c_void_p()
    e2 = C.c_char_p()
    if G.GetTargetFromTriple(b"loonggpu", C.byref(tgt), C.byref(e2)) != 0 or not tgt.value:
        raise RuntimeError("no-loonggpu-target")
    tm = G.CreateTargetMachine(tgt, b"loonggpu", b"", b"", 2, 0, 0)
    if not tm:
        raise RuntimeError("create-target-machine-failed")

    out_path = "/tmp/lg1xx_oracle_%d.o" % os.getpid()
    em = C.c_char_p()
    if EmitToFile(tm, mod, out_path.encode(), 1, C.byref(em)) != 0:
        raise RuntimeError("emit-failed:%s" % (em.value or b"?").decode(errors="replace"))
    with open(out_path, "rb") as fp:
        obj = fp.read()
    os.unlink(out_path)
    return parse_elf_text(obj)


# --------------------------------------------------------------------------
# helpers
# --------------------------------------------------------------------------
def fnv1a32(data):
    h = 2166136261
    for b in data:
        h ^= b
        h = (h * 16777619) & 0xFFFFFFFF
    return h


def sanitize(tok):
    return tok.replace(" ", "_").replace("\t", "_").replace("\n", "_")


def evidence_dir():
    return os.environ.get("LG1XX_ORACLE_DIR") or "/tmp/lg1xx-oracle"


def parse_tokens(line):
    out = {}
    parts = line.split(b" ")
    for p in parts[1:]:
        if b"=" in p:
            k, v = p.split(b"=", 1)
            out[k.decode()] = v.decode(errors="replace")
    return out


def load_map(path):
    """Parse the map file into {(stage, key|'*'): ('ll'|'bin', path)}."""
    table = {}
    with open(path, "r") as fp:
        for raw in fp:
            line = raw.split("#", 1)[0].strip()
            if not line:
                continue
            f = line.split()
            if len(f) != 4:
                raise RuntimeError("bad-map-line:%s" % sanitize(line))
            stage, key, kind, target = f
            if kind not in ("ll", "bin"):
                raise RuntimeError("bad-map-kind:%s" % kind)
            if not os.path.isabs(target):
                target = os.path.join(os.path.dirname(os.path.abspath(path)), target)
            table[(stage, key.lower())] = (kind, target)
    return table


def resolve(tokens, key, stage):
    """Return (kind, path, origin) for this request or raise RuntimeError."""
    fake = os.environ.get("LG1XX_ORACLE_FAKE")
    if fake:
        if fake.startswith("ok:"):
            return ("bin", fake[3:], "fake:ok")
        if fake == "hang":
            import time
            while True:
                time.sleep(3600)
        raise RuntimeError("fake-err")

    map_path = os.environ.get("LG1XX_SHADER_ORACLE_MAP")
    if map_path:
        table = load_map(map_path)
        for cand in ((stage, "%016x" % key), (stage, "*")):
            if cand in table:
                kind, target = table[cand]
                return (kind, target, "map:%s" % cand[1])

    store = os.environ.get("LG1XX_SHADER_ORACLE_STORE")
    if store:
        cands = [os.path.join(store, "%s_%016x.bin" % (stage, key)),
                 os.path.join(store, "%s.bin" % stage),
                 os.path.join(store, "%s.bin" % stage.lower())]
        for c in cands:
            if os.path.exists(c):
                return ("bin", c, "store:%s" % os.path.basename(c))

    raise RuntimeError("no-oracle-entry")


def write_evidence(stage, key, tokens, nir, product, sha8, origin, error=None):
    d = os.path.join(evidence_dir(), "%s_%016x" % (stage, key))
    try:
        os.makedirs(d, exist_ok=True)
        with open(os.path.join(d, "request.nir"), "wb") as fp:
            fp.write(nir)
        nir_sha = hashlib.sha256(nir).hexdigest() if nir else "-"
        lines = [
            "stage=%s" % stage,
            "key=%016x" % key,
            "protocol=%d" % PROTO_VERSION,
            "time=%s" % datetime.datetime.now().isoformat(timespec="seconds"),
            "nfmts=%s" % tokens.get("nfmts", "?"),
            "fmts=%s" % tokens.get("fmts", "?"),
            "nir_bytes=%d" % len(nir),
            "nir_sha256=%s" % nir_sha,
            "backend_origin=%s" % origin,
        ]
        if error:
            lines.append("error=%s" % error)
        if product is not None:
            with open(os.path.join(d, "shader.bin"), "wb") as fp:
                fp.write(product)
            lines += [
                "ndw=%d" % (len(product) // 4),
                "code_bytes=%d" % len(product),
                "sha8=%08x" % sha8,
                "sha256=%s" % hashlib.sha256(product).hexdigest(),
            ]
            with open(os.path.join(d, "shader.txt"), "w") as fp:
                fp.write("# lg1xx shader-oracle product\n")
                fp.write("\n".join(lines) + "\n\n")
                for i in range(0, len(product), 16):
                    chunk = product[i:i + 16]
                    fp.write("%04x  %s\n" % (i, " ".join("%02x" % b for b in chunk)))
        with open(os.path.join(d, "meta.txt"), "w") as fp:
            fp.write("\n".join(lines) + "\n")
        with open(os.path.join(evidence_dir(), "index.tsv"), "a") as fp:
            fp.write("%s\t%s\t%016x\t%s\t%s\t%s\t%s\n" % (
                datetime.datetime.now().isoformat(timespec="seconds"), stage, key,
                ("%08x" % sha8) if product is not None else "-", origin,
                nir_sha[:16], error or "ok"))
    except OSError:
        pass   # evidence is best-effort; never fail the request because of it


# --------------------------------------------------------------------------
# request handling
# --------------------------------------------------------------------------
def handle(header, nir):
    tokens = parse_tokens(header)
    stage = tokens.get("stage", "?")
    try:
        key = int(tokens.get("key", "0"), 16)
    except ValueError:
        return ERR_MAGIC + b" msg=bad-key\n"

    try:
        kind, path, origin = resolve(tokens, key, stage)
        if kind == "bin":
            with open(path, "rb") as fp:
                product = fp.read()
        else:
            with open(path, "r") as fp:
                product = compile_ll(fp.read(), os.path.basename(path))
        if len(product) == 0:
            raise RuntimeError("empty-product")
        if len(product) % 4:
            raise RuntimeError("not-dword-aligned")
        if len(product) // 4 > MAX_DWORDS:
            raise RuntimeError("too-large")
    except Exception as exc:   # noqa: BLE001 - any backend failure -> clean ERR
        msg = sanitize("%s:%s" % (type(exc).__name__, exc))[:200]
        write_evidence(stage, key, tokens, nir, None, 0, "error", error=msg)
        return ERR_MAGIC + (" msg=%s\n" % msg).encode()

    sha8 = fnv1a32(product)
    write_evidence(stage, key, tokens, nir, product, sha8, origin)
    out = OK_MAGIC + (" ndw=%d sha8=%08x source=%s\n" % (
        len(product) // 4, sha8, sanitize(origin))).encode()
    return out + product


def read_request(stream):
    header = b""
    while not header.endswith(b"\n"):
        c = stream.read(1)
        if not c:
            return None, b""
        header += c
        if len(header) > 4096:
            raise RuntimeError("header-too-long")
    tokens = parse_tokens(header.strip())
    try:
        nir_size = int(tokens.get("nir", "0"))
    except ValueError:
        nir_size = 0
    nir = b""
    while len(nir) < nir_size:
        chunk = stream.read(nir_size - len(nir))
        if not chunk:
            break
        nir += chunk
    return header.strip(), nir


def serve():
    stdin = sys.stdin.buffer
    stdout = sys.stdout.buffer
    try:
        header, nir = read_request(stdin)
        if header is None:
            return 0
        if not header.startswith(REQ_MAGIC):
            stdout.write(ERR_MAGIC + b" msg=bad-magic\n")
            stdout.flush()
            return 1
        stdout.write(handle(header, nir))
        try:
            stdout.flush()
        except BrokenPipeError:
            os._exit(0)   # driver aborted / killed us; nothing to report
        return 0
    except Exception as exc:   # noqa: BLE001
        try:
            stdout.write(ERR_MAGIC + (" msg=%s\n" % sanitize(str(exc))[:200]).encode())
            stdout.flush()
        except BrokenPipeError:
            os._exit(0)
        return 1


# --------------------------------------------------------------------------
# offline self-test (zero GPU)
# --------------------------------------------------------------------------
def _run_request(env, header, nir=b""):
    e = dict(os.environ)
    e.update(env)
    p = subprocess.run([sys.executable, os.path.abspath(__file__)],
                       input=header + nir, stdout=subprocess.PIPE,
                       stderr=subprocess.PIPE, env=e, timeout=180)
    return p


def selftest():
    fails = []
    print("== lg1xx oracle helper selftest ==")

    # 1. gpucomp backend: compile the m2i IR corpus and byte-compare with the
    #    recorded gpucomp products (tools/isa/m2i/out/gpucomp/*.text).
    m2i_ir = os.path.join(ISA, "m2i", "ir")
    m2i_out = os.path.join(ISA, "m2i", "out", "gpucomp")
    names = sorted(n for n in os.listdir(m2i_ir) if n.endswith(".ll"))
    for n in names:
        base = n[:-3]
        with open(os.path.join(m2i_ir, n)) as fp:
            text = fp.read()
        try:
            got = compile_ll(text, base)
        except Exception as exc:   # noqa: BLE001
            fails.append("compile %s: %s" % (base, exc))
            print("  [FAIL] %-16s compile error: %s" % (base, exc))
            continue
        ref_path = os.path.join(m2i_out, base + ".text")
        if os.path.exists(ref_path):
            ref = b"".join(struct.pack("<I", int(x, 16))
                           for x in open(ref_path).read().split())
            same = (got == ref)
            print("  [%s] %-16s %3d dw %s" % ("ok" if same else "FAIL", base,
                                              len(got) // 4,
                                              "== out/gpucomp/%s.text" % base))
            if not same:
                fails.append("bytes %s" % base)
        else:
            print("  [ok] %-16s %3d dw (no reference)" % (base, len(got) // 4))

    # 2. store backend through the real protocol: closed_golden/{vs,fs}.bin
    golden = os.path.join(ISA, "m2b", "closed_golden")
    for stage, fname, want_sha in (("VS", "vs.bin", 0xEDB098F1),
                                   ("FS", "fs.bin", 0xA401B4E3)):
        path = os.path.join(golden, fname)
        if not os.path.exists(path):
            print("  [skip] %s missing" % path)
            continue
        data = open(path, "rb").read()
        key = 0x1122334455667788
        hdr = ("LG1XX-ORACLE-REQ %d stage=%s key=%016x nfmts=3 fmts=56,43,43 nir=4\n"
               % (PROTO_VERSION, stage, key)).encode()
        p = _run_request({"LG1XX_ORACLE_DIR": "/tmp/lg1xx-oracle-selftest",
                          "LG1XX_SHADER_ORACLE_STORE": golden,
                          "LG1XX_ORACLE_FAKE": ""},
                         hdr, b"NIR!")
        head, _, payload = p.stdout.partition(b"\n")
        ok = (head.startswith(OK_MAGIC) and payload == data)
        sha_ok = (b"sha8=%08x" % want_sha) in head
        print("  [%s] store %-6s %d dw sha8=%s (want %08x) bytes-eq=%s"
              % ("ok" if ok and sha_ok else "FAIL", stage, len(data) // 4,
                 head.split(b"sha8=")[-1][:8].decode(errors="replace")
                 if b"sha8=" in head else "?",
                 want_sha, payload == data))
        if not (ok and sha_ok):
            fails.append("store %s" % stage)

    # 3. map backend with an .ll entry (real closed compilation end-to-end).
    with open("/tmp/lg1xx-oracle-map.txt", "w") as fp:
        fp.write("VS * ll %s\n" % os.path.join(m2i_ir, "vs_vertexid.ll"))
    hdr = ("LG1XX-ORACLE-REQ %d stage=VS key=%016x nfmts=0 fmts= nir=0\n"
           % (PROTO_VERSION, 0xCAFEBABE)).encode()
    p = _run_request({"LG1XX_SHADER_ORACLE_MAP": "/tmp/lg1xx-oracle-map.txt",
                      "LG1XX_SHADER_ORACLE_STORE": "",
                      "LG1XX_ORACLE_FAKE": ""}, hdr)
    head = p.stdout.split(b"\n", 1)[0]
    ok = head.startswith(OK_MAGIC) and b"ndw=" in head
    print("  [%s] map .ll     -> %s" % ("ok" if ok else "FAIL",
                                        head.decode(errors="replace")))
    if not ok:
        fails.append("map-ll")

    # 4. missing entry -> ORACLE-ERR (driver then falls back to ACO).
    p = _run_request({"LG1XX_SHADER_ORACLE_MAP": "", "LG1XX_SHADER_ORACLE_STORE": "",
                      "LG1XX_ORACLE_FAKE": ""}, hdr)
    head = p.stdout.split(b"\n", 1)[0]
    ok = head.startswith(ERR_MAGIC) and b"no-oracle-entry" in head
    print("  [%s] no entry    -> %s" % ("ok" if ok else "FAIL",
                                        head.decode(errors="replace")))
    if not ok:
        fails.append("err-path")

    print("== %s (%d failures) ==" % ("PASS" if not fails else "FAIL", len(fails)))
    for f in fails:
        print("   -", f)
    return 1 if fails else 0


def main():
    if len(sys.argv) > 1 and sys.argv[1] == "--selftest":
        return selftest()
    if len(sys.argv) > 1 and sys.argv[1] in ("-h", "--help"):
        print(__doc__)
        return 0
    return serve()


if __name__ == "__main__":
    sys.exit(main())
