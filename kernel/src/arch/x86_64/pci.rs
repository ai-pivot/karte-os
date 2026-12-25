//! PCI bus enumeration for x86_64.
//!
//! Uses I/O port-based configuration space access (0xCF8/0xCFC).
//! Enumerates all PCI devices and finds VirtIO block devices.

use alloc::vec::Vec;
use x86_64::instructions::port::Port;

const PCI_CONFIG_ADDR: u16 = 0xCF8;
const PCI_CONFIG_DATA: u16 = 0xCFC;

const PCI_VENDOR_VIRTIO: u16 = 0x1AF4;
const PCI_DEVICE_VIRTIO_BLK: u16 = 0x1001;
const PCI_DEVICE_VIRTIO_BLK_MODERN: u16 = 0x1042;
const PCI_DEVICE_VIRTIO_NET: u16 = 0x1000;

/// Read a 32-bit value from PCI configuration space.
fn pci_read(bus: u8, device: u8, function: u8, offset: u8) -> u32 {
    let addr: u32 = (1u32 << 31)
        | ((bus as u32) << 16)
        | (((device as u32) & 0x1F) << 11)
        | (((function as u32) & 0x07) << 8)
        | ((offset as u32) & 0xFC);
    unsafe {
        let mut addr_port = Port::<u32>::new(PCI_CONFIG_ADDR);
        addr_port.write(addr);
        let mut data_port = Port::<u32>::new(PCI_CONFIG_DATA);
        data_port.read()
    }
}

/// Write a 32-bit value to PCI configuration space.
pub fn pci_write(bus: u8, device: u8, function: u8, offset: u8, value: u32) {
    let addr: u32 = (1u32 << 31)
        | ((bus as u32) << 16)
        | (((device as u32) & 0x1F) << 11)
        | (((function as u32) & 0x07) << 8)
        | ((offset as u32) & 0xFC);
    unsafe {
        let mut addr_port = Port::<u32>::new(PCI_CONFIG_ADDR);
        addr_port.write(addr);
        let mut data_port = Port::<u32>::new(PCI_CONFIG_DATA);
        data_port.write(value);
    }
}

/// PCI device information.
#[derive(Debug)]
pub struct PciDevice {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub vendor_id: u16,
    pub device_id: u16,
    pub class_code: u8,
    pub subclass: u8,
    pub prog_if: u8,
    pub revision: u8,
    pub irq_pin: u8,
    pub irq_line: u8,
    pub bars: [u32; 6],
}

impl PciDevice {
    fn from_bus_dev_fn(bus: u8, device: u8, function: u8) -> Option<Self> {
        let vendor_device = pci_read(bus, device, function, 0);
        let vendor_id = (vendor_device & 0xFFFF) as u16;
        let device_id = ((vendor_device >> 16) & 0xFFFF) as u16;

        // 0xFFFF means no device
        if vendor_id == 0xFFFF {
            return None;
        }

        let class_rev = pci_read(bus, device, function, 8);
        let revision = (class_rev & 0xFF) as u8;
        let prog_if = ((class_rev >> 8) & 0xFF) as u8;
        let subclass = ((class_rev >> 16) & 0xFF) as u8;
        let class_code = ((class_rev >> 24) & 0xFF) as u8;

        let irq_info = pci_read(bus, device, function, 0x3C);
        let irq_line = (irq_info & 0xFF) as u8;
        let irq_pin = ((irq_info >> 8) & 0xFF) as u8;

        let mut bars = [0u32; 6];
        for i in 0..6 {
            bars[i] = pci_read(bus, device, function, 0x10 + (i as u8) * 4);
        }

        Some(PciDevice {
            bus,
            device,
            function,
            vendor_id,
            device_id,
            class_code,
            subclass,
            prog_if,
            revision,
            irq_pin,
            irq_line,
            bars,
        })
    }

    /// Enable the device (set bus master, I/O space, memory space).
    pub fn enable(&self) {
        let cmd = pci_read(self.bus, self.device, self.function, 4);
        // Set Bus Master | Memory Space | I/O Space
        pci_write(self.bus, self.device, self.function, 4, cmd | 0x7);
    }

    /// Get the BAR address (mask out flags).
    pub fn bar_address(&self, index: usize) -> u64 {
        let bar = self.bars[index];
        if bar & 1 == 1 {
            // I/O space BAR
            (bar & 0xFFFFFFFC) as u64
        } else {
            // Memory space BAR
            let base = (bar & 0xFFFFFFF0) as u64;
            // Check if 64-bit (bits 2:1 = 0x2)
            if (bar & 0x6) == 0x4 && index + 1 < 6 {
                let upper = self.bars[index + 1] as u64;
                base | (upper << 32)
            } else {
                base
            }
        }
    }

    /// Compute a BAR size from the all-ones readback values (pure helper).
    ///
    /// `lower_readback` is the readback of the BAR dword; `upper_readback` is
    /// the readback of the upper dword for 64-bit memory BARs.
    pub fn bar_size_from_readback(
        original: u32,
        lower_readback: u32,
        upper_readback: Option<u32>,
    ) -> u64 {
        if original & 1 == 1 {
            // I/O space BAR
            let mask32: u32 = !(lower_readback & 0xFFFF_FFFC);
            (mask32 as u64).wrapping_add(1)
        } else if let Some(up) = upper_readback {
            // 64-bit memory BAR: combine both halves before masking.
            let combined: u64 = ((up as u64) << 32) | ((lower_readback & 0xFFFF_FFF0) as u64);
            (!combined).wrapping_add(1)
        } else {
            // 32-bit memory BAR
            let mask32: u32 = !(lower_readback & 0xFFFF_FFF0);
            (mask32 as u64).wrapping_add(1)
        }
    }

    /// Get BAR size by writing all 1s and reading back.
    pub fn bar_size(&self, index: usize) -> u64 {
        let original = self.bars[index];
        let off = (0x10 + index as u8 * 4) as u8;
        pci_write(self.bus, self.device, self.function, off, 0xFFFF_FFFF);
        let readback = pci_read(self.bus, self.device, self.function, off);
        pci_write(self.bus, self.device, self.function, off, original);

        let is_64bit_mem = (original & 1) == 0 && (original & 0x6) == 0x4 && index + 1 < 6;
        let upper = if is_64bit_mem {
            let up_off = (0x10 + (index + 1) as u8 * 4) as u8;
            let orig_upper = self.bars[index + 1];
            pci_write(self.bus, self.device, self.function, up_off, 0xFFFF_FFFF);
            let up_rb = pci_read(self.bus, self.device, self.function, up_off);
            pci_write(self.bus, self.device, self.function, up_off, orig_upper);
            Some(up_rb)
        } else {
            None
        };
        Self::bar_size_from_readback(original, readback, upper)
    }

    /// True if the device exposes a capability list (status bit 4).
    pub fn has_capabilities(&self) -> bool {
        let status = (pci_read(self.bus, self.device, self.function, 0x04) >> 16) as u16;
        status & (1 << 4) != 0
    }

    /// Walk the capability list (pointer at 0x34) and return the config offset
    /// of the capability with `cap_id`, if present.
    pub fn find_capability(&self, cap_id: u8) -> Option<u8> {
        if !self.has_capabilities() {
            return None;
        }
        let mut ptr = (pci_read(self.bus, self.device, self.function, 0x34) & 0xFF) as u8;
        let mut guard = 0;
        while ptr >= 0x40 && guard < 48 {
            let word = pci_read(self.bus, self.device, self.function, ptr);
            let id = (word & 0xFF) as u8;
            let next = ((word >> 8) & 0xFF) as u8;
            if id == cap_id {
                return Some(ptr);
            }
            if next == 0 || next == ptr {
                break;
            }
            ptr = next;
            guard += 1;
        }
        None
    }

    /// Enable MSI for this device, routed to `vector` (fixed delivery, physical
    /// destination = BSP LAPIC). Returns false if the device has no MSI cap.
    ///
    /// MSI capability layout (PCI spec):
    ///   +0x0 cap id (0x05), +0x1 next, +0x2 message control (u16, bit0 enable,
    ///   bit7 64-bit capable), +0x4 message address, +0x8/+0xC message data.
    pub fn msi_enable(&self, vector: u8) -> bool {
        let cap = match self.find_capability(0x05) {
            Some(c) => c,
            None => return false,
        };
        // 32-bit read at a 4-byte-aligned offset; message control lives at +2.
        let ctrl_word = pci_read(self.bus, self.device, self.function, cap);
        let ctrl = ((ctrl_word >> 16) & 0xFFFF) as u16;
        let is64 = (ctrl & (1 << 7)) != 0;
        let dest = crate::arch::lapic::lapic_id() as u32 & 0xFF;
        let addr = 0xFEE0_0000u32 | (dest << 12);
        if is64 {
            pci_write(self.bus, self.device, self.function, cap + 4, addr);
            pci_write(self.bus, self.device, self.function, cap + 8, 0);
            let cur = pci_read(self.bus, self.device, self.function, cap + 12);
            pci_write(
                self.bus,
                self.device,
                self.function,
                cap + 12,
                (cur & 0xFFFF_0000) | vector as u32,
            );
        } else {
            pci_write(self.bus, self.device, self.function, cap + 4, addr);
            let cur = pci_read(self.bus, self.device, self.function, cap + 8);
            pci_write(
                self.bus,
                self.device,
                self.function,
                cap + 8,
                (cur & 0xFFFF_0000) | vector as u32,
            );
        }
        // Enable MSI: set bit 0 of the message control field.
        let new_ctrl = ctrl | 1;
        let cur_word = pci_read(self.bus, self.device, self.function, cap);
        pci_write(
            self.bus,
            self.device,
            self.function,
            cap,
            (cur_word & 0xFFFF) | ((new_ctrl as u32) << 16),
        );
        true
    }
}

fn enumerate_bus(bus: u8, depth: u8, devices: &mut Vec<PciDevice>) {
    if depth > 8 {
        return;
    }
    for device in 0..32 {
        if let Some(dev) = PciDevice::from_bus_dev_fn(bus, device, 0) {
            let header_type = pci_read(bus, device, 0, 0x0C);
            let multi_function = (header_type >> 23) & 1 == 1;
            let is_bridge = dev.class_code == 0x06 && dev.subclass == 0x04;
            devices.push(dev);

            if multi_function {
                for function in 1..8 {
                    if let Some(dev) = PciDevice::from_bus_dev_fn(bus, device, function) {
                        devices.push(dev);
                    }
                }
            }

            if is_bridge {
                // Secondary bus number is config byte 0x19.
                let sec = ((pci_read(bus, device, 0, 0x18) >> 8) & 0xFF) as u8;
                if sec != 0 && sec != bus {
                    enumerate_bus(sec, depth + 1, devices);
                }
            }
        }
    }
}

/// Enumerate all PCI devices, descending through PCI-to-PCI bridges.
pub fn enumerate() -> Vec<PciDevice> {
    let mut devices = Vec::new();
    enumerate_bus(0, 0, &mut devices);
    devices
}

/// Find the first device matching class/subclass (e.g. display = 0x03/0x00).
pub fn find_by_class(class_code: u8, subclass: u8) -> Option<PciDevice> {
    enumerate()
        .into_iter()
        .find(|d| d.class_code == class_code && d.subclass == subclass)
}

/// Find the first VirtIO block device.
pub fn find_virtio_blk() -> Option<PciDevice> {
    for device in 0..32 {
        if let Some(dev) = PciDevice::from_bus_dev_fn(0, device, 0) {
            if dev.vendor_id == PCI_VENDOR_VIRTIO
                && (dev.device_id == PCI_DEVICE_VIRTIO_BLK
                    || dev.device_id == PCI_DEVICE_VIRTIO_BLK_MODERN)
            {
                return Some(dev);
            }
        }
    }
    None
}

/// Find the first VirtIO Net device (PCI vendor 0x1AF4, device 0x1000).
pub fn find_virtio_net() -> Option<PciDevice> {
    for device in 0..32 {
        let header_type = pci_read(0, device, 0, 0x0C);
        let max_fn = if (header_type >> 23) & 1 == 1 { 8 } else { 1 };
        for function in 0..max_fn {
            if let Some(dev) = PciDevice::from_bus_dev_fn(0, device, function as u8) {
                if dev.vendor_id == PCI_VENDOR_VIRTIO && dev.device_id == PCI_DEVICE_VIRTIO_NET {
                    return Some(dev);
                }
            }
        }
    }
    None
}

/// Find the first AHCI (SATA) controller.
/// AHCI: class_code = 0x01 (Mass Storage), subclass = 0x06 (SATA), prog_if = 0x01 (AHCI 1.0).
pub fn find_ahci() -> Option<PciDevice> {
    for device in 0..32 {
        // Check all functions
        let header_type = pci_read(0, device, 0, 0x0C);
        let max_fn = if (header_type >> 23) & 1 == 1 { 8 } else { 1 };
        for function in 0..max_fn {
            if let Some(dev) = PciDevice::from_bus_dev_fn(0, device, function as u8) {
                if dev.class_code == 0x01 && dev.subclass == 0x06 && dev.prog_if == 0x01 {
                    return Some(dev);
                }
            }
        }
    }
    None
}

/// Initialize PCI and try to find block devices.
pub fn init() {
    crate::console_println!("[pci] Enumerating PCI devices...");
    let devices = enumerate();

    for dev in &devices {
        crate::console_println!(
            "[pci] {:02x}:{:02x}.{:x} vendor={:#x} device={:#x} class={:#x}/{:#x}",
            dev.bus,
            dev.device,
            dev.function,
            dev.vendor_id,
            dev.device_id,
            dev.class_code,
            dev.subclass
        );
    }

    crate::console_println!("[pci] Found {} devices", devices.len());
}

/// Find an NVMe controller on the PCI bus.
/// NVMe: class_code = 0x01 (Mass Storage), subclass = 0x08 (NVM), prog_if = 0x02 (NVMe).
pub fn find_nvme() -> Option<PciDevice> {
    for device in 0..32 {
        let header_type = pci_read(0, device, 0, 0x0C);
        let max_fn = if (header_type >> 23) & 1 == 1 { 8 } else { 1 };
        for function in 0..max_fn {
            if let Some(dev) = PciDevice::from_bus_dev_fn(0, device, function as u8) {
                if dev.class_code == 0x01 && dev.subclass == 0x08 && dev.prog_if == 0x02 {
                    return Some(dev);
                }
            }
        }
    }
    None
}

#[cfg(feature = "test_mode")]
pub fn run_tests() {
    use crate::test::run_test;

    run_test("pci_bar_size_from_readback", || {
        // 32-bit memory BAR of 64KB: readback 0xFFFF0000 -> !mask + 1 = 0x10000
        let mem32 = PciDevice::bar_size_from_readback(0xFEB0_0000, 0xFFFF_0000, None) == 0x1_0000;
        // I/O BAR of 32 bytes: readback 0xFFFFFFE1 -> &0xFFFFFFFC = 0xFFFFFFE0 -> size 0x20
        let io = PciDevice::bar_size_from_readback(0xC001, 0xFFFF_FFE1, None) == 0x20;
        // 64-bit memory BAR of 1GB: lower 0xC0000004, upper 0xFFFFFFFF
        let mem64 =
            PciDevice::bar_size_from_readback(0x4, 0xC000_0004, Some(0xFFFF_FFFF)) == 0x4000_0000;
        // 64-bit memory BAR of 4GB: lower 0x4, upper 0xFFFFFFFE? -> size 0x1_0000_0000
        let mem64_4g =
            PciDevice::bar_size_from_readback(0x4, 0x0000_0004, Some(0xFFFF_FFFF)) == 0x1_0000_0000;
        mem32 && io && mem64 && mem64_4g
    });
}
