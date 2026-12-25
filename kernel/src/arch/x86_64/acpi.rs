//! ACPI table discovery and parsing (RSDP -> RSDT/XSDT -> MADT/FADT).
//!
//! Used for:
//!   - CPU enumeration: MADT local APIC entries → real LAPIC IDs for SMP
//!   - IOAPIC base/GSI and ISA IRQ overrides (Interrupt Source Override)
//!   - ACPI power-off / reset: FADT PM1a_CNT / RESET_REG
//!
//! Firmware tables may live outside the kernel's initial identity map
//! (`0..total_memory`), so table memory is mapped on demand via
//! `vmm::ensure_identity_mapped`.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use spin::Mutex;

use crate::mm::vmm;

/// A MADT Processor Local APIC entry (type 0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LapicEntry {
    pub apic_id: u8,
    pub enabled: bool,
}

/// A MADT I/O APIC entry (type 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoApicEntry {
    pub id: u8,
    pub addr: u32,
    pub gsi_base: u32,
}

/// A MADT Interrupt Source Override entry (type 2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IsoEntry {
    pub irq: u8,
    pub gsi: u32,
    pub flags: u16,
}

/// Parsed MADT (APIC) table.
#[derive(Clone, Debug, Default)]
pub struct Madt {
    pub lapic_addr: u32,
    pub lapics: Vec<LapicEntry>,
    pub ioapics: Vec<IoApicEntry>,
    pub isos: Vec<IsoEntry>,
}

/// Parsed FADT (FACP) table fields we need.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fadt {
    pub sci_irq: u16,
    pub pm1a_cnt: u32,
    pub pm1b_cnt: u32,
    /// FADT reset register GAS: address space id (1 = system I/O).
    pub reset_space: u8,
    pub reset_addr: u64,
    pub reset_value: u8,
}

/// Parsed ACPI information kept for the rest of the kernel.
#[derive(Clone, Debug, Default)]
pub struct Acpi {
    pub has_fadt: bool,
    pub lapics: Vec<LapicEntry>,
    pub ioapics: Vec<IoApicEntry>,
    pub isos: Vec<IsoEntry>,
    pub lapic_addr: u32,
    pub sci_irq: u16,
    pub pm1a_cnt: u32,
    pub pm1b_cnt: u32,
    pub reset_space: u8,
    pub reset_addr: u64,
    pub reset_value: u8,
}

// ── ACPI table header / RSDP ─────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableHeader {
    pub signature: [u8; 4],
    pub length: u32,
    pub revision: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rsdp {
    pub revision: u8,
    pub rsdt_addr: u32,
    pub xsdt_addr: u64,
}

fn rd_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn rd_u64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        b[off],
        b[off + 1],
        b[off + 2],
        b[off + 3],
        b[off + 4],
        b[off + 5],
        b[off + 6],
        b[off + 7],
    ])
}

fn rd_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

/// ACPI checksum: the sum of all bytes in the block must be 0 (mod 256).
pub fn checksum_ok(bytes: &[u8]) -> bool {
    bytes.iter().fold(0u8, |acc, b| acc.wrapping_add(*b)) == 0
}

pub fn parse_header(bytes: &[u8]) -> Option<TableHeader> {
    if bytes.len() < 36 {
        return None;
    }
    let mut signature = [0u8; 4];
    signature.copy_from_slice(&bytes[0..4]);
    Some(TableHeader {
        signature,
        length: rd_u32(bytes, 4),
        revision: bytes[8],
    })
}

/// Parse an ACPI RSDP (1.0 20-byte) or XSDP (2.0+ 36-byte) structure.
pub fn parse_rsdp(bytes: &[u8]) -> Option<Rsdp> {
    if bytes.len() < 20 || &bytes[0..8] != b"RSD PTR " {
        return None;
    }
    if !checksum_ok(&bytes[..20]) {
        return None;
    }
    let revision = bytes[15];
    let rsdt_addr = rd_u32(bytes, 16);
    let mut xsdt_addr = 0u64;
    if revision >= 2 && bytes.len() >= 36 {
        if !checksum_ok(&bytes[..36]) {
            return None;
        }
        xsdt_addr = rd_u64(bytes, 24);
    }
    Some(Rsdp {
        revision,
        rsdt_addr,
        xsdt_addr,
    })
}

// ── MADT / FADT parsers (pure functions over table bytes) ──────────────

/// Parse an APIC/MADT table.
pub fn parse_madt(tbl: &[u8]) -> Option<Madt> {
    let h = parse_header(tbl)?;
    if &h.signature != b"APIC" || tbl.len() < 44 {
        return None;
    }
    let mut out = Madt {
        lapic_addr: rd_u32(tbl, 36),
        lapics: Vec::new(),
        ioapics: Vec::new(),
        isos: Vec::new(),
    };
    let mut off = 44usize;
    while off + 2 <= tbl.len() {
        let etype = tbl[off];
        let elen = tbl[off + 1] as usize;
        if elen < 2 || off + elen > tbl.len() {
            break;
        }
        let e = &tbl[off..off + elen];
        match etype {
            0 if elen >= 8 => out.lapics.push(LapicEntry {
                apic_id: e[3],
                enabled: (rd_u32(e, 4) & 1) != 0,
            }),
            1 if elen >= 12 => out.ioapics.push(IoApicEntry {
                id: e[2],
                addr: rd_u32(e, 4),
                gsi_base: rd_u32(e, 8),
            }),
            2 if elen >= 10 => out.isos.push(IsoEntry {
                irq: e[3],
                gsi: rd_u32(e, 4),
                flags: rd_u16(e, 8),
            }),
            5 if elen >= 12 => {
                out.lapic_addr = rd_u64(e, 4) as u32;
            }
            _ => {}
        }
        off += elen;
    }
    Some(out)
}

/// Parse a FADT (FACP) table. Only fields needed for shutdown/reset are read.
pub fn parse_fadt(tbl: &[u8]) -> Option<Fadt> {
    let h = parse_header(tbl)?;
    if &h.signature != b"FACP" || tbl.len() < 0x48 {
        return None;
    }
    let mut f = Fadt {
        sci_irq: rd_u16(tbl, 0x2E),
        pm1a_cnt: rd_u32(tbl, 0x40),
        pm1b_cnt: rd_u32(tbl, 0x44),
        reset_space: 0,
        reset_addr: 0,
        reset_value: 0,
    };
    // RESET_REG (12-byte GAS) sits at 0x6E, RESET_VALUE at 0x7A (FADT ≥ 0x7B).
    if tbl.len() >= 0x7B {
        f.reset_space = tbl[0x6E];
        f.reset_addr = rd_u64(tbl, 0x72);
        f.reset_value = tbl[0x7A];
    }
    Some(f)
}

// ── Runtime state ───────────────────────────────────────────────────────

static ACPI: Mutex<Option<Acpi>> = Mutex::new(None);
static INIT_DONE: AtomicBool = AtomicBool::new(false);

/// Access the parsed ACPI info (if `init()` succeeded).
pub fn with_acpi<R>(f: impl FnOnce(&Acpi) -> R) -> Option<R> {
    let guard = ACPI.lock();
    guard.as_ref().map(f)
}

/// LAPIC IDs of all enabled MADT local APICs (including the BSP).
pub fn lapic_ids() -> Vec<u32> {
    let guard = ACPI.lock();
    match guard.as_ref() {
        Some(a) => a
            .lapics
            .iter()
            .filter(|l| l.enabled)
            .map(|l| l.apic_id as u32)
            .collect(),
        None => Vec::new(),
    }
}

/// ACPI power-off: write SLP_TYP|SLP_EN to FADT PM1a_CNT (and PM1b if present).
/// Returns true if ACPI described a PM1 control block (the write is posted).
pub fn poweroff() -> bool {
    let guard = ACPI.lock();
    let a = match guard.as_ref() {
        Some(a) if a.pm1a_cnt != 0 => a,
        _ => return false,
    };
    let val: u16 = 0x2000; // SLP_TYP = 0 (S5 on PIIX4/ICH9) | SLP_EN
    unsafe {
        let mut p: x86_64::instructions::port::Port<u16> =
            x86_64::instructions::port::Port::new(a.pm1a_cnt as u16);
        p.write(val);
        if a.pm1b_cnt != 0 {
            let mut p2: x86_64::instructions::port::Port<u16> =
                x86_64::instructions::port::Port::new(a.pm1b_cnt as u16);
            p2.write(val);
        }
    }
    true
}

/// ACPI reset via FADT RESET_REG (system I/O space only), then 0xCF9 fallback.
pub fn reset() -> bool {
    let (space, addr, value) = {
        let guard = ACPI.lock();
        match guard.as_ref() {
            Some(a) => (a.reset_space, a.reset_addr, a.reset_value),
            None => (0, 0, 0),
        }
    };
    unsafe {
        if space == 1 && addr != 0 && value != 0 {
            let mut p: x86_64::instructions::port::Port<u8> =
                x86_64::instructions::port::Port::new(addr as u16);
            p.write(value);
            return true;
        }
        // Generic PCI reset control port fallback.
        let mut p: x86_64::instructions::port::Port<u8> =
            x86_64::instructions::port::Port::new(0xCF9);
        p.write(0x06);
    }
    true
}

unsafe fn read_table(addr: usize) -> Option<&'static [u8]> {
    if addr == 0 {
        return None;
    }
    vmm::ensure_identity_mapped(addr, addr + 36);
    let hdr = parse_header(unsafe { core::slice::from_raw_parts(addr as *const u8, 36) })?;
    let len = hdr.length as usize;
    if len < 36 || len > 0x10_0000 {
        return None;
    }
    vmm::ensure_identity_mapped(addr, addr + len);
    Some(unsafe { core::slice::from_raw_parts(addr as *const u8, len) })
}

/// Scan the BIOS area for the RSDP signature (fallback when multiboot2 did
/// not hand one over).
fn scan_rsdp() -> Option<[u8; 36]> {
    // 0xE0000..0x100000 is identity mapped from boot; search 16-byte aligned.
    let mut addr = 0xE_0000usize;
    while addr + 36 <= 0x10_0000 {
        let sig = unsafe { core::slice::from_raw_parts(addr as *const u8, 8) };
        if sig == b"RSD PTR " {
            let mut out = [0u8; 36];
            unsafe {
                core::ptr::copy_nonoverlapping(addr as *const u8, out.as_mut_ptr(), 36);
            }
            if parse_rsdp(&out).is_some() {
                return Some(out);
            }
        }
        addr += 16;
    }
    None
}

fn rsdp_bytes() -> Option<[u8; 36]> {
    if let Some(copy) = crate::arch::multiboot2::acpi_rsdp() {
        let mut out = [0u8; 36];
        let n = copy.len().min(36);
        out[..n].copy_from_slice(&copy[..n]);
        if parse_rsdp(&out).is_some() {
            return Some(out);
        }
    }
    scan_rsdp()
}

/// Discover and parse ACPI tables. Idempotent; returns true when MADT/FADT
/// (at least one) was found. Must be called after `vmm::init()`.
pub fn init() -> bool {
    if INIT_DONE.load(Ordering::Relaxed) {
        return ACPI.lock().is_some();
    }
    INIT_DONE.store(true, Ordering::Relaxed);

    let rsdp = match rsdp_bytes().and_then(|b| parse_rsdp(&b)) {
        Some(r) => r,
        None => {
            crate::console_println!("[acpi] no RSDP found");
            return false;
        }
    };

    // Prefer XSDT (64-bit entries) on ACPI 2.0+, else RSDT (32-bit entries).
    let (root_addr, entry_size) = if rsdp.revision >= 2 && rsdp.xsdt_addr != 0 {
        (rsdp.xsdt_addr as usize, 8usize)
    } else {
        (rsdp.rsdt_addr as usize, 4usize)
    };
    let root = match unsafe { read_table(root_addr) } {
        Some(t) => t,
        None => {
            crate::console_println!("[acpi] bad RSDT/XSDT at {:#x}", root_addr);
            return false;
        }
    };
    let n_entries = ((root.len() - 36) / entry_size).min(64);

    let mut acpi = Acpi::default();
    let mut found_madt = false;
    let mut found_fadt = false;
    for i in 0..n_entries {
        let off = 36 + i * entry_size;
        let addr = if entry_size == 8 {
            rd_u64(root, off) as usize
        } else {
            rd_u32(root, off) as usize
        };
        if addr == 0 {
            continue;
        }
        let tbl = match unsafe { read_table(addr) } {
            Some(t) => t,
            None => continue,
        };
        let hdr = match parse_header(tbl) {
            Some(h) => h,
            None => continue,
        };
        match &hdr.signature {
            b"APIC" => {
                if let Some(madt) = parse_madt(tbl) {
                    acpi.lapic_addr = madt.lapic_addr;
                    acpi.lapics = madt.lapics;
                    acpi.ioapics = madt.ioapics;
                    acpi.isos = madt.isos;
                    found_madt = true;
                }
            }
            b"FACP" => {
                if let Some(f) = parse_fadt(tbl) {
                    acpi.has_fadt = true;
                    acpi.sci_irq = f.sci_irq;
                    acpi.pm1a_cnt = f.pm1a_cnt;
                    acpi.pm1b_cnt = f.pm1b_cnt;
                    acpi.reset_space = f.reset_space;
                    acpi.reset_addr = f.reset_addr;
                    acpi.reset_value = f.reset_value;
                    found_fadt = true;
                }
            }
            _ => {}
        }
    }

    if !found_madt && !found_fadt {
        crate::console_println!("[acpi] no MADT/FADT in RSDT/XSDT");
        return false;
    }

    let lapic_count = acpi.lapics.len();
    let ioapic_count = acpi.ioapics.len();
    let iso_count = acpi.isos.len();
    let lapic_addr = acpi.lapic_addr;
    let pm1a = acpi.pm1a_cnt;
    let sci = acpi.sci_irq;
    *ACPI.lock() = Some(acpi);
    crate::console_println!(
        "[acpi] tables parsed: madts={} lapics={} ioapics={} isos={} lapic_addr={:#x} pm1a_cnt={:#x} sci={}",
        found_madt,
        lapic_count,
        ioapic_count,
        iso_count,
        lapic_addr,
        pm1a,
        sci
    );
    found_madt || found_fadt
}

#[cfg(feature = "test_mode")]
pub fn run_tests() {
    use crate::test::run_test;

    run_test("acpi_checksum_and_rsdp", || {
        // ACPI 1.0 RSDP: 20 bytes, checksum must make the sum 0.
        let mut r = [0u8; 36];
        r[0..8].copy_from_slice(b"RSD PTR ");
        r[15] = 0; // revision 0
        r[16..20].copy_from_slice(&0x1234_5678u32.to_le_bytes());
        // fix checksum: sum of bytes 0..20 (byte 20.. ignored) — adjust byte 8..? use byte 9
        let s: u8 = r[..20].iter().fold(0u8, |a, b| a.wrapping_add(*b));
        r[9] = r[9].wrapping_sub(s);
        let p = parse_rsdp(&r);
        let ok = matches!(p, Some(p) if p.rsdt_addr == 0x1234_5678 && p.xsdt_addr == 0 && p.revision == 0);
        // mutate a byte -> checksum fails
        let mut bad = r;
        bad[16] ^= 0xFF;
        ok && parse_rsdp(&bad).is_none() && parse_rsdp(b"RSD PTR ").is_none()
    });

    run_test("acpi_parse_madt", || {
        // Header(36) + lapic_addr(4) + flags(4) = 44
        let mut t = [0u8; 128];
        t[0..4].copy_from_slice(b"APIC");
        let len = 44 + 8 + 8 + 12 + 10 + 8; // two lapics, one ioapic, one iso
        t[4..8].copy_from_slice(&(len as u32).to_le_bytes());
        t[36..40].copy_from_slice(&0xFEE0_0000u32.to_le_bytes());
        let mut off = 44usize;
        // lapic A (enabled)
        t[off] = 0;
        t[off + 1] = 8;
        t[off + 3] = 0;
        t[off + 4..off + 8].copy_from_slice(&1u32.to_le_bytes());
        off += 8;
        // lapic B (disabled)
        t[off] = 0;
        t[off + 1] = 8;
        t[off + 3] = 7;
        t[off + 4..off + 8].copy_from_slice(&0u32.to_le_bytes());
        off += 8;
        // ioapic
        t[off] = 1;
        t[off + 1] = 12;
        t[off + 2] = 0;
        t[off + 4..off + 8].copy_from_slice(&0xFEC0_0000u32.to_le_bytes());
        t[off + 8..off + 12].copy_from_slice(&0u32.to_le_bytes());
        off += 12;
        // iso: IRQ0 -> GSI2
        t[off] = 2;
        t[off + 1] = 10;
        t[off + 2] = 0;
        t[off + 3] = 0;
        t[off + 4..off + 8].copy_from_slice(&2u32.to_le_bytes());
        t[off + 8..off + 10].copy_from_slice(&0u16.to_le_bytes());
        let m = match parse_madt(&t[..len]) {
            Some(m) => m,
            None => return false,
        };
        m.lapic_addr == 0xFEE0_0000
            && m.lapics.len() == 2
            && m.lapics[0]
                == (LapicEntry {
                    apic_id: 0,
                    enabled: true,
                })
            && m.lapics[1]
                == (LapicEntry {
                    apic_id: 7,
                    enabled: false,
                })
            && m.ioapics.len() == 1
            && m.ioapics[0].addr == 0xFEC0_0000
            && m.isos.len() == 1
            && m.isos[0].gsi == 2
    });

    run_test("acpi_parse_fadt", || {
        let mut t = [0u8; 128];
        t[0..4].copy_from_slice(b"FACP");
        t[4..8].copy_from_slice(&(0x7Bu32).to_le_bytes());
        t[0x2E..0x30].copy_from_slice(&9u16.to_le_bytes()); // sci_irq
        t[0x40..0x44].copy_from_slice(&0x604u32.to_le_bytes()); // pm1a_cnt
        t[0x44..0x48].copy_from_slice(&0u32.to_le_bytes()); // pm1b_cnt
        t[0x6E] = 1; // reset space = system I/O
        t[0x72..0x7A].copy_from_slice(&0xCF9u64.to_le_bytes());
        t[0x7A] = 0x06;
        match parse_fadt(&t) {
            Some(f) => {
                f.sci_irq == 9
                    && f.pm1a_cnt == 0x604
                    && f.pm1b_cnt == 0
                    && f.reset_space == 1
                    && f.reset_addr == 0xCF9
                    && f.reset_value == 0x06
            }
            None => false,
        }
    });
}
