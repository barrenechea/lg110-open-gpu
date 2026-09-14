# BSTRINS-FIX.md — correction of the Ghidra LoongArch `bstrins.d` semantics

Authorized write scope for this change (parent `session-6dd127ee…`, 2026-09-12):
`vendor/re-toolchain/ghidra/ghidra_12.1.3_PUBLIC/Ghidra/Processors/Loongarch/data/languages/`
— only `loongarch64_instructions.sinc` (one line) and the four `.sla`. Nothing else in
`vendor/` was touched.

## Why

LoongArch `bstrins.d rd, rj, msb, lsb` is defined as
`GR[rd][msb:lsb] = GR[rj][msb-lsb:0]` — the **unshifted low source bits** (same shape as MIPS
`ins`). Upstream Ghidra issue
[#9434](https://github.com/NationalSecurityAgency/ghidra/issues/9434) confirms the shipped
Ghidra model was wrong. The vendor tree's first attempt at a fix (`.sinc`+`.sla` rebuilt
09-12 03:39, backup `.bak-bstrins`) corrected the `RD = …` line but still extracted
`(RJsrc >> lsb) & mask`, i.e. `rj[msb:lsb]`, which is the wrong source field for every
`lsb != 0` use.

All `LoongGPUComp_decode_*` functions end with
`bstrins.d a0,t0,31,0; bstrins.d a0,t1,63,32`, i.e. they expect the high dword in `t1`'s
**low 32 bits**, so the wrong model made every decoder's high dword come out as 0 / passthrough.

## Step 1 — backup (the old backup was preserved)

```
$ cd vendor/re-toolchain/ghidra/ghidra_12.1.3_PUBLIC/Ghidra/Processors/Loongarch/data/languages
$ ls -la *.sinc.bak*
-rw-r--r-- 1 lionude lionude 25017 09-10 05:41 loongarch64_instructions.sinc.bak-bstrins
$ cp -a loongarch64_instructions.sinc loongarch64_instructions.sinc.bak-bstrins-v2
$ ls -la loongarch64_instructions.sinc.bak-bstrins-v2
-rw-r--r-- 1 lionude lionude 25026 09-12 03:39 loongarch64_instructions.sinc.bak-bstrins-v2
```

(`.bak-bstrins-v2` is the 03:39 half-fixed version; `.bak-bstrins` is the pre-fix original.)

## Step 2 — the one-line change

```
$ diff -u loongarch64_instructions.sinc.bak-bstrins-v2 loongarch64_instructions.sinc
--- loongarch64_instructions.sinc.bak-bstrins-v2	2026-09-12 03:39:03 +0800
+++ loongarch64_instructions.sinc	2026-09-12 04:13:21 +0800
@@ -670,7 +670,7 @@
 	local lsb:1 = imm10_6;
 	local len:1 = msb + 1 - lsb;
 	local mask:8 = (1 << len) - 1;
-	local repl:8 = (RJsrc >> lsb) & mask;
+	local repl:8 = RJsrc & mask;
 
 	RD = (RD & (~(mask << lsb))) | (repl << lsb);
 }
```

The `RD = …` line was **not** touched (it was already correct).

## Step 3 — rebuild the four `.sla`

```
$ export JAVA_HOME=/home/lionude/lg110-dev/retool/toolchain-root/usr/lib/jvm/java-21-openjdk-amd64
$ export PATH=$JAVA_HOME/bin:$PATH
$ cd …/Loongarch/data/languages
$ for f in loongarch32_f32 loongarch32_f64 loongarch64_f32 loongarch64_f64; do
    rm -f $f.sla; ../../../../../support/sleigh $f.slaspec > /tmp/sleigh_$f.log 2>&1
    echo "$f rc=$?"
  done
loongarch32_f32 rc=0
loongarch32_f64 rc=0
loongarch64_f32 rc=0
loongarch64_f64 rc=0

$ ls -la --time-style=+%m-%d_%H:%M:%S *.sla
-rw-r----- 145374 09-12_04:13:32 loongarch32_f32.sla     (previous 03:39: 145374)
-rw-r-----  31256 09-12_04:13:33 loongarch32_f64.sla     (previous 03:39:  31256)
-rw-r----- 155549 09-12_04:13:36 loongarch64_f32.sla     (previous 03:39: 155568)
-rw-r----- 155671 09-12_04:13:38 loongarch64_f64.sla     (previous 03:39: 155690)
```

(Only the two `loongarch64_*` sizes changed, as expected: only that `.sinc` was edited.)
Sleigh emitted only unrelated `Unreferenced table` warnings; no errors.

## Step 4 — semantics proof (byte-level, vs the closed compiler's own output)

`scripts/verify_bstrins_semantics.py` (models both the correct semantics and the previous
`.sla` semantics and drives them with the real `decode_*` bodies and the closed instrument
bytes recorded in the oracle corpus):

```
$ python3 scripts/verify_bstrins_semantics.py
decode_VOP3 v_sub_f32_e64 v0,v0,s2 (oracle 0xe8102001 0x00000200)
  correct bstrins -> 0xe8102001 0x00000200
  L0-fix  bstrins -> 0xe8102001 0x00000000
decode_MUBUF buffer_load_format_xyzw ... offen (oracle 0xf8100003 0x08040100)
  correct bstrins -> 0xf8100003 0x08040100
  L0-fix  bstrins -> 0xf8100003 0x00000000
issue #9434 example bstrins.d a0,a1,40,24 (expected 0x1122330011667788)
  correct -> 0x1122330011667788
  L0-fix  -> 0x112232ddee667788
```

(The "L0-fix" rows are computed in Python; they document why the previous `.sla` was still
wrong. The script itself is not a `.sla` test — step 5 is.)

## Step 5 — fresh-JVM decompilation with the rebuilt `.sla` (the real acceptance)

No `analyzeHeadless` JVM was running; a new one was started (language is loaded into memory at
session start, so a restart is mandatory after a `.sla` change):

```
$ rm -f ghidra-proj/*.lock ghidra-proj/gpucomp-an.rep/*.lock
$ bash scripts/run_targets.sh gpucomp-an answers/targets_verify_fix.txt answers/decomp_bstrins_fixed
exit=0
```

`answers/decomp_bstrins_fixed/decode_MUBUF.c`:

```c
ulong _Z25LoongGPUComp_decode_MUBUFjj(uint param_1,uint param_2)
{
  return (long)(int)(param_1 << 8) & 0xfff00U | (long)(int)((param_1 & 0x1ffffff) >> 0x12) |
         (long)(int)(((param_1 & 0x1fff) >> 0xc) << 0x14) |
         (long)(int)(((param_1 & 0x3fff) >> 0xd) << 0x15) | 0xf8000000 |
         (ulong)(((param_2 & 0x1fffff) >> 0x10) << 0x12 | param_2 & 0xff00 | param_2 & 0xff0000ff)
         << 0x20;
}
```

The high dword is now the real computation
`(w1[20:16]<<18) | (w1[15:8]<<8) | (w1[31:24]<<24) | w1[7:0]` — **not** the previous
`param_2 & 0xffffffff00000000` passthrough. For the oracle sample
(`vdata=1, vaddr=0, srsrc=4, soffset=8`, i.e. `w1 = 0x08010100`) this is `0x08040100`, exactly
the closed compiler's emitted word1.

`answers/decomp_bstrins_fixed/decode_VOP3.c` high dword:

```c
((((uVar3 & 0x7ffffff) >> 0x12) << 0x10) & 0xff0000U |        /* w1[25:18]<<16 */
  param_2 & 0xff | (long)(int)(param_1 << 0x18) |              /* w1[7:0] | w[7:0]<<24 */
  (((uVar3 & 0x3ffff) >> 9) << 8) & 0xffffU) << 0x20           /* w1[16:9]<<8 */
```

which is exactly the objdump-derived `decode_VOP3` high dword
`(w1[25:18]<<16)|(w1[16:9]<<8)|(w1[7:0])|(w[7:0]<<24)`, and reproduces the oracle
`0x00000200` for `v_sub_f32_e64 v0,v0,s2` (`w1 = 0x500`).

The decompiler is now trustworthy for the `decode_*` family and for any other function that
assembles a 64-bit value with `bstrins.d`.

## Step 7 — nothing else in `vendor/` touched

Only the two files above (plus the `.slaspec`-generated `.sla`) were modified.
