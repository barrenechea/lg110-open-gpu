#!/usr/bin/env python3
"""objdump_range.py — disassemble [vaddr, end) of the closed gpucomp library.

usage: objdump_range.py 0x1b01ec0 [+0x120]
       objdump_range.py 0x1b01ec0 0x1b01f60
Reads runs/scratch/gpucomp-align/exports/name_vaddr.txt to resolve a default end
(the next higher exported symbol).
"""
import subprocess, sys, os

SO = "/home/lionude/lg110-dev/vendor/proprietary/libloong-gpucomp.so.1"
NV = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "exports", "name_vaddr.txt")


def load_syms():
    syms = []
    with open(NV) as f:
        for line in f:
            p = line.split()
            if len(p) >= 2:
                try:
                    syms.append((int(p[0], 16), p[1]))
                except ValueError:
                    pass
    syms.sort()
    return syms


def main():
    syms = load_syms()
    start = int(sys.argv[1], 16)
    if len(sys.argv) > 2:
        end = int(sys.argv[2], 16)
    else:
        nxt = [a for a, _ in syms if a > start]
        end = min(nxt) if nxt else start + 0x200
    out = subprocess.run(["loongarch64-linux-gnu-objdump", "-d",
                          "--start-address=%d" % start, "--stop-address=%d" % end, SO],
                         capture_output=True, text=True).stdout
    lines = [l for l in out.splitlines() if ":\t" in l]
    print("# range 0x%x..0x%x  (%d insns)" % (start, end, len(lines)))
    for l in lines:
        print(l)
    # also show strings referenced? no


if __name__ == "__main__":
    main()
