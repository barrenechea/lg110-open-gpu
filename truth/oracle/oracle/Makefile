# lg1xx shader-oracle (LG1XX_SHADER_ORACLE=1) standalone offline unit test.
#
# Zero GPU / zero /dev/dri / zero Mesa build tree: it compiles the *driver's*
# lg1xx_oracle.c with -DLG1XX_ORACLE_STANDALONE and links it against a two-line
# os_get_option shim plus the real helper script (which runs the closed compiler
# in a child process).  The tests assert the zero-behaviour gate, byte
# equivalence with the LG1XX_VS_BIN/LG1XX_FS_BIN golden path, the fallback /
# strict / timeout paths and the live .ll backend.
#
# Targets:
#   make        build test_oracle
#   make test   build + run (root = repo root)
#   make clean

CC      ?= cc
CFLAGS  ?= -std=c11 -Wall -Wextra -O1 -g

ROOT   = ../../..
LG1XX  = $(ROOT)/refs/mesa-modern/src/gallium/drivers/lg1xx

INC    = -I$(LG1XX)
DEFS   = -DLG1XX_ORACLE_STANDALONE -D_GNU_SOURCE

all: test_oracle

lg1xx_oracle_standalone.o: $(LG1XX)/lg1xx_oracle.c $(LG1XX)/lg1xx_oracle.h \
                           $(LG1XX)/lg1xx_shader.h
	$(CC) $(CFLAGS) $(DEFS) $(INC) -c $(LG1XX)/lg1xx_oracle.c -o $@

test_shim.o: test_shim.c
	$(CC) $(CFLAGS) -c $< -o $@

test_oracle.o: test_oracle.c $(LG1XX)/lg1xx_oracle.h $(LG1XX)/lg1xx_shader.h
	$(CC) $(CFLAGS) $(DEFS) $(INC) -c $< -o $@

test_oracle: test_oracle.o test_shim.o lg1xx_oracle_standalone.o
	$(CC) $(CFLAGS) $^ -o $@

test: test_oracle
	./test_oracle $(abspath $(ROOT))

clean:
	rm -f test_oracle *.o

.PHONY: all test clean
