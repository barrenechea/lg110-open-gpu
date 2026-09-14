#!/usr/bin/env python3
"""store_ingest.py — 闭源 in-vivo 捕获 -> LG1XX shader-oracle golden store。

目标（混合栈诊断模式 · oracle store 自动化）：
  若干捕获目录 / 提取器输出 -> 提取 VS/FS 纯代码区 -> 按「stage + src_formats +
  源码 FNV」建捕获键写入 tools/isa/oracle/store/ -> 产出 store_manifest.json
  （键 / 长度 / sha256 / 来源捕获 / 可信度标记）。

产物布局（`--store` 根，默认 tools/isa/oracle/store）：
  <slug>/<STAGE>.bin               通配产物（仅在同源同 stage 内容唯一时写，见 --wildcard）
  <slug>/<STAGE>_cap<capkey16>.bin 捕获键级产物（文件名含 cap，**不会被 oracle 命中**）
  <slug>/<STAGE>_<oracle16>.bin    运行时 oracle 键级产物（命中 LG1XX_SHADER_ORACLE_STORE）
  _unusable/<slug>/<STAGE>_<name>.bin  无 s_endpgm / 空 / 非 4B 对齐的原始字节（留证）
  store_manifest.json              全量清单（含来源、可信度、flags、oracle_hit）

输入来源（位置参数，自动判别）：
  * 捕获目录（含 capture.log / ib_*.bin）  -> 调 extract_golden.py 提取（容错）
  * 提取器输出目录或 index.json             -> 直接消费（容错旧/新 schema）
  * --golden VS:<path> / FS:<path>          -> 手工/权威 golden（如 m2b/closed_golden）

容错（另一代理正在修 extract_golden.py：选错快照 / 未裁 s_endpgm）：
  * 提取器 rc!=0 / 无 index.json / BO=0  -> 记 source status=EXTRACT_FAILED，不静默；
  * 逐条独立复核：重算长度 / sha256 / 首 s_endpgm / 裁剪，与提取器声明不一致 -> flags；
  * 可信度：TRUSTED > RECOVERED > SUSPECT > UNUSABLE（见 classify()）。

oracle 键命中方式：
  key = FNV-1a64("LG1XX-ORACLE\\0" || stage || u32(nfmts) || u32(fmts[]) || RAW NIR blob)
  （与 lg1xx_oracle.c:lg1xx_oracle_key() 逐字节一致，已用 test_oracle.c 的
   VS-NIR-BLOB -> 118051ed0f1f81a9 / FS-NIR-BLOB -> 1d0e13a584719c49 核对）。
  捕获端没有运行时 NIR，故默认只能写 <STAGE>.bin（通配命中）或 <STAGE>_cap*.bin
  （留痕，不命中）。要用键级命中：用 --nir-map 提供「我方栈 LG1XX_DUMP_NIR 的 NIR +
  stage + fmts + 源码 FNV」，本工具按 driver 算法算出 key 并写 <STAGE>_<key16>.bin。

用法：
  python3 store_ingest.py <capdir|index.json> [...] --store tools/isa/oracle/store
  python3 store_ingest.py --extract-json tools/isa/fuzz_diff/golden/captured/index.json \
          --nir-map nir_map.txt --wildcard consensus
"""
from __future__ import annotations

import argparse
import datetime
import glob
import hashlib
import json
import os
import re
import shutil
import struct
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ISA = os.path.dirname(HERE)                       # tools/isa
REPO = os.path.dirname(os.path.dirname(ISA))      # repo root
FUZZ = os.path.join(ISA, "fuzz_diff")
CAPTURE = os.path.join(FUZZ, "capture")
EXTRACTOR = os.path.join(CAPTURE, "extract_golden.py")

ENDPGM = 0xE0000001
MAX_DWORDS = 256 * 1024        # helper MAX_DWORDS
FNV64_BASIS = 14695981039346656037
FNV64_PRIME = 1099511628211
MASK64 = (1 << 64) - 1
FNV32_BASIS = 2166136261
FNV32_PRIME = 16777619
MASK32 = (1 << 32) - 1

# 优先级：数字越大越可信
RANK = {"TRUSTED": 3, "RECOVERED": 2, "SUSPECT": 1, "UNUSABLE": 0}


# --------------------------------------------------------------------------
# hashing（与 lg1xx_oracle.c 完全一致）
# --------------------------------------------------------------------------
def fnv1a64(data: bytes, h: int = FNV64_BASIS) -> int:
    for b in data:
        h = ((h ^ b) * FNV64_PRIME) & MASK64
    return h


def fnv1a32(data: bytes, h: int = FNV32_BASIS) -> int:
    for b in data:
        h = ((h ^ b) * FNV32_PRIME) & MASK32
    return h


def oracle_key(stage: str, fmts: list[int], nir: bytes) -> int:
    """lg1xx_oracle.c:lg1xx_oracle_key() 的逐字节 Python 版。"""
    h = FNV64_BASIS
    h = fnv1a64(b"LG1XX-ORACLE\x00", h)
    h = fnv1a64(stage.encode(), h)
    h = fnv1a64(struct.pack("<I", len(fmts)), h)
    for f in fmts:
        h = fnv1a64(struct.pack("<I", f & 0xFFFFFFFF), h)
    if nir:
        h = fnv1a64(nir, h)
    return h


def sha8(dw_bytes: bytes) -> int:
    return fnv1a32(dw_bytes)


def sha256_hex(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def parse_fmt_csv(s: str) -> list[int]:
    s = (s or "").strip()
    if not s or s in ("-", "0"):
        return []
    out = []
    for tok in re.split(r"[,\s]+", s):
        if not tok:
            continue
        out.append(int(tok, 16) if tok.lower().startswith("0x") else int(tok, 16))
    return out


# --------------------------------------------------------------------------
# 来源发现与提取
# --------------------------------------------------------------------------
def slugify(s: str) -> str:
    s = re.sub(r"[^0-9A-Za-z_.-]+", "_", s.strip())
    return s.strip("_") or "src"


def _load_json(path: str) -> dict:
    with open(path, "r", errors="replace") as fp:
        return json.load(fp)


def _find_index_in(dirpath: str) -> str | None:
    cand = os.path.join(dirpath, "index.json")
    return cand if os.path.exists(cand) else None


def run_extractor(capdir: str, outdir: str, timeout: int = 300) -> dict:
    """调用 extract_golden.py；返回 {ok, rc, outdir, stdout, index, error}。

    容错：脚本报错 / 超时 / 无 index.json 都返回 ok=False，绝不抛出。
    """
    os.makedirs(outdir, exist_ok=True)
    rec = {"ok": False, "rc": None, "outdir": outdir, "stdout": "", "error": None}
    if not os.path.exists(EXTRACTOR):
        rec["error"] = "extractor-missing:%s" % EXTRACTOR
        return rec
    try:
        p = subprocess.run([sys.executable, EXTRACTOR, capdir, "--out", outdir],
                           stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                           timeout=timeout, cwd=CAPTURE)
        rec["rc"] = p.returncode
        rec["stdout"] = p.stdout.decode(errors="replace")[-4000:]
    except subprocess.TimeoutExpired:
        rec["error"] = "extractor-timeout"
        return rec
    except OSError as exc:
        rec["error"] = "extractor-spawn:%s" % exc
        return rec
    idx = _find_index_in(outdir)
    if idx is None:
        rec["error"] = rec["error"] or "no-index.json (rc=%s)" % rec["rc"]
        return rec
    try:
        rec["index"] = _load_json(idx)
        rec["ok"] = True
    except (OSError, ValueError) as exc:
        rec["error"] = "bad-index.json:%s" % exc
    return rec


def resolve_bin(rel_or_abs: str, index_path: str, index: dict) -> str | None:
    """把提取器给的 bin 路径解析到本工作区真实文件（容错相对/绝对/不同根）。"""
    if not rel_or_abs:
        return None
    cands = []
    if os.path.isabs(rel_or_abs):
        cands.append(rel_or_abs)
    else:
        cands += [os.path.join(FUZZ, rel_or_abs),
                  os.path.join(REPO, rel_or_abs),
                  os.path.join(os.path.dirname(index_path), rel_or_abs),
                  os.path.join(os.path.dirname(index_path), os.path.basename(rel_or_abs)),
                  os.path.join(os.path.dirname(index_path), "unusable",
                               os.path.basename(rel_or_abs))]
    capdir = index.get("capdir") or ""
    if capdir:
        cands.append(os.path.join(capdir, os.path.basename(rel_or_abs)))
        cands.append(os.path.join(capdir, "unusable", os.path.basename(rel_or_abs)))
    for c in cands:
        if c and os.path.exists(c):
            return os.path.abspath(c)
    return None


def parse_draws(capdir: str) -> list[dict]:
    """扫 ib_*.bin 抽 DRAW(op=0x89) 的 slot69/70/71/93/94/95（自足，不依赖提取器）。"""
    draws = []
    pats = [os.path.join(capdir, "ib_*.bin"), os.path.join(capdir, "*", "ib_*.bin")]
    for p in sorted(f for pat in pats for f in glob.glob(pat)):
        try:
            data = open(p, "rb").read()
        except OSError:
            continue
        if len(data) < 8:
            continue
        dw = list(struct.unpack("<%dI" % (len(data) // 4), data))
        i = 0
        while i < len(dw):
            w = dw[i]
            op = w & 0xFF
            n = (w >> 16) & 0xFFFF
            if op == 0x89 and 0 < n < 0x1000 and i + 1 + n <= len(dw):
                pl = dw[i + 1:i + 1 + n]

                def slot(k):
                    return pl[k + 1] if k + 1 < len(pl) else 0
                draws.append({"file": os.path.basename(p), "dw_idx": i,
                              "slot69": slot(69),
                              "vs_va": slot(70) | (slot(71) << 32),
                              "slot93": slot(93),
                              "fs_va": slot(94) | (slot(95) << 32)})
                i += 1 + n
            else:
                i += 1
    return draws


def parse_client_log(path: str) -> list[dict]:
    out = []
    if not path or not os.path.exists(path):
        return out
    for line in open(path, errors="replace"):
        m = re.match(r"SHADER idx=(\d+) name=(\S+) stage=(\S+) vs=([0-9a-f]+) "
                     r"fs=([0-9a-f]+) fmt=(\S+) status=(\S+)", line)
        if m:
            out.append({"idx": int(m.group(1)), "name": m.group(2),
                        "stage": m.group(3), "vs_fnv": m.group(4),
                        "fs_fnv": m.group(5), "fmt": m.group(6),
                        "status": m.group(7)})
    return out


# --------------------------------------------------------------------------
# 单条产物的独立复核
# --------------------------------------------------------------------------
def classify(raw: bytes, rec: dict, ex_entry: dict) -> tuple[str, list[str], dict]:
    """独立复核一条提取结果 -> (confidence, flags, facts)。"""
    flags: list[str] = []
    facts: dict = {}
    if not raw:
        return "UNUSABLE", ["empty"], facts
    if len(raw) % 4:
        flags.append("not-dword-aligned")
    dw = list(struct.unpack("<%dI" % (len(raw) // 4), raw))
    facts["raw_dwords"] = len(dw)
    facts["alloc_dwords"] = (ex_entry.get("slot_dwords")
                             or (ex_entry.get("bytes", 0) // 4) or len(dw))
    endpgm_idx = next((i for i, w in enumerate(dw) if w == ENDPGM), -1)
    facts["endpgm_offset"] = endpgm_idx
    facts["endpgm_at_last"] = (endpgm_idx == len(dw) - 1)
    if endpgm_idx < 0:
        flags.append("no-s_endpgm")
        facts["code_dwords"] = len(dw)
        facts["trailing_dwords"] = 0
        return "UNUSABLE", flags, facts
    code = dw[:endpgm_idx + 1]
    facts["code_dwords"] = len(code)
    facts["trailing_dwords"] = len(dw) - len(code)
    if facts["trailing_dwords"] > 0:
        flags.append("trailing-after-endpgm(clipped)")
    # 与提取器声明交叉核对
    if ex_entry.get("status") not in (None, "OK"):
        flags.append("extractor-status=%s" % ex_entry.get("status"))
    if ex_entry.get("endpgm_ok") is False:
        flags.append("extractor-endpgm_ok=false")
    if ex_entry.get("va_reused"):
        flags.append("va-reused")
    if ex_entry.get("length_match") is False:
        flags.append("extractor-length_match=false")
    declared = ex_entry.get("dwords")
    if declared is not None and declared != facts["code_dwords"]:
        flags.append("declared-dwords=%s!=code-dwords=%d"
                     % (declared, facts["code_dwords"]))
    if facts["code_dwords"] > MAX_DWORDS:
        flags.append("too-large")
        return "UNUSABLE", flags, facts
    if facts["endpgm_at_last"] and not any(
            f.startswith(("va-reused", "extractor-status", "no-", "not-", "too-"))
            for f in flags):
        return "TRUSTED", flags, facts
    if "va-reused" in flags:
        return "SUSPECT", flags, facts
    if facts["trailing_dwords"] == 0 and ex_entry.get("endpgm_ok") is not False:
        return "TRUSTED", flags, facts
    # 我们裁出了 s_endpgm（提取器没裁 / 声明不一致）-> 可恢复但非权威
    if any(f.startswith(("extractor-status", "declared-dwords", "extractor-length_match"))
           for f in flags):
        return "SUSPECT", flags, facts
    return "RECOVERED", flags, facts


def code_bytes(raw: bytes, endpgm_idx: int) -> bytes:
    if endpgm_idx < 0:
        return raw
    return raw[:(endpgm_idx + 1) * 4]


# --------------------------------------------------------------------------
# 来源装配
# --------------------------------------------------------------------------
def load_extract_index(index_path: str, source_id: str, source_kind: str,
                       backend: str, extra: dict) -> tuple[list[dict], dict]:
    """把一个 index.json 摊平成候选条目（每 stage 一条）。"""
    index = _load_json(index_path)
    pairs = index.get("pairs") or []
    entries = []
    for rec in pairs:
        name = rec.get("name") or ("draw%03d" % rec.get("idx", 0))
        fmt_s = rec.get("fmt", "-")
        for tag, stage in (("vs", "VS"), ("fs", "FS")):
            e = rec.get(tag)
            if not isinstance(e, dict):
                continue
            src_fnv = rec.get("vs_source_fnv" if tag == "vs" else "fs_source_fnv", "-")
            bin_rel = e.get("bin")
            bin_path = resolve_bin(bin_rel, index_path, index)
            entries.append({
                "source": source_id, "source_kind": source_kind, "backend": backend,
                "capdir": index.get("capdir"), "index_json": index_path,
                "name": name, "program_stage": rec.get("stage", "?"),
                "stage": stage, "fmt": fmt_s, "src_fnv": src_fnv,
                "ex_entry": e, "bin_path": bin_path, "bin_rel": bin_rel,
                "draw": rec.get("draw"),
            })
    src = {"id": source_id, "kind": source_kind, "path": index_path,
           "backend": backend, "capdir": index.get("capdir"),
           "status": "OK",
           "n_pairs": len(pairs), "n_candidates": len(entries),
           "n_warnings": len(index.get("warnings") or []),
           "va_reuse": index.get("va_reuse")}
    src.update(extra)
    return entries, src


def find_preexisting_index(capdir: str, candidates: list[str]) -> str | None:
    """在既有提取输出里找 capdir 匹配的 index.json（快照缺失时复用他处产物）。"""
    base = os.path.basename(os.path.normpath(capdir))
    for c in candidates:
        if not c or not os.path.exists(c):
            continue
        try:
            idx = _load_json(c)
        except (OSError, ValueError):
            continue
        cd = idx.get("capdir") or ""
        if cd and (base in cd or os.path.basename(cd) == base or
                   os.path.normpath(cd) == os.path.normpath(capdir)):
            return c
    return None


# --------------------------------------------------------------------------
# 主流程
# --------------------------------------------------------------------------
def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("sources", nargs="*", help="捕获目录 / 提取输出目录 / index.json")
    ap.add_argument("--store", default=os.path.join(HERE, "store"))
    ap.add_argument("--manifest", default=None,
                    help="默认 <store>/store_manifest.json")
    ap.add_argument("--extract-json", action="append", default=[],
                    help="既有提取器输出 index.json（可重复）；capture 提取失败时按 capdir 匹配复用")
    ap.add_argument("--golden", action="append", default=[],
                    help="手工 golden：VS:<path>[:<fmts_csv>] / FS:<path>[:<fmts_csv>]（可重复）")
    ap.add_argument("--run-extractor", dest="run_extractor", action="store_true",
                    default=True)
    ap.add_argument("--no-run-extractor", dest="run_extractor", action="store_false")
    ap.add_argument("--scratch", default=None,
                    help="提取器临时输出根（默认 <store>/_extract）")
    ap.add_argument("--wildcard", choices=["off", "consensus", "best"], default="consensus",
                    help="是否写 <STAGE>.bin：consensus=同源同 stage 内容唯一才写（默认）；"
                         "best=总写最优；off=不写")
    ap.add_argument("--nir-map", action="append", default=[],
                    help="运行时键绑定文件：<stage> <fmts_csv|-> <src_fnv|*> <nir_path>")
    ap.add_argument("--bind", action="append", default=[],
                    help="显式键绑定 capkey16=oracle16（或 name:stage=oracle16）")
    ap.add_argument("--quiet", action="store_true")
    ap.add_argument("--selftest", action="store_true",
                    help="只校验 oracle 键算法（对 test_oracle.c 的已知值）后退出")
    args = ap.parse_args()

    if args.selftest:
        cases = [("VS", [0x38, 0x2b, 0x2b], b"VS-NIR-BLOB", 0x118051ED0F1F81A9),
                 ("FS", [0x38, 0x2b, 0x2b], b"FS-NIR-BLOB", 0x1D0E13A584719C49)]
        fails = 0
        print("== store_ingest oracle-key selftest ==")
        for stage, fmts, blob, want in cases:
            got = oracle_key(stage, fmts, blob)
            ok = got == want
            fails += (not ok)
            print("  [%s] %s key=%016x want=%016x" % ("ok" if ok else "FAIL",
                                                      stage, got, want))
        print("== %s ==" % ("PASS" if not fails else "FAIL"))
        return 1 if fails else 0

    store = os.path.abspath(args.store)
    manifest_path = os.path.abspath(args.manifest or os.path.join(store, "store_manifest.json"))
    scratch = os.path.abspath(args.scratch or os.path.join(store, "_extract"))
    os.makedirs(store, exist_ok=True)

    # ---- 1. 收集来源 -------------------------------------------------
    sources_meta: list[dict] = []
    candidates: list[dict] = []          # 未复核的候选
    used_ids: set[str] = set()

    def new_id(base: str) -> str:
        sid = slugify(base)
        k = 2
        while sid in used_ids:
            sid = "%s_%d" % (slugify(base), k)
            k += 1
        used_ids.add(sid)
        return sid

    for src in args.sources:
        p = os.path.abspath(src)
        if os.path.isfile(p) and p.endswith(".json"):
            sid = new_id(os.path.basename(os.path.dirname(p)) or "extract")
            ents, meta = load_extract_index(p, sid, "extractor-output", "given-json", {})
            candidates += ents
            sources_meta.append(meta)
        elif os.path.isdir(p) and _find_index_in(p):
            sid = new_id(os.path.basename(os.path.normpath(p)))
            ents, meta = load_extract_index(_find_index_in(p), sid,
                                            "extractor-output", "dir-index", {})
            candidates += ents
            sources_meta.append(meta)
        elif os.path.isdir(p):
            sid = new_id(os.path.basename(os.path.normpath(p)))
            meta = {"id": sid, "kind": "capture", "path": p, "backend": "extract_golden.py",
                    "capdir": p, "status": "unknown", "n_candidates": 0}
            outdir = os.path.join(scratch, sid)
            if args.run_extractor:
                r = run_extractor(p, outdir)
                meta["extractor_rc"] = r["rc"]
                meta["extractor_stdout_tail"] = r["stdout"][-1200:]
                if r["ok"]:
                    ents, m2 = load_extract_index(_find_index_in(outdir), sid,
                                                  "capture", "extract_golden.py", {})
                    meta["status"] = "EXTRACT_OK" if ents else "EXTRACT_EMPTY"
                    meta["n_candidates"] = len(ents)
                    candidates += ents
                else:
                    meta["status"] = "EXTRACT_FAILED"
                    meta["error"] = r["error"]
            else:
                meta["status"] = "EXTRACT_SKIPPED"
            if meta["status"] in ("EXTRACT_FAILED", "EXTRACT_EMPTY", "EXTRACT_SKIPPED"):
                reuse = find_preexisting_index(p, args.extract_json)
                if reuse:
                    ents, m2 = load_extract_index(reuse, sid, "preexisting-extract",
                                                  "reused-index", {"capdir": p})
                    meta["status"] = "REUSED_PREEXISTING"
                    meta["reused_index"] = reuse
                    meta["n_candidates"] = len(ents)
                    candidates += ents
            sources_meta.append(meta)
        else:
            sources_meta.append({"id": new_id(os.path.basename(p) or "missing"),
                                 "kind": "missing", "path": p, "status": "NOT_FOUND",
                                 "n_candidates": 0})

    # 显式给定的既有提取输出（未与 capture 关联也照收）
    for j in args.extract_json:
        if not os.path.exists(j):
            sources_meta.append({"id": new_id("missing-json"), "kind": "extractor-output",
                                 "path": j, "status": "NOT_FOUND", "n_candidates": 0})
            continue
        # 若已被某个 capture 复用则跳过，避免重复
        if any(os.path.abspath(m.get("reused_index") or "") == os.path.abspath(j)
               for m in sources_meta):
            continue
        sid = new_id(os.path.basename(os.path.dirname(os.path.abspath(j))) or "extract")
        ents, meta = load_extract_index(os.path.abspath(j), sid, "extractor-output",
                                        "given-json", {})
        candidates += ents
        sources_meta.append(meta)

    # 手工 golden：同一目录下的 VS/FS 归到同一个 flavor 目录
    golden_slug: dict[str, str] = {}
    for g in args.golden:
        if ":" not in g:
            print("[ingest] WARNING: --golden 需要 STAGE:PATH，忽略 %r" % g, file=sys.stderr)
            continue
        stage, path = g.split(":", 1)
        stage = stage.upper()
        gfmt = "-"
        if stage not in ("VS", "FS"):
            print("[ingest] WARNING: --golden stage 必须是 VS/FS，忽略 %r" % g, file=sys.stderr)
            continue
        # 可选第三段：<path>:<fmts_csv>（fmts 用于 oracle 键计算 / nir-map 匹配）
        if re.search(r"\.bin:", path) or (":" in path and not os.path.exists(path)):
            cand_path, _, cand_fmt = path.rpartition(":")
            if cand_path and re.fullmatch(r"[0-9a-fA-Fx,\s]+", cand_fmt or ""):
                path, gfmt = cand_path, cand_fmt
        path = os.path.abspath(path)
        gdir = os.path.dirname(path)
        if gdir not in golden_slug:
            golden_slug[gdir] = new_id("golden-%s" % os.path.basename(gdir))
        sid = golden_slug[gdir]
        e = {"source": sid, "source_kind": "manual-golden", "backend": "file",
             "capdir": None, "index_json": None, "name": os.path.basename(path),
             "program_stage": "?", "stage": stage, "fmt": gfmt, "src_fnv": "-",
             "ex_entry": {"status": "OK", "endpgm_ok": True, "dwords": None},
             "bin_path": path, "bin_rel": path, "draw": None}
        candidates.append(e)
        sources_meta.append({"id": sid, "kind": "manual-golden", "path": path,
                             "backend": "file", "status": "OK" if os.path.exists(path)
                             else "NOT_FOUND", "n_candidates": 1})

    # ---- 2. 逐条独立复核 ---------------------------------------------
    entries: list[dict] = []
    for c in candidates:
        raw = b""
        read_err = None
        if c["bin_path"] and os.path.exists(c["bin_path"]):
            try:
                raw = open(c["bin_path"], "rb").read()
            except OSError as exc:
                read_err = str(exc)
        else:
            read_err = "bin-missing:%s" % (c["bin_rel"] or "?")
        ex = c["ex_entry"]
        conf, flags, facts = classify(raw, c, ex)
        if read_err:
            flags.append(read_err)
            conf = "UNUSABLE"
            facts = {}
        endpgm_idx = facts.get("endpgm_offset", -1)
        canon = code_bytes(raw, endpgm_idx) if not read_err else b""
        fmt_list = parse_fmt_csv(c["fmt"])
        cap_key = "%s|fmt=%s|src_fnv=%s" % (c["stage"], c["fmt"], c["src_fnv"])
        e = {
            "id": "%s/%s/%s" % (c["source"], c["stage"], c["name"]),
            "source": c["source"], "source_kind": c["source_kind"],
            "backend": c["backend"], "capture_dir": c["capdir"],
            "index_json": c["index_json"], "name": c["name"],
            "program_stage": c["program_stage"], "stage": c["stage"],
            "fmt": fmt_list, "fmt_raw": c["fmt"], "src_fnv": c["src_fnv"],
            "capture_key": cap_key,
            "capture_key16": "%016x" % fnv1a64(cap_key.encode()),
            "source_bin": c["bin_rel"],
            "source_bin_resolved": c["bin_path"],
            "alloc_dwords": facts.get("alloc_dwords"),
            "code_dwords": facts.get("code_dwords"),
            "raw_dwords": facts.get("raw_dwords"),
            "bytes": len(canon),
            "sha256": sha256_hex(canon) if canon else None,
            "sha8": ("%08x" % sha8(canon)) if canon else None,
            "endpgm_offset": endpgm_idx,
            "endpgm_at_last": facts.get("endpgm_at_last"),
            "trailing_dwords": facts.get("trailing_dwords"),
            "extractor_status": ex.get("status"),
            "extractor_endpgm_ok": ex.get("endpgm_ok"),
            "extractor_dwords": ex.get("dwords"),
            "va_reused": bool(ex.get("va_reused")),
            "confidence": conf,
            "flags": flags,
            "oracle_key": None,
            "oracle_key_source": None,
            "store_files": {},
            "oracle_hit": "none",
        }
        entries.append(e)

    # ---- 3. 跨条目可疑检测（重复 / 键冲突） ---------------------------
    by_sha: dict[str, list[dict]] = {}
    by_capkey: dict[str, list[dict]] = {}
    by_okey: dict[str, list[dict]] = {}
    for e in entries:
        if e["sha256"]:
            by_sha.setdefault(e["sha256"], []).append(e)
        by_capkey.setdefault(e["capture_key16"], []).append(e)
    for sha, group in by_sha.items():
        ident = {(g["stage"], g["src_fnv"]) for g in group}
        if len(group) > 1 and len(ident) > 1:
            for g in group:
                g["flags"].append("duplicate-content(sha=%s×%d)" % (sha[:12], len(group)))
                if RANK[g["confidence"]] > RANK["SUSPECT"]:
                    g["confidence"] = "SUSPECT"
    for ck, group in by_capkey.items():
        shas = {g["sha256"] for g in group if g["sha256"]}
        if len(shas) > 1:
            for g in group:
                g["flags"].append("capture-key-conflict(%d shas)" % len(shas))
                g["confidence"] = "UNUSABLE"

    # ---- 4. 运行时 oracle 键绑定（--nir-map / --bind） -----------------
    def parse_nir_map_line(line: str):
        line = line.split("#", 1)[0].strip()
        if not line:
            return None
        f = line.split()
        if len(f) != 4:
            return None
        stage, fmts, src_fnv, nir_path = f
        return stage.upper(), parse_fmt_csv(fmts), src_fnv.lower(), nir_path

    nir_rules = []
    for mp in args.nir_map:
        if not os.path.exists(mp):
            print("[ingest] WARNING: --nir-map 不存在：%s" % mp, file=sys.stderr)
            continue
        for line in open(mp, errors="replace"):
            r = parse_nir_map_line(line)
            if r:
                nir_rules.append(r)
    for e in entries:
        # 显式 bind 优先
        for b in args.bind:
            if "=" not in b:
                continue
            lhs, rhs = b.split("=", 1)
            lhs = lhs.strip().lower()
            rhs = rhs.strip().lower().replace("0x", "")
            if lhs in (e["capture_key16"].lower(), e["id"].lower()) or \
               lhs in (e["name"].lower(), ("%s:%s" % (e["name"], e["stage"])).lower()):
                try:
                    e["oracle_key"] = "%016x" % int(rhs, 16)
                    e["oracle_key_source"] = "bind"
                except ValueError:
                    pass
        if e["oracle_key"]:
            continue
        for stage, fmts, src_fnv, nir_path in nir_rules:
            if stage != e["stage"]:
                continue
            if src_fnv != "*" and src_fnv != (e["src_fnv"] or "").lower():
                continue
            if fmts and fmts != e["fmt"]:
                continue
            if not os.path.exists(nir_path):
                continue
            nir = open(nir_path, "rb").read()
            k = oracle_key(stage, e["fmt"] if e["fmt"] else fmts, nir)
            e["oracle_key"] = "%016x" % k
            e["oracle_key_source"] = "nir-map:%s" % os.path.basename(nir_path)
            e["nir_sha256"] = sha256_hex(nir)
            break

    for e in entries:
        if e["oracle_key"]:
            by_okey.setdefault(e["oracle_key"], []).append(e)
    for ok, group in by_okey.items():
        shas = {g["sha256"] for g in group if g["sha256"]}
        if len(shas) > 1:
            for g in group:
                g["flags"].append("oracle-key-collision(%d shas)" % len(shas))
                g["confidence"] = "UNUSABLE"

    # ---- 5. 写 store 文件 --------------------------------------------
    written: list[tuple[dict, str]] = []
    for e in entries:
        slug = e["source"]
        raw = b""
        if e["source_bin_resolved"] and os.path.exists(e["source_bin_resolved"]):
            raw = open(e["source_bin_resolved"], "rb").read()
        canon = code_bytes(raw, e["endpgm_offset"]) if e["endpgm_offset"] is not None \
            and e["endpgm_offset"] >= 0 else b""
        if e["confidence"] == "UNUSABLE" or not canon:
            d = os.path.join(store, "_unusable", slug)
            os.makedirs(d, exist_ok=True)
            p = os.path.join(d, "%s_%s.bin" % (e["stage"], slugify(e["name"])))
            with open(p, "wb") as fp:
                fp.write(raw)
            e["store_files"]["unusable"] = os.path.relpath(p, store)
            continue
        d = os.path.join(store, slug)
        os.makedirs(d, exist_ok=True)
        pcap = os.path.join(d, "%s_cap%s.bin" % (e["stage"], e["capture_key16"]))
        with open(pcap, "wb") as fp:
            fp.write(canon)
        written.append((e, pcap))
        e["store_files"]["capture_key"] = os.path.relpath(pcap, store)
        if e["oracle_key"]:
            pok = os.path.join(d, "%s_%s.bin" % (e["stage"], e["oracle_key"]))
            with open(pok, "wb") as fp:
                fp.write(canon)
            written.append((e, pok))
            e["store_files"]["oracle_key"] = os.path.relpath(pok, store)
            e["oracle_hit"] = "key"

    # 通配 <STAGE>.bin
    wildcard_info: dict[str, dict] = {}
    if args.wildcard != "off":
        groups: dict[tuple[str, str], list[dict]] = {}
        for e in entries:
            if e["confidence"] in ("TRUSTED", "RECOVERED", "SUSPECT") and e["bytes"]:
                groups.setdefault((e["source"], e["stage"]), []).append(e)
        for (slug, stage), group in groups.items():
            shas = {g["sha256"] for g in group}
            names = {g["name"] for g in group}
            if args.wildcard == "consensus" and (len(shas) > 1 or len(names) > 1):
                # 一个 store 目录只能放一份 <STAGE>.bin；多 program / 多内容时
                # 写通配 = 把某一条的字节注入所有键，必须拒绝并留痕。
                wildcard_info["%s/%s" % (slug, stage)] = {
                    "written": False,
                    "reason": "ambiguous(%d programs / %d distinct contents)"
                              % (len(names), len(shas)),
                    "candidates": len(group)}
                continue
            best = sorted(group, key=lambda g: (-RANK[g["confidence"]],
                                                -int(g["code_dwords"] or 0)))[0]
            d = os.path.join(store, slug)
            os.makedirs(d, exist_ok=True)
            p = os.path.join(d, "%s.bin" % stage)
            raw = open(best["source_bin_resolved"], "rb").read()
            canon = code_bytes(raw, best["endpgm_offset"])
            with open(p, "wb") as fp:
                fp.write(canon)
            best["store_files"]["wildcard"] = os.path.relpath(p, store)
            if best["oracle_hit"] == "none":
                best["oracle_hit"] = "wildcard"
            wildcard_info["%s/%s" % (slug, stage)] = {
                "written": True, "from": best["id"], "sha256": best["sha256"],
                "confidence": best["confidence"],
                "reason": "consensus" if len(shas) == 1 else "best(--wildcard=best)"}
            written.append((best, p))

    # ---- 6. 清单 ------------------------------------------------------
    stats = {
        "n_entries": len(entries),
        "by_confidence": {c: sum(1 for e in entries if e["confidence"] == c)
                          for c in ("TRUSTED", "RECOVERED", "SUSPECT", "UNUSABLE")},
        "by_stage": {s: sum(1 for e in entries if e["stage"] == s) for s in ("VS", "FS")},
        "n_written_files": len(written),
        "n_oracle_key_files": sum(1 for e in entries if e["store_files"].get("oracle_key")),
        "n_wildcard_files": sum(1 for e in entries if e["store_files"].get("wildcard")),
        "n_unusable_files": sum(1 for e in entries if e["store_files"].get("unusable")),
        "n_flagged": sum(1 for e in entries if e["flags"]),
        "unique_contents": len(by_sha),
    }
    manifest = {
        "schema": "lg1xx-oracle-store-manifest/1",
        "generated": datetime.datetime.now().isoformat(timespec="seconds"),
        "store_root": store,
        "oracle_key_alg":
            "FNV-1a64(basis=14695981039346656037) over "
            "'LG1XX-ORACLE\\0'+stage+u32(nfmts)+u32(fmts[])+RAW NIR blob "
            "(== lg1xx_oracle.c:lg1xx_oracle_key; verified VS-NIR-BLOB->118051ed0f1f81a9)",
        "oracle_store_lookup":
            ["<dir>/<STAGE>_<key16>.bin", "<dir>/<STAGE>.bin", "<dir>/<stage_lower>.bin"],
        "wildcard": wildcard_info,
        "sources": sources_meta,
        "stats": stats,
        "entries": entries,
    }
    with open(manifest_path, "w") as fp:
        json.dump(manifest, fp, indent=1, ensure_ascii=False)

    if not args.quiet:
        print("[ingest] store=%s" % store)
        print("[ingest] manifest=%s" % manifest_path)
        for m in sources_meta:
            print("  source %-28s kind=%-17s status=%-20s candidates=%s"
                  % (m.get("id"), m.get("kind"), m.get("status", "?"),
                     m.get("n_candidates", 0)))
        print("[ingest] entries=%d  %s" % (len(entries), stats["by_confidence"]))
        print("[ingest] written files=%d (oracle-key=%d wildcard=%d unusable=%d)"
              % (stats["n_written_files"], stats["n_oracle_key_files"],
                 stats["n_wildcard_files"], stats["n_unusable_files"]))
        for k, v in sorted(wildcard_info.items()):
            print("  wildcard %-40s %s" % (k, "written from %s" % v["from"]
                                           if v["written"] else "SKIP (%s)" % v["reason"]))
    return 0


if __name__ == "__main__":
    sys.exit(main())
