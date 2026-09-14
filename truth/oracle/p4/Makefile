# P4 —— interp.p1/p2（0xDC/0xDD）真机功能验证：shader 生成 + C/Python 逐字节互证。
#
# Targets:
#   make            build test_p4（树内 C 编码器）并运行 Python 生成器
#   make test       C 自测 + Python 自测 + C-vs-Python 逐字 cmp（t4 cross-check 方法）
#                   + 变体矩阵（V0..V4）C/Python 逐字互证
#   make clean      清理产物
#
# C 侧用 IN-TREE 编码器（含 R3-c 合入的 interp_p1/p2），Python 侧用 p4_gen.py 自足
# 编码器；两者落盘 p4_c_shaders.bin / p4_py_shaders.bin，`cmp` 证明字节一致。
# 变体矩阵由 p4_variants.py（Python 自足）与 test_p4_variants.c（树内编码器 + V2 原始字节）
# 分别生成 p4_variants_py.bin / p4_variants_c.bin，`cmp` 逐字互证。
# 逐字参考（只读）：tools/isa/shaders/vs_triangle.txt（mbcnt/cndmask 链）与
# fs_interp.txt / interp_slot_*.bin（interp.mov 槽位）。
#
# 另见：p4_harness.c（真机 harness，gcc 直接编译，不在本 Makefile 目标内）。

CC      ?= cc
CFLAGS  ?= -std=c11 -Wall -Wextra -O2
PY      ?= python3

# 树内驱动相对路径（tools/isa/p4 → refs/mesa-modern/.../lg1xx）
TREE = ../../../refs/mesa-modern/src/gallium/drivers/lg1xx

all: test_p4 vs_interp_p1p2.bin fs_interp_p1p2.bin

test_p4: test_p4.c $(TREE)/lg1xx_encoder.c $(TREE)/lg1xx_encoder.h
	$(CC) $(CFLAGS) -I$(TREE) -o $@ test_p4.c $(TREE)/lg1xx_encoder.c

test_p4_variants: test_p4_variants.c $(TREE)/lg1xx_encoder.c $(TREE)/lg1xx_encoder.h
	$(CC) $(CFLAGS) -I$(TREE) -o $@ test_p4_variants.c $(TREE)/lg1xx_encoder.c

vs_interp_p1p2.bin fs_interp_p1p2.bin p4_py_shaders.bin: p4_gen.py
	$(PY) p4_gen.py

p4_variants_py.bin: p4_variants.py
	$(PY) p4_variants.py

test: test_p4 p4_py_shaders.bin
	./test_p4
	$(PY) p4_gen.py
	@echo "=== cross-check: p4_c_shaders.bin vs p4_py_shaders.bin ==="
	cmp p4_c_shaders.bin p4_py_shaders.bin && echo "C encoder == Python encoder (byte-for-byte) OK"

test-variants: test_p4_variants p4_variants_py.bin
	./test_p4_variants
	$(PY) p4_variants.py
	@echo "=== cross-check: p4_variants_c.bin vs p4_variants_py.bin ==="
	cmp p4_variants_c.bin p4_variants_py.bin && echo "C variants == Python variants (byte-for-byte) OK"

clean:
	rm -f test_p4 test_p4_variants p4_c_shaders.bin p4_py_shaders.bin \
	      p4_variants_c.bin p4_variants_py.bin variants_order.txt \
	      vs_interp_p1p2.bin fs_interp_p1p2.bin vs_interp_p1p2.txt fs_interp_p1p2.txt \
	      fs_v*.bin fs_v*.txt

.PHONY: all test test-variants clean
