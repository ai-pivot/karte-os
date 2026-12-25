// kernel/src/arch/x86_64/multiboot2.rs — Multiboot2 info parsing
//
// Parses the Multiboot2 information structure GRUB passes in EBX:
//   - tag 1  command line
//   - tag 4  basic meminfo (legacy mem_lower/mem_upper, kept for fallback)
//   - tag 6  memory map (E820 equivalent — the authoritative usable-RAM map)
//   - tag 14 ACPI old RSDP (copy of the RSDP structure)
//   - tag 15 ACPI new RSDP (copy of the XSDP structure)
//
// The multiboot2 info block lives in bootloader-owned memory that may be
// handed back to the PMM later, so everything we need is COPIED into the
// returned `MultibootInfo` (and the ACPI copy is stashed in a static).

use core::sync::atomic::{AtomicBool, Ordering};

/// Multiboot2 bootloader magic (EAX on entry to `_start`).
pub const MULTIBOOT2_BOOTLOADER_MAGIC: usize = 0x36D7_6289;

const TAG_TYPE_END: u32 = 0;
const TAG_TYPE_CMDLINE: u32 = 1;
const TAG_TYPE_BASIC_MEMINFO: u32 = 4;
const TAG_TYPE_MEMMAP: u32 = 6;
const TAG_TYPE_ACPI_OLD: u32 = 14;
const TAG_TYPE_ACPI_NEW: u32 = 15;

/// Memory-map entry type: usable RAM.
pub const MEMORY_AVAILABLE: u32 = 1;

/// Maximum number of usable memory regions kept (E820 maps have ~6-12).
pub const MAX_MEMORY_REGIONS: usize = 64;
/// Maximum command-line length kept.
pub const MAX_CMDLINE: usize = 256;
/// Maximum ACPI RSDP/XSDP length kept.
pub const MAX_RSDP: usize = 64;

/// A usable physical memory region `[base, base + len)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryRegion {
    pub base: usize,
    pub len: usize,
}

impl MemoryRegion {
    pub fn end(&self) -> usize {
        self.base.saturating_add(self.len)
    }
}

/// Result of parsing the multiboot2 information block.
pub struct MultibootInfo {
    /// EAX matched `MULTIBOOT2_BOOTLOADER_MAGIC`.
    pub magic_ok: bool,
    /// Legacy basic meminfo (tag 4), in KB. Only a fallback when tag 6 is absent.
    pub mem_lower_kb: u32,
    pub mem_upper_kb: u32,
    /// Usable RAM regions from tag 6.
    pub regions: [MemoryRegion; MAX_MEMORY_REGIONS],
    pub region_count: usize,
    /// Command line from tag 1 (NUL-terminated data copied verbatim).
    pub cmdline: [u8; MAX_CMDLINE],
    pub cmdline_len: usize,
    /// True if an ACPI RSDP copy was found (tag 14 or 15).
    pub has_acpi_rsdp: bool,
}

impl MultibootInfo {
    /// Highest usable RAM end address, or 0 if no regions were found.
    pub fn max_region_end(&self) -> usize {
        let mut end = 0usize;
        for i in 0..self.region_count {
            end = end.max(self.regions[i].end());
        }
        end
    }

    pub fn usable_regions(&self) -> &[MemoryRegion] {
        &self.regions[..self.region_count]
    }
}

#[repr(C)]
struct MbiHeader {
    total_size: u32,
    _reserved: u32,
}

#[repr(C)]
struct TagHeader {
    tag_type: u32,
    size: u32,
}

#[repr(C)]
struct BasicMeminfoTag {
    header: TagHeader,
    mem_lower: u32,
    mem_upper: u32,
}

#[repr(C)]
struct MemMapTag {
    header: TagHeader,
    entry_size: u32,
    entry_version: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MemMapEntry {
    base_addr: u64,
    length: u64,
    typ: u32,
    _reserved: u32,
}

// ACPI RSDP copy (tag 14/15 body), kept in a static because the info block
// may be reclaimed later. `ACPI_RSDP_AVAILABLE` is the guard.
static ACPI_RSDP_AVAILABLE: AtomicBool = AtomicBool::new(false);
static mut ACPI_RSDP_COPY: [u8; MAX_RSDP] = [0u8; MAX_RSDP];

/// Copy of the ACPI RSDP/XSDP handed over by GRUB (tag 14/15), if any.
pub fn acpi_rsdp() -> Option<[u8; MAX_RSDP]> {
    if !ACPI_RSDP_AVAILABLE.load(Ordering::Relaxed) {
        return None;
    }
    // SAFETY: written once during early boot (single-threaded) and only read.
    Some(unsafe { *core::ptr::addr_of!(ACPI_RSDP_COPY) })
}

unsafe fn store_acpi_rsdp(src: *const u8, len: usize) {
    let n = len.min(MAX_RSDP);
    unsafe {
        let dst = core::ptr::addr_of_mut!(ACPI_RSDP_COPY) as *mut u8;
        for i in 0..n {
            *dst.add(i) = *src.add(i);
        }
    }
    ACPI_RSDP_AVAILABLE.store(true, Ordering::Relaxed);
}

/// Parse the multiboot2 information block.
///
/// `mbi_addr` is the physical address GRUB passed in EBX; `magic` is EAX.
pub fn parse(mbi_addr: usize, magic: usize) -> MultibootInfo {
    let mut info = MultibootInfo {
        magic_ok: magic == MULTIBOOT2_BOOTLOADER_MAGIC,
        mem_lower_kb: 0,
        mem_upper_kb: 0,
        regions: [MemoryRegion { base: 0, len: 0 }; MAX_MEMORY_REGIONS],
        region_count: 0,
        cmdline: [0u8; MAX_CMDLINE],
        cmdline_len: 0,
        has_acpi_rsdp: false,
    };
    if mbi_addr == 0 {
        return info;
    }

    let total_size = unsafe { (*(mbi_addr as *const MbiHeader)).total_size } as usize;
    let mut offset = 8usize;
    while offset + 8 <= total_size {
        let tag_ptr = mbi_addr + offset;
        let tag = unsafe { &*(tag_ptr as *const TagHeader) };
        if tag.tag_type == TAG_TYPE_END {
            break;
        }
        let size = tag.size as usize;
        if size < 8 {
            break; // malformed tag — stop rather than spin
        }
        match tag.tag_type {
            TAG_TYPE_BASIC_MEMINFO if size >= core::mem::size_of::<BasicMeminfoTag>() => {
                let mi = unsafe { &*(tag_ptr as *const BasicMeminfoTag) };
                info.mem_lower_kb = mi.mem_lower;
                info.mem_upper_kb = mi.mem_upper;
            }
            TAG_TYPE_MEMMAP if size >= core::mem::size_of::<MemMapTag>() => {
                let mm = unsafe { &*(tag_ptr as *const MemMapTag) };
                let entry_size = mm.entry_size as usize;
                if entry_size >= core::mem::size_of::<MemMapEntry>() {
                    let mut off = core::mem::size_of::<MemMapTag>();
                    while off + entry_size <= size && info.region_count < MAX_MEMORY_REGIONS {
                        let e = unsafe { &*((tag_ptr + off) as *const MemMapEntry) };
                        if e.typ == MEMORY_AVAILABLE && e.length != 0 {
                            // Only regions that fit a usize (x86_64: all of them).
                            let base = e.base_addr as usize;
                            let len = e.length.min(usize::MAX as u64) as usize;
                            if base.checked_add(len).is_some() {
                                info.regions[info.region_count] = MemoryRegion { base, len };
                                info.region_count += 1;
                            }
                        }
                        off += entry_size;
                    }
                }
            }
            TAG_TYPE_ACPI_OLD | TAG_TYPE_ACPI_NEW if size >= 8 => {
                let body = size - 8;
                if body >= 20 {
                    // tag 14 = RSDP 1.0 (20B), tag 15 = XSDP (36B+)
                    unsafe { store_acpi_rsdp((tag_ptr + 8) as *const u8, body) };
                    info.has_acpi_rsdp = true;
                }
            }
            TAG_TYPE_CMDLINE if size >= 8 => {
                let body = size - 8;
                let n = body.min(MAX_CMDLINE);
                unsafe {
                    let src = (tag_ptr + 8) as *const u8;
                    for i in 0..n {
                        info.cmdline[i] = *src.add(i);
                    }
                }
                info.cmdline_len = n;
            }
            _ => {}
        }

        // Tags are 8-byte aligned
        let next = (offset + size + 7) & !7;
        if next <= offset {
            break; // prevent infinite loop
        }
        offset = next;
    }

    info
}

/// Legacy helper: return `(mem_lower_kb, mem_upper_kb)` from tag 4.
pub fn parse_memory_size(mbi_addr: usize) -> (u32, u32) {
    let info = parse(mbi_addr, MULTIBOOT2_BOOTLOADER_MAGIC);
    (info.mem_lower_kb, info.mem_upper_kb)
}

#[cfg(feature = "test_mode")]
pub fn run_tests() {
    use crate::test::run_test;

    /// 8-byte aligned scratch buffer for synthetic multiboot2 blocks.
    #[repr(align(16))]
    struct Scratch([u8; 1024]);

    fn put_u32(buf: &mut [u8], at: usize, v: u32) {
        buf[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn put_u64(buf: &mut [u8], at: usize, v: u64) {
        buf[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }

    run_test("mb2_parse_magic", || {
        let good = parse(0, MULTIBOOT2_BOOTLOADER_MAGIC);
        let bad = parse(0, 0x1a5006); // the historical &far_ptr value
        good.magic_ok && !bad.magic_ok
    });

    run_test("mb2_parse_null_mbi_is_empty", || {
        let i = parse(0, MULTIBOOT2_BOOTLOADER_MAGIC);
        i.region_count == 0 && i.mem_upper_kb == 0 && !i.has_acpi_rsdp && i.cmdline_len == 0
    });

    run_test("mb2_parse_memory_map_regions", || {
        // Layout: header(8) | basic meminfo(16) | mmap(16 + 2*24) | end(8)
        let mut s = Scratch([0u8; 1024]);
        let b = &mut s.0;
        put_u32(b, 0, 8 + 16 + (16 + 2 * 24) + 8); // total_size
        // tag 4
        put_u32(b, 8, 4); // type
        put_u32(b, 12, 16); // size
        put_u32(b, 16, 639); // mem_lower
        put_u32(b, 20, 130048); // mem_upper
        // tag 6 at offset 24
        let t6 = 24usize;
        put_u32(b, t6, 6); // type
        put_u32(b, t6 + 4, 16 + 2 * 24); // size
        put_u32(b, t6 + 8, 24); // entry_size
        put_u32(b, t6 + 12, 0); // entry_version
        // entry 0: usable 1MiB..0x9f000
        put_u64(b, t6 + 16, 0x10_0000);
        put_u64(b, t6 + 24, 0x9_f000);
        put_u32(b, t6 + 32, MEMORY_AVAILABLE);
        // entry 1: reserved (type 2)
        put_u64(b, t6 + 40, 0x9_f000);
        put_u64(b, t6 + 48, 0x1000);
        put_u32(b, t6 + 56, 2);
        // end tag at t6 + 16 + 48 = 88
        put_u32(b, 88, 0);
        put_u32(b, 92, 8);

        let info = parse(b.as_ptr() as usize, MULTIBOOT2_BOOTLOADER_MAGIC);
        info.magic_ok
            && info.mem_lower_kb == 639
            && info.mem_upper_kb == 130048
            && info.region_count == 1
            && info.regions[0].base == 0x10_0000
            && info.regions[0].len == 0x9_f000
            && info.max_region_end() == 0x10_0000 + 0x9_f000
    });

    run_test("mb2_parse_acpi_rsdp_copy", || {
        let mut s = Scratch([0u8; 1024]);
        let b = &mut s.0;
        let rsdp = b"RSD PTR ";
        put_u32(b, 0, 8 + (8 + 36) + 8);
        put_u32(b, 8, TAG_TYPE_ACPI_NEW);
        put_u32(b, 12, 8 + 36);
        b[16..16 + 8].copy_from_slice(rsdp);
        // Tag 15 occupies 44 bytes at offset 8 → next 8-byte offset is 56.
        put_u32(b, 56, 0); // end type
        put_u32(b, 60, 8);

        let info = parse(b.as_ptr() as usize, MULTIBOOT2_BOOTLOADER_MAGIC);
        match acpi_rsdp() {
            Some(r) => info.has_acpi_rsdp && &r[..8] == rsdp,
            None => false,
        }
    });

    run_test("mb2_parse_cmdline_copy", || {
        let mut s = Scratch([0u8; 1024]);
        let b = &mut s.0;
        let cmd = b"root=/dev/sda1\0";
        let tag_len = 8 + cmd.len();
        put_u32(b, 0, (8 + tag_len + 8) as u32);
        put_u32(b, 8, TAG_TYPE_CMDLINE);
        put_u32(b, 12, tag_len as u32);
        b[16..16 + cmd.len()].copy_from_slice(cmd);
        let end = 8 + ((tag_len + 7) & !7);
        put_u32(b, end, 0);
        put_u32(b, end + 4, 8);

        let info = parse(b.as_ptr() as usize, MULTIBOOT2_BOOTLOADER_MAGIC);
        info.cmdline_len == cmd.len() && &info.cmdline[..cmd.len()] == cmd
    });
}
