/*
 * u_memory.h — minimal util/memory shim for the lg1xxv independent build.
 *
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 * SPDX-License-Identifier: MIT
 *
 * The lg1xx gallium winsys (src/gallium/winsys/lg1xx/drm/lg1xx_winsys.c)
 * includes <util/u_memory.h> for CALLOC_STRUCT / FREE.  Mesa's real
 * u_memory.h drags in util/u_debug.h + os_memory.h (and a long transitive
 * chain of generated/arch headers).  This shim provides the exact subset the
 * winsys uses, in terms of plain libc, so the lg1xxv independent build does
 * NOT need the mesa util include tree.
 *
 * Semantics are identical to mesa's: CALLOC_STRUCT(T) is calloc(1,sizeof(T)),
 * FREE(p) is free(p).  The winsys never uses the *_CL / align_* variants.
 */
#ifndef U_MEMORY_H
#define U_MEMORY_H

#include <stdlib.h>
#include <assert.h>

#define MALLOC(_size)        malloc(_size)
#define CALLOC(_count, _size) calloc(_count, _size)
#define FREE(_ptr)           free(_ptr)

#define MALLOC_STRUCT(T)  ((struct T *) malloc(sizeof(struct T)))
#define CALLOC_STRUCT(T)  ((struct T *) calloc(1, sizeof(struct T)))

#endif /* U_MEMORY_H */
