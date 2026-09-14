// SPDX-License-Identifier: GPL-2.0+
/*
 * gsgpu_dc_chip.c - chip/register descriptor instances for the open gsgpu DC.
 *
 * See gsgpu_dc_chip.h for the full provenance note. This file only holds DATA
 * (offsets already present in gsgpu_dc_reg.h / lsdc_regs.h / the 7A2000
 * manual) plus the per-chip mode_valid policy moved verbatim from the former
 * inline switch in gsgpu_dc_crtc.c (cl91 721757f1, lines 476-508).
 *
 * The ops-table pattern is borrowed from upstream lsdc (GPL-2.0+):
 *   loongson/lsdc_drv.h:202-228 (lasdc_kms_funcs), loongson/loongson_device.c:92-96
 * but re-expressed for an ip_block inside the gsgpu DRM device (REWRITE).
 */

#include <drm/drm_modes.h>

#include "gsgpu.h"
#include "gsgpu_dc_chip.h"

/*
 * Register block of the 7A2000/2K2000 Display Controller. Every offset below
 * already exists in tree/gsgpu_dc_reg.h; the cursor pairs additionally match
 * upstream lsdc_regs.h:203-215 and the live lsdc dump
 * (runs/scratch/lsdc-adopt/u2-evidence/A6-debugfs-regs.txt, 7A36 in service).
 * 2K2000 uses the same DC register block (the open DC addressed both chips
 * through the same #defines); only its mode limits differ.
 */
static const struct gsgpu_dc_regs gsgpu_dc_regs_7a2000 = {
	.int_reg = 0x1570,
	.hdmi_hpd_status = 0x1ba0,

	.fborigin = { 0x1300, 0x1310 },
	.ditcfg = { 0x1360, 0x1370 },
	.dittab_lo = { 0x1380, 0x1390 },
	.dittab_hi = { 0x13a0, 0x13b0 },
	.gamma_index = { 0x14e0, 0x14f0 },
	.gamma_data = { 0x1500, 0x1510 },
	.syncdev = { 0x1b80, 0x1b90 },

	/* manual A30 (flagged: lsdc names these HDMI_AUDIO_PLL_LO/HI) */
	.pix_pll_dc_lo = { 0x1a20, 0x1a30 },
	.pix_pll_dc_hi = { 0x1a40, 0x1a50 },

	.avi_cont = {
		{ 0x18e0, 0x1900, 0x1920, 0x1940 },
		{ 0x18f0, 0x1910, 0x1930, 0x1950 },
	},
	.avi_ctrl = { 0x1960, 0x1970 },

	.cursor = {
		{ 0x1520, 0x1530, 0x15e0, 0x1540, 0x1550, 0x1560 },
		{ 0x1670, 0x1680, 0x16e0, 0x1690, 0x16a0, 0x16b0 },
	},
};

/* Common tail checks of the former inline switch (behaviour preserved). */
static enum drm_mode_status
gsgpu_dc_mode_valid_tail(const struct drm_display_mode *mode)
{
	if (mode->hdisplay % 8)
		return MODE_BAD;
	if (mode->clock > 340000)
		return MODE_CLOCK_HIGH;
	if (mode->vdisplay < 480)
		return MODE_BAD;

	return MODE_OK;
}

/* 7A2000: moved verbatim from gsgpu_dc_crtc.c:481-487 + tail :500-507 */
static enum drm_mode_status
gsgpu_dc_7a2000_mode_valid(const struct gsgpu_dc_chip_ops *ops, int crtc_index,
			   const struct drm_display_mode *mode)
{
	if (mode->hdisplay > 4096)
		return MODE_BAD;
	if (mode->vdisplay > 2160)
		return MODE_BAD;

	return gsgpu_dc_mode_valid_tail(mode);
}

/* 2K2000: moved verbatim from gsgpu_dc_crtc.c:488-497 + tail :500-507 */
static enum drm_mode_status
gsgpu_dc_2k2000_mode_valid(const struct gsgpu_dc_chip_ops *ops, int crtc_index,
			   const struct drm_display_mode *mode)
{
	if (mode->hdisplay > 1920 && crtc_index == 1)
		return MODE_BAD;
	else if (mode->hdisplay > 4096)
		return MODE_BAD;
	if (mode->vdisplay > 1200 && crtc_index == 1)
		return MODE_BAD;
	else if (mode->vdisplay > 2160)
		return MODE_BAD;

	return gsgpu_dc_mode_valid_tail(mode);
}

const struct gsgpu_dc_chip_ops gsgpu_dc_chip_7a2000 = {
	.name = "LS7A2000",
	.num_crtc = 2,
	.max_pixel_clk = 340000,
	/* in-service lsdc value (loongson_device.c:69); manual A10 says 256 */
	.pitch_align = 64,
	.has_vblank_counter = true,
	.hpd_disable_supported = true,
	.skip_phy_pll_pipe1 = false,
	.mode_valid = gsgpu_dc_7a2000_mode_valid,
	.regs = gsgpu_dc_regs_7a2000,
};

const struct gsgpu_dc_chip_ops gsgpu_dc_chip_2k2000 = {
	.name = "LS2K2000",
	.num_crtc = 2,
	.max_pixel_clk = 340000,
	.pitch_align = 64,
	.has_vblank_counter = true,
	.hpd_disable_supported = false,
	.skip_phy_pll_pipe1 = true,
	.mode_valid = gsgpu_dc_2k2000_mode_valid,
	.regs = gsgpu_dc_regs_7a2000,
};

const struct gsgpu_dc_chip_ops *gsgpu_dc_get_chip(struct gsgpu_device *adev)
{
	switch (adev->chip) {
	case dev_7a2000:
		return &gsgpu_dc_chip_7a2000;
	case dev_2k2000:
		return &gsgpu_dc_chip_2k2000;
	default:
		/* Fail closed: the old inline switch had no default and let an
		 * unknown chip silently pass every mode. */
		DRM_ERROR("gsgpu: no DC chip descriptor for chip id %d\n",
			  adev->chip);
		return NULL;
	}
}
