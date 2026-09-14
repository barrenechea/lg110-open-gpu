/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 */

#ifndef LG1XX_DRM_PUBLIC_H
#define LG1XX_DRM_PUBLIC_H

struct pipe_screen;

struct pipe_screen *lg1xx_drm_screen_create(int fd);

#endif
