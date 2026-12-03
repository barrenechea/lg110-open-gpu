use crate::types::{
    BoList, Cs, Ctx, FenceToHandle, GemCreate, GemMetadata, GemMmap, GemOp, GemUserptr, GemVa,
    GemWaitIdle, HwSema, Info, Sched, Vm, WaitCs, WaitFences,
};

pub const DRM_GSGPU_GEM_CREATE: u32 = 0x00;
pub const DRM_GSGPU_GEM_MMAP: u32 = 0x01;
pub const DRM_GSGPU_CTX: u32 = 0x02;
pub const DRM_GSGPU_BO_LIST: u32 = 0x03;
pub const DRM_GSGPU_CS: u32 = 0x04;
pub const DRM_GSGPU_INFO: u32 = 0x05;
pub const DRM_GSGPU_GEM_METADATA: u32 = 0x06;
pub const DRM_GSGPU_GEM_WAIT_IDLE: u32 = 0x07;
pub const DRM_GSGPU_GEM_VA: u32 = 0x08;
pub const DRM_GSGPU_WAIT_CS: u32 = 0x09;
pub const DRM_GSGPU_GEM_OP: u32 = 0x10;
pub const DRM_GSGPU_GEM_USERPTR: u32 = 0x11;
pub const DRM_GSGPU_WAIT_FENCES: u32 = 0x12;
pub const DRM_GSGPU_VM: u32 = 0x13;
pub const DRM_GSGPU_FENCE_TO_HANDLE: u32 = 0x14;
pub const DRM_GSGPU_SCHED: u32 = 0x15;
pub const DRM_GSGPU_HWSEMA_OP: u32 = 0x16;

pub const DRM_IOCTL_GSGPU_GEM_CREATE: u32 = drm_iowr::<GemCreate>(DRM_GSGPU_GEM_CREATE);
pub const DRM_IOCTL_GSGPU_GEM_MMAP: u32 = drm_iowr::<GemMmap>(DRM_GSGPU_GEM_MMAP);
pub const DRM_IOCTL_GSGPU_CTX: u32 = drm_iowr::<Ctx>(DRM_GSGPU_CTX);
pub const DRM_IOCTL_GSGPU_BO_LIST: u32 = drm_iowr::<BoList>(DRM_GSGPU_BO_LIST);
pub const DRM_IOCTL_GSGPU_CS: u32 = drm_iowr::<Cs>(DRM_GSGPU_CS);
pub const DRM_IOCTL_GSGPU_INFO: u32 = drm_iow::<Info>(DRM_GSGPU_INFO);
pub const DRM_IOCTL_GSGPU_GEM_METADATA: u32 = drm_iowr::<GemMetadata>(DRM_GSGPU_GEM_METADATA);
pub const DRM_IOCTL_GSGPU_GEM_WAIT_IDLE: u32 = drm_iowr::<GemWaitIdle>(DRM_GSGPU_GEM_WAIT_IDLE);
pub const DRM_IOCTL_GSGPU_GEM_VA: u32 = drm_iow::<GemVa>(DRM_GSGPU_GEM_VA);
pub const DRM_IOCTL_GSGPU_WAIT_CS: u32 = drm_iowr::<WaitCs>(DRM_GSGPU_WAIT_CS);
pub const DRM_IOCTL_GSGPU_GEM_OP: u32 = drm_iowr::<GemOp>(DRM_GSGPU_GEM_OP);
pub const DRM_IOCTL_GSGPU_GEM_USERPTR: u32 = drm_iowr::<GemUserptr>(DRM_GSGPU_GEM_USERPTR);
pub const DRM_IOCTL_GSGPU_WAIT_FENCES: u32 = drm_iowr::<WaitFences>(DRM_GSGPU_WAIT_FENCES);
pub const DRM_IOCTL_GSGPU_VM: u32 = drm_iowr::<Vm>(DRM_GSGPU_VM);
pub const DRM_IOCTL_GSGPU_FENCE_TO_HANDLE: u32 =
    drm_iowr::<FenceToHandle>(DRM_GSGPU_FENCE_TO_HANDLE);
pub const DRM_IOCTL_GSGPU_SCHED: u32 = drm_iow::<Sched>(DRM_GSGPU_SCHED);
pub const DRM_IOCTL_GSGPU_HWSEMA_OP: u32 = drm_iowr::<HwSema>(DRM_GSGPU_HWSEMA_OP);

const DRM_IOCTL_BASE: u32 = 0x64;
const DRM_COMMAND_BASE: u32 = 0x40;
const IOC_WRITE: u32 = 1;
const IOC_READ: u32 = 2;
const IOC_SIZE_LIMIT: usize = 1 << 14;

const fn drm_iow<T>(nr: u32) -> u32 {
    ioc::<T>(IOC_WRITE, nr)
}

const fn drm_iowr<T>(nr: u32) -> u32 {
    ioc::<T>(IOC_READ | IOC_WRITE, nr)
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "const fn cannot use TryFrom, and the assert bounds the size to 14 bits"
)]
const fn ioc<T>(dir: u32, nr: u32) -> u32 {
    let size = size_of::<T>();
    assert!(size < IOC_SIZE_LIMIT);
    (dir << 30) | ((size as u32) << 16) | (DRM_IOCTL_BASE << 8) | (DRM_COMMAND_BASE + nr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gem_create_matches_the_amdgpu_number_it_was_derived_from() {
        let expected_amdgpu_gem_create = 0xc020_6440;

        let actual = DRM_IOCTL_GSGPU_GEM_CREATE;

        assert_eq!(actual, expected_amdgpu_gem_create);
    }
}
