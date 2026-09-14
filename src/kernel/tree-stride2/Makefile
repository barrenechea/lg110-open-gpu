# Out-of-tree Kbuild for the LG110 / 7A2000 **DC-enabled** gsgpu port.
#
# Base   : cl91/linux branch gsgpu-v6.6 commit 721757f17ff0d1cf0b2d01503825318d8b0e0b1b
# Target : node kernel 6.6.52 (vendor-curated; exports pwm_apply_might_sleep)
# Variant: DC-ENABLED (route C) -- the 3D-only variant lives at
#          runs/scratch/kernel-port-gsgpu/ and is NOT modified by this tree.
#
# Divergences from upstream gsgpu-v6.6 (see PORT-NOTES-DC.md):
#   DIVERGENCE-DC1  gsgpu_backlight.c  pwm_apply_state -> pwm_apply_might_sleep
#   DIVERGENCE-DC2  gsgpu_drv.c        MODULE_DEVICE_TABLE for the 7A36 table
#   DIVERGENCE-DC3  flat out-of-tree layout + explicit object list (this file)
#
# The object list is EXPLICIT on purpose: a wildcard build would silently pick
# up stray .c and make the artefact non-reproducible. gsgpu_ioc32.o is absent
# because CONFIG_COMPAT is unset on 6.6.52.
#
# kernel-staging/ is installed into the kbuild tree by build-dc.sh:
#   kernel-staging/include/uapi/drm/gsgpu_drm.h      -> <kbuild>/include/uapi/drm/
#   kernel-staging/include/drm/gsgpu_family_type.h   -> <kbuild>/include/drm/
#   kernel-staging/drivers/gpu/drm/gsgpu/include/gsgpu_trace.h
#                                                    -> <kbuild>/drivers/gpu/drm/gsgpu/include/

obj-m := gsgpu.o

ccflags-y := -I$(src)

# ---------------------------------------------------------------- 3D core
gsgpu-y := \
	gsgpu_drv.o \
	gsgpu_device.o \
	gsgpu_kms.o \
	gsgpu_fence.o \
	gsgpu_ttm.o \
	gsgpu_object.o \
	gsgpu_gart.o \
	gsgpu_display.o \
	gsgpu_cp.o \
	gsgpu_fb.o \
	gsgpu_gem.o \
	gsgpu_ring.o \
	gsgpu_cs.o \
	gsgpu_benchmark.o \
	gsgpu_test.o \
	gsgpu_trace_points.o \
	gsgpu_sa.o \
	gsgpu_zip_meta.o \
	gsgpu_dma_buf.o \
	gsgpu_vm.o \
	gsgpu_vm_it.o \
	gsgpu_ib.o \
	gsgpu_bo_list.o \
	gsgpu_ctx.o \
	gsgpu_sync.o \
	gsgpu_gtt_mgr.o \
	gsgpu_vram_mgr.o \
	gsgpu_queue_mgr.o \
	gsgpu_sched.o \
	gsgpu_debugfs.o \
	gsgpu_ids.o \
	gsgpu_hw_sema.o \
	gsgpu_pm.o \
	gsgpu_common.o \
	gsgpu_mmu.o \
	gsgpu_zip.o \
	gsgpu_irq.o \
	gsgpu_ih.o \
	gsgpu_gfx.o \
	gsgpu_xdma.o \
	gsgpu_job.o \
	gsgpu_hmm.o

# ---------------------------------------------------------------- DC block
gsgpu-y += \
	gsgpu_dc_drv.o \
	gsgpu_dc_chip.o \
	gsgpu_dc_crtc.o \
	gsgpu_dc_hdmi.o \
	gsgpu_dc_irq.o \
	gsgpu_dc_plane.o \
	gsgpu_dc_connector.o \
	gsgpu_dc_encoder.o \
	gsgpu_dc_i2c.o \
	gsgpu_dc_cursor.o \
	gsgpu_dc_vbios.o \
	gsgpu_dc_reg_groups.o \
	gsgpu_backlight.o

# ---------------------------------------------------------------- bridges
gsgpu-y += \
	bridge_phy.o \
	lt6711_drv.o \
	lt9721_drv.o \
	lt8619_drv.o \
	ncs8805_drv.o
