// SPDX-License-Identifier: GPL-3.0-or-later
//! Boot-time memory setup decisions, kept free of `unsafe` so they can be tested on the host.

use crate::dtb::{self, MemRegion};
use crate::frames::{FrameAllocator, FrameError, PAGE_SIZE};

/// Used when the firmware gives no usable device tree: QEMU `virt` default RAM.
pub const FALLBACK_REGION: MemRegion = MemRegion {
    base: 0x8000_0000,
    size: 128 << 20,
};

/// Where the RAM description came from.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Source {
    Dtb,
    /// No DTB pointer, or it could not be parsed.
    Fallback(FallbackReason),
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum FallbackReason {
    NoDtb,
    BadDtb(dtb::DtbError),
}

/// Pick the RAM region: from the DTB if it parses and describes sane memory, else the fallback.
pub fn choose_region(dtb_bytes: Option<&[u8]>) -> (MemRegion, Source) {
    match dtb_bytes {
        None => (FALLBACK_REGION, Source::Fallback(FallbackReason::NoDtb)),
        Some(bytes) => match dtb::parse_memory(bytes) {
            Ok(r) if r.base & (PAGE_SIZE - 1) == 0 && r.size >= (1 << 20) => (r, Source::Dtb),
            Ok(_) => (
                FALLBACK_REGION,
                Source::Fallback(FallbackReason::BadDtb(dtb::DtbError::NoMemory)),
            ),
            Err(e) => (FALLBACK_REGION, Source::Fallback(FallbackReason::BadDtb(e))),
        },
    }
}

/// Initialise `frames` for `region` and take out everything that must never be handed out:
/// the start of RAM up to the end of the kernel image (firmware and kernel) and the DTB blob.
pub fn setup_frames(
    frames: &mut FrameAllocator,
    region: MemRegion,
    kernel_end: u64,
    dtb_range: Option<(u64, u64)>,
) -> Result<(), FrameError> {
    frames.init(region.base, region.size)?;
    frames.reserve(region.base, kernel_end);
    if let Some((start, end)) = dtb_range {
        frames.reserve(start, end);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DTB_128M: &[u8] = include_bytes!("../tests/fixtures/virt-128m.dtb");
    const DTB_512M: &[u8] = include_bytes!("../tests/fixtures/virt-512m.dtb");

    #[test]
    fn dtb_wins_when_valid() {
        let (r, s) = choose_region(Some(DTB_512M));
        assert_eq!((r.base, r.size, s), (0x8000_0000, 512 << 20, Source::Dtb));
    }

    #[test]
    fn no_dtb_uses_the_fallback() {
        let (r, s) = choose_region(None);
        assert_eq!(r, FALLBACK_REGION);
        assert_eq!(s, Source::Fallback(FallbackReason::NoDtb));
    }

    #[test]
    fn garbage_dtb_uses_the_fallback() {
        let (r, s) = choose_region(Some(&[0u8; 100]));
        assert_eq!(r, FALLBACK_REGION);
        assert_eq!(
            s,
            Source::Fallback(FallbackReason::BadDtb(dtb::DtbError::BadMagic))
        );
    }

    #[test]
    fn frames_exclude_firmware_kernel_and_dtb() {
        let (region, _) = choose_region(Some(DTB_128M));
        let mut fa = Box::new(FrameAllocator::new());
        let kernel_end = 0x8020_0000 + 0x5000;
        let dtb_start = 0x87ff_0000;
        setup_frames(
            &mut fa,
            region,
            kernel_end,
            Some((dtb_start, dtb_start + 0x2000)),
        )
        .unwrap();
        let total = (128u64 << 20) / PAGE_SIZE;
        let reserved = (kernel_end - 0x8000_0000) / PAGE_SIZE + 2;
        assert_eq!(fa.free_count() as u64, total - reserved);
        assert!(fa.is_allocated(0x8000_0000));
        assert!(fa.is_allocated(kernel_end - PAGE_SIZE));
        assert!(!fa.is_allocated(kernel_end));
        assert!(fa.is_allocated(dtb_start + 0x1000));
        // Whatever comes out is never inside a reserved range.
        for _ in 0..1000 {
            let pa = fa.alloc().unwrap();
            assert!(pa >= kernel_end && !(dtb_start..dtb_start + 0x2000).contains(&pa));
        }
    }
}
