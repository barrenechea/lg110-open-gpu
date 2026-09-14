#!/usr/bin/env bash
# =====================================================================
# stub-node.sh — ROUTE-A 的**离线假节点**（仅 `--selftest` 使用；⛔ 生产路径永不调用）
#
#   它代替 `ssh -F /dev/null … <cmd>`：收 argv（末位 = 远端命令串），按命令里的
#   `RA:<tag>` 标记分派，从 `$ROUTE_A_STUB_ROOT` 这个假节点目录回放应答。
#   ⇒ apply / revert / run 三件都能在**零 ssh / 零节点 / 零 GPU** 下被真实驱动，
#     且"真负例"（缺备份 / 显示掉线 / 错 sha / 无车道）能被真正判红。
#
#   假节点布局（$ROUTE_A_STUB_ROOT）：
#     state/inservice_sha           在役件 sha（run 的硬闸读它）
#     state/inservice_size
#     state/sudo_ok                 1|0
#     state/ctx_sha.tsv             "<path>\t<sha>" 覆盖表（只读上下文件用）
#     state/cat_fail_paths          每行一个 path：`cat:<path>` 必失败（造"缺备份"负例）
#     state/canned/<name>           `canned:<name>` 的回放正文
#     state/sddm_active             active|inactive
#     nodefs/<abs path>             假文件系统（写/读/删都作用于此）
#     log/cmds                      收到的每条远端命令（逐行，供顺序断言）
#     log/actions                   语义动作序列（restart / modprobe / …，供顺序断言）
#
#   ⛔ 本件不做任何真实网络/系统动作。
# =====================================================================
set -u
R="${ROUTE_A_STUB_ROOT:?stub-node.sh 需要 ROUTE_A_STUB_ROOT}"
CMD="${!#}"                       # 末位实参 = 远端命令串
mkdir -p "$R/state" "$R/state/canned" "$R/nodefs" "$R/log" 2>/dev/null
printf '%s\n' "$CMD" >> "$R/log/cmds" 2>/dev/null

tag="$(printf '%s' "$CMD" | sed -n 's/.*RA:\([^ ;]*\).*/\1/p' | head -1)"
if [ -z "$tag" ]; then echo "STUB-NO-TAG: $CMD" >&2; exit 127; fi
# ⭐ 忠实模型：真 ssh 会把远端 `echo RA:<tag>` 的**回显行**带回本地 ⇒ stub 也先打同一行，
#    这样"行偏移解析"在 stub 与生产下**逐字一致**（否则会造出于生产不存在的假通过）。
printf 'RA:%s\n' "$tag"

nfs(){ printf '%s/nodefs%s' "$R" "$1"; }
act(){ printf '%s\n' "$1" >> "$R/log/actions" 2>/dev/null; }

case "$tag" in
  echo) echo SSH_OK; exit 0 ;;

  sudo)
    [ "$(cat "$R/state/sudo_ok" 2>/dev/null || echo 1)" = 1 ] && echo SUDO_OK || echo SUDO_NO
    exit 0 ;;

  fstat:*)
    p="${tag#fstat:}"; f="$(nfs "$p")"
    # 只读上下文：优先用覆盖表（这样"上游件 sha 漂移"可被单独造出来）
    if [ -f "$R/state/ctx_sha.tsv" ]; then
      ov="$(awk -F'\t' -v P="$p" '$1==P{print $2}' "$R/state/ctx_sha.tsv" | head -1)"
      if [ -n "$ov" ]; then echo "$ov"; echo 4096; echo 424242; exit 0; fi
    fi
    if [ -f "$f" ]; then
      sha256sum "$f" | awk '{print $1}'
      stat -Lc %s "$f"; stat -Lc %i "$f"
    else echo ABSENT; fi
    exit 0 ;;

  cat:*)
    p="${tag#cat:}"; f="$(nfs "$p")"
    if grep -qxF "$p" "$R/state/cat_fail_paths" 2>/dev/null; then echo "CAT_FAIL" >&2; exit 1; fi
    if [ -f "$f" ]; then base64 -w0 < "$f"; else echo "CAT_ABSENT" >&2; exit 1; fi
    exit 0 ;;

  write:*)
    p="${tag#write:}"; f="$(nfs "$p")"
    b64="$(printf '%s' "$CMD" | sed -n "s/.*printf %s '\([A-Za-z0-9+\/=]*\)'.*/\1/p" | head -1)"
    [ -n "$b64" ] || { echo "STUB-WRITE-NO-B64" >&2; exit 3; }
    mkdir -p "$(dirname "$f")"
    printf '%s' "$b64" | base64 -d > "$f" || { echo "STUB-WRITE-FAIL" >&2; exit 3; }
    act "write:$p"; echo WRITE_OK; exit 0 ;;

  rm:*)
    p="${tag#rm:}"; f="$(nfs "$p")"
    if grep -qxF "$p" "$R/state/rm_fail_paths" 2>/dev/null; then act "rm-nop:$p"; echo RM_OK; exit 0; fi
    rm -f "$f"; act "rm:$p"; echo RM_OK; exit 0 ;;

  reload) echo RELOAD_OK; act reload; exit 0 ;;

  restart)
    n="$(cat "$R/state/restart_count" 2>/dev/null || echo 0)"; n=$((n+1))
    printf '%s\n' "$n" > "$R/state/restart_count"; act "restart:$n"
    echo "RESTART_RC=0"; exit 0 ;;

  restart2)
    n="$(cat "$R/state/restart_count" 2>/dev/null || echo 0)"; n=$((n+1))
    printf '%s\n' "$n" > "$R/state/restart_count"; act "restart2:$n"
    echo "RESTART_RC=0"; exit 0 ;;

  modprobe) act "modprobe:1"; echo "MODPROBE_RC=0"; exit 0 ;;

  canned:*)
    name="${tag#canned:}"
    if [ -f "$R/state/canned/$name" ]; then cat "$R/state/canned/$name"; else echo "NA"; fi
    exit 0 ;;

  *) echo "STUB-UNHANDLED: $tag" >&2; exit 127 ;;
esac
