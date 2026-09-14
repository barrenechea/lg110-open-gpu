/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 */

#ifndef LG1XX_PUBLIC_H
#define LG1XX_PUBLIC_H

struct pipe_screen;
struct lg1xx_winsys;

struct pipe_screen *lg1xx_screen_create(struct lg1xx_winsys *ws);

#endif
