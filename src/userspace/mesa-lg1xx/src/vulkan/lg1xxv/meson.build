# lg1xxv — LG110 (7A2000) Vulkan ICD, standalone meson project (V1.2).
#
# Does NOT integrate with the mesa meson build.  Build the shared object and
# generate the ICD manifest with an absolute library path:
#
#   meson setup builddir . && meson compile -C builddir
#
# Output: builddir/libvulkan_lg1xx.so and builddir/lg1xxv_icd.loongarch64.json
#
# V1.2 links the four gallium assets verbatim (no source modification) with the
# same include shims as the Makefile.  The `make check` path is the canonical
# offline verification; this meson file just keeps the equivalent build alive.
project(
  'lg1xxv-vulkan-icd',
  'c',
  version : '0.1.2',
  default_options : ['c_std=c11', 'warning_level=2'],
)

add_project_arguments('-D_GNU_SOURCE', language : 'c')

vulkan_headers = include_directories('include')
mesa_include   = include_directories('../../../include')
winsys_include = include_directories('../../gallium/winsys/lg1xx/drm')
winsys_top     = include_directories('../../gallium/winsys')
driver_include = include_directories('../../gallium/drivers/lg1xx')

lg1xxv_sources = files(
  'lg1xxv_common.c',
  'lg1xxv_entrypoints.c',
  'lg1xxv_instance.c',
  'lg1xxv_physical_device.c',
  'lg1xxv_device.c',
  'lg1xxv_winsys.c',
  'lg1xxv_clear.c',
  'lg1xxv_device_memory.c',
  'lg1xxv_image.c',
  'lg1xxv_queue.c',
  'lg1xxv_cmd_buffer.c',
  'lg1xxv_sync.c',
  # gallium assets linked verbatim (red-line compliant: no source change)
  '../../gallium/winsys/lg1xx/drm/lg1xx_winsys.c',
  '../../gallium/winsys/lg1xx/drm/lg1xx_vamgr.c',
  '../../gallium/drivers/lg1xx/lg1xx_state.c',
  '../../gallium/drivers/lg1xx/lg1xx_state_map.c',
  '../../gallium/drivers/lg1xx/lg1xx_readback.c',
)

version_script = files('lg1xxv.map')

lg1xxv_icd = shared_library(
  'vulkan_lg1xx',
  lg1xxv_sources,
  include_directories : [vulkan_headers, mesa_include, winsys_include, winsys_top, driver_include],
  link_args : ['-Wl,--version-script=' + meson.current_source_dir() / 'lg1xxv.map'],
  install : false,
)

# Generate the ICD manifest with the absolute path of the built library.
icd_json = configure_file(
  input : 'lg1xxv_icd.json.in',
  output : 'lg1xxv_icd.loongarch64.json',
  configuration : configuration_data({
    'LIBRARY_PATH' : lg1xxv_icd.full_path(),
  }),
)
