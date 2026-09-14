#ifndef __GSGPU_CP_H__
#define __GSGPU_CP_H__

#include <linux/delay.h>

int gsgpu_cp_init(struct gsgpu_device *adev);

int gsgpu_cp_gfx_load_microcode(struct gsgpu_device *adev);
int gsgpu_cp_enable(struct gsgpu_device *adev, bool enable);

int gsgpu_cp_fini(struct gsgpu_device *adev);

/* orch-vmfault P0-c: cap for the reset path (defined in gsgpu_cp.c). */
extern unsigned int gsgpu_cp_reset_wait_ms;

/*
 * Wait for the Command Processor to finish. If we timed out,
 * return false. Otherwise return true.
 */
static inline bool gsgpu_cp_wait_done(struct gsgpu_device *adev)
{
	unsigned int budget = adev->usec_timeout;

	if (adev->device_lost)
		return false;

	/* P2 -- orch-resetdeadlock: in reset context the loop below ran
	 * adev->usec_timeout (100000) iterations of msleep(1).  usec_timeout
	 * is a MICROSECOND budget, so the intended ~100 ms became ~100000 ms
	 * (>=400 s at HZ=250).  Use a real jiffies deadline instead, and on
	 * expiry mark the device lost so no later wait can keep the reset
	 * thread (holder of adev->lock_reset, with all rings stopped) stuck. */
	if (adev->in_gpu_reset) {
		unsigned long deadline = jiffies +
			msecs_to_jiffies(gsgpu_cp_reset_wait_ms ?
					 gsgpu_cp_reset_wait_ms : 100);

		for (;;) {
			if (RREG32(GSGPU_STATUS) == GSCMD_STS_DONE)
				return true;
			if (time_after_eq(jiffies, deadline))
				break;
			msleep(1);
		}

		dev_err(adev->dev, "\n gsgpu cp hang!!! \n");
		adev->device_lost = true;
		return false;
	}

	/* Legacy (non-reset) path: byte-for-byte behaviour preserved. */
	for (int i = 0; i < budget; i++) {
		if (RREG32(GSGPU_STATUS) == GSCMD_STS_DONE)
			return true;
		msleep(1);
	}

	dev_err(adev->dev, "\n gsgpu cp hang!!! \n");
	return false;
}

#endif /* __GSGPU_CP_H__ */
