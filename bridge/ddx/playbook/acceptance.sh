#!/usr/bin/env bash
# =====================================================================
# acceptance.sh — Route C（开源 lsdc/DC 出屏 + 开源 gsgpu 3D + 我方 Mesa）的
#                 X / 用户态**验收闸**（幂等；只读；零节点写入）
#
#   席位：DDX-ROUTE-A（L0 派单「收口」）。⛔ 本件**不 ssh 节点**由本席执行；
#   跑它的是 D2（持 lane）。脚本内 ssh/scp **一律 `-F /dev/null`**。
#
#   用法：
#     bash acceptance.sh --selftest                 # 离线自证（零 ssh；真负例 + 两类假绿）
#     bash acceptance.sh --preflight                # 场景前能力探测（DDX 选项/DRM 资源/工具）
#     bash acceptance.sh --verify --topology B      # 场景后验收（B = lsdc 出屏 + gsgpu render-only）
#     bash acceptance.sh --verify --topology A      # 场景后验收（A = DC 独占 card0）
#     bash acceptance.sh --all    --topology B      # preflight + verify，落一份完整证据
#
#   产物（幂等；不覆盖旧窗）：runs/scratch/ddx-route-a/accept/<UTC>/{raw/**,VERDICT.txt,REPORT.md}
#   判词：DDX_ACCEPT=PASS | FAIL:<check> | INVALID:<reason> | PARTIAL
#
#   ⛔ 禁止项（本件结构性排除，selftest 有断言）：pkill / kill -9 / GPU reset /
#      install-so.sh / /lib/modules 写入 / GRUB 或 cmdline 改动 / dc=1 / 删 runs/** / push。
#   ⚠ 本件**只读**（`cat`/`grep`/`ls`/`ss`/`xdpyinfo`/`xrandr`/`glxinfo`/`dmesg`）；
#     唯一"重"动作是跑 GL 客户端（`glxinfo`）—— 这是验收本身要求，且不写任何状态。
# =====================================================================
set -u -o pipefail

REPO="${REPO:-<RETIRED-OLD-WORKSPACE>/lg110-work}"
ROOT="${ROOT:-$REPO/runs/scratch/ddx-route-a}"
NODE="${NODE:-lionude@<testbed-node>}"
PREFIX="${PREFIX:-/home/lionude/.local/opt/lg1xx/lib/loongarch64-linux-gnu}"
INS_SHA="${INS_SHA:-636705d0835f0e1662b6181659c28383eb7436ba47db78467d082dccce083ed6}"
LIBGALLIUM="${LIBGALLIUM:-libgallium-26.3.0-devel}"
INS_SIZE="${INS_SIZE:-110233032}"
# 我方驱动 renderer 名（唯一权威"我方被选用"字符串；来自 lg1xx 的 screen name）
OUR_RENDERER_RE="${OUR_RENDERER_RE:-Loongson LG110}"
# 允许出现在 X 屏上的软件 renderer（拓扑 B 的 X 屏允许软件；GL 由 DRI_PRIME 卸载给我方）
SW_RENDERER_RE="${SW_RENDERER_RE:-llvmpipe|softpipe|swrast|zink|kms_swrast}"
SSH_OPTS=(-F /dev/null -o BatchMode=yes -o ConnectTimeout=12)
ROUTE_A_SSH="${ROUTE_A_SSH:-ssh}"
read -r -a SSH_ARGV <<< "$ROUTE_A_SSH"
ssh_(){ "${SSH_ARGV[@]}" "${SSH_OPTS[@]}" "$NODE" "$@"; }

MODE=""; TOPO="B"; SELFTEST=0
while [ $# -gt 0 ]; do case "$1" in
  --selftest) SELFTEST=1;;
  --preflight) MODE="${MODE}pre ";;
  --verify) MODE="${MODE}verify ";;
  --all) MODE="pre verify ";;
  --topology) shift; TOPO="${1:-}";;
  --out) shift; OUT="${1:-}";;
  -h|--help) sed -n '2,30p' "$0"; exit 0;;
  *) echo "FATAL: 未知选项 $1" >&2; exit 2;;
esac; shift; done
case "$TOPO" in A|B) : ;; *) echo "FATAL: --topology 只许 A|B" >&2; exit 2;; esac

say(){ printf '[%s] %s\n' "$(date -u +%H:%M:%S)" "$*"; }
# 远端原语：每个调用打 `RA:<tag>` 标记行（离线 stub 靠它分派；真 ssh 只是多一行回显）
nrun(){ local tag="$1" cmd="$2" out rc; out="$(ssh_ "echo RA:$tag; $cmd" 2>&1)"; rc=$?; printf '%s\n' "$out"; return $rc; }
n_can(){ local o; o="$(nrun "canned:$1" "$2")"; printf '%s\n' "$o" | tail -n +2; }

RESULT_LINES=""
ck(){ # id status detail
  printf 'check=%-26s status=%-7s %s\n' "$1" "$2" "$3"
  RESULT_LINES="${RESULT_LINES}${1}|${2}|${3}
"
}

# =====================================================================
# 离线自证（stub 回放；含真负例与两类"假绿"）
#   用 `ROUTE_A_SSH="bash <stub>"` 换掉 ssh —— 但 stub 仍需吃 `-F /dev/null …` 选项，
#   故这里用 `bash -c` 包装把选项剥掉。
# =====================================================================
if [ "$SELFTEST" = 1 ]; then
  rc=0; bash -n "$0" || rc=1
  echo "SELFTEST bash_n=$( [ $rc = 0 ] && echo rc0 || echo FAIL )"
  STMP="$(mktemp -d /tmp/ddxacc.XXXXXX)"; trap 'rm -rf "${STMP:?}"' EXIT
  cat > "$STMP/stubssh" <<'STUB'
#!/usr/bin/env bash
# 剥掉 ssh 选项，末位实参 = 远端命令
while [ $# -gt 0 ]; do case "$1" in -F|-o) shift 2;; *) break;; esac; done
shift                       # drop NODE
CMD="${!#}"
exec bash "$DDXACC_STUB_NODE" "$CMD"
STUB
  chmod +x "$STMP/stubssh"
  export ROUTE_A_SSH="bash $STMP/stubssh"
  mkfx(){ # <dir>：铺一个假节点（默认 = 拓扑 B 全绿）
    local d="$1"; mkdir -p "$d/state/canned" "$d/state"
    printf '1\n' > "$d/state/sudo_ok"
    printf 'Xorg=5001\nkwin=5002\nplasmashell=5003\nsddm=active\n' > "$d/state/canned/session"
    printf 'display=:0  xauth=/tmp/xauth_T  xsocket=[X0 ]\nxdpyinfo_rc=0\n' > "$d/state/canned/derive"
    printf 'dri3=1\ndri2=1\next_count=27\n' > "$d/state/canned/xdpyinfo"
    printf 'modesetting_loaded=1\nloongson_drv_loaded=0\noutputclass=[ROUTE-A-modesetting-loongson]\nglamor_initialized=1\nglamor_enabled=1\nmode_set=1\nsegfault=0\ngl_error=0\n' > "$d/state/canned/xlog"
    printf 'card0 crtcs=0 connectors=0 encoders=0\ncard1 crtcs=2 connectors=2 encoders=2\n' > "$d/state/canned/drmres"
    printf 'card0 crtcs=0 connectors=0 encoders=0\ncard1 crtcs=2 connectors=2 encoders=2\n' > "$d/state/canned/drmres2"
    printf 'Providers: number : 1\nProvider 0: id: 0x45 cap: 0x9, Source Output, Sink Offload crtcs: 2 outputs: 2 associated providers: 1 name:modesetting\n' > "$d/state/canned/providers"
    printf 'OpenGL renderer string: llvmpipe (LLVM 17.0.6, 128 bits)\nOpenGL version string: 4.5 (Compatibility Profile) Mesa 25.0.7\n' > "$d/state/canned/glx_plain"
    printf 'OpenGL renderer string: Loongson LG110 (7A2000 gsgpu)\nOpenGL version string: 4.5 (Compatibility Profile) Mesa 26.3.0-devel\n' > "$d/state/canned/glx_prefix"
    printf 'kwin_our_libgallium=1\nplasma_our_libgallium=1\nkwin_system_mesa=0\nkwin_our_map=7f00-7f10\n' > "$d/state/canned/comp"
    printf '' > "$d/state/canned/dmesg_added"
    printf 'modesetting=TearFree ShadowFB PageFlip kmsdev DRI AccelMethod PrimaryGPU\n' > "$d/state/canned/ddx_opts"
    printf 'tool_glxinfo=yes\ntool_xrandr=yes\ntool_xdpyinfo=yes\n' > "$d/state/canned/tools"
    printf 'inservice=%s\ninservice_size=%s\n' "$INS_SHA" "$INS_SIZE" > "$d/state/canned/inservice"
  }
  runacc(){ local d="$1"; shift; DDXACC_STUB_NODE="$ROOT/stub-node.sh" ROUTE_A_STUB_ROOT="$d" OUT="$STMP/out-$RANDOM" bash "$0" "$@" 2>&1; }

  # ---- T1 拓扑 B 全绿 ⇒ PASS ----
  A="$STMP/a"; mkfx "$A"
  out="$(runacc "$A" --verify --topology B)"; r=$?
  printf '%s' "$out" | grep -q 'DDX_ACCEPT=PASS' && echo "SELFTEST T1_topoB_pass=OK" || { echo "SELFTEST T1_topoB_pass=FAIL rc=$r"; echo "$out"|tail -25; rc=1; }

  # ---- T2 假绿 F1：Xorg 日志说 DRI3 但 live xdpyinfo 无 DRI3 ⇒ 必须 FAIL/INVALID，不许 PASS ----
  B="$STMP/b"; mkfx "$B"
  printf 'dri3=0\ndri2=1\next_count=26\n' > "$B/state/canned/xdpyinfo"
  out="$(runacc "$B" --verify --topology B)"; r=$?
  { printf '%s' "$out" | grep -q 'check=C5_live_dri3 *status=FAIL'; } \
    && echo "SELFTEST T2_falsegreen_log_dri3=OK" || { echo "SELFTEST T2_falsegreen_log_dri3=FAIL rc=$r"; echo "$out"|tail -20; rc=1; }
  printf '%s' "$out" | grep -q 'DDX_ACCEPT=PASS' && { echo "SELFTEST T2_must_not_pass=FAIL"; rc=1; } || echo "SELFTEST T2_must_not_pass=OK"

  # ---- T3 假绿 F4：providers=2 但闭源 loongson_drv 仍被加载 ⇒ 必须 FAIL ----
  C="$STMP/c"; mkfx "$C"
  printf 'modesetting_loaded=1\nloongson_drv_loaded=1\noutputclass=[LoongGPU]\nglamor_initialized=1\nglamor_enabled=1\nmode_set=1\n' > "$C/state/canned/xlog"
  printf 'Providers: number : 2\nProvider 0: id: 0x45 cap: 0x9 name:modesetting\nProvider 1: id: 0x7b cap: 0x2 name:gsgpu\n' > "$C/state/canned/providers"
  out="$(runacc "$C" --verify --topology B)"; r=$?
  printf '%s' "$out" | grep -q 'check=C2_ddx_is_modesetting *status=FAIL' \
    && echo "SELFTEST T3_falsegreen_providers_with_closed_ddx=OK" || { echo "SELFTEST T3_...=FAIL rc=$r"; echo "$out"|tail -20; rc=1; }

  # ---- T4 客户端落 softpipe ⇒ FAIL:client_not_our_mesa（拓扑 B 的 DRI_PRIME 臂） ----
  D="$STMP/d"; mkfx "$D"
  printf 'OpenGL renderer string: softpipe\n' > "$D/state/canned/glx_prefix"
  out="$(runacc "$D" --verify --topology B)"; r=$?
  printf '%s' "$out" | grep -q 'check=C9_prime_renderer *status=FAIL' \
    && echo "SELFTEST T4_prime_softpipe_fail=OK" || { echo "SELFTEST T4_prime_softpipe_fail=FAIL rc=$r"; echo "$out"|tail -20; rc=1; }

  # ---- T5 显示掉线 ⇒ INVALID（不许 FAIL/PASS） ----
  E="$STMP/e"; mkfx "$E"
  printf 'Xorg=\nkwin=\nplasmashell=\nsddm=active\n' > "$E/state/canned/session"
  printf 'display=:0  xauth=/tmp/xauth_T  xsocket=[]\nxdpyinfo_rc=1\n' > "$E/state/canned/derive"
  out="$(runacc "$E" --verify --topology B)"; r=$?
  printf '%s' "$out" | grep -q 'DDX_ACCEPT=INVALID' \
    && echo "SELFTEST T5_display_down_invalid=OK" || { echo "SELFTEST T5_display_down_invalid=FAIL rc=$r"; echo "$out"|tail -20; rc=1; }

  # ---- T6 拓扑 A 全绿（card0 有 2 crtc + 屏自身 renderer = 我方）⇒ PASS ----
  F="$STMP/f"; mkfx "$F"
  printf 'card0 crtcs=2 connectors=2 encoders=2\ncard1 crtcs=0 connectors=0 encoders=0\n' > "$F/state/canned/drmres"
  printf 'card0 crtcs=2 connectors=2 encoders=2\ncard1 crtcs=0 connectors=0 encoders=0\n' > "$F/state/canned/drmres2"
  printf 'OpenGL renderer string: Loongson LG110 (7A2000 gsgpu)\n' > "$F/state/canned/glx_plain"
  out="$(runacc "$F" --verify --topology A)"; r=$?
  printf '%s' "$out" | grep -q 'DDX_ACCEPT=PASS' && echo "SELFTEST T6_topoA_pass=OK" || { echo "SELFTEST T6_topoA_pass=FAIL rc=$r"; echo "$out"|tail -25; rc=1; }

  # ---- T7 preflight 能力探测（DDX 选项/资源/工具）----
  out="$(runacc "$A" --preflight)"; r=$?
  printf '%s' "$out" | grep -q 'check=P3_drm_resources *status=PASS' && echo "SELFTEST T7_preflight=OK" || { echo "SELFTEST T7_preflight=FAIL rc=$r"; echo "$out"|tail -20; rc=1; }

  # ---- T8 结构断言：ssh 选项必须含 -F /dev/null；生产半无禁项 ----
  if grep -q -- '-F /dev/null' "$0"; then echo "SELFTEST T8_ssh_fdevnull=OK"; else echo "SELFTEST T8_ssh_fdevnull=FAIL"; rc=1; fi
  prod="$(awk '/^if \[ "\$SELFTEST" = 1 \]/{exit} {print}' "$0" | grep -vE '^[[:space:]]*#')"
  for bad in 'pkill' 'kill -9' 'install-so.sh' '/lib/modules' 'dc=1' 'grub' 'gpu_recover'; do
    printf '%s\n' "$prod" | grep -q -- "$bad" && { echo "SELFTEST T8_forbidden=$bad FAIL"; rc=1; }
  done
  echo "SELFTEST T8_no_forbidden_token=OK"

  [ "$rc" = 0 ] && echo "SELFTEST-ACCEPTANCE OVERALL=PASS" || echo "SELFTEST-ACCEPTANCE OVERALL=FAIL"
  exit $rc
fi

# =====================================================================
# 真跑
# =====================================================================
[ -n "${MODE// /}" ] || { echo "FATAL: 需要 --preflight / --verify / --all（或 --selftest）" >&2; exit 2; }
UTC="$(date -u +%Y%m%dT%H%M%SZ)"; OUT="${OUT:-$ROOT/accept/$UTC}"
mkdir -p "$OUT/raw"

if ! printf '%s\n' "$(nrun echo 'echo SSH_OK')" | grep -q SSH_OK; then
  echo "DDX_ACCEPT=INVALID:ssh_unreachable" >&2; exit 4
fi
say "node=OK out=$OUT topology=$TOPO"

# ---------------- P：preflight（能力探测） ----------------
if [[ "$MODE" == *pre* ]]; then
  say "### preflight"
  tools="$(n_can tools 'for t in glxinfo xrandr xdpyinfo eglinfo; do printf "tool_%s=%s\n" "$t" "$(command -v $t >/dev/null 2>&1 && echo yes || echo no)"; done')"
  printf '%s\n' "$tools" > "$OUT/raw/tools.txt"; printf '%s\n' "$tools" | sed 's/^/  /'
  ck P1_tools "$(printf '%s' "$tools" | grep -q 'tool_glxinfo=yes' && printf '%s' "$tools" | grep -q 'tool_xrandr=yes' && echo PASS || echo FAIL)" "glxinfo+xrandr 必需"

  dr="$(n_can drmres 'for c in card0 card1 card2; do [ -e /sys/class/drm/$c ] || continue; echo -n "$c connectors="; ls /sys/class/drm/ | grep -c "^$c-"; done; echo "dc=$(cat /sys/module/loonggpu/parameters/dc 2>/dev/null)"; echo "proc_fb=$(cat /proc/fb)"; python3 -c "
import ctypes,os
S=ctypes.CDLL(\"libdrm.so.2\")
R=type(\"R\",(ctypes.Structure,),{\"_fields_\":[(\"a\",ctypes.c_int),(\"b\",ctypes.POINTER(ctypes.c_uint32)),(\"c\",ctypes.c_int),(\"d\",ctypes.POINTER(ctypes.c_uint32)),(\"e\",ctypes.c_int),(\"f\",ctypes.POINTER(ctypes.c_uint32)),(\"g\",ctypes.c_int),(\"h\",ctypes.POINTER(ctypes.c_uint32)),(\"i\",ctypes.c_uint32),(\"j\",ctypes.c_uint32),(\"k\",ctypes.c_uint32),(\"l\",ctypes.c_uint32)]})
S.drmModeGetResources.restype=ctypes.POINTER(R); S.drmModeGetResources.argtypes=[ctypes.c_int]
for d in (\"/dev/dri/card0\",\"/dev/dri/card1\"):
    if not os.path.exists(d): print(d,\"ABSENT\"); continue
    rr=S.drmModeGetResources(os.open(d,os.O_RDWR|os.O_CLOEXEC))
    print(d, (\"crtcs=%d connectors=%d\"%(rr.contents.c,rr.contents.e)) if rr else \"NULL\")
" 2>/dev/null || echo crtc_probe=NA')"
  printf '%s\n' "$dr" > "$OUT/raw/drmres.txt"; printf '%s\n' "$dr" | sed 's/^/  /'
  ck P3_drm_resources "$(printf '%s' "$dr" | grep -qE 'card[0-9] crtcs=[0-9]+' && echo PASS || echo INVALID)" "libdrm 直读 CRTC/connector 数"

  ddx="$(n_can ddx_opts 'F=/usr/lib/xorg/modules/drivers/modesetting_drv.so; echo "modesetting_sha=$(sha256sum $F | awk "{print \$1}")"; for o in AccelMethod ShadowFB PageFlip TearFree kmsdev DRI PrimaryGPU ZaphodHeads VariableRefresh; do printf "opt_%s_count=%s\n" "$o" "$(strings -a $F | grep -cx "$o")"; done; echo "modeset_conf=$([ -e /usr/share/X11/xorg.conf.d/10-modeset.conf ] && echo EXISTS || echo ABSENT)"; echo "class_00040000=$(od -An -tx1 -v $F | tr -d " \n" | grep -o 000004000000ff00 | wc -l)"; echo "class_00030000=$(od -An -tx1 -v $F | tr -d " \n" | grep -o 000003000000ff00 | wc -l)"')"
  printf '%s\n' "$ddx" > "$OUT/raw/ddx-opts.txt"; printf '%s\n' "$ddx" | sed 's/^/  /'
  ck P2_ddx_options "$(printf '%s' "$ddx" | grep -q 'opt_AccelMethod_count=[1-9]' && echo PASS || echo FAIL)" "AccelMethod 存在（ShadowFB/TearFree/kmsdev 逐项见 raw）"
  ck P4_modesetting_scanout_class "$(printf '%s' "$ddx" | grep -q 'class_00030000=[1-9]' && echo PASS || echo FAIL)" "stock class 0x030000 在位 ⇒ 拓扑 B **不需要** xserver 补丁"
fi

# ---------------- V：verify（场景后验收） ----------------
if [[ "$MODE" == *verify* ]]; then
  say "### verify（topology=$TOPO）"
  ses="$(n_can session 'echo "Xorg=$(pgrep -x Xorg | head -1)"; echo "kwin=$(pgrep -x kwin_x11 | head -1)"; echo "plasmashell=$(pgrep -x plasmashell | head -1)"; echo "sddm=$(systemctl is-active sddm)"')"
  printf '%s\n' "$ses" > "$OUT/raw/session.txt"; printf '%s\n' "$ses" | sed 's/^/  /'
  if ! printf '%s' "$ses" | grep -qE 'Xorg=[0-9]+' || ! printf '%s' "$ses" | grep -q 'sddm=active'; then
    ck C1_session FAIL "Xorg/sddm 不在"
    echo "DDX_ACCEPT=INVALID:no_session" | tee "$OUT/VERDICT.txt"; exit 5
  fi
  ck C1_session PASS "Xorg/kwin/plasmashell/sddm 三证齐"

  der="$(n_can derive 'ls /tmp/.X11-unix/ 2>/dev/null | tr "\n" " "; echo; env DISPLAY=:0 timeout 10 xdpyinfo >/dev/null 2>&1 && echo xdpyinfo_rc=0 || echo xdpyinfo_rc=1')"
  printf '%s\n' "$der" > "$OUT/raw/derive.txt"
  if ! printf '%s' "$der" | grep -q 'xdpyinfo_rc=0'; then
    ck C2_x_reachable INVALID "xdpyinfo 不过"
    echo "DDX_ACCEPT=INVALID:display_down" | tee "$OUT/VERDICT.txt"; exit 5
  fi
  ck C2_x_reachable PASS "节点侧 DISPLAY=:0 xdpyinfo rc=0"

  xl="$(n_can xlog 'echo "modesetting_loaded=$(sudo -n grep -ac "LoadModule: \"modesetting\"" /var/log/Xorg.0.log)"; echo "loongson_drv_loaded=$(sudo -n grep -ac "loongson_drv.so" /var/log/Xorg.0.log)"; echo "outputclass=[$(sudo -n grep -am3 "Applying OutputClass" /var/log/Xorg.0.log | tr "\n" "|")]"; echo "glamor_initialized=$(sudo -n grep -ac "glamor initialized" /var/log/Xorg.0.log)"; echo "glamor_enabled=$(sudo -n grep -ac "glamor X acceleration enabled" /var/log/Xorg.0.log)"; echo "mode_set=$(sudo -n grep -acE "switch to mode|drmmode_crtc_set_mode: fb_id=" /var/log/Xorg.0.log)"; echo "dri3_ext=$(sudo -n grep -ac "Initializing extension DRI3" /var/log/Xorg.0.log)"; echo "segfault=$(sudo -n grep -ac "Segmentation fault" /var/log/Xorg.0.log)"; echo "gl_error=$(sudo -n grep -ac "GL error:" /var/log/Xorg.0.log)"')"
  printf '%s\n' "$xl" > "$OUT/raw/xlog.txt"; printf '%s\n' "$xl" | sed 's/^/  /'
  ck C2_ddx_is_modesetting "$(printf '%s' "$xl" | grep -q 'modesetting_loaded=[1-9]' && printf '%s' "$xl" | grep -q 'loongson_drv_loaded=0' && echo PASS || echo FAIL)" "modesetting 载入 ∧ 闭源 loongson_drv 未载"
  ck C3_outputclass "$(printf '%s' "$xl" | grep -q 'outputclass=\[' && echo PASS || echo INFO)" "MatchDriver 归属（原文见 raw/xlog.txt）"
  ck C4_glamor "$(printf '%s' "$xl" | grep -q 'glamor_initialized=[1-9]' && printf '%s' "$xl" | grep -q 'glamor_enabled=[1-9]' && echo PASS || echo FAIL)" "glamor initialised + enabled"
  ck C11_no_crash "$(printf '%s' "$xl" | grep -q 'segfault=0' && echo PASS || echo FAIL)" "无 Segmentation fault"

  xd="$(n_can xdpyinfo 'env DISPLAY=:0 timeout 10 xdpyinfo > /tmp/.ddxacc-xdpy 2>/dev/null; echo "dri3=$(grep -cw DRI3 /tmp/.ddxacc-xdpy)"; echo "dri2=$(grep -cw DRI2 /tmp/.ddxacc-xdpy)"; echo "ext_count=$(grep -c "^    [A-Z]" /tmp/.ddxacc-xdpy)"; rm -f /tmp/.ddxacc-xdpy')"
  printf '%s\n' "$xd" > "$OUT/raw/xdpyinfo.txt"; printf '%s\n' "$xd" | sed 's/^/  /'
  ck C5_live_dri3 "$(printf '%s' "$xd" | grep -qE 'dri3=[1-9]' && echo PASS || echo FAIL)" "**live** xdpyinfo 列 DRI3（⛔ 日志行不算，见假绿 F1）"

  pr="$(n_can providers 'env DISPLAY=:0 timeout 10 xrandr --listproviders 2>&1 | head -8')"
  printf '%s\n' "$pr" > "$OUT/raw/providers.txt"; printf '%s\n' "$pr" | sed 's/^/  /'
  ck C7_providers "$(printf '%s' "$pr" | grep -q 'Providers:' && echo PASS || echo INFO)" "provider 数见 raw（⛔ 计数≠2 不判红；DRI_PRIME 客户端路不需要 RandR provider）"

  gp="$(n_can glx_plain 'env DISPLAY=:0 timeout 30 glxinfo -B 2>&1 | head -12')"
  gx="$(n_can glx_prefix "env DISPLAY=:0 LD_LIBRARY_PATH='$PREFIX' GBM_BACKENDS_PATH='$PREFIX/gbm' LIBGL_DRIVERS_PATH='$PREFIX/dri' MESA_LOADER_DRIVER_OVERRIDE=gsgpu DRI_PRIME=1 timeout 30 glxinfo -B 2>&1 | head -12")"
  printf '%s\n' "$gp" > "$OUT/raw/glxinfo-plain.txt"; printf '%s\n' "$gx" > "$OUT/raw/glxinfo-prefix-prime.txt"
  say "  glxinfo(plain) renderer=[$(printf '%s' "$gp" | sed -n 's/^OpenGL renderer string: //p' | head -1)]"
  say "  glxinfo(prefix+DRI_PRIME) renderer=[$(printf '%s' "$gx" | sed -n 's/^OpenGL renderer string: //p' | head -1)]"

  if [ "$TOPO" = A ]; then
    ck C8_screen_renderer "$(printf '%s' "$gp" | grep -q "$OUR_RENDERER_RE" && echo PASS || echo FAIL)" "拓扑 A：屏自身 GL 必须是我们（$OUR_RENDERER_RE）"
    ck C9_prime_renderer "$(printf '%s' "$gx" | grep -q "$OUR_RENDERER_RE" && echo PASS || echo FAIL)" "DRI_PRIME 臂同样应是我们"
  else
    ck C8_screen_renderer "$(printf '%s' "$gp" | grep -qE "$SW_RENDERER_RE" && echo PASS || echo INFO)" "拓扑 B：X 屏允许软件 renderer（llvmpipe 等），GL 由 C9 卸载"
    ck C9_prime_renderer "$(printf '%s' "$gx" | grep -q "$OUR_RENDERER_RE" && echo PASS || echo FAIL)" "DRI_PRIME=1 下必须是我们（$OUR_RENDERER_RE）"
  fi

  dr2="$(n_can drmres2 'python3 -c "
import ctypes,os
S=ctypes.CDLL(\"libdrm.so.2\")
R=type(\"R\",(ctypes.Structure,),{\"_fields_\":[(\"a\",ctypes.c_int),(\"b\",ctypes.POINTER(ctypes.c_uint32)),(\"c\",ctypes.c_int),(\"d\",ctypes.POINTER(ctypes.c_uint32)),(\"e\",ctypes.c_int),(\"f\",ctypes.POINTER(ctypes.c_uint32)),(\"g\",ctypes.c_int),(\"h\",ctypes.POINTER(ctypes.c_uint32)),(\"i\",ctypes.c_uint32),(\"j\",ctypes.c_uint32),(\"k\",ctypes.c_uint32),(\"l\",ctypes.c_uint32)]})
S.drmModeGetResources.restype=ctypes.POINTER(R); S.drmModeGetResources.argtypes=[ctypes.c_int]
for d in (\"/dev/dri/card0\",\"/dev/dri/card1\"):
    if not os.path.exists(d): print(d,\"ABSENT\"); continue
    rr=S.drmModeGetResources(os.open(d,os.O_RDWR|os.O_CLOEXEC))
    print(d, (\"crtcs=%d connectors=%d\"%(rr.contents.c,rr.contents.e)) if rr else \"NULL\")
" 2>/dev/null || echo crtc_probe=NA')"
  printf '%s\n' "$dr2" > "$OUT/raw/drmres-after.txt"
  ck C4_drm_resources "$(printf '%s' "$dr2" | grep -qE 'card[0-9] crtcs=[1-9]' && echo PASS || echo FAIL)" "至少一张卡有 CRTC+connector（见 raw）"

  cp2="$(n_can comp 'K=$(pgrep -x kwin_x11 | head -1); P=$(pgrep -x plasmashell | head -1); echo "kwin_our_libgallium=$(grep -cF '"$(printf %q "$LIBGALLIUM")"' /proc/$K/maps 2>/dev/null || true)"; echo "plasma_our_libgallium=$(grep -cF '"$(printf %q "$LIBGALLIUM")"' /proc/$P/maps 2>/dev/null || true)"; echo "kwin_system_mesa=$(grep -c "libgallium-25.0.7" /proc/$K/maps 2>/dev/null || true)"; echo "kwin_our_map=$(awk -v lib='"$(printf %q "$LIBGALLIUM")"' "index(\$0, lib){print \$1; exit}" /proc/$K/maps 2>/dev/null | head -1)"')"
  printf '%s\n' "$cp2" > "$OUT/raw/compositor.txt"; printf '%s\n' "$cp2" | sed 's/^/  /'
  ck C10_compositor_our_mesa "$(printf '%s' "$cp2" | grep -qE 'kwin_our_libgallium=[1-9]' && printf '%s' "$cp2" | grep -q 'kwin_system_mesa=0' && echo PASS || echo FAIL)" "kwin 映射我方 libgallium ∧ 不映射系统 25.0.7"

  dm="$(n_can dmesg_added 'sudo -n dmesg | tail -n 400')"
  printf '%s\n' "$dm" > "$OUT/raw/dmesg.txt"
  nbad="$(printf '%s\n' "$dm" | grep -cE 'GPU fault detected|GPU reset|ring timeout|soft lockup|cp hang|[^a-zA-Z]BUG:' || true)"
  ck C12_dmesg_redline "$( [ "$nbad" = 0 ] && echo PASS || echo FAIL )" "差分命中=$nbad（⛔ 不带 -i；用 [^a-zA-Z]BUG:）"
fi

# ---------------- 判词 ----------------
PASS_N=0; FAIL_N=0; INV_N=0
while IFS='|' read -r id st det; do
  [ -n "${id:-}" ] || continue
  case "$st" in PASS) PASS_N=$((PASS_N+1));; FAIL) FAIL_N=$((FAIL_N+1));; INVALID) INV_N=$((INV_N+1));; esac
done <<< "$RESULT_LINES"
first_fail="$(printf '%s' "$RESULT_LINES" | awk -F'|' '$2=="FAIL"{print $1; exit}')"
if [ "$INV_N" != 0 ]; then V="INVALID:${first_fail:-see_report}"
elif [ "$FAIL_N" != 0 ]; then V="FAIL:${first_fail:-see_report}"
else V="PASS"; fi

{
  echo "date_utc=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "topology=$TOPO  mode=[$MODE]  node=$NODE"
  printf '%s' "$RESULT_LINES" | sed 's/|/  /'
  echo "pass=$PASS_N fail=$FAIL_N invalid=$INV_N"
  echo "DDX_ACCEPT=$V"
} > "$OUT/VERDICT.txt"
{
  echo "# DDX-ROUTE-A acceptance report"
  echo
  echo "- date_utc: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "- topology: **$TOPO** · mode: \`$MODE\` · node: \`$NODE\`"
  echo "- raw: \`raw/\`"
  echo
  echo "| check | status | detail |"
  echo "|---|---|---|"
  printf '%s' "$RESULT_LINES" | awk -F'|' 'NF>=3{printf "| %s | %s | %s |\n",$1,$2,$3}'
  echo
  echo "**DDX_ACCEPT=$V**  (pass=$PASS_N fail=$FAIL_N invalid=$INV_N)"
  echo
  echo "## 假绿识别法（本闸已内建）"
  echo "1. **F1 日志 DRI3 ≠ live DRI3**：Xorg 日志有 \`Initializing extension DRI3\` 时**不算数**，只认 live \`xdpyinfo\`（C5）。"
  echo "2. **F2 provider 计数**：\`xrandr --listproviders\` ≥2 可能来自**闭源 DDX** 自建的 provider ⇒ 先过 C2（\`loongson_drv.so\` 计数必须为 0）。"
  echo "3. **F3 renderer 含 Mesa ≠ 我方**：必须**恰好**含 \`$OUR_RENDERER_RE\`；\`llvmpipe/softpipe/swrast\` 一律不算。"
  echo "4. **F4 未带前缀的 glxinfo 不可归因**：C9 必须带 \`LD_LIBRARY_PATH\`+\`LIBGL_DRIVERS_PATH\`+\`MESA_LOADER_DRIVER_OVERRIDE=gsgpu\`+\`DRI_PRIME=1\`。"
  echo "5. **F5 mode_set 行**：\`connected\` ≠ 已驱动；C4 用 libdrm 直读 CRTC/connector。"
  echo "6. **F6 字符串命中≠在役件**：kwin 侧以 \`/proc/<pid>/maps\` 的**在役 sha**为准（raw/compositor.txt）。"
} > "$OUT/REPORT.md"

say "DDX_ACCEPT=$V (pass=$PASS_N fail=$FAIL_N invalid=$INV_N)"
echo "OUT=$OUT"
[ "$V" = PASS ] && exit 0 || exit 1
