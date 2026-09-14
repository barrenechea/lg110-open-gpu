/*
 * os_time.h — minimal util/os_time shim for the lg1xxv independent build.
 *
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 * SPDX-License-Identifier: MIT
 *
 * The lg1xx gallium winsys uses only os_time_get_nano() (a CLOCK_MONOTONIC
 * nanosecond clock, used for absolute WAIT_CS/GEM_WAIT_IDLE deadlines).  Mesa
 * implements it in util/os_time.c (which needs detect_os.h, c11/time.h,
 * u_atomic.h, u_overflow.h).  This shim provides the identical monotonic
 * semantics directly via clock_gettime(CLOCK_MONOTONIC), so the independent
 * lg1xxv build does not need the mesa util object tree.
 */
#ifndef OS_TIME_H
#define OS_TIME_H

#include <stdint.h>
#include <time.h>

static inline int64_t
os_time_get_nano(void)
{
   struct timespec ts;

   clock_gettime(CLOCK_MONOTONIC, &ts);
   return (int64_t)ts.tv_sec * 1000000000LL + (int64_t)ts.tv_nsec;
}

#endif /* OS_TIME_H */
