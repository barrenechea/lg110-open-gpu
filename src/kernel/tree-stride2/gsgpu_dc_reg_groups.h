/* SPDX-License-Identifier: GPL-2.0+ */
/*
 * gsgpu_dc_reg_groups.h - the manual-documented DC register groups that the
 * cl91 open DC never wrote (hardening item (c) of the dc-from-lsdc brief).
 *
 * Sources for every offset/value are in gsgpu_dc_reg_groups.c; nothing here is
 * invented. Upstream lsdc implements only the AVI InfoFrame part of this set
 * (loongson/lsdc_output_7a2000.c:283-332); FBORIGIN / dither / SyncDeviation /
 * gamma are SILENT in both lsdc and the open DC, so for those the 7A2000 manual
 * is the only authority and the writes are gated behind the
 * `dc_manual_regs` module parameter (default OFF => byte-identical behaviour).
 */

#ifndef __GSGPU_DC_REG_GROUPS_H__
#define __GSGPU_DC_REG_GROUPS_H__

#include <linux/types.h>
#include <drm/drm_modeset_lock.h>

struct drm_crtc;
struct gsgpu_device;

/* default false: 0 = pre-patch behaviour */
extern bool gsgpu_dc_manual_regs;

/*
 * G2-05 frameBufferOrigin adjudication gate. Default false.
 * Manual A11 (um12.txt:9378-9385): reset value 0 for both pipes, "generally
 * 0". The live in-service lsdc dump has pipe0=0 / pipe1=2
 * (runs/scratch/lsdc-adopt/u2-evidence/A6-debugfs-regs.txt) => writing 0 to
 * BOTH pipes is NOT asserted safe. With this gate ON we write the
 * documented reset value 0; the pre-write value is traced either way when
 * dc_manual_regs=1. Requires dc_manual_regs=1.
 */
extern bool gsgpu_dc_fborigin_zero;

/*
 * Second gate for the DC-internal pixel PLL (0x1a20/0x1a40, manual A30).
 * Default false. Kept separate because upstream lsdc names the SAME offsets
 * HDMI audio PLL (lsdc_regs.h:400-404), so enabling it without evidence may
 * disturb HDMI audio. Only acted on when dc_manual_regs=1 too.
 */
extern bool gsgpu_dc_pix_pll_internal;

/*
 * Selection gate for PLLConfigSelect[14] (manual A30). Default false.
 * When 0, dc_pix_pll_internal=1 still programs the DC PLL parameters but
 * leaves the pixel clock source on the in-service bridge PLL
 * (PLL_PIX_0/1, PLLConfigSelect=0). Only set to 1 after the DC PLL has
 * been observed locked on hardware AND audio has been checked: upstream
 * lsdc names the very same offsets HDMI_AUDIO_PLL_LO/HI and never
 * programs them (loongson/lsdc_regs.h:400-404).
 */
extern bool gsgpu_dc_pix_pll_select;

/* FBORIGIN + dither + SyncDeviation (manual A11/A12/A19). No-op when gated off. */
void gsgpu_dc_program_reg_groups(struct gsgpu_device *adev);

/*
 * B-tier verification aid: read-only trace of the manual register groups
 * (CRTC cfg/stride, FBORIGIN, dither cfg, SyncDeviation, gamma index/data),
 * one line per pipe. Default off (dc_reg_trace=0). This writes NO register;
 * it exists so the hardware window can judge the gated writes offline.
 */
extern bool gsgpu_dc_reg_trace;
void gsgpu_dc_trace_reg_groups(struct gsgpu_device *adev);

/*
 * G3-03 CRTC write-verify (bring-up diagnostic). Default off.
 * Vendor donor: refs/aosc-kernel/loonggpu/loonggpu_dc_drv.c:1034-1067
 * dc_writel_check() (GPL-2.0, file has NO SPDX header). Vendor quirk is
 * flagged in the implementation: it compares the MASKED read-back to the
 * UNMASKED value and CRTC_CFG_MASK=0x131B97 includes RO bit11
 * (FB number, manual A05) so its loop can report a false mismatch. We
 * compare like-for-like and mask the documented RO bit.
 */
extern bool gsgpu_dc_write_verify;
bool gsgpu_dc_writel_verify(struct gsgpu_device *adev, u32 reg, u32 val);

/* GAMMA LUT programmer (manual A21). No-op when gated off.
 * Signature matches struct drm_crtc_funcs.gamma_set on 6.6.52. */
int gsgpu_dc_gamma_set(struct drm_crtc *crtc, u16 *red, u16 *green, u16 *blue,
		       uint32_t size, struct drm_modeset_acquire_ctx *ctx);

#endif /* __GSGPU_DC_REG_GROUPS_H__ */
