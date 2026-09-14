# Copyright 2026 Loongson LG110 (7A2000) open-source driver project
# SPDX-License-Identifier: MIT

files_lg1xx = files(
  'lg1xx_arena.c',
  'lg1xx_arena.h',
  'lg1xx_compiler.c',
  'lg1xx_compiler.h',
  'lg1xx_context.c',
  'lg1xx_context.h',
  'lg1xx_encoder.c',
  'lg1xx_encoder.h',
  'lg1xx_oracle.c',
  'lg1xx_oracle.h',
  'lg1xx_readback.c',
  'lg1xx_readback.h',
  'lg1xx_screen.c',
  'lg1xx_screen.h',
  'lg1xx_shader.h',
  'lg1xx_state.c',
  'lg1xx_state.h',
  'lg1xx_state_map.c',
  'lg1xx_state_map.h',
  'lg1xx_texture.c',
  'lg1xx_texture.h',
  'lg1xx_public.h',
)

# M2a: ACO skeleton (lg1xx_aco/).  Semantic SSA IR / isel / scheduler / RA are
# encoding-agnostic stubs mirroring src/amd/compiler/; the assembler is the
# encoding layer, delegating every bit decision to lg1xx_encoder.c.  Self
# contained (C++17, no NIR/AMD headers) and linked into liblg1xx.
files_lg1xx_aco = files(
  'lg1xx_aco/lg1xx_aco_ir.h',
  'lg1xx_aco/lg1xx_aco_ir.cpp',
  'lg1xx_aco/lg1xx_aco_assembler.h',
  'lg1xx_aco/lg1xx_aco_assembler.cpp',
  'lg1xx_aco/lg1xx_aco_pipeline.h',
  'lg1xx_aco/lg1xx_aco_pipeline.cpp',
  'lg1xx_aco/lg1xx_aco_ra.h',
  'lg1xx_aco/lg1xx_aco_ra.cpp',
  'lg1xx_aco/lg1xx_aco_scheduler.h',
  'lg1xx_aco/lg1xx_aco_scheduler.cpp',
  'lg1xx_aco/instruction_selection/lg1xx_aco_isel.h',
  'lg1xx_aco/instruction_selection/lg1xx_aco_isel.cpp',
)

liblg1xx = static_library(
  'lg1xx',
  [files_lg1xx, files_lg1xx_aco],
  gnu_symbol_visibility : 'hidden',
  # LG1XX_HAVE_NIR: build the NIR entry points (lg1xx_compile_nir / ACO bridge).
  # LG1XX_ACO_LINKED: the ACO sources are compiled into liblg1xx.a here, so
  # lg1xx_compiler.c references lg1xx_aco_compile_nir STRONGLY (a weak ref would
  # not pull the archive member and the bridge would be NULL -> B3 fallback).
  # The standalone tests (tools/isa/b3) build without LG1XX_ACO_LINKED and keep
  # the weak reference.
  c_args : ['-DLG1XX_HAVE_NIR', '-DLG1XX_ACO_LINKED'],
  # M2b: the lg1xx_aco/*.cpp isel/pipeline gain their NIR entry points under
  # LG1XX_HAVE_NIR; c_args above covers C only, so mirror it for C++.
  cpp_args : ['-DLG1XX_HAVE_NIR', '-DLG1XX_ACO_LINKED'],
  include_directories : [
    inc_include, inc_src, inc_gallium, inc_gallium_aux, inc_gallium_winsys,
  ],
  link_with : [liblg1xxwinsys],
  dependencies : [idep_mesautil, idep_nir_headers],
)

driver_lg1xx = declare_dependency(
  compile_args : '-DGALLIUM_LG1XX',
  link_with : [liblg1xx, liblg1xxdrm],
  dependencies : idep_nir,
)
