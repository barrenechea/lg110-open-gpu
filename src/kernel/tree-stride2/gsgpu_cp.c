#include <linux/firmware.h>
#include <linux/module.h>
#include "gsgpu.h"
#include "gsgpu_cp.h"

#define MAJOR_SHIFT			0
#define MINOR_SHIFT			8
#define REVISION_SHIFT			16
#define FAMILY_SHIFT			8
#define MAJOR_MASK			0xff
#define MINOR_MASK			0xff
#define REVISION_MASK			0xff
#define HWINF_MASK			0xfff
#define FAMILY_MASK			0xf

static int gsgpu_cp_wait_for_idle(struct gsgpu_device *adev)
{
	if (gsgpu_cp_wait_done(adev) == true)
		return 0;

	return -ETIMEDOUT;
}

int gsgpu_cp_enable(struct gsgpu_device *adev, bool enable)
{
	int i;
	u32 tmp = RREG32(GSGPU_EC_CTRL);

	if (enable) {
		tmp |= 1;
	} else {
		tmp &= ~1;
		for (i = 0; i < adev->gfx.num_gfx_rings; i++)
			adev->gfx.gfx_ring[i].ready = false;
	}
	WREG32(GSGPU_EC_CTRL, tmp);
	mdelay(100);
	if (enable)
		return gsgpu_cp_wait_for_idle(adev);
	else
		return 0;
}

static void gsgpu_free_microcode(struct gsgpu_device *adev)
{
	release_firmware(adev->gfx.cp_fw);
	adev->gfx.cp_fw = NULL;
}

static int gsgpu_init_microcode(struct gsgpu_device *adev)
{
	const char *chip_name;
	char fw_name[30];
	int err;

	switch (adev->family_type) {
	case CHIP_LG100:
		chip_name = "lg100";
		break;
	default:
		BUG();
	}

	snprintf(fw_name, sizeof(fw_name), "loongson/%s_cp.bin", chip_name);
	err = request_firmware(&adev->gfx.cp_fw, fw_name, adev->dev);
	if (err) {
		dev_err(adev->dev, "failed to load firmware '%s'\n",
			fw_name);
		adev->gfx.cp_fw = NULL;
		return err;
	}

	adev->gfx.cp_fw_version = 0;
	adev->gfx.cp_feature_version = 0;
	return 0;
}

int gsgpu_cp_gfx_load_microcode(struct gsgpu_device *adev)
{
	const __le32 *fw_data;
	unsigned i, fw_size, fw_wptr;

	if (!adev->gfx.cp_fw)
		return -EINVAL;

	gsgpu_cp_enable(adev, false);

	/* CP */
	fw_data = (const __le32 *)(adev->gfx.cp_fw->data);
	fw_size = adev->gfx.cp_fw->size;

	if (fw_size > 0x10000)
		return -EINVAL;

	for (i = 0; i < fw_size; i += 4)
		WREG32(GSGPU_FW_WPORT, le32_to_cpup(fw_data++));

	fw_wptr = RREG32(GSGPU_FW_WPTR);
	if (fw_size != fw_wptr)
		return -EINVAL;

	return 0;
}

static void gsgpu_get_version(struct gsgpu_device *adev)
{
	u32 cp_fw_version;
	u32 cp_feature_version;
	u32 hw_inf;
	u32 hw_version;
	u8 fw_major;
	u8 fw_minor;
	u8 fw_revision;

	cp_fw_version = RREG32(GSGPU_FW_VERSION_OFFSET);
	fw_major = (cp_fw_version >> MAJOR_SHIFT & MAJOR_MASK);
	fw_minor = (cp_fw_version >> MINOR_SHIFT) & MINOR_MASK;
	fw_revision = (cp_fw_version >> REVISION_SHIFT) & REVISION_MASK;
	cp_feature_version = RREG32(GSGPU_HW_FEATURE_OFFSET);
	hw_inf = RREG32(GSGPU_HWINF);
	hw_inf &= HWINF_MASK;
	hw_version = hw_inf;
	adev->gfx.cp_fw_version = cp_fw_version;
	adev->gfx.cp_feature_version = cp_feature_version;
	DRM_INFO("GPU Family: LG%x00 series LG%x, Feature:0x%08x",
		 (hw_inf >> FAMILY_SHIFT) & FAMILY_MASK, hw_version, cp_feature_version);
	DRM_INFO("Firmware Version: %d.%d.%d", fw_major, fw_minor, fw_revision);
}

/* ---------------------------------------------------------------------------
 * orch-vmfault candidate P0-c (runs/scratch/orch-vmfault/, FINDINGS.md 14.6).
 *
 * gsgpu_cp_wait_done() uses a MICROSECOND budget (GSGPU_MAX_USEC_TIMEOUT =
 * 100000, "100 ms") but sleeps 1 ms per iteration, so one wait is ~100
 * SECONDS.  During a GPU reset the CP never answers, so zip_suspend/mmu_resume
 * burn minutes inside gsgpu_device_reset and the whole node looks dead (W1:
 * PID 101 D in zip_suspend -> gsgpu_cmd_exec, repeated "gsgpu cp hang!!!").
 *
 * cp_reset_wait_ms caps the budget while adev->in_gpu_reset is set.
 * Default 100 ms; 0 = legacy (no cap).
 * ------------------------------------------------------------------------- */
unsigned int gsgpu_cp_reset_wait_ms = 100;
module_param_named(cp_reset_wait_ms, gsgpu_cp_reset_wait_ms, uint, 0644);
MODULE_PARM_DESC(cp_reset_wait_ms,
	"Cap gsgpu_cp_wait_done during GPU reset in ms (0=legacy, default 100)");

int gsgpu_cp_init(struct gsgpu_device *adev)
{
	int r;

	r = gsgpu_init_microcode(adev);
	if (r) {
		DRM_ERROR("Failed to load gfx firmware!\n");
		return r;
	}

	r = gsgpu_cp_gfx_load_microcode(adev);
	if (r)
		return r;

	r = gsgpu_cp_enable(adev, true);
	if (r)
		return r;

	gsgpu_get_version(adev);

	return 0;
}

int gsgpu_cp_fini(struct gsgpu_device *adev)
{
	/* Teardown fix (DC-TEARDOWN-HARDEN item 4): actually halt the Command
	 * Processor before dropping its microcode.  The cl91/vendor cp_fini only
	 * released the firmware image and left EC_CTRL[0]=1, i.e. the CP kept
	 * running (and able to DMA) while the driver tore the rings/VRAM down.
	 * gsgpu_cp_enable(adev, false) clears EC_CTRL[0], marks every GFX ring
	 * not-ready and waits 100 ms - exactly the vendor semantics for this
	 * register (loonggpu_cp.c:23-45).  Guarded so it is a no-op when the GFX
	 * block's software init never ran. */
	if (adev->gfx.num_gfx_rings)
		gsgpu_cp_enable(adev, false);

	gsgpu_free_microcode(adev);

	return 0;
}
