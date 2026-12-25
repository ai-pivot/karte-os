#![no_std]
#![no_main]
#![cfg_attr(target_arch = "x86_64", feature(abi_x86_interrupt))]
extern crate alloc;
// ext4_rs depends on the `log` crate; the macro is available via this import.
#[macro_use]
extern crate log;

use core::arch::global_asm;

#[cfg(target_arch = "riscv64")]
global_asm!(include_str!("arch/riscv64/entry.S"));

pub mod arbiter;
pub mod arch;
pub mod brain;
pub mod capability;
pub mod capauth;
pub mod driver;
pub mod drt;
pub mod env;
#[cfg(feature = "fabric_node")]
pub mod fabric_serial;
pub mod kernel_log;
pub mod lang_items;
pub mod mcp_cb;
pub mod mdns;
pub mod mm;
pub mod model;
pub mod mqtt;
pub mod net;
pub mod ota;
pub mod platform;
pub mod power;
pub mod process;
pub mod sched;
pub mod sync;
pub mod syscall;
pub mod test;
pub mod tokpipe;
pub mod wasm;

#[unsafe(no_mangle)]
unsafe extern "C" fn kmain(hartid: usize, dtb_ptr: usize) -> ! {
    // ── Common init (both normal & test mode) ──
    #[cfg(target_arch = "riscv64")]
    driver::uart::Uart::new(0x1000_0000).init();

    #[cfg(target_arch = "x86_64")]
    {
        crate::arch::uart::init_uart();
        crate::driver::vga::init();

        // Parse multiboot2 info to get actual RAM size.
        // kmain params: EDI=multiboot2_magic, ESI=multiboot2_info_addr
        let (_mb2_magic, mb2_info) = (hartid, dtb_ptr);
        let (_mem_lower, mem_upper_kb) = crate::arch::multiboot2::parse_memory_size(mb2_info);
        if mem_upper_kb > 0 {
            // mem_upper_kb = KB of RAM above 1MB.
            // Total RAM = 1MB (below) + mem_upper_kb KB (above).
            // Leave 2MB for kernel/code start area.
            let total_ram = 1024 * 1024 + (mem_upper_kb as usize) * 1024;
            crate::console_println!(
                "[init] Multiboot2 memory: {} MB total",
                total_ram / 1024 / 1024
            );
            mm::pmm::init_with_size(total_ram - 0x0020_0000);
        } else {
            mm::pmm::init();
        }
    }

    crate::console_println!("=== KarteOS v0.2.0 ===");
    crate::console_println!("  Booting on hart {}", hartid);

    // Initialize kernel logger before any subsystem that uses `log::`
    crate::kernel_log::init();

    #[cfg(target_arch = "x86_64")]
    arch::cet::disable();

    arch::trap::init();
    #[cfg(target_arch = "riscv64")]
    mm::pmm::init();
    // x86_64 pmm init is done earlier (via multiboot2 or fallback)
    mm::vmm::init();

    // Re-cache kernel CR3 now that VMM is initialized (the first cache
    // during idt::init() captured 0 because KERNEL_PAGE_TABLE was null).
    #[cfg(target_arch = "x86_64")]
    crate::arch::idt::cache_kernel_cr3();

    mm::heap::init();

    // ── Test mode ──
    #[cfg(feature = "test_mode")]
    {
        crate::console_println!("[test] Running test suite...");
        crate::console_println!("");

        crate::mm::pmm::run_tests();
        crate::mm::vmm::run_tests();
        crate::mm::heap::run_tests();
        crate::driver::fs::run_tests();
        crate::capability::run_tests();
        crate::drt::run_tests();
        crate::mcp_cb::run_tests();
        crate::capauth::run_tests();
        crate::arbiter::run_tests();
        crate::brain::run_tests();
        crate::mqtt::run_tests();
        crate::wasm::run_tests();
        crate::mdns::run_tests();
        crate::ota::run_tests();
        crate::model::run_tests();
        crate::tokpipe::run_tests();
        crate::net::stats::run_tests();
        crate::sync::spinlock::run_tests();
        crate::sync::int_spinlock::run_tests();
        crate::sync::mutex::run_tests();
        crate::sched::task::run_tests();
        crate::sched::class::run_tests();
        crate::sched::ready_queue::run_tests();
        crate::sched::run_tests();
        crate::process::run_tests();
        crate::syscall::run_tests();

        // Architecture-specific tests
        #[cfg(target_arch = "x86_64")]
        crate::arch::test::run_tests();

        #[cfg(target_arch = "riscv64")]
        crate::arch::test::run_tests();

        crate::test::print_summary();

        #[cfg(target_arch = "riscv64")]
        crate::arch::sbi::shutdown();

        #[cfg(target_arch = "x86_64")]
        crate::arch::platform::shutdown();
    }

    // ── Normal mode ──
    #[cfg(not(feature = "test_mode"))]
    {
        #[cfg(target_arch = "riscv64")]
        crate::console_println!("  DTB pointer: {:#x}", dtb_ptr);

        crate::console_println!("[init] Initializing SMP...");
        arch::smp::init_bsp(hartid);

        #[cfg(target_arch = "riscv64")]
        {
            crate::console_println!("[init] Probing VirtIO devices...");
            driver::virtio::probe_virtio_devices();
        }

        #[cfg(target_arch = "x86_64")]
        {
            crate::console_println!("[init] Probing PCI devices...");
            arch::pci::init();

            // Try AHCI (SATA) first, then VirtIO block device
            if let Some(ahci_dev) = arch::pci::find_ahci() {
                crate::console_println!(
                    "[pci] Found AHCI controller at {:02x}:{:02x}.{} bars=[{:#x},{:#x},{:#x},{:#x},{:#x},{:#x}]",
                    ahci_dev.bus,
                    ahci_dev.device,
                    ahci_dev.function,
                    ahci_dev.bars[0],
                    ahci_dev.bars[1],
                    ahci_dev.bars[2],
                    ahci_dev.bars[3],
                    ahci_dev.bars[4],
                    ahci_dev.bars[5]
                );

                ahci_dev.enable();

                // AHCI uses BAR5 (Memory-Mapped I/O)
                let abar = ahci_dev.bar_address(5) as usize;
                let abar_size = ahci_dev.bar_size(5) as usize;

                crate::console_println!("[pci] ABAR (BAR5): {:#x}, size={:#x}", abar, abar_size);

                if abar != 0 {
                    match crate::driver::ahci::init(abar, abar_size) {
                        Ok(()) => {
                            crate::console_println!("[pci] AHCI controller initialized");
                        }
                        Err(e) => {
                            crate::console_println!("[pci] AHCI init failed: {}", e);
                        }
                    }
                }
            }

            if !crate::driver::ahci::is_available() {
                // Fall back to VirtIO block device if no AHCI
                if let Some(virtio_blk) = arch::pci::find_virtio_blk() {
                    crate::console_println!(
                        "[pci] Found VirtIO block device at {:02x}:{:02x}.{} bars=[{:#x},{:#x},{:#x}]",
                        virtio_blk.bus,
                        virtio_blk.device,
                        virtio_blk.function,
                        virtio_blk.bars[0],
                        virtio_blk.bars[1],
                        virtio_blk.bars[2]
                    );

                    virtio_blk.enable();

                    let bar0 = virtio_blk.bars[0];
                    let is_io = (bar0 & 1) == 1;
                    let bar_addr = virtio_blk.bar_address(0) as usize;
                    let bar_size = virtio_blk.bar_size(0) as usize;

                    crate::console_println!(
                        "[pci] BAR0: {:#x} ({}), size={:#x}",
                        bar_addr,
                        if is_io { "I/O" } else { "MMIO" },
                        bar_size
                    );

                    if is_io && bar_addr != 0 {
                        let io_base = (bar_addr & 0xFFFC) as u16;
                        match arch::virtio_blk::init(io_base) {
                            Ok(()) => {
                                crate::console_println!("[pci] VirtIO block device initialized");
                            }
                            Err(e) => {
                                crate::console_println!("[pci] VirtIO init failed: {}", e);
                            }
                        }
                    }
                }
            }

            // Initialize PS/2 keyboard
            crate::console_println!("[init] Initializing PS/2 keyboard...");
            crate::driver::keyboard::init();

            // Try NVMe first (fastest), then AHCI (SATA), then VirtIO block
            if let Some(nvme_dev) = arch::pci::find_nvme() {
                crate::console_println!(
                    "[pci] Found NVMe controller at {:02x}:{:02x}.{} bars=[{:#x},{:#x}]",
                    nvme_dev.bus,
                    nvme_dev.device,
                    nvme_dev.function,
                    nvme_dev.bars[0],
                    nvme_dev.bars[1]
                );

                nvme_dev.enable();

                // NVMe uses BAR0 (Memory-Mapped I/O)
                let bar0 = nvme_dev.bar_address(0) as usize;
                let bar0_size = nvme_dev.bar_size(0) as usize;

                crate::console_println!("[pci] NVMe BAR0: {:#x}, size={:#x}", bar0, bar0_size);

                if bar0 != 0 {
                    match crate::driver::nvme::init(bar0, bar0_size) {
                        Ok(()) => {
                            crate::console_println!("[pci] NVMe controller initialized");
                        }
                        Err(e) => {
                            crate::console_println!("[pci] NVMe init failed: {}", e);
                        }
                    }
                }
            }
        }

        crate::console_println!("[init] Initializing filesystem...");
        driver::fs::init();
        // P2.1 CapDesc: builtin device capability registration (VFS/timer/GPIO)
        crate::capability::register_builtin_devices();

        crate::console_println!("[init] Initializing virtual filesystem...");
        crate::driver::ramfs::virtual_init();

        crate::console_println!("[init] Initializing environment...");
        env::init();

        // Enable Linux RISC-V syscall compatibility layer.
        // Zero overhead for native KarteOS syscalls — the translation table
        // is only consulted when a Linux syscall number is encountered.
        crate::syscall::linux::enable();

        #[cfg(target_arch = "riscv64")]
        {
            crate::console_println!("[init] Initializing PLIC...");
            arch::plic::init(0);
        }

        crate::console_println!("[init] Initializing TTY...");
        driver::tty::init();

        #[cfg(target_arch = "riscv64")]
        {
            crate::console_println!("[init] Starting secondary harts...");
            arch::smp::start_secondary_harts(4);
        }

        #[cfg(target_arch = "x86_64")]
        {
            crate::console_println!("[init] Starting secondary harts...");
            arch::smp::start_secondary_harts(1);
        }

        crate::console_println!("[init] Initializing scheduler...");
        sched::init();

        // ── fabric_node 设备模式（M 档网关节点）──────────────────────
        // 内核作为 CapDesc 织物节点运行（专用固件模式，不启动 shell）
        #[cfg(feature = "fabric_node")]
        {
            crate::console_println!("[init] fabric_node mode — CapDesc gateway device");
            crate::fabric_serial::run_device_loop();
        }

        // ── Load user program ──
        crate::console_println!("[init] Loading user program...");

        // Load init program (shell).
        let init_result = {
            #[cfg(target_arch = "x86_64")]
            {
                process::Process::from_elf(
                    include_bytes!("../../user/shell.elf"),
                    alloc::vec![b"shell".to_vec()],
                    alloc::vec![],
                )
                .unwrap()
            }
            #[cfg(not(target_arch = "x86_64"))]
            {
                process::Process::from_elf(
                    include_bytes!("../../user/shell.elf"),
                    alloc::vec![b"shell".to_vec()],
                    alloc::vec![],
                )
                .unwrap()
            }
        };

        // init (shell or xbot) is loaded.
        {
            let proc = init_result;
            {
                crate::console_println!(
                    "[init] User process loaded: pid={}, entry={:#x}",
                    proc.pid,
                    proc.entry
                );
                #[cfg(target_arch = "x86_64")]
                {
                    let user_pt_phys = proc.page_table_root << 12;
                    let user_pt = unsafe { &mut *(user_pt_phys as *mut crate::mm::vmm::PageTable) };
                    let page_addr = proc.entry & !0xFFF;
                    if crate::mm::vmm::translate_user(user_pt, page_addr).is_none() {
                        crate::console_println!(
                            "[init] WARNING: entry {:#x} NOT mapped!",
                            page_addr
                        );
                    }
                }

                crate::console_println!("[init]   user_cr3={:#x}", proc.page_table_root << 12);
                // Register process in the global process table
                #[cfg(target_arch = "riscv64")]
                unsafe {
                    riscv::register::sstatus::clear_sie()
                };

                #[cfg(target_arch = "x86_64")]
                x86_64::instructions::interrupts::disable();

                let idx = process::add_process(proc).expect("Failed to register process");
                process::set_current_index(idx);

                // Re-read the process from the table for building trap context
                let proc = process::current().unwrap();
                process::set_current_page_table_root(proc.page_table_root);

                // Initialize network AFTER user program is loaded
                #[cfg(target_arch = "riscv64")]
                {
                    crate::console_println!("[init] Initializing network...");
                    if let Some(mac) = driver::net::init_net_device() {
                        net::iface::NetStack::init(mac);
                        net::iface::NetStack::drt_net_init();
                    }
                }
                #[cfg(target_arch = "x86_64")]
                {
                    crate::console_println!("[init] Initializing network...");
                    if let Some(mac) = crate::arch::virtio_net::init_net_device() {
                        net::iface::NetStack::init(mac);
                        net::iface::NetStack::drt_net_init();
                    }
                }

                #[cfg(target_arch = "riscv64")]
                let user_page_table = if proc.page_table_root == 0 {
                    let satp: usize;
                    unsafe { core::arch::asm!("csrr {}, satp", out(reg) satp) };
                    satp
                } else {
                    (8usize << 60) | proc.page_table_root
                };

                #[cfg(target_arch = "x86_64")]
                let user_page_table = if proc.page_table_root == 0 {
                    0usize
                } else {
                    proc.page_table_root << 12
                };

                crate::console_println!("[init] Entering user mode...");

                crate::sched::add_user_process(
                    proc.entry,
                    proc.user_stack_top,
                    proc.kernel_stack_top,
                    user_page_table,
                    idx,
                )
                .expect("Failed to register init task");

                // M1 llm_demo (optional feature): spawn the on-device LLM
                // inference task alongside the shell so the generation demo
                // runs without interactive stdin (QEMU stdin timing is
                // unreliable in CI). Both tasks round-robin under the
                // scheduler; llm writes its output to the same console.
                #[cfg(all(target_arch = "riscv64", feature = "llm_demo"))]
                match process::Process::from_elf(
                    include_bytes!("../../user/llm.elf"),
                    alloc::vec![b"llm".to_vec()],
                    alloc::vec![],
                ) {
                    Ok(llm_proc) => {
                        let entry = llm_proc.entry;
                        let ustack = llm_proc.user_stack_top;
                        let kstack = llm_proc.kernel_stack_top;
                        let llm_satp = (8usize << 60) | llm_proc.page_table_root;
                        if let Some(idx2) = process::add_process(llm_proc) {
                            if crate::sched::add_user_process(entry, ustack, kstack, llm_satp, idx2)
                                .is_some()
                            {
                                crate::console_println!("[llm_demo] llm task spawned");
                            }
                        }
                    }
                    Err(e) => {
                        crate::console_println!("[llm_demo] llm load failed: {}", e);
                    }
                }

                // P3.3 mqtt_demo (optional feature): boot-autorun MQTT client
                // so the e2e round trip runs without interactive stdin (QEMU
                // stdin delivery is unreliable). Requires net init above.
                #[cfg(all(target_arch = "riscv64", feature = "mqtt_demo"))]
                match process::Process::from_elf(
                    include_bytes!("../../user/mqtt.elf"),
                    alloc::vec![b"mqtt".to_vec()],
                    alloc::vec![],
                ) {
                    Ok(mq) => {
                        let entry = mq.entry;
                        let ustack = mq.user_stack_top;
                        let kstack = mq.kernel_stack_top;
                        let mq_satp = (8usize << 60) | mq.page_table_root;
                        if let Some(idx3) = process::add_process(mq) {
                            if crate::sched::add_user_process(entry, ustack, kstack, mq_satp, idx3)
                                .is_some()
                            {
                                crate::console_println!("[mqtt_demo] mqtt client spawned");
                            }
                        }
                    }
                    Err(e) => {
                        crate::console_println!("[mqtt_demo] mqtt load failed: {}", e);
                    }
                }

                crate::sched::start_first_task();
            }
        }

        #[cfg(target_arch = "riscv64")]
        unsafe {
            riscv::register::sstatus::set_sie()
        };

        #[cfg(target_arch = "x86_64")]
        x86_64::instructions::interrupts::enable();

        crate::console_println!("=== KarteOS initialized successfully ===");

        loop {
            #[cfg(target_arch = "riscv64")]
            unsafe {
                core::arch::asm!("wfi")
            };

            #[cfg(target_arch = "x86_64")]
            x86_64::instructions::hlt();
        }
    }
}
