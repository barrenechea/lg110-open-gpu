#include <drm/gsgpu_drm.h>
#include <drm/drm_gem.h>
#include "gsgpu_drv.h"

#include <drm/drm_pciids.h>
#include <drm/drm_aperture.h>
#include <linux/console.h>
#include <linux/module.h>
#include <linux/delay.h>
#include <linux/pm_runtime.h>
#include <linux/vga_switcheroo.h>
#include <drm/drm_crtc_helper.h>
#include <drm/drm_atomic_helper.h>

#include "gsgpu.h"
#include "gsgpu_irq.h"
#include "gsgpu_dc_vbios.h"
#include "gsgpu_dc_reg.h"

#define KMS_DRIVER_MAJOR	0
#define KMS_DRIVER_MINOR	1
#define KMS_DRIVER_PATCHLEVEL	0

int gsgpu_vram_limit;
int gsgpu_vis_vram_limit;
int gsgpu_gart_size = -1; /* auto */
int gsgpu_gtt_size = -1; /* auto */
int gsgpu_moverate = -1; /* auto */
int gsgpu_benchmarking;
int gsgpu_testing;
int gsgpu_disp_priority;
int gsgpu_msi = 1;
int gsgpu_lockup_timeout = 10000;
int gsgpu_runtime_pm = -1;
int gsgpu_vm_size = -1;
int gsgpu_vm_block_size = -1;
int gsgpu_vm_fault_stop;
int gsgpu_vm_debug;
int gsgpu_vram_page_split = 2048;
int gsgpu_vm_update_mode = -1;
int gsgpu_exp_hw_support;
int gsgpu_sched_jobs = 32;
int gsgpu_sched_hw_submission = 2;
int gsgpu_job_hang_limit;
int gsgpu_gpu_recovery = 1; /* auto */
int gsgpu_use_system_ram; /* using system memory for gpu*/
int gsgpu_enable_dma40;
int gsgpu_dc_vblank_diag;
int gsgpu_dc_vblank_ack_status;
int gsgpu_irq_claim_disabled;
int gsgpu_irq_claim_contended;
int gsgpu_irq_claim_private;

int gsgpu_lg100_support = 1;
MODULE_PARM_DESC(LG100_support, "LG100 support (1 = enabled (default), 0 = disabled");
module_param_named(LG100_support, gsgpu_lg100_support, int, 0444);

/**
 * DOC: vramlimit (int)
 * Restrict the total amount of VRAM in MiB for testing.  The default is 0 (Use full VRAM).
 */
MODULE_PARM_DESC(vramlimit, "Restrict VRAM for testing, in megabytes");
module_param_named(vramlimit, gsgpu_vram_limit, int, 0600);

/**
 * DOC: vis_vramlimit (int)
 * Restrict the amount of CPU visible VRAM in MiB for testing.  The default is 0 (Use full CPU visible VRAM).
 */
MODULE_PARM_DESC(vis_vramlimit, "Restrict visible VRAM for testing, in megabytes");
module_param_named(vis_vramlimit, gsgpu_vis_vram_limit, int, 0444);

/**
 * DOC: gartsize (uint)
 * Restrict the size of GART in Mib (32, 64, etc.) for testing. The default is -1 (The size depends on asic).
 */
MODULE_PARM_DESC(gartsize, "Size of GART to setup in megabytes (32, 64, etc., -1=auto)");
module_param_named(gartsize, gsgpu_gart_size, uint, 0600);

/**
 * DOC: gttsize (int)
 * Restrict the size of GTT domain in MiB for testing. The default is -1 (It's VRAM size if 3GB < VRAM < 3/4 RAM,
 * otherwise 3/4 RAM size).
 */
MODULE_PARM_DESC(gttsize, "Size of the GTT domain in megabytes (-1 = auto)");
module_param_named(gttsize, gsgpu_gtt_size, int, 0600);

/**
 * DOC: moverate (int)
 * Set maximum buffer migration rate in MB/s. The default is -1 (8 MB/s).
 */
MODULE_PARM_DESC(moverate, "Maximum buffer migration rate in MB/s. (32, 64, etc., -1=auto, 0=1=disabled)");
module_param_named(moverate, gsgpu_moverate, int, 0600);

/**
 * DOC: benchmark (int)
 * Run benchmarks. The default is 0 (Skip benchmarks).
 */
MODULE_PARM_DESC(benchmark, "Run benchmark");
module_param_named(benchmark, gsgpu_benchmarking, int, 0444);

/**
 * DOC: test (int)
 * Test BO GTT->VRAM and VRAM->GTT GPU copies. The default is 0 (Skip test, only set 1 to run test).
 */
MODULE_PARM_DESC(test, "Run tests");
module_param_named(test, gsgpu_testing, int, 0444);

/**
 * DOC: disp_priority (int)
 * Set display Priority (1 = normal, 2 = high). Only affects non-DC display handling. The default is 0 (auto).
 */
MODULE_PARM_DESC(disp_priority, "Display Priority (0 = auto, 1 = normal, 2 = high)");
module_param_named(disp_priority, gsgpu_disp_priority, int, 0444);

/**
 * DOC: msi (int)
 * Specify whether to enable Message Signaled Interrupts (MSI) functionality (1 = enable, 0 = disable). The default is 1 (enable).
 */
MODULE_PARM_DESC(msi, "MSI support (1 = enable, 0 = disable)");
module_param_named(msi, gsgpu_msi, int, 0444);

/**
 * DOC: lockup_timeout (int)
 * Set GPU scheduler timeout value in ms. Value 0 is invalidated and will be adjusted to 10000.
 * Negative values mean 'infinite timeout' (MAX_JIFFY_OFFSET). The default is 10000.
 */
MODULE_PARM_DESC(lockup_timeout, "GPU lockup timeout in ms > 0 (default 10000)");
module_param_named(lockup_timeout, gsgpu_lockup_timeout, int, 0444);

/**
 * DOC: runpm (int)
 * Override for runtime power management control for dGPUs in PX/HG laptops. The gsgpu driver can dynamically power down
 * the dGPU on PX/HG laptops when it is idle. The default is -1 (auto enable). Setting the value to 0 disables this functionality.
 */
MODULE_PARM_DESC(runpm, "PX runtime pm (1 = force enable, 0 = disable, -1 = PX only default)");
module_param_named(runpm, gsgpu_runtime_pm, int, 0444);

/**
 * DOC: dc_vblank_diag (int)
 * DC vblank/IRQ diagnostic trace (default 0 = off). When set to 1, log the
 * DC interrupt register 0x1570 readback on enable, the dc_interrupt_enable()
 * return value, every delivered VSYNC handler entry, and the vsync-handler
 * routing (DRM crtc_index vs hardware link). Read-only instrumentation: the
 * default path performs exactly the same register writes and control flow.
 */
MODULE_PARM_DESC(dc_vblank_diag, "Trace DC vblank/IRQ routing and 0x1570 readback (0 = off (default), 1 = on)");
module_param_named(dc_vblank_diag, gsgpu_dc_vblank_diag, int, 0644);

/**
 * DOC: dc_vblank_ack_status (int)
 * Candidate fix for DC VSYNC interrupt acknowledgement (default 0 = off).
 * The 7A2000 manual (um12.txt:10400-10441, A34) defines 0x1570 as
 * status[15:0] (write 1 to clear) and enable[31:16]. The stock path re-asserts
 * the enable bit but never writes the W1C status bit, so a latched pre-enable
 * status is neither cleared on arm nor on ack. When set to 1:
 *   - dc_crtc_vblank_enable() clears the pending status bit while arming;
 *   - dc_crtc_vblank_ack() clears the status bit and keeps the enable bit.
 * Single-variable, revertible; the default (0) path is unchanged.
 */
MODULE_PARM_DESC(dc_vblank_ack_status, "Ack/clear DC VSYNC via manual W1C status bit (0 = off (default), 1 = on)");
module_param_named(dc_vblank_ack_status, gsgpu_dc_vblank_ack_status, int, 0644);

/**
 * DOC: irq_claim_disabled (int)
 * orch-irq candidate P-IRQ-A (default 0 = legacy). When set to 1, the
 * 3D/CP host interrupt (PCI line 58 -> gsgpu_irq_handler -> gsgpu_ih_process)
 * is ACKed (GSGPU_HOST_INT = 0) and CLAIMed (IRQ_HANDLED) even while
 * adev->irq.ih.enabled == false, i.e. during the IH suspend window inside
 * gsgpu_device_reset(). The legacy path returns IRQ_NONE without acking, which
 * on a level-triggered PCH PIC line keeps the assertion alive until the core's
 * spurious detector prints "nobody cared" and runs "Disabling IRQ #58".
 */
MODULE_PARM_DESC(irq_claim_disabled, "Ack+claim gsgpu IRQ while IH is suspended (0 = legacy (default), 1 = fix)");
module_param_named(irq_claim_disabled, gsgpu_irq_claim_disabled, int, 0644);

/**
 * DOC: irq_claim_contended (int)
 * orch-irq candidate P-IRQ-B (default 0 = legacy). When set to 1, an IRQ 58
 * entry that loses the ih.lock race (another CPU is already draining the IH
 * ring) returns IRQ_HANDLED instead of IRQ_NONE. The interrupt IS being
 * handled by the lock owner, so IRQ_NONE is a false "not mine".
 */
MODULE_PARM_DESC(irq_claim_contended, "Claim (IRQ_HANDLED) IRQ 58 when ih.lock is contended (0 = legacy (default), 1 = fix)");
module_param_named(irq_claim_contended, gsgpu_irq_claim_contended, int, 0644);

/**
 * DOC: irq_claim_private (int)
 * orch-irq candidate P-IRQ-C (default 0 = legacy). IRQ 58 is exclusively
 * gsgpu's (single action in /proc/interrupts). When set to 1 the top-level
 * gsgpu_irq_handler never returns IRQ_NONE: it ACKs GSGPU_HOST_INT and
 * reports IRQ_HANDLED for every assertion. Safe only because the line is not
 * shared; it is a safety net, P-IRQ-A is the targeted fix.
 */
MODULE_PARM_DESC(irq_claim_private, "Never return IRQ_NONE on the private gsgpu IRQ line (0 = legacy (default), 1 = fix)");
module_param_named(irq_claim_private, gsgpu_irq_claim_private, int, 0644);

bool gsgpu_recover_stop_first;
unsigned int gsgpu_fence_emit_wait_ms;

/**
 * DOC: recover_stop_first (bool)
 * orch-resetfence D1 (default 0 = all4 order, byte for byte). With
 * recover_fence_fix=1, park every ring's scheduler BEFORE force-completing the
 * HW fences. The old order (force -> stop) let the still-running sched thread
 * bump ring->fence_drv.sync_seq past the value just written into
 * drv->cpu_addr; those fences can never signal on a hung GPU, so once the
 * fence slots wrap gsgpu_fence_emit() blocks forever, drm_sched_stop()'s
 * kthread_park() never returns and every fence waiter goes D.
 * Matches amdgpu 6.6 (drm_sched_stop at amdgpu_device.c:5302 before
 * force_completion at :4768).
 */
MODULE_PARM_DESC(recover_stop_first, "Park scheds before force-completing HW fences on recover (0=all4 (default), 1=amdgpu order)");
module_param_named(recover_stop_first, gsgpu_recover_stop_first, bool, 0644);

/**
 * DOC: fence_emit_wait_ms (uint)
 * orch-resetfence D2 (default 0 = legacy infinite wait). Upper bound, in ms,
 * for waiting on the old dma_fence that still owns a recycled ring fence slot
 * in gsgpu_fence_emit(). On expiry the emit fails with -ETIMEDOUT, the job's
 * finished fence is completed with -ETIMEDOUT by drm_sched_main(), and the
 * sched thread stays parkable so drm_sched_stop()/kthread_park() cannot wedge.
 */
MODULE_PARM_DESC(fence_emit_wait_ms, "Max ms to wait for a recycled fence slot before failing the job with -ETIMEDOUT (0=infinite legacy (default))");
module_param_named(fence_emit_wait_ms, gsgpu_fence_emit_wait_ms, uint, 0644);

/**
 * DOC: vm_size (int)
 * Override the size of the GPU's per client virtual address space in GiB.  The default is -1 (automatic for each asic).
 */
MODULE_PARM_DESC(vm_size, "VM address space size in gigabytes (default 64GB)");
module_param_named(vm_size, gsgpu_vm_size, int, 0444);

/**
 * DOC: allow_no_write_fence (bool)
 *
 * Candidate fix for the CS-EINVAL dive (runs/scratch/cs-einval).
 *
 * 0 (default): legacy behaviour.  gsgpu_get_excl_fence() reports an error and
 *              returns NULL when a BO has no write fence, and
 *              gsgpu_vm_bo_update() turns that into -EINVAL.  This is the
 *              behaviour observed on the node as
 *              "failed to get write fence for buffer" +
 *              "Couldn't update BO_VA (-22)" + userspace "CS failed: Invalid
 *              argument".
 * 1:           a BO with no write fence is treated as "nothing to
 *              synchronise to"; the mapping is updated with exclusive == NULL.
 *              Vendor loonggpu 4.19 (lg_dma_resv_get_excl()) and upstream
 *              amdgpu 6.6 (passes the dma_resv itself) both allow an empty
 *              reservation object here.
 *
 * Default-OFF on purpose: the legacy code path is preserved unless the arm
 * explicitly enables the fix at insmod time, so one module can serve both the
 * control and the fix arm of the A/B.
 */
bool gsgpu_allow_no_write_fence = false;
module_param_named(allow_no_write_fence, gsgpu_allow_no_write_fence, bool, 0644);
MODULE_PARM_DESC(allow_no_write_fence, "Allow PT mapping when a BO has no write fence (0=legacy -EINVAL (default), 1=fix)");

/**
 * DOC: vm_block_size (int)
 * Override VM page table size in bits (default depending on vm_size and hw setup). The default is -1 (automatic for each asic).
 */
MODULE_PARM_DESC(vm_block_size, "VM page table size in bits (default depending on vm_size)");
module_param_named(vm_block_size, gsgpu_vm_block_size, int, 0444);

/**
 * DOC: vm_fault_stop (int)
 * Stop on VM fault for debugging (0 = never, 1 = print first, 2 = always). The default is 0 (No stop).
 */
MODULE_PARM_DESC(vm_fault_stop, "Stop on VM fault (0 = never (default), 1 = print first, 2 = always)");
module_param_named(vm_fault_stop, gsgpu_vm_fault_stop, int, 0444);

/**
 * DOC: vm_debug (int)
 * Debug VM handling (0 = disabled, 1 = enabled). The default is 0 (Disabled).
 */
MODULE_PARM_DESC(vm_debug, "Debug VM handling (0 = disabled (default), 1 = enabled)");
module_param_named(vm_debug, gsgpu_vm_debug, int, 0644);

/**
 * DOC: vm_update_mode (int)
 * Override VM update mode. VM updated by using CPU (0 = never, 1 = Graphics only, 2 = Compute only, 3 = Both). The default
 * is -1 (Only in large BAR(LB) systems Compute VM tables will be updated by CPU, otherwise 0, never).
 */
MODULE_PARM_DESC(vm_update_mode, "VM update using CPU (0 = never (default except for large BAR(LB)), 1 = Graphics only, 2 = Compute only (default for LB), 3 = Both");
module_param_named(vm_update_mode, gsgpu_vm_update_mode, int, 0444);

/**
 * DOC: vram_page_split (int)
 * Override the number of pages after we split VRAM allocations (default 1024, -1 = disable). The default is 1024.
 */
MODULE_PARM_DESC(vram_page_split, "Number of pages after we split VRAM allocations (default 1024, -1 = disable)");
module_param_named(vram_page_split, gsgpu_vram_page_split, int, 0444);

/**
 * DOC: exp_hw_support (int)
 * Enable experimental hw support (1 = enable). The default is 0 (disabled).
 */
MODULE_PARM_DESC(exp_hw_support, "experimental hw support (1 = enable, 0 = disable (default))");
module_param_named(exp_hw_support, gsgpu_exp_hw_support, int, 0444);

/**
 * DOC: sched_jobs (int)
 * Override the max number of jobs supported in the sw queue. The default is 32.
 */
MODULE_PARM_DESC(sched_jobs, "the max number of jobs supported in the sw queue (default 32)");
module_param_named(sched_jobs, gsgpu_sched_jobs, int, 0444);

/**
 * DOC: sched_hw_submission (int)
 * Override the max number of HW submissions. The default is 2.
 */
MODULE_PARM_DESC(sched_hw_submission, "the max number of HW submissions (default 2)");
module_param_named(sched_hw_submission, gsgpu_sched_hw_submission, int, 0444);

/**
 * DOC: job_hang_limit (int)
 * Set how much time allow a job hang and not drop it. The default is 0.
 */
MODULE_PARM_DESC(job_hang_limit, "how much time allow a job hang and not drop it (default 0)");
module_param_named(job_hang_limit, gsgpu_job_hang_limit, int, 0444);

/**
 * DOC: gpu_recovery (int)
 * Set to enable GPU recovery mechanism (1 = enable, 0 = disable). The default is -1 (auto, disabled except SRIOV).
 */
MODULE_PARM_DESC(gpu_recovery, "Enable GPU recovery mechanism, (1 = enable, 0 = disable, -1 = auto)");
module_param_named(gpu_recovery, gsgpu_gpu_recovery, int, 0444);

/**
 * DOC: gsgpu_use_system_ram (int)
 * If set to 1 (enabled), will use system ram for video memory.
 * The default is 0 (disabled), in which case the on-board VRAM will be used.
 */
MODULE_PARM_DESC(use_system_ram, "Use system RAM for video memory (1 = enable, 0 = disable).");
module_param_named(use_system_ram, gsgpu_use_system_ram, uint, 0444);

/**
 * DOC: enable_dma40 (int)
 * If set to 1, the driver will try to set up 40-bit DMA access for the device.
 * The default is 0 (disable), in which case 32-bit DMA will be used.
 */
MODULE_PARM_DESC(enable_dma40, "Enable 40-bit DMA support (1 = enable, 0 = disable)");
module_param_named(enable_dma40, gsgpu_enable_dma40, int, 0444);

static const struct pci_device_id pciidlist[] = {
	{PCI_VENDOR_ID_LOONGSON, LG100_DEVICE_ID, PCI_ANY_ID, PCI_ANY_ID, 0, 0, CHIP_LG100}, //GSGPU
	{0, 0, 0}
};

MODULE_DEVICE_TABLE(pci, pciidlist);

static struct drm_driver kms_driver;

static int gsgpu_pci_probe(struct pci_dev *pdev,
			   const struct pci_device_id *ent)
{
	struct drm_device *dev;
	unsigned long flags = ent->driver_data;
	int ret, retry = 0;

	if ((flags & GSGPU_EXP_HW_SUPPORT) && !gsgpu_exp_hw_support) {
		DRM_INFO("This hardware requires experimental hardware support.\n"
			 "See modparam exp_hw_support\n");
		return -ENODEV;
	}

	/* Get rid of things like offb */
	ret = drm_aperture_remove_conflicting_pci_framebuffers(pdev, &kms_driver);
	if (ret)
		return ret;

	dev = drm_dev_alloc(&kms_driver, &pdev->dev);
	if (IS_ERR(dev))
		return PTR_ERR(dev);

	ret = pci_enable_device(pdev);
	if (ret)
		goto err_free;

	pci_set_drvdata(pdev, dev);

retry_init:
	ret = drm_dev_register(dev, ent->driver_data);
	if (ret == -EAGAIN && ++retry <= 3) {
		DRM_INFO("retry init %d\n", retry);
		/* Don't request EX mode too frequently */
		msleep(5000);
		goto retry_init;
	} else if (ret)
		goto err_pci;

	return 0;

err_pci:
	/* .unload is no longer registered, so the adev teardown must be explicit
	 * on the probe-failure path too (NULL-safe inside the unload helper). */
	gsgpu_driver_unload_kms(dev);
	pci_disable_device(pdev);
err_free:
	drm_dev_put(dev);
	return ret;
}

static void gsgpu_pci_remove(struct pci_dev *pdev)
{
	struct drm_device *dev = pci_get_drvdata(pdev);

	if (!dev)
		return;

	/* Teardown fix (DC-TEARDOWN-HARDEN item 6): the teardown is explicit and
	 * no longer hidden behind the deprecated drm_driver.unload callback.
	 * Order is load-bearing:
	 *   drm_dev_unregister    -> userspace/minors gone (no new callers);
	 *   gsgpu_driver_unload_kms -> gsgpu_device_fini(): frees the 7A36 and
	 *       7A25 IRQs (before adev->dc and adev->rmmio go away) and frees adev;
	 *   drm_dev_put           -> devres release (drm_mode_config_cleanup once);
	 *   pci_disable_device    -> hardware off.
	 */
	drm_dev_unregister(dev);
	gsgpu_driver_unload_kms(dev);
	drm_dev_put(dev);
	pci_disable_device(pdev);
	pci_set_drvdata(pdev, NULL);
}

static void gsgpu_pci_shutdown(struct pci_dev *pdev)
{
	struct drm_device *dev;
	struct gsgpu_device *adev;

	if (!pdev)
		return;

	dev = pci_get_drvdata(pdev);
	if (!dev || !dev->registered)
		return;

	adev = dev->dev_private;
	if (!adev || !adev->mode_info.mode_config_initialized)
		return;

	/* Teardown fix (DC-TEARDOWN-HARDEN item 5): use the DRM atomic shutdown
	 * helper (device-level, idempotent) instead of
	 * gsgpu_device_ip_suspend(), which walks rings/BOs and can block in
	 * bo_reserve for an unbounded time during a reboot.  No _suspend,
	 * no drvdata dereference without a NULL check. */
	drm_atomic_helper_shutdown(dev);
}

static int gsgpu_pmops_suspend(struct device *dev)
{
	struct pci_dev *pdev = to_pci_dev(dev);

	struct drm_device *drm_dev = pci_get_drvdata(pdev);
	return gsgpu_device_suspend(drm_dev, true, true);
}

static int gsgpu_pmops_resume(struct device *dev)
{
	struct pci_dev *pdev = to_pci_dev(dev);
	struct drm_device *drm_dev = pci_get_drvdata(pdev);

	return gsgpu_device_resume(drm_dev, true, true);
}

static int gsgpu_pmops_freeze(struct device *dev)
{
	struct pci_dev *pdev = to_pci_dev(dev);

	struct drm_device *drm_dev = pci_get_drvdata(pdev);
	return gsgpu_device_suspend(drm_dev, false, true);
}

static int gsgpu_pmops_thaw(struct device *dev)
{
	struct pci_dev *pdev = to_pci_dev(dev);

	struct drm_device *drm_dev = pci_get_drvdata(pdev);
	return gsgpu_device_resume(drm_dev, false, true);
}

static int gsgpu_pmops_poweroff(struct device *dev)
{
	struct pci_dev *pdev = to_pci_dev(dev);

	struct drm_device *drm_dev = pci_get_drvdata(pdev);
	return gsgpu_device_suspend(drm_dev, true, true);
}

static int gsgpu_pmops_restore(struct device *dev)
{
	struct pci_dev *pdev = to_pci_dev(dev);

	struct drm_device *drm_dev = pci_get_drvdata(pdev);
	return gsgpu_device_resume(drm_dev, false, true);
}

static int gsgpu_pmops_runtime_suspend(struct device *dev)
{
	pm_runtime_forbid(dev);
	return -EBUSY;
}

static int gsgpu_pmops_runtime_resume(struct device *dev)
{
	return -EINVAL;
}

static int gsgpu_pmops_runtime_idle(struct device *dev)
{
	pm_runtime_forbid(dev);
	return -EBUSY;
}

long gsgpu_drm_ioctl(struct file *filp,
		      unsigned int cmd, unsigned long arg)
{
	struct drm_file *file_priv = filp->private_data;
	struct drm_device *dev;
	long ret;
	dev = file_priv->minor->dev;
	ret = pm_runtime_get_sync(dev->dev);
	if (ret < 0)
		return ret;

	ret = drm_ioctl(filp, cmd, arg);

	pm_runtime_mark_last_busy(dev->dev);
	pm_runtime_put_autosuspend(dev->dev);
	return ret;
}

/**
 * loongson_vga_pci_devices  -- pci device id info
 *
 * __u32 vendor, device           Vendor and device ID or PCI_ANY_ID
 * __u32 subvendor, subdevice     Subsystem ID's or PCI_ANY_ID
 * __u32 class, class_mask        (class,subclass,prog-if) triplet
 * kernel_ulong_t driver_data     Data private to the driver
 */
static struct pci_device_id loongson_vga_pci_devices[] = {
	{PCI_DEVICE(PCI_VENDOR_ID_LOONGSON, LG100_VGA_DEVICE_ID)},
	{0, 0, 0, 0, 0, 0, 0},
};

/* DC port (DIVERGENCE-DC2): publish the DC function (7A36) as a module alias.
 * The vendor module does this (loonggpu_drv.c:531 MODULE_DEVICE_TABLE for the
 * 0x7a36/0x7a46/0x7a06 table); the cl91 base published only the 7A25 table at
 * gsgpu_drv.c:231. Route C needs the module to autoload for BOTH functions.
 */
MODULE_DEVICE_TABLE(pci, loongson_vga_pci_devices);

struct pci_dev *loongson_dc_pdev;
EXPORT_SYMBOL(loongson_dc_pdev);

/**
 * loongson_vga_pci_register -- add pci device
 *
 * @pdev PCI device
 * @ent pci device id
 */
static int loongson_vga_pci_register(struct pci_dev *pdev,
				 const struct pci_device_id *ent)

{
	int ret;
	u32 crtc_cfg;
	u32 i;
	resource_size_t dc_rmmio_size;
	void __iomem *dc_rmmio;

	ret = pci_enable_device(pdev);
	if (ret)
		return ret;

	/* Teardown fix (DC-TEARDOWN-HARDEN item 6): this BAR is mapped only to
	 * clear the CRTC enable bits and is unmapped again below.  The DC block
	 * maps its own long-lived copy in gsgpu_device_init()
	 * (adev->loongson_dc_rmmio) and pairs it in gsgpu_device_fini(). */
	dc_rmmio_size = pci_resource_len(pdev, 0);
	dc_rmmio = pci_iomap(pdev, 0, dc_rmmio_size);
	if (!dc_rmmio) {
		pci_disable_device(pdev);
		return -ENOMEM;
	}

	for (i = 0; i < 2; i++) {
		crtc_cfg = readl(dc_rmmio + DC_CRTC_CFG_REG + (i * 0x10));
		crtc_cfg &= ~CRTC_CFG_ENABLE;
		writel(crtc_cfg, dc_rmmio + DC_CRTC_CFG_REG + (i * 0x10));
	}

	pci_iounmap(pdev, dc_rmmio);

	/* Publish the DC function only once the probe has succeeded. */
	loongson_dc_pdev = pdev;

	return 0;
}

/**
 * loongson_vga_pci_unregister -- release drm device
 *
 * @pdev PCI device
 */
static void loongson_vga_pci_unregister(struct pci_dev *pdev)
{
	/* Teardown fix (DC-TEARDOWN-HARDEN item 6): clear the global before the
	 * pci_dev can go away, so no stale pointer survives for a later
	 * gsgpu_device_init() or gsgpu_exit(). */
	if (loongson_dc_pdev == pdev)
		loongson_dc_pdev = NULL;

	pci_disable_device(pdev);
}

/**
 * loongson_vga_pci_shutdown -- quiesce the 7A36 DC function at reboot/shutdown
 *
 * The DRM device (and therefore drm_atomic_helper_shutdown()) belongs to the
 * 7A25 function; its .shutdown performs the modeset teardown.  This callback
 * covers the DC function itself: mask its interrupt sources so the line is
 * quiet across reboot/kexec.  Idempotent, NULL-safe, no sleeps, no
 * bo_reserve, and the pci_iomap is paired with pci_iounmap.
 */
static void loongson_vga_pci_shutdown(struct pci_dev *pdev)
{
	void __iomem *dc_rmmio;

	if (!pdev || !pci_is_enabled(pdev))
		return;

	dc_rmmio = pci_iomap(pdev, 0, 0);
	if (!dc_rmmio)
		return;

	writel(0, dc_rmmio + DC_INT_REG);
	pci_iounmap(pdev, dc_rmmio);
}

static const struct dev_pm_ops gsgpu_pm_ops = {
	.suspend = gsgpu_pmops_suspend,
	.resume = gsgpu_pmops_resume,
	.freeze = gsgpu_pmops_freeze,
	.thaw = gsgpu_pmops_thaw,
	.poweroff = gsgpu_pmops_poweroff,
	.restore = gsgpu_pmops_restore,
	.runtime_suspend = gsgpu_pmops_runtime_suspend,
	.runtime_resume = gsgpu_pmops_runtime_resume,
	.runtime_idle = gsgpu_pmops_runtime_idle,
};

static int gsgpu_flush(struct file *f, fl_owner_t id)
{
	struct drm_file *file_priv = f->private_data;
	struct gsgpu_fpriv *fpriv = file_priv->driver_priv;

	gsgpu_ctx_mgr_entity_flush(&fpriv->ctx_mgr);

	return 0;
}

static const struct file_operations gsgpu_driver_kms_fops = {
	.owner = THIS_MODULE,
	.open = drm_open,
	.flush = gsgpu_flush,
	.release = drm_release,
	.unlocked_ioctl = gsgpu_drm_ioctl,
	.mmap = drm_gem_mmap,
	.poll = drm_poll,
	.read = drm_read,
#ifdef CONFIG_COMPAT
	.compat_ioctl = gsgpu_kms_compat_ioctl,
#endif
};

static struct drm_driver kms_driver = {
	.driver_features = DRIVER_HAVE_IRQ | DRIVER_GEM | DRIVER_MODESET
		| DRIVER_SYNCOBJ | DRIVER_RENDER | DRIVER_ATOMIC,
	.load = gsgpu_driver_load_kms,
	.open = gsgpu_driver_open_kms,
	.postclose = gsgpu_driver_postclose_kms,
	.lastclose = gsgpu_driver_lastclose_kms,
	/* Teardown fix (DC-TEARDOWN-HARDEN item 6): .unload deliberately not set.
	 * gsgpu_pci_remove() calls gsgpu_driver_unload_kms() explicitly, so the
	 * teardown no longer depends on the deprecated legacy callback (and can
	 * never be run twice). */
	.ioctls = gsgpu_ioctls_kms,
	.dumb_create = gsgpu_mode_dumb_create,
	.dumb_map_offset = gsgpu_mode_dumb_mmap,
	.fops = &gsgpu_driver_kms_fops,

	.gem_prime_import_sg_table = gsgpu_gem_prime_import_sg_table,

	.name = DRIVER_NAME,
	.desc = DRIVER_DESC,
	.date = DRIVER_DATE,
	.major = KMS_DRIVER_MAJOR,
	.minor = KMS_DRIVER_MINOR,
	.patchlevel = KMS_DRIVER_PATCHLEVEL,
};

static struct drm_driver *driver;
static struct pci_driver *pdriver;
static struct pci_driver *loongson_dc_pdriver;

static struct pci_driver gsgpu_kms_pci_driver = {
	.name = DRIVER_NAME,
	.id_table = pciidlist,
	.probe = gsgpu_pci_probe,
	.remove = gsgpu_pci_remove,
	.shutdown = gsgpu_pci_shutdown,
	.driver.pm = &gsgpu_pm_ops,
};

/**
 * loongson_vga_pci_driver -- pci driver structure
 *
 * .id_table : must be non-NULL for probe to be called
 * .probe: New device inserted
 * .remove: Device removed
 * .resume: Device suspended
 * .suspend: Device woken up
 */
static struct pci_driver loongson_vga_pci_driver = {
	.name = "gsgpu-dc",
	.id_table = loongson_vga_pci_devices,
	.probe = loongson_vga_pci_register,
	.remove = loongson_vga_pci_unregister,
	.shutdown = loongson_vga_pci_shutdown,
};

static int __init gsgpu_init(void)
{
	struct pci_dev *pdev = NULL;
	int r;

	if (video_firmware_drivers_only()) {
		DRM_ERROR("nomodeset disables gsgpu kernel modesetting.\n");
		return -EINVAL;
	}

	/* Prefer discrete card if present */
	while ((pdev = pci_get_class(PCI_CLASS_DISPLAY_VGA << 8, pdev))) {
		if (pdev->vendor != PCI_VENDOR_ID_LOONGSON)
			return 0;

		if (!gsgpu_lg100_support || (pdev->device != LG100_VGA_DEVICE_ID)) {
			DRM_ERROR("expected device id 0x%04x, got device id 0x%04x\n",
				  LG100_VGA_DEVICE_ID, pdev->device);
			return -EINVAL;
		}
	}

	r = gsgpu_sync_init();
	if (r)
		goto error_sync;

	r = gsgpu_fence_slab_init();
	if (r)
		goto error_fence;

	DRM_INFO("gsgpu kernel modesetting enabled.\n");
	driver = &kms_driver;
	pdriver = &gsgpu_kms_pci_driver;
	loongson_dc_pdriver = &loongson_vga_pci_driver;
	driver->num_ioctls = gsgpu_max_kms_ioctl;

	r = pci_register_driver(loongson_dc_pdriver);
	if (r) {
		goto error_sync;
	}

	r = pci_register_driver(pdriver);
	if (r) {
		goto error_sync;
	}

	return 0;

error_fence:
	gsgpu_sync_fini();

error_sync:
	return r;
}

static void __exit gsgpu_exit(void)
{
	/* LIFO with gsgpu_init(): the DC pci_driver is registered first and the
	 * KMS (7A25) driver last, so the KMS driver is unregistered first.  This
	 * is required, not cosmetic: gsgpu_device_fini() (run from the 7A25
	 * .remove) still dereferences adev->loongson_dc for vga_client_unregister()
	 * and free_irq(), and pci_iounmap()s the DC BAR, so the 7A36 pci_dev must
	 * outlive the DRM-device teardown.  (Teardown item 7: the order is now
	 * documented; the previous code had the same order but no reason given.) */
	pci_unregister_driver(pdriver);
	pci_unregister_driver(loongson_dc_pdriver);
	gsgpu_sync_fini();
	gsgpu_fence_slab_fini();
}

module_init(gsgpu_init);
module_exit(gsgpu_exit);

MODULE_AUTHOR(DRIVER_AUTHOR);
MODULE_DESCRIPTION(DRIVER_DESC);
MODULE_LICENSE("GPL and additional rights");
