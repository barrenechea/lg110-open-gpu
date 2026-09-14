/* SPDX-License-Identifier: GPL-2.0+ */
/*
 * gsgpu_dc_chip.h - chip/register descriptor table for the open gsgpu DC
 *                   (7A36 Display Controller) inside the gsgpu DRM device.
 *
 * WHY THIS FILE EXISTS
 * --------------------
 * The cl91/vendor-forked open DC hard-coded every 7A2000 offset as a #define
 * and dispatched the chip with five inline `adev->chip ==` checks and a
 * `switch` WITHOUT a default (DC-GAP-ANALYSIS.md §5.1/§5.2, gap G3-08).
 * Upstream `lsdc` (drivers/gpu/drm/loongson, GPL-2.0+) solves exactly this
 * with const per-chip/per-pipe ops tables:
 *   loongson/lsdc_drv.h:54-90      struct lsdc_desc / loongson_gfx_desc
 *   loongson/lsdc_drv.h:202-228    struct lsdc_kms_funcs
 *   loongson/lsdc_crtc.c:278-303   ls7a1000_crtc_hw_ops[]
 *   loongson/lsdc_crtc.c:358-387   ls7a2000_crtc_hw_ops[]
 *   loongson/loongson_device.c:92-96  __chip_id_desc_table[]
 *
 * This file is a REWRITE of that pattern (not a copy): our DC is an ip_block
 * inside the gsgpu DRM device, not a standalone PCI driver, so the table hangs
 * off `struct gsgpu_dc` (see gsgpu_dc.h) instead of a `struct drm_device`
 * container.
 *
 * PROVENANCE OF EVERY VALUE (see evidence/reuse-provenance.tsv):
 *   - offsets/masks: gsgpu_dc_reg.h (cl91 tree) cross-checked against
 *     upstream lsdc_regs.h and against the live lsdc register dump
 *     runs/scratch/lsdc-adopt/u2-evidence/A6-debugfs-regs.txt (7A36, in service).
 *   - mode limits: the pre-existing open-DC switch bodies
 *     (gsgpu_dc_crtc.c:476-508, cl91 721757f1), moved verbatim.
 *   - cursor register pairs: the registers that break the +0x10 CRTC stride;
 *     lsdc_regs.h:163-170 documents exactly this irregularity.
 *
 * NOTE: no offset below is invented here; every one already exists in the
 * open DC tree or in lsdc_regs.h / the 7A2000 manual (um12.txt). Values that
 * DISAGREE between sources are called out in comments, never silently chosen.
 */

#ifndef __GSGPU_DC_CHIP_H__
#define __GSGPU_DC_CHIP_H__

#include <linux/types.h>
#include <drm/drm_modes.h>

struct gsgpu_device;
struct gsgpu_dc;

/*
 * Cursor register block for ONE pipe.
 * The two cursor units do NOT follow the CRTC +0x10 stride, therefore they
 * must be described per-pipe (this is the concrete "hardcoded offsets" defect
 * G3/hardening-(a) of DC-GAP-ANALYSIS.md §5.1).
 *
 * Offsets: gsgpu_dc_reg.h:104-131 ; manual um12.txt:9587-9731 (A22/A23) ;
 * upstream lsdc_regs.h:203-215 (identical).
 */
struct gsgpu_dc_cursor_regs {
	u32 cfg;    /* HotSpotX[21:16] HotSpotY[13:8] Display[4] Mode[2] Format[1:0] */
	u32 laddr;  /* physical address low  */
	u32 haddr;  /* physical address high (manual-silent, DS-11; used by lsdc) */
	u32 pos;    /* Y[27:16] X[11:0] */
	u32 back;   /* mono background colour (manual A24) */
	u32 fore;   /* mono foreground colour (manual A24) */
};

/*
 * Register facts the chip table needs. Only the registers the hardened code
 * paths actually touch are listed - this is deliberately not a full dump of
 * gsgpu_dc_reg.h (the CRTC/timing offsets already follow the +0x10 stride and
 * stay as #defines, exactly like lsdc keeps its LSDC_CRTC0 / LSDC_CRTC1 pairs).
 *
 * IMPORTANT (flagged disagreement): upstream lsdc binds LS7A2000 with
 * pitch_align=64 (loongson_device.c:69) while the 7A2000 manual says the stride
 * is the row byte count rounded UP TO 256 (um12.txt:9371-9374, A10) and the
 * live vendor/lsdc fb pitch for 1920 is 7680 (both 64- and 256-aligned). The
 * table records the in-service lsdc value and marks the manual divergent; the
 * mode_valid path below does NOT enforce pitch alignment (behaviour-preserving),
 * so the disagreement is visible but not silently acted upon.
 */
struct gsgpu_dc_regs {
	u32 int_reg;          /* 0x1570 DC interrupt status/enable (manual A34) */
	u32 hdmi_hpd_status;  /* 0x1ba0 HPSR HDMI0[0]/HDMI1[1] (manual A33) */

	u32 fborigin[2];      /* 0x1300/0x1310 (manual A11) */
	u32 ditcfg[2];        /* 0x1360/0x1370 dither config (manual A12) */
	u32 dittab_lo[2];     /* 0x1380/0x1390 (manual A13) */
	u32 dittab_hi[2];     /* 0x13a0/0x13b0 (manual A13) */
	u32 gamma_index[2];   /* 0x14e0/0x14f0 (manual A21) */
	u32 gamma_data[2];    /* 0x1500/0x1510 (manual A21) */
	u32 syncdev[2];       /* 0x1b80/0x1b90 (manual A19) */

	/*
	 * DC-internal pixel PLL: lo = 0x1a20/0x1a30, hi = 0x1a40/0x1a50.
	 * manual A30 (um12.txt:10193-10220) calls these the DC Pixel PLL with
	 * PLLConfigSelect[14]; upstream lsdc calls the SAME offsets
	 * HDMI_AUDIO_PLL_LO/HI and never programs them (lsdc_regs.h:400-404).
	 * FLAGGED NAME DISAGREEMENT - never written unless explicitly gated on.
	 */
	u32 pix_pll_dc_lo[2];
	u32 pix_pll_dc_hi[2];

	/* HDMI AVI InfoFrame (manual A28); pipe offsets follow the +0x10 DVO
	 * stride as computed by lsdc (lsdc_output_7a2000.c:321-327 uses the
	 * HDMI0 constants with lsdc_pipe_wreg32(..., index, ...)).
	 * NOTE: lsdc_regs.h:370 defines HDMI1_AVI_CONTENT0 as 0x18d0 while the
	 * lsdc code would compute 0x18f0; we keep 0x18f0 (+0x10) and flag it. */
	u32 avi_cont[2][4];   /* 0x18e0/0x1900/0x1920/0x1940 (+0x10 per pipe) */
	u32 avi_ctrl[2];      /* 0x1960/0x1970 */

	struct gsgpu_dc_cursor_regs cursor[2];
};

/*
 * Chip capability + dispatch descriptor. `mode_valid` is the per-chip policy
 * that used to be an inline `switch (adev->chip)` without a default; an
 * unknown chip now fails closed (MODE_BAD) instead of silently accepting.
 */
struct gsgpu_dc_chip_ops {
	const char *name;
	u32 num_crtc;
	u32 max_pixel_clk;      /* kHz, informational (used by mode_valid) */
	u32 pitch_align;        /* bytes, informational; see disagreement note */

	bool has_vblank_counter;
	bool hpd_disable_supported;
	bool skip_phy_pll_pipe1; /* 2K2000: HDMI PHY PLL absent on pipe 1 */

	enum drm_mode_status (*mode_valid)(const struct gsgpu_dc_chip_ops *ops,
					   int crtc_index,
					   const struct drm_display_mode *mode);
	const struct gsgpu_dc_regs regs;
};

extern const struct gsgpu_dc_chip_ops gsgpu_dc_chip_7a2000;
extern const struct gsgpu_dc_chip_ops gsgpu_dc_chip_2k2000;

/* NULL when the chip is unknown (callers must fail closed). */
const struct gsgpu_dc_chip_ops *gsgpu_dc_get_chip(struct gsgpu_device *adev);

#endif /* __GSGPU_DC_CHIP_H__ */
