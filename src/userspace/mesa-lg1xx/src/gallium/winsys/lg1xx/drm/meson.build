# Copyright 2026 Loongson LG110 (7A2000) open-source driver project
# SPDX-License-Identifier: MIT

liblg1xxwinsys = static_library(
  'lg1xxwinsys',
  'lg1xx_winsys.c',
  'lg1xx_vamgr.c',
  gnu_symbol_visibility : 'hidden',
  include_directories : [
    inc_include, inc_src, inc_gallium, inc_gallium_aux, inc_gallium_winsys,
  ],
  dependencies : [idep_mesautil],
)

liblg1xxdrm = static_library(
  'lg1xxdrm',
  'lg1xx_drm_winsys.c',
  gnu_symbol_visibility : 'hidden',
  include_directories : [
    inc_include, inc_src, inc_gallium, inc_gallium_aux, inc_gallium_winsys,
    inc_gallium_drivers,
  ],
  link_with : [liblg1xxwinsys],
  dependencies : [idep_mesautil],
)
