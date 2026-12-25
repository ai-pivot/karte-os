// kernel/src/mm/pmm.rs — Physical Memory Manager (bitmap frame allocator)

use spin::Mutex;

const PAGE_SIZE: usize = 4096;
#[cfg(target_arch = "x86_64")]
const WATCH_FRAME: usize = 0x45ff000;

#[cfg(target_arch = "riscv64")]
const MEMORY_START: usize = 0x8020_0000;

#[cfg(target_arch = "x86_64")]
const MEMORY_START: usize = 0x0020_0000; // 2MB — typical x86_64 kernel load address

#[cfg(target_arch = "riscv64")]
const MEMORY_SIZE: usize = 128 * 1024 * 1024; // 128MB

// On x86_64, MEMORY_SIZE is set dynamically from multiboot2 info.
// See `init_with_size()` below. This constant is only a fallback.
#[cfg(target_arch = "x86_64")]
static mut MEMORY_SIZE: usize = 128 * 1024 * 1024; // 128MB default, updated by multiboot2

unsafe extern "C" {
    static _ekernel: u8;
}

static FRAME_ALLOCATOR: Mutex<Option<FrameAllocator>> = Mutex::new(None);

struct FrameAllocator {
    start: usize,
    // Bitmap: each bit represents one 4KB frame
    bitmap: &'static mut [u64],
    total_frames: usize,
    next_free: usize,
}

impl FrameAllocator {
    /// Build the allocator from a list of usable physical regions
    /// `(base, len)` (E820 / multiboot2 tag 6). Frames outside every usable
    /// region are marked reserved, so holes (ACPI/PCI/reserved) are never
    /// handed out.
    fn from_regions(regions: &[(usize, usize)]) -> Self {
        let kernel_end = unsafe { &_ekernel as *const u8 as usize };
        let start = (kernel_end + PAGE_SIZE - 1) & !(PAGE_SIZE - 1); // Align up
        let span_end = regions
            .iter()
            .map(|(b, l)| b.saturating_add(*l))
            .max()
            .unwrap_or(start)
            .max(start);
        let total_frames = (span_end - start) / PAGE_SIZE;

        // Calculate bitmap size (in 64-bit words)
        let bitmap_words = (total_frames + 63) / 64;
        let bitmap_size = bitmap_words * 8;

        // Place bitmap right after kernel, before managed frames
        let bitmap_start = start;
        let managed_start = (bitmap_start + bitmap_size + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
        let managed_frames = span_end.saturating_sub(managed_start) / PAGE_SIZE;

        let bitmap =
            unsafe { core::slice::from_raw_parts_mut(bitmap_start as *mut u64, bitmap_words) };

        // Everything starts reserved; usable regions clear their bits.
        for word in bitmap.iter_mut() {
            *word = u64::MAX;
        }
        for (base, len) in regions {
            mark_usable_range(bitmap, managed_start, *base, *len);
        }

        let allocator = Self {
            start: managed_start,
            bitmap,
            total_frames: managed_frames,
            next_free: 0,
        };
        allocator.debug_init_info(kernel_end, start, managed_start, span_end);
        allocator
    }

    /// Build from an explicit bitmap (test helper — never touches kernel memory).
    #[cfg(feature = "test_mode")]
    fn from_bitmap(start: usize, bitmap: &'static mut [u64], regions: &[(usize, usize)]) -> Self {
        for word in bitmap.iter_mut() {
            *word = u64::MAX;
        }
        for (base, len) in regions {
            mark_usable_range(bitmap, start, *base, *len);
        }
        let total_frames = bitmap.len() * 64;
        Self {
            start,
            bitmap,
            total_frames,
            next_free: 0,
        }
    }

    /// Count free (zero) bits in the bitmap.
    fn free_frames(&self) -> usize {
        let mut free = 0usize;
        for i in 0..self.total_frames {
            let word = i / 64;
            let bit = i % 64;
            if self.bitmap[word] & (1u64 << bit) == 0 {
                free += 1;
            }
        }
        free
    }

    #[cfg(debug_assertions)]
    fn debug_init_info(&self, kernel_end: usize, start: usize, managed_start: usize, end: usize) {
        crate::console_println!(
            "[pmm] kernel_end={:#x} start={:#x} managed_start={:#x} end={:#x}",
            kernel_end,
            start,
            managed_start,
            end
        );
        crate::console_println!(
            "[pmm] total_frames={} managed_frames={} bitmap_words={} bitmap_frames={}",
            (end - start) / PAGE_SIZE,
            self.total_frames,
            ((end - start) / PAGE_SIZE + 63) / 64,
            (managed_start - start + PAGE_SIZE - 1) / PAGE_SIZE
        );
    }
    #[cfg(not(debug_assertions))]
    fn debug_init_info(&self, _a: usize, _b: usize, _c: usize, _d: usize) {}

    fn alloc(&mut self) -> Option<usize> {
        // Search from next_free
        for i in self.next_free..self.total_frames {
            let word = i / 64;
            let bit = i % 64;
            if self.bitmap[word] & (1u64 << bit) == 0 {
                self.bitmap[word] |= 1u64 << bit;
                self.next_free = i + 1;
                let addr = self.start + i * PAGE_SIZE;
                #[cfg(target_arch = "x86_64")]
                if addr == WATCH_FRAME {
                    crate::console_println!("[PMM-WATCH] alloc frame={:#x} idx={}", addr, i);
                }
                return Some(addr);
            }
        }
        // Wrap around
        for i in 0..self.next_free {
            let word = i / 64;
            let bit = i % 64;
            if self.bitmap[word] & (1u64 << bit) == 0 {
                self.bitmap[word] |= 1u64 << bit;
                self.next_free = i + 1;
                let addr = self.start + i * PAGE_SIZE;
                #[cfg(target_arch = "x86_64")]
                if addr == WATCH_FRAME {
                    crate::console_println!("[PMM-WATCH] alloc-wrap frame={:#x} idx={}", addr, i);
                }
                return Some(addr);
            }
        }
        None
    }

    fn alloc_contiguous(&mut self, count: usize) -> Option<usize> {
        // Scan bitmap for `count` consecutive free frames.
        // This is O(total_frames) in the worst case, which is acceptable
        // for a 128MB memory pool (~32K frames).
        if count == 0 {
            return None;
        }
        let mut run_start = 0;
        let mut run_length = 0usize;
        for i in 0..self.total_frames {
            let word = i / 64;
            let bit = i % 64;
            if self.bitmap[word] & (1u64 << bit) == 0 {
                if run_length == 0 {
                    run_start = i;
                }
                run_length += 1;
                if run_length == count {
                    // Mark all frames in the run as allocated
                    for j in run_start..run_start + count {
                        let w = j / 64;
                        let b = j % 64;
                        self.bitmap[w] |= 1u64 << b;
                    }
                    self.next_free = run_start + count;
                    let addr = self.start + run_start * PAGE_SIZE;
                    #[cfg(target_arch = "x86_64")]
                    if addr <= WATCH_FRAME && WATCH_FRAME < addr + count * PAGE_SIZE {
                        crate::console_println!(
                            "[PMM-WATCH] alloc-contig start={:#x} count={} idx={}",
                            addr,
                            count,
                            run_start
                        );
                    }
                    return Some(addr);
                }
            } else {
                run_length = 0;
            }
        }
        None
    }

    fn dealloc(&mut self, frame: usize) {
        let idx = (frame - self.start) / PAGE_SIZE;
        if idx < self.total_frames {
            #[cfg(target_arch = "x86_64")]
            if frame == WATCH_FRAME {
                crate::console_println!("[PMM-WATCH] dealloc frame={:#x} idx={}", frame, idx);
            }
            let word = idx / 64;
            let bit = idx % 64;
            self.bitmap[word] &= !(1u64 << bit);
            if idx < self.next_free {
                self.next_free = idx;
            }
        }
    }
}

/// Clear bitmap bits covering `[base, base + len)` inside the managed span
/// starting at `start`. Bytes outside every usable region stay marked reserved.
fn mark_usable_range(bitmap: &mut [u64], start: usize, base: usize, len: usize) {
    let end = match base.checked_add(len) {
        Some(e) => e,
        None => return,
    };
    let span_end = start + bitmap.len() * 64 * PAGE_SIZE;
    let lo = base.max(start);
    let hi = end.min(span_end);
    if hi <= lo {
        return;
    }
    let first = (lo - start) / PAGE_SIZE;
    let last = (hi - start + PAGE_SIZE - 1) / PAGE_SIZE; // exclusive
    for idx in first..last.min(bitmap.len() * 64) {
        bitmap[idx / 64] &= !(1u64 << (idx % 64));
    }
}

#[cfg(target_arch = "riscv64")]
pub fn init() {
    let allocator = FrameAllocator::from_regions(&[(MEMORY_START, MEMORY_SIZE)]);
    let available_mb = allocator.free_frames() * PAGE_SIZE / 1024 / 1024;
    *FRAME_ALLOCATOR.lock() = Some(allocator);
    crate::console_println!("[pmm] Initialized: {} MB available", available_mb);
}

/// Initialize PMM with a specific memory size (x86_64 only).
/// Legacy fallback used when only the multiboot2 basic meminfo tag is present.
#[cfg(target_arch = "x86_64")]
pub fn init_with_size(mem_size: usize) {
    init_with_regions(&[(MEMORY_START, mem_size)]);
}

/// Initialize PMM from a list of usable physical regions (x86_64 tag 6 / E820).
#[cfg(target_arch = "x86_64")]
pub fn init_with_regions(regions: &[(usize, usize)]) {
    let allocator = FrameAllocator::from_regions(regions);
    let span_end = allocator.start + allocator.total_frames * PAGE_SIZE;
    unsafe {
        MEMORY_SIZE = span_end.saturating_sub(MEMORY_START);
    }
    let available_mb = allocator.free_frames() * PAGE_SIZE / 1024 / 1024;
    *FRAME_ALLOCATOR.lock() = Some(allocator);
    crate::console_println!(
        "[pmm] Initialized: {} MB usable, {} regions, top={:#x}",
        available_mb,
        regions.len(),
        span_end
    );
}

/// Return the total physical memory size (end address).
/// Used by copy_kernel_mappings to identity-map the full kernel address space.
#[cfg(target_arch = "x86_64")]
pub fn total_memory() -> usize {
    MEMORY_START + unsafe { MEMORY_SIZE }
}

/// True if `addr` lies inside the allocatable RAM region. Used by fork's
/// deep page-table copy: device/MMIO frames (outside RAM) must be shared
/// verbatim between parent and child (MAP_SHARED semantics), never memcpy'd.
#[cfg(target_arch = "riscv64")]
pub fn is_ram_frame(addr: usize) -> bool {
    addr >= MEMORY_START && addr < MEMORY_START + MEMORY_SIZE
}

#[cfg(target_arch = "x86_64")]
pub fn is_ram_frame(addr: usize) -> bool {
    addr >= MEMORY_START && addr < MEMORY_START + unsafe { MEMORY_SIZE }
}

pub fn alloc_frame() -> Option<usize> {
    FRAME_ALLOCATOR.lock().as_mut()?.alloc()
}

pub fn dealloc_frame(frame: usize) {
    if let Some(ref mut alloc) = *FRAME_ALLOCATOR.lock() {
        alloc.dealloc(frame);
    }
}

pub fn alloc_contiguous_frames(count: usize) -> Option<usize> {
    FRAME_ALLOCATOR.lock().as_mut()?.alloc_contiguous(count)
}

pub const fn page_size() -> usize {
    PAGE_SIZE
}

/// Debug: return (total_frames, used_frames, next_free)
pub fn debug_stats() -> (usize, usize, usize) {
    let guard = FRAME_ALLOCATOR.lock();
    match guard.as_ref() {
        Some(alloc) => {
            let mut used = 0usize;
            for i in 0..alloc.total_frames {
                let word = i / 64;
                let bit = i % 64;
                if alloc.bitmap[word] & (1u64 << bit) != 0 {
                    used += 1;
                }
            }
            (alloc.total_frames, used, alloc.next_free)
        }
        None => (0, 0, 0),
    }
}

// ── Tests ──────────────────────────────────────────────────────────────

#[cfg(feature = "test_mode")]
pub fn run_tests() {
    crate::console_println!("");
    crate::console_println!("── PMM Tests ──");

    // Test 1: Basic allocation
    crate::test::run_test("pmm_alloc_returns_valid_frame", || {
        match alloc_frame() {
            Some(frame) => {
                // Frame should be page-aligned
                frame % page_size() == 0
            }
            None => false,
        }
    });

    // Test 2: Allocate and deallocate
    crate::test::run_test("pmm_alloc_dealloc_cycle", || {
        let frame = alloc_frame();
        if frame.is_none() {
            return false;
        }
        let f = frame.unwrap();

        // Allocate a second frame (should be different)
        let frame2 = alloc_frame();
        if frame2.is_none() {
            return false;
        }
        let f2 = frame2.unwrap();

        let different = f != f2;

        // Free both
        dealloc_frame(f);
        dealloc_frame(f2);

        // Re-allocate should succeed
        let f3 = alloc_frame();
        f3.is_some() && different
    });

    // Test 3: Multiple allocations are unique
    crate::test::run_test("pmm_multiple_allocs_unique", || {
        let mut frames = [0usize; 16];
        let mut all_unique = true;

        for i in 0..16 {
            match alloc_frame() {
                Some(f) => {
                    // Check no duplicates
                    for j in 0..i {
                        if frames[j] == f {
                            all_unique = false;
                        }
                    }
                    frames[i] = f;
                }
                None => return false,
            }
        }

        // Clean up
        for f in frames {
            dealloc_frame(f);
        }

        all_unique
    });

    // Test 4: Dealloc then realloc returns a freed frame
    crate::test::run_test("pmm_dealloc_reuse", || {
        let f1 = alloc_frame();
        if f1.is_none() {
            return false;
        }
        let addr1 = f1.unwrap();

        dealloc_frame(addr1);

        // Allocate again — should eventually get the same frame back
        // (not guaranteed immediately, but should succeed)
        let f2 = alloc_frame();
        if f2.is_none() {
            return false;
        }
        dealloc_frame(f2.unwrap());

        true
    });

    // Test 5: Page size is 4096
    crate::test::run_test("pmm_page_size_is_4096", || page_size() == 4096);

    // Test 6: Allocated frames are in valid range
    crate::test::run_test("pmm_frames_in_valid_range", || {
        let frames: [Option<usize>; 4] =
            [alloc_frame(), alloc_frame(), alloc_frame(), alloc_frame()];

        #[cfg(target_arch = "riscv64")]
        let mem_end = MEMORY_START + MEMORY_SIZE;
        #[cfg(target_arch = "x86_64")]
        let mem_end = MEMORY_START + unsafe { MEMORY_SIZE };

        let mut valid = true;
        for f in &frames {
            match f {
                Some(addr) => {
                    // Should be within managed physical memory range
                    if *addr < MEMORY_START || *addr >= mem_end {
                        valid = false;
                    }
                }
                None => valid = false,
            }
        }

        for f in frames.iter().flatten() {
            dealloc_frame(*f);
        }

        valid
    });

    // ── Multi-region (E820 / multiboot2 tag 6) classification tests ──

    crate::test::run_test("pmm_mark_usable_range_classification", || {
        // span: start=0x100000, 4 words -> 256 frames (1MB)
        let mut bm = [u64::MAX; 4];
        mark_usable_range(&mut bm, 0x10_0000, 0x10_0000, 0x4000); // first 4 frames usable
        let free: usize = bm.iter().map(|w| w.count_zeros() as usize).sum();
        free == 4 && (bm[0] & 0xF) == 0 && (bm[0] & 0x10) != 0
    });

    crate::test::run_test("pmm_alloc_skips_reserved_holes", || {
        // Region layout inside span 0x100000..: usable frames 0..2 and 4..6;
        // frames 2..4 are a reserved hole that must never be handed out.
        let bm: &'static mut [u64] = alloc::boxed::Box::leak(alloc::boxed::Box::new([0u64; 4]));
        let mut alloc =
            FrameAllocator::from_bitmap(0x10_0000, bm, &[(0x10_0000, 0x2000), (0x10_4000, 0x2000)]);
        let mut got = [0usize; 4];
        for g in got.iter_mut() {
            *g = match alloc.alloc() {
                Some(a) => a,
                None => return false,
            };
        }
        got == [0x10_0000, 0x10_1000, 0x10_4000, 0x10_5000] && alloc.alloc().is_none()
    });
}
