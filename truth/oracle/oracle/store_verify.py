#!/usr/bin/env python3
"""store_verify.py — 校验 oracle store 与 store_manifest.json 的一致性并标记 UNUSABLE。

检查项（逐条，独立于 store_ingest 的重算）：
  1. 文件存在 / 大小 == manifest.bytes / sha256 == manifest.sha256（内容一致）；
  2. dword 对齐、非空、长度 ≤ helper MAX_DWORDS(256K dw)；
  3. 末 dword == s_endpgm(0xe0000001)（纯代码区必须以 s_endpgm 收尾）；
  4. 文件内**首个** s_endpgm 位置 == manifest.endpgm_offset，且其后无残留；
  5. 文件名与内容/清单一致：<STAGE>_<key16>.bin 的 key 必须 == manifest.oracle_key；
  6. 可疑重复：
       * 同一 sha256 出现在**不同源码 FNV** 的多个条目（内容塌缩 / VA 复用）；
       * 同一 capture_key16 对应多个 sha256（键冲突）；
       * 同一 oracle_key 对应多个 sha256（注入歧义）；
  7. 通配 <STAGE>.bin 必须与 manifest.wildcard 记录一致，且其内容 sha256 == 被选条目。

产物：<store>/store_verify_report.json（+ 可选 --update-manifest 回写 verify_status/usable）。
退出码：0 = 无 UNUSABLE；1 = 存在 UNUSABLE（除非 --allow-unusable）；2 = 用法/IO 错误。

用法：
  python3 store_verify.py [--manifest tools/isa/oracle/store/store_manifest.json]
                          [--store tools/isa/oracle/store] [--update-manifest]
                          [--allow-unusable] [--json-only]
"""
from __future__ import annotations

import argparse
import datetime
import hashlib
import json
import os
import re
import struct
import sys

ENDPGM = 0xE0000001
MAX_DWORDS = 256 * 1024
RANK = {"TRUSTED": 3, "RECOVERED": 2, "SUSPECT": 1, "UNUSABLE": 0}


def sha256_hex(b: bytes) -> str:
    return hashlib.sha256(b).hexdigest()


def verify_one(e: dict, store: str, problems: list[str], warnings: list[str]) -> dict:
    """返回 {checks:{name:bool|str}, status, reasons[]}。"""
    reasons: list[str] = []
    checks: dict = {}
    files = e.get("store_files") or {}
    target = None
    kind = None
    for k in ("oracle_key", "wildcard", "capture_key", "unusable"):
        if files.get(k):
            target = files[k]
            kind = k
            break
    if target is None:
        checks["file_present"] = False
        reasons.append("no-store-file")
        return {"checks": checks, "status": "UNUSABLE", "reasons": reasons}
    if kind == "unusable":
        p = os.path.join(store, target)
        checks["file_present"] = os.path.exists(p)
        reasons.append("ingest-UNUSABLE:%s" % ",".join((e.get("flags") or [])[:3]))
        return {"checks": checks, "status": "UNUSABLE", "reasons": reasons,
                "file": target, "sha256": None,
                "bytes": os.path.getsize(p) if os.path.exists(p) else 0}

    p = os.path.join(store, target)
    checks["file_present"] = os.path.exists(p)
    if not checks["file_present"]:
        reasons.append("missing-file:%s" % target)
        return {"checks": checks, "status": "UNUSABLE", "reasons": reasons}
    raw = open(p, "rb").read()
    checks["nonempty"] = len(raw) > 0
    checks["dword_aligned"] = (len(raw) % 4 == 0)
    checks["size_ok"] = (len(raw) <= MAX_DWORDS * 4)
    if not checks["nonempty"]:
        reasons.append("empty")
    if not checks["dword_aligned"]:
        reasons.append("not-dword-aligned(%d B)" % len(raw))
    if not checks["size_ok"]:
        reasons.append("too-large(%d dw)" % (len(raw) // 4))

    sha = sha256_hex(raw)
    checks["sha256"] = (sha == e.get("sha256"))
    if not checks["sha256"]:
        reasons.append("sha256-mismatch(manifest=%s file=%s)"
                       % ((e.get("sha256") or "?")[:16], sha[:16]))
    checks["size_match"] = (len(raw) == (e.get("bytes") if e.get("bytes") is not None else -1))
    if not checks["size_match"]:
        reasons.append("size-mismatch(manifest=%s file=%d)"
                       % (e.get("bytes"), len(raw)))

    dw = list(struct.unpack("<%dI" % (len(raw) // 4), raw)) if len(raw) % 4 == 0 else []
    if dw:
        checks["last_dw_endpgm"] = (dw[-1] == ENDPGM)
        if not checks["last_dw_endpgm"]:
            reasons.append("last-dw=0x%08x != s_endpgm" % dw[-1])
        idx = next((i for i, w in enumerate(dw) if w == ENDPGM), -1)
        checks["endpgm_offset"] = idx
        if idx != len(dw) - 1:
            reasons.append("first-s_endpgm@%d != last(%d) -> trailing %d dw"
                           % (idx, len(dw) - 1, len(dw) - 1 - idx))
        m_off = e.get("endpgm_offset")
        if m_off is not None and idx != m_off:
            reasons.append("endpgm-offset mismatch(manifest=%s file=%d)" % (m_off, idx))
    else:
        checks["last_dw_endpgm"] = False
        reasons.append("no-dwords")

    # 文件名 ↔ oracle key
    base = os.path.basename(target)
    m = re.match(r"^(VS|FS)_([0-9a-f]{16})\.bin$", base)
    if m:
        checks["filename_oracle_key"] = (m.group(2) == (e.get("oracle_key") or "").lower())
        if not checks["filename_oracle_key"]:
            reasons.append("filename-key=%s != manifest.oracle_key=%s"
                           % (m.group(2), e.get("oracle_key")))
        if m.group(1) != e.get("stage"):
            reasons.append("filename-stage=%s != manifest.stage=%s"
                           % (m.group(1), e.get("stage")))
    elif re.match(r"^(VS|FS)_cap[0-9a-f]{16}\.bin$", base):
        checks["filename_oracle_key"] = "n/a(cap)"
        checks["never_hits_oracle"] = True   # 'cap' 非 hex，oracle 的 %016x 永不匹配
    elif re.match(r"^(VS|FS)\.bin$", base):
        checks["filename_oracle_key"] = "n/a(wildcard)"
    else:
        checks["filename_oracle_key"] = False
        reasons.append("unexpected-filename:%s" % base)

    # 通配内容必须等于被选条目
    if kind == "wildcard" and e.get("sha256") != sha:
        reasons.append("wildcard-content!=entry")

    status = "OK"
    if reasons:
        hard = any(r.startswith(("missing-file", "empty", "not-dword", "too-large",
                                 "sha256-mismatch", "size-mismatch", "no-dwords",
                                 "last-dw", "first-s_endpgm", "endpgm-offset",
                                 "filename-key", "unexpected-filename"))
                   for r in reasons)
        status = "UNUSABLE" if hard else "SUSPECT"
    # 继承 ingest 的可信度：结构一致 ≠ 可信（如 VA 复用 / 内容塌缩）
    ingest_conf = e.get("confidence")
    if status == "OK" and ingest_conf in ("SUSPECT", "UNUSABLE"):
        status = ingest_conf
        if ingest_conf == "SUSPECT":
            reasons.append("ingest-confidence=SUSPECT:%s"
                           % ",".join((e.get("flags") or [])[:3]))
    return {"checks": checks, "status": status, "reasons": reasons, "file": target,
            "sha256": sha, "bytes": len(raw)}


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--manifest", default=os.path.join(
        os.path.dirname(os.path.abspath(__file__)), "store", "store_manifest.json"))
    ap.add_argument("--store", default=None, help="默认取 manifest.store_root")
    ap.add_argument("--report", default=None, help="默认 <store>/store_verify_report.json")
    ap.add_argument("--update-manifest", action="store_true",
                    help="把 verify_status / usable 回写 manifest")
    ap.add_argument("--allow-unusable", action="store_true")
    ap.add_argument("--json-only", action="store_true")
    args = ap.parse_args()

    manifest_path = os.path.abspath(args.manifest)
    if not os.path.exists(manifest_path):
        print("[verify] FATAL: manifest 不存在：%s" % manifest_path, file=sys.stderr)
        return 2
    man = json.load(open(manifest_path, errors="replace"))
    store = os.path.abspath(args.store or man.get("store_root") or
                            os.path.dirname(manifest_path))
    report_path = os.path.abspath(args.report or os.path.join(store,
                                                              "store_verify_report.json"))

    entries = man.get("entries") or []
    problems: list[str] = []
    warnings: list[str] = []
    results = []
    by_sha: dict[str, list[dict]] = {}
    by_capkey: dict[str, list[dict]] = {}
    by_okey: dict[str, list[dict]] = {}

    for e in entries:
        r = verify_one(e, store, problems, warnings)
        r["id"] = e.get("id")
        r["stage"] = e.get("stage")
        r["confidence_ingest"] = e.get("confidence")
        r["flags_ingest"] = e.get("flags") or []
        results.append(r)
        if e.get("sha256"):
            by_sha.setdefault(e["sha256"], []).append(e)
        if e.get("capture_key16"):
            by_capkey.setdefault(e["capture_key16"], []).append(e)
        if e.get("oracle_key"):
            by_okey.setdefault(e["oracle_key"], []).append(e)

    # 可疑重复 / 塌缩
    collapses = []
    for sha, group in by_sha.items():
        srcs = {g.get("src_fnv") for g in group}
        names = {g.get("name") for g in group}
        if len(group) > 1 and len(srcs) > 1:
            collapses.append({"sha256": sha, "n": len(group),
                              "distinct_src_fnv": len(srcs),
                              "names": sorted(n for n in names if n)[:8]})
            warnings.append("content-collapse: sha=%s 被 %d 个不同源码 FNV 的条目共用"
                            "（VA 复用/读错 BO？）" % (sha[:12], len(group)))
    key_conflicts = []
    for ck, group in by_capkey.items():
        shas = {g.get("sha256") for g in group}
        if len(shas) > 1:
            key_conflicts.append({"capture_key16": ck, "n_sha": len(shas)})
            warnings.append("capture-key-conflict: %s -> %d shas" % (ck, len(shas)))
    okey_conflicts = []
    for ok, group in by_okey.items():
        shas = {g.get("sha256") for g in group}
        if len(shas) > 1:
            okey_conflicts.append({"oracle_key": ok, "n_sha": len(shas)})
            warnings.append("oracle-key-conflict: %s -> %d shas（同一键会注入歧义字节）"
                            % (ok, len(shas)))

    # 通配核对
    wildcard = man.get("wildcard") or {}
    wildcard_checks = []
    for key, info in sorted(wildcard.items()):
        slug, _, stage = key.partition("/")
        p = os.path.join(store, slug, "%s.bin" % stage)
        exists = os.path.exists(p)
        entry_ok = None
        if info.get("written"):
            entry_ok = any(e.get("id") == info.get("from") and e.get("sha256") == info.get("sha256")
                           for e in entries)
        wildcard_checks.append({"key": key, "file": "%s/%s.bin" % (slug, stage),
                                "exists": exists, "written": bool(info.get("written")),
                                "reason": info.get("reason"),
                                "entry_consistent": entry_ok})
        if info.get("written") and not exists:
            warnings.append("wildcard 记录为 written 但文件缺失：%s" % p)
        if info.get("written") and entry_ok is False:
            warnings.append("wildcard 内容与 manifest 记录不一致：%s" % key)

    n_unusable = sum(1 for r in results if r["status"] == "UNUSABLE")
    n_suspect = sum(1 for r in results if r["status"] == "SUSPECT")
    n_ok = sum(1 for r in results if r["status"] == "OK")
    stats = {
        "n_entries": len(entries),
        "n_ok": n_ok, "n_suspect": n_suspect, "n_unusable": n_unusable,
        "by_confidence_ingest": man.get("stats", {}).get("by_confidence"),
        "n_content_collapse_groups": len(collapses),
        "n_capture_key_conflicts": len(key_conflicts),
        "n_oracle_key_conflicts": len(okey_conflicts),
        "n_wildcards": len(wildcard_checks),
    }
    report = {
        "schema": "lg1xx-oracle-store-verify/1",
        "generated": datetime.datetime.now().isoformat(timespec="seconds"),
        "manifest": manifest_path, "store_root": store,
        "stats": stats,
        "results": results,
        "content_collapse": collapses,
        "capture_key_conflicts": key_conflicts,
        "oracle_key_conflicts": okey_conflicts,
        "wildcard_checks": wildcard_checks,
        "warnings": warnings,
    }
    with open(report_path, "w") as fp:
        json.dump(report, fp, indent=1, ensure_ascii=False)

    if args.update_manifest:
        vmap = {r["id"]: r for r in results}
        for e in entries:
            r = vmap.get(e.get("id"))
            if r:
                e["verify_status"] = r["status"]
                e["verify_reasons"] = r["reasons"]
                e["usable"] = (r["status"] == "OK")
        man["verified"] = {"generated": report["generated"], "report": report_path,
                           "stats": stats}
        with open(manifest_path, "w") as fp:
            json.dump(man, fp, indent=1, ensure_ascii=False)

    if not args.json_only:
        print("[verify] manifest=%s" % manifest_path)
        print("[verify] store=%s" % store)
        print("[verify] entries=%d  OK=%d SUSPECT=%d UNUSABLE=%d"
              % (len(entries), n_ok, n_suspect, n_unusable))
        print("[verify] collapse-groups=%d capture-key-conflicts=%d oracle-key-conflicts=%d"
              % (len(collapses), len(key_conflicts), len(okey_conflicts)))
        for w in warnings[:12]:
            print("  WARN %s" % w)
        if len(warnings) > 12:
            print("  ... 另有 %d 条 WARN，见报告" % (len(warnings) - 12))
        print("[verify] -> %s" % report_path)

    if n_unusable and not args.allow_unusable:
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
