# r5_opmap -- R5 补采剩余缺口单测。
#
# 权威机器字来源（三条独立通道）：
#   interp.p1/p2       -> 闭源捕获 tools/drm/capture/textured_closed/fs_text.bin
#   buffer_format_xyz  -> 反汇编 libloong-gpucomp.so.1 (.rodata (prefix<<24|opcode) 表)
#   VOP3/DS/SOPP       -> 离线 gpucomp dump（sampler.py -> out/gpucomp/*.text）
# C 侧（test_r5.c，自包含编码器）与 py 侧（test_r5.py，r5_opmap.py）各自重编码并
# 逐字断言，互证一致。纯 CPU，零 GPU、零 /dev/dri。
#
# Targets:
#   make            build test_r5
#   make test       build + run C test + run py test
#   make dump       re-run offline sampler (regenerate out/gpucomp/*.s/.text)
#   make clean      remove artifacts
#
# Acceptance: both print "r5_opmap {C,py} self-test PASSED".

CC      ?= cc
CFLAGS  ?= -std=c11 -Wall -Wextra -O2
PY      ?= python3

all: test_r5

test_r5: test_r5.c
	$(CC) $(CFLAGS) -o $@ test_r5.c

test: test_r5
	./test_r5
	$(PY) test_r5.py

dump:
	$(PY) sampler.py

clean:
	rm -f test_r5

.PHONY: all test dump clean
