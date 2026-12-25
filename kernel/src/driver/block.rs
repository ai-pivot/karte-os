//! Block device abstraction layer.
//!
//! Defines the `BlockDevice` trait as an abstraction between VFS and concrete
//! block devices, and provides a `VirtIOBlock` adapter (RISC-V only).

use crate::sync::spinlock::SpinLock;

/// Errors that can occur during block device operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VfsError {
    /// An I/O error occurred.
    IoError,
    /// No block device is available.
    NoDevice,
    /// The buffer is too small for a block.
    BufferTooSmall,
    /// The block ID is out of range.
    OutOfRange,
}

/// Trait for block device operations.
///
/// All methods operate on fixed-size blocks (typically 512 bytes).
pub trait BlockDevice: Send + Sync {
    /// Read a single block into `buf`.
    fn read_block(&self, block_id: usize, buf: &mut [u8]) -> Result<(), VfsError>;
    /// Write a single block from `buf`.
    fn write_block(&self, block_id: usize, buf: &[u8]) -> Result<(), VfsError>;
    /// Return the block size in bytes (default: 512).
    fn block_size(&self) -> usize {
        512
    }
    /// Return the total number of blocks on the device.
    fn capacity_blocks(&self) -> usize;
}

/// VirtIO block device wrapper implementing `BlockDevice`.
#[cfg(target_arch = "riscv64")]
pub struct VirtIOBlock;

#[cfg(target_arch = "riscv64")]
impl BlockDevice for VirtIOBlock {
    fn read_block(&self, block_id: usize, buf: &mut [u8]) -> Result<(), VfsError> {
        crate::driver::virtio::read_block(block_id, buf).map_err(|_| VfsError::IoError)
    }

    fn write_block(&self, block_id: usize, buf: &[u8]) -> Result<(), VfsError> {
        crate::driver::virtio::write_block(block_id, buf).map_err(|_| VfsError::IoError)
    }

    fn capacity_blocks(&self) -> usize {
        crate::driver::virtio::capacity().unwrap_or(0) as usize
    }
}

/// Priority-ordered registry of block devices (index 0 = primary system disk).
static BLK_DEVICES: SpinLock<[Option<&'static dyn BlockDevice>; 4]> =
    SpinLock::new([None, None, None, None]);

/// Register a block device. Registration order defines priority: the first
/// registered device becomes the system disk.
pub fn register_block_device(dev: &'static dyn BlockDevice) {
    let mut reg = BLK_DEVICES.lock();
    for slot in reg.iter_mut() {
        if slot.is_none() {
            *slot = Some(dev);
            return;
        }
    }
}

/// Replace the primary (index 0) block device.
pub fn set_block_device(dev: &'static dyn BlockDevice) {
    BLK_DEVICES.lock()[0] = Some(dev);
}

/// Get the primary block device (highest priority), if any.
pub fn get_block_device() -> Option<&'static dyn BlockDevice> {
    let reg = BLK_DEVICES.lock();
    reg.iter().find_map(|slot| *slot)
}

/// Read one 512-byte sector from the system disk through the unified block
/// layer. Filesystems call this instead of hardcoding a driver.
pub fn read_sector(sector: usize, buf: &mut [u8]) -> Result<(), &'static str> {
    match get_block_device() {
        Some(dev) => dev.read_block(sector, buf).map_err(|_| "block: read error"),
        None => Err("block: no device"),
    }
}

/// Write one 512-byte sector to the system disk through the unified block layer.
pub fn write_sector(sector: usize, buf: &[u8]) -> Result<(), &'static str> {
    match get_block_device() {
        Some(dev) => dev
            .write_block(sector, buf)
            .map_err(|_| "block: write error"),
        None => Err("block: no device"),
    }
}

/// Capacity of the system disk in 512-byte sectors.
pub fn capacity_sectors() -> Option<u64> {
    get_block_device().map(|d| d.capacity_blocks() as u64)
}

// ── Per-driver `BlockDevice` adapters ────────────────────────────────────

/// AHCI/SATA adapter (x86_64).
#[cfg(target_arch = "x86_64")]
pub struct AhciBlockDevice;

#[cfg(target_arch = "x86_64")]
impl BlockDevice for AhciBlockDevice {
    fn read_block(&self, block_id: usize, buf: &mut [u8]) -> Result<(), VfsError> {
        crate::driver::ahci::read_block(block_id, buf).map_err(|_| VfsError::IoError)
    }

    fn write_block(&self, block_id: usize, buf: &[u8]) -> Result<(), VfsError> {
        crate::driver::ahci::write_block(block_id, buf).map_err(|_| VfsError::IoError)
    }

    fn capacity_blocks(&self) -> usize {
        crate::driver::ahci::capacity().unwrap_or(0) as usize
    }
}

/// VirtIO-blk PCI adapter (x86_64 legacy I/O-port driver).
#[cfg(target_arch = "x86_64")]
pub struct VirtioBlkDevice;

#[cfg(target_arch = "x86_64")]
impl BlockDevice for VirtioBlkDevice {
    fn read_block(&self, block_id: usize, buf: &mut [u8]) -> Result<(), VfsError> {
        crate::arch::virtio_blk::read_block(block_id, buf).map_err(|_| VfsError::IoError)
    }

    fn write_block(&self, block_id: usize, buf: &[u8]) -> Result<(), VfsError> {
        crate::arch::virtio_blk::write_block(block_id, buf).map_err(|_| VfsError::IoError)
    }

    fn capacity_blocks(&self) -> usize {
        crate::arch::virtio_blk::capacity().unwrap_or(0) as usize
    }
}

#[cfg(feature = "test_mode")]
pub fn run_tests() {
    use crate::test::run_test;

    struct Fake {
        tag: u8,
        blocks: usize,
    }
    impl BlockDevice for Fake {
        fn read_block(&self, _block_id: usize, buf: &mut [u8]) -> Result<(), VfsError> {
            for b in buf.iter_mut() {
                *b = self.tag;
            }
            Ok(())
        }
        fn write_block(&self, _block_id: usize, _buf: &[u8]) -> Result<(), VfsError> {
            Ok(())
        }
        fn capacity_blocks(&self) -> usize {
            self.blocks
        }
    }
    static FIRST: Fake = Fake { tag: 1, blocks: 8 };
    static SECOND: Fake = Fake { tag: 2, blocks: 4 };

    run_test("block_registry_priority_order", || {
        register_block_device(&FIRST);
        register_block_device(&SECOND);
        let mut buf = [0u8; 512];
        let ok = read_sector(0, &mut buf).is_ok() && buf[0] == 1;
        ok && capacity_sectors() == Some(8)
    });
}
