2026-09-12T20:22:47Z

# RESULT: DDX-ROUTE-A wrap-up: Route C's X / userspace-side "ready-to-run checklist"
> English translation of [RESULT.cn.md](RESULT.cn.md), the Chinese original. If they differ, the original wins.

- **Seat**: `DDX-ROUTE-A` (parent `session-30cf3470-e868-4f27-ad1e-7cdc2d54fe86`). L0 dispatch "wrap-up".
- **Nature**: **purely offline**. ⛔ **This seat did not ssh into the node this round** (D2 holds the lane), did not modify `refs/**`, did not modify `dispatch.md`, did not push.
  All node facts are cited from **the read-only measured originals this seat already wrote to disk in its previous dispatch** (`runs/scratch/desktop-route-a/evidence/**`, readable offline).
- **Verdict**: `DDX_ROUTE_A_PLAYBOOK_READY` (`acceptance.sh --selftest` **all green**, see §2).
- **⚠ An honest scope statement**: this deliverable **settles everything that can be settled offline** (criteria, false-green detection, the ordered procedure, the point-by-point exclusion argument for the closed-source DDX),
  but **keeps 5 `[UNDETERMINED]` items** (§5), and pairs each one with an **in-place verification command**. ⛔ This deliverable contains no "probably / should be" style conclusions.

---

## §0 Deliverables

| File | Contents |
|---|---|
| `PLAYBOOK-DESKTOP-X.cn.md` | **Ready-to-run checklist**: DDX choice + minimal `xorg.conf.d` + point-by-point exclusion argument for the closed-source DDX + ordered stop/start (S0–S5, per-step criteria/stop points/prohibited items) + ten DRI3/PRIME acceptance checks (including false-green detection) + two topologies A/B + a one-page command sequence |
| `acceptance.sh` | **Acceptance gate**: `--preflight` (capability probing) / `--verify --topology A\|B` / `--all` / `--selftest`. Idempotent, read-only, zero node writes. ssh **always `-F /dev/null`**. Output `accept/<UTC>/{raw/**,REPORT.md,VERDICT.txt}` |
| `stub-node.sh` | Offline fake node used by `acceptance.sh --selftest` (same file as `desktop-route-a/stub-node.sh`, byte-identical, sha `7c17b201…`) |
| `SELFTEST-OUTPUT-acceptance.txt` | Self-proof original output (`bash -n` ×2 + 11 assertions) |
| `RESULT.md` (this file) | Delivery notes + self-proof + conclusions + undetermined list |

---

## §1 Direct answers to L0's four questions

### 1. DDX choice + minimal `xorg.conf.d` + **why the closed-source DDX is not needed** (point by point)

**Choose `modesetting` + `AccelMethod "glamor"`** (MIT / in-tree / shipped with `xserver-xorg-core`. Measured this round:
`xserver-xorg-core 2:21.1.16-1.3.lnd.1+deb13u1`, `runs/scratch/desktop-route-a/evidence/10-nodeside-xorg-stack.txt:46`).
Minimal configuration = **one `OutputClass` section** (`MatchDriver` → the DRM name of the scanout card, `Driver "modesetting"`,
`Option "AccelMethod" "glamor"`, `Option "PageFlip" "true"`),
**⛔ do not write `ShadowFB` (L0 order), do not write `GlxVendorLibrary` (it would steer X to the closed-source `libGLX_gsgpu.so.0`), `TearFree` off by default**
(it forces a shadow back-buffer copy-back and actively gives up zero-copy Present). `PrimaryGPU` is **not needed by default** (topology B has only one X screen).

**Four hard reasons the closed-source DDX is not needed** (all verifiable against workspace source):

1. **In the closed-source component, `glamor` and `DRI3` are mutually exclusive**: this is the decisive one.
   `refs/xf86-video-loongson/src/driver.c:737-760`: `// first try glamor, then try EXA` (glamor succeeds ⇒ `exa_enabled` stays FALSE).
   And `driver.c:1586`: `if (pDrmMode->exa_enabled && lsp->is_prime_supported) { … LS_DRI3_Init(pScreen, …) }`.
   ⇒ **With glamor on, DRI3 is never initialized. To get DRI3 you can only run EXA**. We want both "the screen exposes DRI3" and "GL acceleration",
   and the closed-source component cannot provide that combination. `modesetting` provides both.
2. **The `prepare_access` surface is a no-op on the live system**: the closed-source component has a full EXA `PrepareAccess` family
   (`gsgpu_exa.c:56-93`, `etnaviv_exa.c:68-111`, `fake_exa.c:50-93`), but the live reading is
   `EXA Acceleration type: fake` (FULLCHAIN `evidence/30-rootlibs-ddx.txt:537`) ⇒ it goes through `fake_exa_prepare_access`
   (`fake_exa.c:93`) = **pure CPU access**, with no GPU acceleration at all.
3. **The DRI3 device name steers clients to the scanout card**: `dri3.c:363` `dri3_device_name = drmGetDeviceNameFromFd2(pDrmMode->fd)`
   + `driver.c:1591-1597` picks `"lsdc"/"loongson-drm"/"loongson"/"gsgpu"` by chip branch
   ⇒ when the active screen is lsdc, the device handed to clients has nothing to do with our 3D card. The correct answer for topology B is **client offload** (`DRI_PRIME`),
   not forcing the X screen onto our card.
4. **The option surface is narrow and pinned by the vendor**: the full table in `loongson_options.c:36-47` = `SWcursor/kmsdev/ShadowFB/AccelMethod/ExaType/
   PageFlip/ZaphodHeads/Atomic/Debug` ⇒ **no `TearFree`/`DRI`/`PrimaryGPU`**. `PageFlip` defaults to TRUE
   (`driver.c:777-781`). The vendor conf pins `AccelMethod` to `exa` (`evidence/10-…:120,129`) ⇒ glamor was never allowed.

(There is also a 5th, engineering reason: the closed-source stack brings in three more ABI surfaces, `loongson_drv.so` + `libdrm_gsgpu` + the closed-source `libGLX_gsgpu.so.0`.
Historically the GLX segfault landed on the `libglx.so` path, `RESULT-P3-B2.md §1 P-G2`.)

### 2. Ordered stop/start procedure
**S0→S5** in `PLAYBOOK §2`, each step giving **criterion command + expected original output + stop point**:
`stop sddm` → **verify clean exit / card released** (`pgrep -x Xorg|kwin_x11|plasmashell` all empty ∧ `systemctl is-active sddm`=inactive
∧ `/tmp/.X11-unix/` empty ∧ `sudo fuser -v /dev/dri/card{0,1}` no PID. **If non-empty, wait 10 s and recheck. If still non-empty, stop and report to L0**)
→ `modprobe $DC_MODULE` (verify connector + `/proc/fb` + no fault in dmesg) → `start sddm` (wait ≤120 s).
**8 prohibited items**, including: ⛔ `pkill`/`kill -9`/`fuser -k`. ⛔ non-ordered `restart`. ⛔ `modprobe -r` while X holds the card
(evidence from a real failure `lsdc-adopt/STATE-20260912T1818Z.md §1`: Xorg held card0+card1 at the same time, refcount=1). ⛔ reading debugfs
`loonggpu_evict_vram` (evidence from a real failure `RESULT-P3-B2.md:107-122`, node lost contact).
Disconnect handling = **two-stage recovery**: `sudo /usr/sbin/modprobe loongson` → `sudo systemctl restart sddm` (**the order must not be reversed**).

### 3. DRI3/PRIME acceptance
**V1–V10** in `PLAYBOOK §3`: `xdpyinfo|grep -i dri3`, `xrandr --listproviders`, `glxinfo -B` (with/without env + `DRI_PRIME`),
libdrm direct read of CRTC/connector, the **in-service sha** from `/proc/<kwin>/maps`, dmesg in-lock diff.
**6 false-green detections** are built into `acceptance.sh` and can be triggered by `--selftest`:
**F1** the log has `Initializing extension DRI3` but **live `xdpyinfo` does not** ⇒ only trust live (this machine's baseline is exactly this contradiction).
**F2** `providers: 2` may come from the **closed-source DDX** ⇒ first pass "`loongson_drv.so` count=0".
**F3** renderer containing `Mesa` ≠ ours ⇒ it must contain **exactly** `Loongson LG110`.
**F4** `glxinfo` without the prefix is not attributable ⇒ must be run in pairs.
**F5** `connected` ≠ driven ⇒ libdrm direct read of CRTC count.
**F6** only grepping file names without looking at the inode ⇒ the sha of the maps line is authoritative.

### 4. Relationship with lsdc (two topologies)
- **Topology A (DC owns one card exclusively)**: `MatchDriver "loonggpu"|"gsgpu"` → `modesetting` + glamor + **inject our prefix into X**.
  Acceptance requires **`glxinfo` without env to report renderer = `Loongson LG110`**.
  ⚠ **Structurally impossible under `dc=0`**: this seat measured that card as `crtcs=0/connectors=0` (`runs/scratch/desktop-route-a/evidence/30-nodeside-drmres.txt`).
  The DC/variant must first actually provide CRTC+connector.
- **Topology B (lsdc drives the screen + gsgpu render-only, preferred)**: stock `modesetting` takes over the scanout card
  (the class `0x030000` match is **already in place**, measured `class_00030000=1` / `class_00040000=0`
  ⇒ **topology B needs no xserver patch**). **⛔ Do not inject our prefix into X**
  (glamor brings up EGL on the screen's own fd: `refs/…/loongson_glamor.c:111`. Our winsys only uses the fd it is handed:
  `src/driver/src/gallium/winsys/lg1xx/drm/lg1xx_winsys.c:404` ⇒ forcing our driver onto lsdc's fd would only make glamor fail to start).
  Instead, the **compositor** carries the prefix + **`DRI_PRIME=1`**, and acceptance = **renderer of `DRI_PRIME=1 glxinfo -B` = `Loongson LG110`**.

---

## §2 Self-proof (offline, zero ssh / zero node)

Original text of `SELFTEST-OUTPUT-acceptance.txt`: `bash -n` on both files rc=0. `acceptance.sh --selftest` **all 11 items OK**:
`T1` topology B positive case · **`T2` false green F1 (DRI3 in log / not live ⇒ judged red, with the assertion "must not PASS")** ·
**`T3` false green F2 (providers=2 but closed-source `loongson_drv.so` loaded ⇒ judged red)** · `T4` client falls back to softpipe ⇒ judged red ·
`T5` display dropped ⇒ `INVALID` · `T6` topology A positive case · `T7` preflight · **`T8` ssh must carry `-F /dev/null` ∧ the production half has no prohibited tokens**.
`SELFTEST-ACCEPTANCE OVERALL=PASS`.

**2 real defects found and fixed on the spot during self-proof** (recorded):
1. **An acceptance item referenced a fixture the selftest had not laid down** (`drmres2`) ⇒ positive case false red. **Fix**: add the fixture (and keep a control for another
   defect of the same kind: `segfault=0` was missing at one point, making `C11_no_crash` false red).
2. **A python rewrite injected an extra quote** (`drmres2""`) ⇒ `bash -n` immediately reported a syntax error. **Fix**: targeted `sed` fix + rerun `bash -n`.
   ⇒ Both belong to the family that slips through when "self-testing only does `bash -n` / only runs positive cases" (same lesson as `GOV-0842` instrument defect #4).

---

## §3 Point-by-point mapping to the L0 dispatch

| L0 requirement | Where it lands |
|---|---|
| 1. DDX choice + minimal `xorg.conf.d` (trade-offs for `AccelMethod glamor`/`DRI 3`/`PageFlip`/`TearFree`/`PrimaryGPU`) | `PLAYBOOK §1.3` (per-item trade-off table, including the "only write options that exist" discipline) |
| 1'. Why the closed-source DDX is not needed (against clauses such as `prepare_access`) | `PLAYBOOK §1.2` (4 hard reasons + a dedicated `prepare_access` item) |
| 2. Ordered stop/start (`stop sddm → verify clean exit / card released → insmod → start X`) | `PLAYBOOK §2` S1–S4 (criteria/expectations/stop points) + §2.2 8 prohibited items |
| 3. DRI3/PRIME acceptance (`xdpyinfo`/`glxinfo -B`/`xrandr --listproviders`/`DRI_PRIME`) | `PLAYBOOK §3` V1–V10 + §3.4 6 false greens. `acceptance.sh --verify` runs them automatically |
| 4. Relationship with lsdc: two topologies A/B + their configuration and criteria | `PLAYBOOK §4.1/§4.2/§4.3` (including the `PrimaryGPU` criteria table) |
| Deliver `PLAYBOOK-DESKTOP-X.cn.md` / `acceptance.sh` (idempotent, `--selftest` passes, ssh always `-F /dev/null`) / `RESULT.md` | ✅ three files + `stub-node.sh` + `SELFTEST-OUTPUT-acceptance.txt` |
| ⛔ Offline: no ssh into the node / no changes to `refs/**` / no changes to `dispatch.md` / no push | ✅ (this round **zero ssh**, read files only) |

---

## §4 Shortest path for D2 (our recommendation)

1. **Take topology B first**: `--preflight` → ordered `stop/verify clean/modprobe/start` → `--verify --topology B`.
   It **needs no xserver patch** (stock class `0x030000` is in place), no closed-source DDX, and no `dc=1`.
2. If `V4(b)` (the renderer under `DRI_PRIME=1`) does not hit `Loongson LG110`, localize in the order **V1 → V3 → V8**:
   first confirm live DRI3 (V1), then confirm the screen's own renderer and CRTC (V3/V8), and only then suspect the Mesa loader did not recognize the second card.
3. If you end up in the "scanout card is class `0x04`" form (topology A), **first read** `outputclass=[…]` and
   `modesetting_loaded=` in `raw/xlog.txt`: this directly answers "can an explicit `OutputClass` bypass the PCI check in `ms_device_match`" (§5 undetermined item 3).

---

## §5 `[UNDETERMINED]` list (**must read before executing. Each item has an in-place verification command**)

| # | Undetermined item | In-place verification | Impact |
|---|---|---|---|
| 1 | The **DRM name** of the scanout card as X sees it (`loongson`? `lsdc`? `loongson-drm`?) | `sudo grep -aE 'Applying OutputClass\|loading driver' /var/log/Xorg.0.log` | How to write `MatchDriver` in `PLAYBOOK §1.3`. If needed, list several sections side by side |
| 2 | The **option set** of this machine's `modesetting` build (`TearFree`/`kmsdev`/`DRI`/`PrimaryGPU`/`ShadowFB`) | `for o in …; do strings -a $F \| grep -cx "$o"; done` (`PLAYBOOK §1.4`) | Only write options that exist. Unknown options silently have no effect = a source of false greens |
| 3 | **Can an explicit `OutputClass Driver "modesetting"` bypass the PCI check in `ms_device_match`** (key for topology A) | Look at `outputclass=[…]` + `modesetting_loaded=` in `raw/xlog.txt` | Decides whether topology A needs the `9eeb2aa4` patch |
| 4 | Whether `DRI_PRIME=1` **really selects renderD128** in this platform's Mesa loader | The (a)(b)(c) triple run in `PLAYBOOK §3.1` | Core criterion for topology B |
| 5 | **The EGL driver used by glamor** under topology B (system `kms_swrast` or something else) | `sudo grep -aE 'glamor X acceleration enabled\|glamor initialized' /var/log/Xorg.0.log` | Decides whether the screen itself can do DRI3 (V1) |

**Also: out of scope** (explicitly not judged): "correct image" (the final cost of tiling/stride/metadata). This deliverable only judges
"whether our Mesa is really loaded/selected + whether DRI3/PRIME works". The vendor TILED4 7680-vs-8192 per-band misalignment of 2048 B
(`runs/scratch/decl-timing/RESULT.md §4.4`) is a disease of **topology A / the vendor DC**. Topology B uses `DRM_FORMAT_MOD_LINEAR`
(the lg1xx export side already sets LINEAR, `lsdc-adopt/PLAN-lsdc-v2.md §1.2`) and **in theory does not go through** that geometry,
but **it must be confirmed by measurement inside the window with `LG1XX_STRIDE_TRUTH=1`**. ⛔ Assuming it is not allowed.
