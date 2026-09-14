/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 *
 * Thin winsys wrapper: glues the self-contained ioctl layer
 * (lg1xx_winsys.c) to the gallium driver (lg1xx_screen_create()).
 *
 * Modeled on etnaviv's src/gallium/winsys/etnaviv/drm/etnaviv_drm_winsys.c.
 */

#include "util/u_screen.h"

#include "lg1xx_winsys.h"
#include "lg1xx_drm_public.h"
#include "lg1xx/lg1xx_public.h"

static struct pipe_screen *
screen_create(int fd, const struct pipe_screen_config *config, struct renderonly *ro)
{
   struct lg1xx_winsys *ws = lg1xx_winsys_create(fd);

   if (!ws)
      return NULL;

   return lg1xx_screen_create(ws);
}

struct pipe_screen *
lg1xx_drm_screen_create(int fd)
{
   return u_pipe_screen_lookup_or_create(fd, NULL, NULL, screen_create);
}
