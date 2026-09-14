// SPDX-License-Identifier: GPL-2.0+
/*
 * gsgpu_dc_reg_groups.c - manual-documented DC register groups that neither
 * the cl91 open DC nor upstream lsdc ever writes (hardening item (c)).
 *
 * STATUS OF EACH GROUP (see gap-to-lsdc.tsv)
 * ------------------------------------------
 *   G2-05 frameBufferOrigin 0x1300/0x1310   lsdc: define + debugfs only
 *                                           (lsdc_regs.h:111,126; lsdc_crtc.c:483)
 *                                           => LSdc_SILENT. Manual A11
 *                                           (um12.txt:9378-9385) says "generally 0",
 *                                           BUT the live lsdc dump shows pipe1=2:
 *                                           runs/scratch/lsdc-adopt/u2-evidence/
 *                                           A6-debugfs-regs.txt  ("0x1310: 0x00000002").
 *                                           => FLAGGED, therefore gated OFF by default.
 *   G2-06 ditherConfig/Table 0x1360..0x13a0 lsdc: nothing at all => LSdc_SILENT.
 *                                           Manual A12/A13 (um12.txt:9389-9439):
 *                                           Enable[31]=0 disables dithering.
 *   G2-08 SyncDeviation 0x1b80/0x1b90       lsdc: define + debugfs only => LSdc_SILENT.
 *                                           Manual A19 (um12.txt:9519-9528):
 *                                           En[31]=0 disables the offset. Live dump = 0.
 *   G2-07 Gamma LUT 0x14e0/0x1500           lsdc: advertises 256 entries but has no
 *                                           .gamma_set => LSdc_SILENT. Manual A21
 *                                           (um12.txt:9544-9585): write index once
 *                                           (hardware auto-increments), then 256 data
 *                                           words Red[23:16]/Green[15:8]/Blue[7:0].
 *   G2-13 HDMI AVI InfoFrame                implemented by lsdc
 *                                           (lsdc_output_7a2000.c:283-332) => the AVI
 *                                           half lives in gsgpu_dc_hdmi.c; the VSI half
 *                                           (0x1980, manual A28) is LSdc_SILENT.
 *
 * Every write is behind `dc_manual_regs` so the default artefact behaves
 * exactly like the pre-patch DC (dispatch discipline P4a: land the capability
 * as a gated arm first, default off = byte-identical).
 */

#include <linux/module.h>
#include <linux/delay.h>	/* msleep() for the write-verify poll */

#include "gsgpu.h"
#include "gsgpu_dc.h"
#include "gsgpu_dc_reg.h"
#include "gsgpu_dc_reg_groups.h"

bool gsgpu_dc_manual_regs;
module_param_named(dc_manual_regs, gsgpu_dc_manual_regs, bool, 0644);
MODULE_PARM_DESC(dc_manual_regs,
	"Program the 7A2000-manual DC register groups that neither the cl91 open DC nor upstream lsdc writes (FBORIGIN/dither/SyncDeviation/gamma). 0=off (default), 1=on.");

bool gsgpu_dc_pix_pll_internal;
module_param_named(dc_pix_pll_internal, gsgpu_dc_pix_pll_internal, bool, 0644);
MODULE_PARM_DESC(dc_pix_pll_internal,
	"Also program the DC-internal pixel PLL at 0x1a20/0x1a40 (manual A30) and select it via PLLConfigSelect[14]. FLAGGED: lsdc names these offsets HDMI audio PLL. Requires dc_manual_regs=1. 0=off (default).");

bool gsgpu_dc_pix_pll_select;
module_param_named(dc_pix_pll_select, gsgpu_dc_pix_pll_select, bool, 0644);
MODULE_PARM_DESC(dc_pix_pll_select,
	"With dc_pix_pll_internal=1, additionally set PLLConfigSelect[14] so the pixel clock is actually taken from the DC-internal PLL. 0 = keep the bridge PIX PLL as the source (default).");

bool gsgpu_dc_fborigin_zero;
module_param_named(dc_fborigin_zero, gsgpu_dc_fborigin_zero, bool, 0644);
MODULE_PARM_DESC(dc_fborigin_zero,
	"G2-05: write the manual reset value 0 to frameBufferOrigin 0x1300/0x1310. Default 0 (leave firmware value; the live lsdc dump has 0x1310=2). Requires dc_manual_regs=1.");

bool gsgpu_dc_reg_trace;
module_param_named(dc_reg_trace, gsgpu_dc_reg_trace, bool, 0644);
MODULE_PARM_DESC(dc_reg_trace,
	"Read-only trace of the manual DC register groups (FBORIGIN/dither/SyncDeviation/gamma) per pipe. 0=off (default). Writes no register.");

void gsgpu_dc_trace_reg_groups(struct gsgpu_device *adev)
{
	const struct gsgpu_dc_regs *regs;
	int i;

	if (!gsgpu_dc_reg_trace)
		return;

	if (IS_ERR_OR_NULL(adev->dc) || !adev->dc->chip_ops)
		return;

	regs = &adev->dc->chip_ops->regs;

	for (i = 0; i < adev->mode_info.num_crtc && i < 2; i++)
		DRM_INFO("DC trace[%d]: cfg=%08x stride=%08x fborigin=%08x dit=%08x syncdev=%08x gidx=%08x gdata=%08x\n",
			 i,
			 dc_readl(adev, CURRENT_REG(DC_CRTC_CFG_REG, i)),
			 dc_readl(adev, CURRENT_REG(DC_CRTC_STRIDE_REG, i)),
			 dc_readl(adev, regs->fborigin[i]),
			 dc_readl(adev, regs->ditcfg[i]),
			 dc_readl(adev, regs->syncdev[i]),
			 dc_readl(adev, regs->gamma_index[i]),
			 dc_readl(adev, regs->gamma_data[i]));
}

/* CRTC_CFG_MASK 0x131B97 = vendor loonggpu_dc_reg.h:234; bit11 is the RO
 * "FB number" field named by manual A05 (um12.txt:9270-9275), so it is
 * excluded from the write-verify comparison. */
#define GSGPU_DC_CRTC_CFG_MASK	0x131B97u
#define GSGPU_DC_CRTC_CFG_RO	0x00000800u

bool gsgpu_dc_write_verify;
module_param_named(dc_write_verify, gsgpu_dc_write_verify, bool, 0644);
MODULE_PARM_DESC(dc_write_verify,
	"G3-03: verify the final CRTC_CFG write by masked read-back (50 x 1ms), vendor-style. 0=off (default). Diagnostic only; never changes the value written.");

bool gsgpu_dc_writel_verify(struct gsgpu_device *adev, u32 reg, u32 val)
{
	const u32 mask = GSGPU_DC_CRTC_CFG_MASK & ~GSGPU_DC_CRTC_CFG_RO;
	u32 rb;
	int count = 50;

	dc_writel(adev, reg, val);
	do {
		msleep(1);
		rb = dc_readl(adev, reg) & mask;
	} while ((rb != (val & mask)) && (count--));

	if (rb != (val & mask))
		DRM_INFO("DC: reg %04x write mismatch (want %08x got %08x mask %08x)\n",
			 reg, val & mask, rb, mask);

	return rb == (val & mask);
}

void gsgpu_dc_program_reg_groups(struct gsgpu_device *adev)
{
	const struct gsgpu_dc_regs *regs;
	int i;

	if (!gsgpu_dc_manual_regs)
		return;

	if (IS_ERR_OR_NULL(adev->dc) || !adev->dc->chip_ops)
		return;

	regs = &adev->dc->chip_ops->regs;

	for (i = 0; i < adev->mode_info.num_crtc && i < 2; i++) {
		/*
		 * frameBufferOrigin (G2-05). Manual A11: reset 0, "generally 0";
		 * live lsdc: pipe0=0, pipe1=2. Adjudication = trace the pre-value
		 * and only write 0 behind the separate dc_fborigin_zero gate.
		 */
		{
			u32 pre = dc_readl(adev, regs->fborigin[i]);

			DRM_INFO("DC FBORIGIN[%d] pre=%08x zero_gate=%u\n",
				 i, pre, gsgpu_dc_fborigin_zero);
			if (gsgpu_dc_fborigin_zero)
				dc_writel(adev, regs->fborigin[i], 0);
		}

		/* ditherConfig Enable[31]=0 => dithering disabled (manual A12).
		 * The 4x4 tables (0x1380/0x13a0, manual A13) are unused while
		 * disabled and their correct values are not documented. */
		dc_writel(adev, regs->ditcfg[i], 0);

		/* SyncDeviation En[31]=0 => no horizontal/vertical sync offset
		 * (manual A19). Live 7A36 dump: 0x1b80/0x1b90 = 0. */
		dc_writel(adev, regs->syncdev[i], 0);
	}
}

int gsgpu_dc_gamma_set(struct drm_crtc *crtc, u16 *red, u16 *green, u16 *blue,
		       uint32_t size, struct drm_modeset_acquire_ctx *ctx)
{
	struct gsgpu_crtc *acrtc = to_gsgpu_crtc(crtc);
	struct gsgpu_device *adev;
	const struct gsgpu_dc_regs *regs;
	u32 cfg;
	int i, link;

	if (!gsgpu_dc_manual_regs)
		return 0;

	if (!crtc || !red || !green || !blue)
		return -EINVAL;

	adev = crtc->dev->dev_private;
	if (IS_ERR_OR_NULL(adev->dc) || !adev->dc->chip_ops)
		return -ENODEV;

	link = acrtc->crtc_id;
	if (link < 0 || link >= 2)
		return -EINVAL;

	regs = &adev->dc->chip_ops->regs;

	/* The hardware LUT has exactly 256 entries (manual A21, um12.txt:9544-9585;
	 * lsdc advertises 256: lsdc_crtc.c:978). Clamp so a larger userspace LUT
	 * cannot run the auto-incrementing index past the table. */
	if (size > 256) {
		DRM_WARN("DC gamma: size %u > 256, clamping\n", size);
		size = 256;
	}

	DRM_INFO("DC gamma set link%d size=%u\n", link, size);

	/* manual A21: write the (auto-incrementing) index once ... */
	dc_writel(adev, regs->gamma_index[link], 0);

	/* ... then one data word per entry: Red[23:16] Green[15:8] Blue[7:0].
	 * DRM legacy LUTs are 16-bit; the 7A2000 takes the top 8 bits. */
	for (i = 0; i < size; i++) {
		u32 val = ((red[i] >> 8) << CRTC_GAMMA_RED_SHIFT) |
			  ((green[i] >> 8) << CRTC_GAMMA_GREEN_SHIFT) |
			  ((blue[i] >> 8) << CRTC_GAMMA_BLUE_SHIFT);

		dc_writel(adev, regs->gamma_data[link], val);
	}

	/* Enable the LUT only after it is fully populated. Gamma[12] is named
	 * in both trees (gsgpu_dc_reg.h:31 CRTC_CFG_GAMMA / lsdc_regs.h:68
	 * CFG_GAMMA_EN) and in manual A05 (um12.txt:9262-9288). */
	cfg = dc_readl(adev, CURRENT_REG(DC_CRTC_CFG_REG, link));
	cfg |= CRTC_CFG_GAMMA;
	dc_writel(adev, CURRENT_REG(DC_CRTC_CFG_REG, link), cfg);

	return 0;
}
