#include <linux/hdmi.h>
#include <drm/drm_edid.h>

#include "gsgpu.h"
#include "gsgpu_dc.h"
#include "gsgpu_dc_hdmi.h"
#include "gsgpu_dc_crtc.h"
#include "gsgpu_dc_reg.h"
#include "gsgpu_dc_reg_groups.h"

/*
 * HDMI AVI InfoFrame, adapted from upstream lsdc
 *   loongson/lsdc_output_7a2000.c:283-332  ls7a2000_hdmi_set_avi_infoframe()
 * (SPDX GPL-2.0+, Copyright (C) 2023 Loongson Technology Corporation Limited).
 *
 * ADAPT, not verbatim: lsdc holds a struct lsdc_output/dispipe; here the pipe
 * index comes from gsgpu_encoder::encoder_id and the register offsets come from
 * the chip table (gsgpu_dc_chip.c). The pack sequence and the four content
 * words + AVI_CTRL = AVI_PKT_ENABLE|AVI_PKT_UPDATE are identical.
 *
 * The 7A2000 manual documents this block at um12.txt:10042-10177 (A28).
 * Gate: dc_manual_regs (default 0) so the default artefact stays byte-identical.
 */
void gsgpu_hdmi_set_avi_infoframe(struct gsgpu_encoder *encoder,
				  struct drm_connector *connector,
				  struct drm_display_mode *mode)
{
	struct gsgpu_device *adev;
	const struct gsgpu_dc_regs *regs;
	struct hdmi_avi_infoframe infoframe;
	u8 buffer[HDMI_INFOFRAME_SIZE(AVI)];
	unsigned char *ptr = &buffer[HDMI_INFOFRAME_HEADER_SIZE];
	u32 values[4];
	int index, err, i;

	if (!gsgpu_dc_manual_regs)
		return;

	if (!encoder || !connector || !mode)
		return;

	adev = encoder->base.dev->dev_private;
	if (IS_ERR_OR_NULL(adev->dc) || !adev->dc->chip_ops)
		return;

	index = encoder->encoder_id;
	if (index < 0 || index >= 2)
		return;

	regs = &adev->dc->chip_ops->regs;

	err = drm_hdmi_avi_infoframe_from_display_mode(&infoframe, connector, mode);
	if (err < 0) {
		DRM_ERROR("failed to setup AVI infoframe: %d\n", err);
		return;
	}

	/* Fixed infoframe configuration not linked to the mode (as lsdc). */
	infoframe.colorspace = HDMI_COLORSPACE_RGB;
	infoframe.quantization_range = HDMI_QUANTIZATION_RANGE_DEFAULT;
	infoframe.colorimetry = HDMI_COLORIMETRY_NONE;

	err = hdmi_avi_infoframe_pack(&infoframe, buffer, sizeof(buffer));
	if (err < 0) {
		DRM_ERROR("failed to pack AVI infoframe: %d\n", err);
		return;
	}

	values[0] = *(unsigned int *)ptr;
	values[1] = *(ptr + 4);
	values[2] = *(unsigned int *)(ptr + 5);
	values[3] = *(unsigned int *)(ptr + 9);

	for (i = 0; i < 4; i++)
		dc_writel(adev, regs->avi_cont[index][i], values[i]);

	dc_writel(adev, regs->avi_ctrl[index],
		  HDMI_AVI_ENABLE_PACKET | HDMI_AVI_UPDATE);

	DRM_DEBUG_DRIVER("Update HDMI-%d avi infoframe\n", index);
}

void hdmi_phy_pll_config(struct gsgpu_device *adev, int index, int clock)
{
	int val;
	int count = 0;

	if (!IS_ERR_OR_NULL(adev->dc) && adev->dc->chip_ops &&
	    adev->dc->chip_ops->skip_phy_pll_pipe1 && index == 1)
		return;

	dc_writel(adev, CURRENT_REG(DC_HDMI_PHY_PLLCFG_REG, index), 0x0);
	dc_writel(adev, CURRENT_REG(DC_HDMI_PHY_CTRL_REG, index), 0xf02);

	if (clock >= 170000)
		val = (0x0 << 13) | (0x28 << 6) | (0x10 << 1) | (0 << 0);
	else if (clock >= 85000  && clock < 170000)
		val = (0x1 << 13) | (0x28 << 6) | (0x8 << 1) | (0 << 0);
	else if (clock >= 42500 && clock < 85000)
		val = (0x2 << 13) | (0x28 << 6) | (0x4 << 1) | (0 << 0);
	else if (clock >= 21250 && clock < 42500)
		val = (0x3 << 13) | (0x28 << 6) | (0x2 << 1) | (0 << 0);

	dc_writel(adev, CURRENT_REG(DC_HDMI_PHY_PLLCFG_REG, index), val);
	val |= (1 << 0);
	dc_writel(adev, CURRENT_REG(DC_HDMI_PHY_PLLCFG_REG, index), val);

	/* wait pll lock */
	while (!(dc_readl(adev, CURRENT_REG(DC_HDMI_PHY_PLLCFG_REG, index)) & 0x10000)) {
		count++;
		if (count >= 1000) {
			DRM_ERROR("GSGPU HDMI PHY PLL lock failed\n");
			return;
		}
	}

	dc_writel(adev, CURRENT_REG(DC_HDMI_PHY_CTRL_REG, index), 0xf03);
}

void gsgpu_hdmi_suspend(struct gsgpu_device *adev)
{
	u32 link = 0;

	adev->dc->hdmi_ctrl_reg = dc_readl(adev, DC_HDMI_CTRL_REG);
	for (link = 0; link < 2; link++) {
		dc_crtc_enable(adev->mode_info.crtcs[link], false);
		dc_writel(adev, DC_HDMI_CTRL_REG + (link * 0x10), 0);
		dc_writel(adev, DC_HDMI_ZONEIDLE_REG + (link * 0x10), 0);
	}
}

int gsgpu_hdmi_resume(struct gsgpu_device *adev)
{
	u32 link = 0;
	u32 reg_val;

	for (link = 0; link < 2; link++) {
		dc_crtc_enable(adev->mode_info.crtcs[link], true);
		dc_writel(adev, DC_HDMI_CTRL_REG + (link * 0x10), adev->dc->hdmi_ctrl_reg);
		dc_writel(adev, DC_HDMI_ZONEIDLE_REG + (link * 0x10), 0x00400040);

		dc_writel(adev, DC_HDMI_AUDIO_NCFG_REG + (link * 0x10), 6272);
		dc_writel(adev, DC_HDMI_AUDIO_CTSCFG_REG + (link * 0x10), 0x80000000);
		dc_writel(adev, DC_HDMI_AUDIO_INFOFRAME_REG + (link * 0x10), 0x11);
		reg_val = dc_readl(adev, DC_HDMI_AUDIO_INFOFRAME_REG + (link * 0x10));
		reg_val |= 0x4;
		dc_writel(adev, DC_HDMI_AUDIO_INFOFRAME_REG + (link * 0x10), reg_val);
		dc_writel(adev, DC_HDMI_AUDIO_SAMPLE_REG + (link * 0x10), 0x1);
	}

	return 0;
}

int gsgpu_hdmi_init(struct gsgpu_device *adev)
{
	u32 val;
	u32 link = 0;

	for (link = 0; link < 2; link++) {
		/* enable hdmi */
		dc_writel(adev, DC_HDMI_CTRL_REG + (link * 0x10), 0x287);

		/* hdmi zone idle */
		dc_writel(adev, DC_HDMI_ZONEIDLE_REG + (link * 0x10), 0x00400040);

		//Audio N
		// 44.1KHz * 4, dynamic update N && CTS value
		dc_writel(adev, DC_HDMI_AUDIO_NCFG_REG + (link * 0x10), 6272);

		//Enable Send CTS
		dc_writel(adev, DC_HDMI_AUDIO_CTSCFG_REG + (link * 0x10), 0x80000000);

		//Audio AIF
		//enable AIF,set freq,and set CC = 1, CA = 0
		dc_writel(adev, DC_HDMI_AUDIO_INFOFRAME_REG + (link * 0x10), 0x11);

		//Update AIF
		val = dc_readl(adev, DC_HDMI_AUDIO_INFOFRAME_REG + (link * 0x10));
		val |= 0x4;
		dc_writel(adev, DC_HDMI_AUDIO_INFOFRAME_REG + (link * 0x10), val);

		//Audio Sample Packet
		dc_writel(adev, DC_HDMI_AUDIO_SAMPLE_REG + (link * 0x10), 0x1);
	}

	return 0;
}
