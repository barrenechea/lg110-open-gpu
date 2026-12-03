# RULES.md: development discipline (9 rules | violation = failure)
> English translation of [RULES.cn.md](RULES.cn.md), the Chinese original. If they differ, the original wins.

> Every rule comes from a real incident. The full incident narratives of the old 14-rule version were not part of the public export.

1. **Single writer**: at any moment only 1 agent writes the target artifact. The others submit patches and do not edit in place.
2. **Only reproducible counts as delivered**: every conclusion comes with "command + sha256". **Narrative earns no points.**
3. **Cited objects must not change**: evidence is snapshotted the moment it is cited. Inside the frozen reference set (`truth/`, `vendor/`, `docs/manual/`, `build/env/`, `retool/`) writing is forbidden and running `git` is forbidden.
4. **Close before opening**: while the previous load-bearing item is not closed, do not open a new line. **Concurrency = number of unclosed load-bearing items.**
5. **The red team must falsify**: the red team and the main attack share only raw evidence, not reasoning. If no counterexample can be given, write "could not falsify, reason: …".
6. **Node facts are only marked asof**: data from the node `<testbed-node>` is frozen at the last point in time and explicitly labeled. At any moment only one seat may occupy the node.
7. **Three real-hardware gates**: ① the reboot gate must observe a **falling edge** before judging the node back online. ② Backups must land on a path where it is clearly known whether it will be wiped, and the host side keeps a byte-for-byte copy. ③ **Rollback failure = this round failed**, and must not be recorded as completed.
8. **Manifest generated last**: `manifests/MANIFEST.sha256` must be generated after the anchored files are finalized. After that, no anchored file may be written.
9. **Closed-source only as a target**: the proprietary parts in `vendor/proprietary/` (8 `.so` + firmware) **do not go into deliverables and are not source-level evidence**. They may only serve as truth targets and for behavior interpretation. The GPL kernel source in `vendor/kernel-gpl/` **may be read and ported** (keep GPL + attribution).

10. **External sources only as hypothesis sources**: authorized by the human owner (2026-09-14): it is allowed to cite the public GFX8/AMDGPU ecosystem (AMD public ISA documents, the LLVM AMDGPU backend, RADV/amdgpu source) as a **hypothesis generator**, to speed up the design and naming of differential experiments. Hard boundaries: ① it is **not a criterion**: any conclusion derived from an external source must be verified in this repo with a reproducible command (or real-hardware observation) before it may enter `truth/`. ② When it conflicts with this repo's ISA truth, **`truth/isa/instbits.tsv` wins**, and the disagreement itself is recorded as a finding. ③ Mnemonics with the `LGXX_*` prefix = Loongson fork additions. External sources **do not override** them, only this repo's tables + closed-source behavior targets can.

---

**Three questions before acting**: ① Will this move the single load-bearing defect forward? ② Can someone else reproduce my conclusion with one command? ③ Am I opening yet another new line?
