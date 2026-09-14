#ifndef __GSGPU_HDMI_H__
#define __GSGPU_HDMI_H__

int gsgpu_hdmi_init(struct gsgpu_device *adev);
void gsgpu_hdmi_suspend(struct gsgpu_device *adev);
int gsgpu_hdmi_resume(struct gsgpu_device *adev);
void dc_hdmi_encoder_mode_set(struct drm_encoder *encoder,
			      struct drm_display_mode *mode,
			      struct drm_display_mode *adjusted_mode);
void hdmi_phy_pll_config(struct gsgpu_device *adev, int index, int clock);

/* HDMI AVI InfoFrame (manual A28), adapted from upstream lsdc
 * (loongson/lsdc_output_7a2000.c:283-332, GPL-2.0+). No-op unless
 * dc_manual_regs=1. */
void gsgpu_hdmi_set_avi_infoframe(struct gsgpu_encoder *encoder,
				  struct drm_connector *connector,
				  struct drm_display_mode *mode);

#endif /* __GSGPU_HDMI_H__ */
