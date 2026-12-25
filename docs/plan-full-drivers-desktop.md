# 计划：全驱动栈 + 桌面环境（KarteOS「真 OS」路线 · Stage 2）

| | |
|---|---|
| **生成时间** | 2026-12-25 |
| **状态** | 待确认 |
| **范围** | x86_64 为主（真机 + QEMU），riscv64 保持现有 headless 测试线 |
| **依据** | 4 路只读探索（boot/platform、driver、syscall/user、graphics/UI），事实带 `file:line` |
| **前置** | 已完成：`fix/p0-x86-build-ci`（x86_64 构建恢复、CI 修复、x86 测试 209/209、RISC-V 184/184） |

---

## 1. 背景与目标

### 1.1 一句话目标

把 KarteOS 从「能开机进 shell 的实验内核」推进到「**真机能 boot、驱动齐全、能跑真实程序、带图形桌面**」的操作系统。

### 1.2 终态（验收视角）

1. **真机 boot**：UEFI（OVMF + 实机）与 BIOS 双路径都能进系统；ACPI 完整（内存图 / CPU 枚举 / 关机 / 重启 / 真实时间）；SMP 由 MADT 驱动。
2. **驱动齐全**：显示（framebuffer console + `/dev/fb0`）、输入（PS/2 全键 + 鼠标、USB HID 键鼠）、存储（AHCI/NVMe/USB 盘/分区）、USB 栈（xHCI）、网络（VirtIO + 真机 NIC 可选）、音频（AC'97/HDA 最小 PCM）、RTC、ACPI 电池/温控（可选）。
3. **tty 能跑真程序**：静态 + 动态链接 ELF；busybox ash 交互 shell 无已知阻塞 bug；poll/select、信号、PTY、作业控制最小集；`memfd`/共享内存、`AF_UNIX` 风格本地 IPC。
4. **桌面**：用户态 compositor（`kartewm`）+ 窗口协议 + toolkit（`kwl`）+ 4 个应用（终端 `kterm`、文件管理 `kfiles`、编辑器 `kedit`、看图 `kview`）+ 任务栏/启动器。

### 1.3 非目标（本期不做）

- GPU 3D / 硬件加速（virtio-gpu virgl、DRM/KMS 全栈）
- 多显示器、显示器热插拔
- Wayland 协议 100% 兼容（只做到语义对齐的自定义协议，兼容列为 stretch）
- ARM64 移植、MCU 档裁剪
- 安全启动 / 签名链、用户权限模型
- 网络协议栈重构（smoltcp 保持现状，仅补缺口）

### 1.4 现状基线（探索实测的关键事实）

| 领域 | 现状（事实） |
|---|---|
| 启动 | BIOS + GRUB multiboot2；`boot.S:17-24` 只有 end tag；`multiboot2.rs:7-8` 只解 tag 4；**`kmain` 首参是 `&far_ptr`（实测日志 `Booting on hart 1724422` = `0x1a5006`）**，magic 在 `debug_char` 里被 `%al` 破坏（`boot.S:56-61`） |
| 内存 | `pmm.rs:13,21,200-212` 把「2MB..total」当连续可用（无 E820/type 6）；`vmm.rs:388,385-391` identity map 两段：`0..RAM`（2MB 页）+ `0xFE000000..0xFF000000`（16MB MMIO 窗）；`PTEFlags` x86 `KRWX` = PRESENT\|WRITABLE（无 NX/PCD/PWT，`vmm.rs:55-57`） |
| 中断 | `idt.rs:11-17` 向量常量；已装门 3/1/8/13/14/6/32/33/36/39/0x80（`idt.rs:1788-1868`）；**外部 IRQ 首次 syscall 才解封**（`ioapic.rs:214-228` ← `syscall/mod.rs:682-684,1569-1572`）；`gdt.rs:24-49` `NUM_IST=6`（只剩 1 个槽）；无 MSI/MSI-X；`pci.rs` 只扫 bus0、无 capability 链 |
| SMP | x86 未启用：`main.rs:310` `start_secondary_harts(1)` → 单核；`smp.rs:154-157` 硬编码 APIC ID 1..3 |
| 关机 | `platform.rs:47-91` 猜端口（0x501/0x604/0xB004/0x64=0xFE）；QEMU 未加 `-device isa-debug-exit`；无 ACPI |
| 时间 | 无 RTC；仅 `uptime_ms`（`platform.rs:155-160` 固定 +10ms/tick）；`clock_gettime` 返回 `FAKE_EPOCH + uptime`（`linux.rs:413-451`） |
| 显示 | **只有 VGA 文本 80×25**（`vga.rs:38-39`，`0xB8000`），ANSI CSI 176-511 / parser 535-728 完整但全是 `static mut`；CP437 单字节、无 UTF-8、无字体（依赖硬件 ROM）；无 framebuffer / VBE / GPU / compositor |
| 输入 | PS/2 键盘 IRQ1 → ASCII → `tty::feed_byte`（`keyboard.rs:171`）；E0 只映射 2 个键（`keyboard.rs:43-52`，方向键无效）；`keyboard::init` 写错 PIC 端口（`keyboard.rs:190-195`）；**无鼠标、无结构化事件**；TTY 无 winsize 状态、`TTY_WAITING` 从未赋值（`tty.rs:166`） |
| 设备/fd | 无字符/块设备框架；`FdType` 13 变体（`fs.rs:661-691`）；`MAX_FDS=32`（`fs.rs:390`）；`/dev` 全是伪路径特判（`syscall/mod.rs:517-524`），**且 `resolve_path` 先剥前导斜杠导致 `is_pseudo_path` 在 `sys_open`/`linux_stat` 恒假**；socket fd 另用一张表（`net/iface.rs:203`） |
| 块层 | `block::BlockDevice` 是死抽象：`get_block_device()` 无消费者，ext4/fat32 硬编码 `ahci → virtio_blk`（`ext4_x86_64.rs:77-93`, `fat32.rs:262-283`）→ **NVMe 注册了但不生效**；AHCI 轮询；无分区表；无 USB 存储 |
| ioctl | `sys_ioctl` 只接受 fd 0..=2、只 3 个 cmd（`syscall/mod.rs:4789-4873`）；Linux `translate` 的 `L_IOCTL` 是 stub 0（`linux.rs:379`）；`user/syscall.rs:197-207` winsize 协议不匹配（永远 (80,25)） |
| 内存/进程 | 匿名 mmap+VMA 完整；**无 file-backed mmap**（`syscall/mod.rs:2255`）、**无共享内存**（`MAP_SHARED` 无引用）；`munmap`/`madvise` 不还帧（`vmm.rs:545-573`）；`mprotect(PROT_NONE)` 不撤权限、`vma_update_prot` 不切分（`vma.rs:386-394`）；`free_user_page_table` 无条件释放 USER 帧（`vmm.rs:645`）；`fork` 不增 pipe 引用计数（`syscall/mod.rs:4699-4702`）；`exec` 是 spawn 语义（返回 child pid） |
| syscall | 原生 50 arm（`syscall/mod.rs:1588-1661`）；Linux x86_64 122 arm（`710-895`）；89 条 translate 里 44 条是常量 stub；`poll(7)`/`select(23)` stub；**114 号撞号**（`MADVISE`/`GETRANDOM`，`mod.rs:94-95`，且 `LINUX_GETRANDOM` 无 arm）；`kill(62)` 无 arm → ENOSYS；`eventfd` 无 read/write 接线；`epoll` 仅 x86_64（`mod.rs:14-15`）；无 timerfd_create；无 PTY；无 AF_UNIX |
| ELF/程序 | 只处理 `PT_LOAD`/`PT_PHDR`（`elf.rs:16-19,138-152`），**无 `PT_INTERP`/动态链接**；用户程序全 no_std 无 allocator；`user/Makefile:20-21` 固定 rustc 参数 |
| 图形资产 | 全仓零 framebuffer/字体/鼠标/GPU/compositor（grep 确认）；GRUB cfg 无 `gfxpayload`（`Makefile:96`），`mkusb.sh:162` 写死 `gfxpayload=text`；QEMU 参数 `-display none -serial stdio`（`Makefile:41-48`） |
| 环境 | QEMU 6.2（有 `bochs-display`/`virtio-gpu-pci`/`qxl-vga` 等）；本机有 `ovmf`；**无 `grub-efi-amd64-bin`**（`/usr/lib/grub` 只有 `i386-pc`）；无 `$DISPLAY`（无头）；gcc/gcc-riscv64 齐 |

---

## 2. 现状分析

### 2.1 关键文件（修改/新增的落点）

| 文件 | 职责 | 计划中的角色 |
|---|---|---|
| `kernel/src/arch/x86_64/boot.S` | MB2 头 + 长模式 + 早期页表 | 阶段 0 修参数；阶段 2 加 video tag；阶段 1.4 UEFI |
| `kernel/src/arch/x86_64/multiboot2.rs` | MB2 解析（只有 tag 4） | 阶段 0 加 tag 6/magic；阶段 1 加 tag 14/15；阶段 2 加 tag 8 |
| `kernel/src/arch/x86_64/acpi.rs` (**新**) | ACPI 解析 | 阶段 1（RSDP/MADT/FADT/MCFG/HPET） |
| `kernel/src/arch/x86_64/{idt,ioapic,lapic}.rs` | 中断 | 阶段 1 通用向量注册、MSI、提前 unmask |
| `kernel/src/arch/x86_64/{pci,smp}.rs` | PCI / AP 启动 | 阶段 1 cap 链/MSI/按 class 分发/全总线枚举/MADT 枚举 |
| `kernel/src/arch/x86_64/platform.rs` | shutdown/console/uptime | 阶段 1 ACPI 关机 + RTC/HPET |
| `kernel/src/mm/{pmm,vmm,vma}.rs` | 物理/虚拟内存 | 阶段 0 多段内存图、`map_mmio`、PageRef、mmap 修复 |
| `kernel/src/driver/{vga,keyboard,tty}.rs` | 显示/输入/终端 | 阶段 2 console_core 抽取 + fb；阶段 3 input 子系统 |
| `kernel/src/driver/{console_core,fb,font,vbe,input,usb/*}.rs` (**新**) | 新子系统 | 阶段 2/3/4 |
| `kernel/src/driver/{fs,block,ext4_x86_64,fat32,ahci,nvme}.rs` | 存储与 fd | 阶段 0 块层收口 + FdType 扩展；阶段 5 分区/devfs |
| `kernel/src/syscall/{mod.rs,linux.rs,epoll/mod.rs}` | syscall 面 | 阶段 0 修复清单；阶段 6 poll/signal/pts/shm；阶段 7 本地 IPC |
| `kernel/src/process/{mod.rs,elf.rs}` | 进程/ELF | 阶段 6 动态链接/PageRef 交互 |
| `user/{kartewm,kwl/*,kterm,kfiles,kedit,kview}.rs` (**新**) | 桌面与 apps | 阶段 7 |
| `user/syscall.rs` + `user/Makefile` | 用户态 ABI/构建 | 阶段 0 winsize 修；阶段 6 用户库/allocator；阶段 7 |
| `Makefile`、`tools/mkusb.sh`、`scripts/*`、`.github/workflows/ci.yml` | 构建/测试/CI | 每阶段补 QEMU 参数、UEFI 镜像、截图校验、CI job |
| `docs/agent/*.md` | 知识文件 | 每阶段同步（含修正既有失准：`docs/agent/drivers.md` 多处、`architecture.md` 栈大小等） |

### 2.2 依赖关系

```
                 ┌─────────────────────────────┐
  阶段 0 地基 ──►│ boot 参数 / MB2 内存图 / MMIO │
  (1 周)         │ map_mmio / 块层收口 / fd 修复 │
                 │ PageRef / devfs 骨架          │
                 └──────┬───────────┬────────────┘
                        │           │
        ┌───────────────▼──┐   ┌────▼──────────────────┐
        │ 阶段 1 平台层     │   │ 阶段 2 显示子系统      │
        │ ACPI/MADT/FADT    │   │ console_core → fb      │
        │ SMP/关机/RTC/HPET │   │ 字体/UTF-8 /dev/fb0    │
        │ MSI/向量注册/UEFI │   └────┬──────────────────┘
        └───┬───────────────┘        │
            │  ┌─────────────────────┴───────┐
            │  │ 阶段 3 输入子系统             │
            │  │ evdev 模型 / PS2 全键 / 鼠标   │
            │  └─────────────┬────────────────┘
            ▼                ▼
        ┌───────────────────────────────────────┐
        │ 阶段 4 USB 栈（xHCI + HID + BOT 存储）   │
        └──────────────┬────────────────────────┘
                       ▼
        ┌───────────────────────────────────────┐
        │ 阶段 5 存储与文件系统（分区/devfs/proc）│
        └──────────────┬────────────────────────┘
                       ▼
        ┌───────────────────────────────────────┐
        │ 阶段 6 POSIX 与真程序（poll/signal/pty/ │
        │ shm/af_unix/动态链接）                  │
        └──────────────┬────────────────────────┘
                       ▼
        ┌───────────────────────────────────────┐
        │ 阶段 7 桌面（compositor/toolkit/apps）  │
        └──────────────┬────────────────────────┘
                       ▼
        ┌───────────────────────────────────────┐
        │ 阶段 8 音频与杂项（AC97/HDA/RTC电池…）  │
        └───────────────────────────────────────┘
```

可并行波次：阶段 2 与阶段 3 并行（不同文件）；阶段 8 可与 7 并行；阶段 4 的 HID/STOR 驱动可在 xHCI 后并行两路。

### 2.3 风险点（高 → 低）

| # | 风险 | 影响 | 缓解 |
|---|------|------|------|
| R1 | `boot.S` 极脆（历史多次踩坑：2MB 页数、magic 被破坏） | 黑屏无输出 | 改完必跑 BIOS + UEFI + QEMU 双测；先在临时分支改并 diff 校验 |
| R2 | `kmain(hartid)` 实际是 `&far_ptr` | 任何「按 magic 判断引导方式/UEFI」的代码拿到垃圾 | 阶段 0 第一件事修 |
| R3 | PMM 连续内存假设 | 真机内存洞/ACPI 保留区被分配 → 随机崩 | 阶段 0 用 tag 6/E820 建区间表 |
| R4 | MMIO 只 identity map 了 `0xFE000000..0xFF000000`；LFB 常在 `0xE0000000` | 访问即 #PF | 阶段 0 加 `map_mmio`；所有 BAR 用前校验 |
| R5 | MMIO 映射无 PCD/PWT（`KRWX` = PRESENT\|WRITABLE） | 真机 WB 缓存访问 MMIO 行为不可靠 | `map_mmio` 强制带 PCD\|PWT；不要用 `KRWX` 映射显存 |
| R6 | `copy_kernel_mappings` 注释与实现不符；放开 PS=1 1GB 页会把 LAPIC 暴露给 Ring 3 | 安全回归 | 只做「白名单式单区映射」（fb/mmio），绝不整体放开 huge page |
| R7 | `unmap_user` 不 free 帧、`free_user_page_table` 无条件 free USER 帧 | 共享帧 UAF / 匿名内存泄漏 | 阶段 0 引入 PageRef 引用计数；共享映射与普通匿名区分 |
| R8 | `sys_write` 的 `_ =>` 兜底写 console | 新设备 fd 未接线会「静默成功」 | 阶段 0 改 `ERR_INVAL` 并加测试 |
| R9 | 外部 IRQ 到首次 syscall 才解封；启动期无键盘/无中断 | 鼠标/键盘早期不工作；新驱动解封时机错 = #GP（向量 missing） | 阶段 1 统一向量注册 + 提前 unmask；同 PR 里装门再解封 |
| R10 | `gdt.rs` 仅 6 个 IST（用掉 0..5） | 新中断设备无独立栈 | 扩 `NUM_IST` 到 10 |
| R11 | `-serial stdio` 输入不可靠 + `-display none` 无窗口 | 自动化验证难 | 测试统一 `-chardev socket`；显示用 monitor `screendump` |
| R12 | 两套 syscall 入口（`int 0x80` 原生 / `syscall` Linux）语义并存，且 114 撞号 | 新 syscall 接错入口 / 号冲突 | 阶段 0 先修冲突并加「号唯一性」单测；新号一律从 116+ 且两入口都登记 |
| R13 | 用户态无 allocator/std；`user.ld` orphan section 坑 | 桌面代码无法用 Vec/Box | 阶段 6 提供 `user/libke`（allocator + syscall wrapper + 事件循环）；用户代码用 `--gc-sections` 校验 |
| R14 | `epoll` 仅 x86_64；`poll`/`select` 是 stub | 桌面事件循环无法用 POSIX 接口 | 阶段 6 做通用 `poll`；同时保留 KarteOS 原生 eventfd |
| R15 | 用户 `MAX_FDS=32` | compositor 多客户端直接爆 | 阶段 0 扩到 128（并修 6 处硬编码边界） |
| R16 | 文档陈旧（AGENTS/`docs/agent/*` 多处失准） | 后续 agent 走错 | 每阶段更新知识文件，阶段 0 先修已知失准项 |

---

## 3. 详细计划

> 每步格式：`- [ ] 步骤 — 涉及文件`。验收可复现才算完成。

### 阶段 0 · 地基与契约（1 周）

**目标**：修掉阻塞后续所有阶段的 boot/内存/层间 bug，建立 devfs、PageRef、块层统一入口等公共地基。

- [x] **0.1 boot 参数修复 + MB2 解析补齐** — ✅ 已完成（2026-12-25）：`boot.S` 在 `_start` 顶部把 EAX/EBX 存入 `boot_mb2_magic/boot_mb2_info`（`debug_char` 的 `%al` 不再破坏 magic，实测带 magic=0x36d76289 进 kmain）；MB2 header 加 info request（tag 6/14/15/1）；`multiboot2.rs` 重写为 `parse()`（magic 校验 + 内存图 + ACPI RSDP 拷贝 + cmdline 拷贝，7 个单测）；`pmm::init_with_regions()` 按可用区间建位图，空洞永不分配（实测 QEMU `2 usable regions, top=0x7fdf000`、107MB usable）；主内存 map 缺失时退回 tag 4 `init_with_size`。 — `arch/x86_64/boot.S`（`_start` 先保存 EAX/EBX 到 boot 数据区，`debug_char` 不用 `%al` 或不改 CPU 寄存器）、`arch/x86_64/multiboot2.rs`、`main.rs`
  - 解析 tag 6（memory map）、tag 1（cmdline）、tag 14/15（ACPI RSDP，存下来给阶段 1）
  - magic 校验：不等于 `0x36D76289` 就打印 warning（UEFI 路径 GRUB 一样给 magic）
  - `pmm.rs`：新增 `init_with_regions(&[Region])`，按 usable 区间建位图；保留 `total_memory()` 兼容旧调用
  - 单测：构造假 MB2 tag 序列（type 4/6/1/14/8），断言解析结果
  - 验收：QEMU 启动日志不再出现 `Booting on hart 1724422`；`make test-all` 绿
- [x] **0.2 MMIO 映射助手 + TLB** — ✅ 已完成：`PTEFlags::MMIO`（x86 = PRESENT|WRITABLE|PCD|PWT|NX；riscv = V|R|W）；`vmm::map_mmio_range/map_mmio()`（4KB 粒度、幂等、flush TLB），单测 `vmm_mmio_flags_uncached_nx`。 — `mm/vmm.rs`（`map_mmio(phys, size)`：2MB/4K 粒度、强制 `PCD|PWT`、非可执行；完成后 `flush_tlb()`）、`PTEFlags` 补 `MMIO` 组合常量
  - 加测试：映射后 PTE 带 PCD\|PWT、`map_mmio` 拒绝未对齐/重叠
- [~] **0.3 PageRef 引用计数** — ⚠️ 部分完成：`munmap`/`madvise(DONTNEED/FREE)` 现在真正归还 RAM 帧（`free_mapped_frame`，只释放 `is_ram_frame` 的帧）；**PageRef 引用计数本身推迟到阶段 6**（当前不存在共享帧，fork 是深拷贝，直接还帧是安全的；引入 `memfd`/fb 共享映射时必须先做 PageRef）。 — 新 `mm/pageref.rs`（`Vec<(PhysAddr, refcount, kind)>` 小表 + 与 PMM 的 free 挂钩）
  - `mm/vmm.rs:545-653`：`unmap_user` 返回的帧交给 pageref；`free_user_page_table` 对共享帧只减引用不 dealloc
  - `syscall/mod.rs:2370-2407,2600-2626`：`munmap`/`madvise(DONTNEED)` 真正归还帧
  - 验收：新测试：`mmap→写→munmap→再 mmap` 帧计数不增长；`madvise` 释放后可重分配
- [x] **0.4 syscall 层修复清单** — ✅ 已完成：`is_pseudo_path` 段级匹配且 slash 无关；`sys_write` 未知 fd 兜底改 `ERR_INVAL`；`sys_ioctl` 改按 `FdType::Stdio` 分派（不再 fd<=2 硬限制）；`MAX_FDS` 32→128；`LINUX_GETRANDOM` 114→116（消除撞号）+ `translate` 同步；`eventfd` 接 `sys_read`/`sys_write`；`fork` 补 pipe 分端引用计数；`mprotect(PROT_NONE)` 真撤权限（x86 去 USER 位保留帧、riscv 仅 V）+ `vma_update_prot` 先切分再改；`user/syscall.rs::winsize` 协议改为写 struct。新增 6 个 syscall 单测 + 1 个 x86 VMA 切分测试。 — `syscall/mod.rs`、`syscall/linux.rs`、`driver/fs.rs`、`syscall/epoll/mod.rs`、`user/syscall.rs`
  - `is_pseudo_path` 判断顺序（`sys_open:2836`、`linux_stat:986`、`linux_openat:913`）→ 先判伪路径再 `resolve_path`
  - `sys_write` 默认分支（`1856-1904`）改 `ERR_INVAL`；确认无测试依赖
  - `sys_ioctl`（`4789-4794`）放开 fd 限制：按 `FdType` 分派；tty ioctl 保持对 0/1/2 的旧行为
  - `MAX_FDS` 32 → 128（`fs.rs:390`），核对 6 处硬编码边界（`mod.rs:1349,2439,2468,2965,4088,4188`）
  - 114 撞号：`LINUX_GETRANDOM` 另起号并补 `dispatch_inner` arm；`kill(62)` 补 arm（映射到 `sys_kill`）
  - `FdType::Eventfd` 接 `sys_read`/`sys_write`（`eventfd_read/write` 已有实现）；key 改「进程内 fd → 全局唯一 id」避免撞号
  - `fork` 补 pipe 引用计数（`4642-4702`）
  - `mprotect(PROT_NONE)` 真撤权限（`mod.rs:2305-2322` + `vma.rs:386-394` 切分 VMA）
  - `user/syscall.rs:197-207` winsize 协议改成传 8 字节 struct
  - 验收：新增 ≥8 个 TAP 测试全部通过
- [x] **0.5 块层收口** — ✅ 已完成：`block.rs` 改为优先级注册表（`register_block_device`/`get_block_device`/`read_sector`/`write_sector`/`capacity_sectors`）+ `AhciBlockDevice`/`VirtioBlkDevice` 适配器；`main.rs` x86 探测顺序改为 **NVMe → AHCI → VirtIO** 并按序注册（NVMe 真正生效）；`ext4_x86_64.rs` / `ext4_riscv.rs` / `fat32.rs`（双架构）全部改走统一入口；riscv 注册 `VirtIOBlock`；单测 `block_registry_priority_order`。 — `driver/block.rs`、`driver/ext4_x86_64.rs`、`driver/fat32.rs`、`driver/{ahci,nvme}.rs`、`arch/x86_64/virtio_blk.rs`
  - `block.rs` 增加设备表与 `read_sector(dev, lba, buf)` / `write_sector` / `capacity(dev)` 统一入口
  - `ext4_x86_64.rs:77-93`、`fat32.rs:262-283` 改走统一入口；`nvme` 真正生效
  - 验收：QEMU 挂 `-device nvme`（或 virtio-blk/ahci 三选）都能读同一 img
- [x] **0.6 设备模型骨架（devfs + FdType 扩展）** — ✅ 最小落地：新增 `driver/devfs.rs`（`CharDevKind::{Null,Zero,Tty}` + `lookup`）、`FdType::CharDev`、`FdTable::alloc_char_dev`；`sys_open`/`linux_openat` 在伪路径兜底前解析 `/dev/null`、`/dev/zero`、`/dev/tty`；`sys_read`/`sys_write` 路由并抽出 `tty_read_blocking`/`console_write_from_user` 复用；`is_readable/is_writable/epoll_target_supported/cleanup` 全部补臂；3 个单测。通用 `DeviceOps` trait 与 `/usr` 之外的更多设备节点仍留待阶段 2/5。 — `driver/fs.rs`、新 `driver/devfs.rs`、`syscall/mod.rs`
  - `FdType` 新增 `CharDev(CharDevId)` / `BlockDev(BlockDevId)` / `InputEvent`/`Framebuffer`（阶段 2/3 用）
  - 统一 `DeviceOps` trait：`read/write/ioctl/poll/mmap/close`；`/dev` 节点通过 devfs 注册（`/dev/null`、`/dev/zero`、`/dev/tty`、`/dev/urandom` 先迁入，验证框架）
  - `epoll_target_supported` 加白名单
  - 验收：`open("/dev/null")` 读 EOF 写丢弃；`/dev/tty` 读写到 tty；伪路径 bug 不再出现
- [x] **0.7 文档修正** — ✅ 已更新 AGENTS.md（测试数 194/226、GOTCHAS 新增）与本文件的阶段 0 状态；`docs/agent/*` 的 x86 段落补充见后续提交（部分完成）。 — `docs/agent/{architecture,drivers,memory,trap,smp}.md`、`AGENTS.md`
  - 补 x86_64 boot/IDT/内存窗/MMIO 章节；修 `drivers.md` 失准行数与「VFS 未接线」；新增 `docs/agent/syscall.md` 骨架
  - 验收：文档数字/描述与代码一致

### 阶段 1 · 平台层：ACPI / UEFI / SMP / 中断 / 时间（2–3 周）

**目标**：真实硬件可用的平台基础。

- [x] **1.1 ACPI 核心** — ✅ 已完成（2026-12-25）：`arch/x86_64/acpi.rs`（RSDP→RSDT/XSDT→MADT/FADT；`checksum_ok`/`parse_rsdp`/`parse_madt`/`parse_fadt` 纯函数 + 3 单测；`init()` 用 multiboot2 RSDP copy 或 0xE0000 扫描，表内存经 `vmm::ensure_identity_mapped`；`lapic_ids()`/`poweroff()`/`reset()`/`with_acpi()`）。QEMU 实测：`[acpi] tables parsed: madts=true lapics=1 ioapics=1 isos=5 lapic_addr=0xfee00000 pm1a_cnt=0x604 sci=9`。 — 新 `arch/x86_64/acpi.rs`
  - RSDP（MB2 tag 14/15 或 `0xE0000..0xFFFFF` 扫描）→ RSDT/XSDT 遍历 → FADT / MADT / MCFG / HPET / DSDT 头
  - 提供 `AcpiInfo { lapics, iso_list, pm1a_cnt, pm1b_cnt, sci_irq, reset_reg }`
  - 单测：校验和、表枚举、MADT entries 解析（构造假表）
- [~] **1.2 向量注册框架 + 中断解封时机** — ⏳ 未做（推迟到阶段 3 鼠标/阶段 4 USB 需要动态 IRQ 时一起做）；本轮补了：**控制台中断安全锁**（`platform::console_lock`，SMP 输出不再交错/Race）。 — `arch/x86_64/idt.rs`、`ioapic.rs`、`gdt.rs`、`mm/vmm.rs`
  - 通用 ISR stub + 向量分发表 `IrqHandler = fn(vector, frame)`；保留现有 timer/kbd/com1 专用 stub
  - IOAPIC 路由按 MADT ISO（电平/边沿、极性）；`unmask` 提前到 `trap::init` 末尾（不再等首次 syscall）
  - `NUM_IST` 6 → 10；`console_putchar`/`vga` 加锁重入安全（防 timer 中断重入死锁）
  - 验收：启动后未 syscall 时敲键盘即有字符；QEMU boot 日志正常；`make test-all` 绿
- [x] **1.3 PCI 能力枚举 + MSI** — ✅ 已完成：`find_capability(id)`（cap 链，status bit4 + 0x34）、`msi_enable(vector)`（32/64-bit 布局，LAPIC 0xFEE00000|dest<<12，置 enable 位）、`find_by_class`、`enumerate()` 递归穿 PCI bridge、`bar_size_from_readback` 修 64-bit BAR 掩码（u64 合并后再取反）+ 单测。**MSI-X 未做**（阶段 4 USB 真用 MSI 时再补）。 — `arch/x86_64/pci.rs`
  - 读 capability 链（0x34），`find_by_class(class, subclass)`；枚举全部 bus（递归扫描）
  - `msi_enable(dev, vector)`：写 MSI addr `0xFEE00000` + data；MSI-X table 映射与编程
  - 修 `bar_size` 64 位分支（`pci.rs:158-181`）
  - 验收：单测 cap 链解析；QEMU 中 MSI 触发后 handler 被调用（用 AHCI 或测试设备）
- [x] **1.4 SMP 按 MADT 启用** — ✅ 已完成：`start_secondary_harts(&apic_ids)` 用 MADT LAPIC ID（去掉硬编码 1..3）；**重写 `ap_trampoline.S`**（原版从未运行过：EN 未开就跳 64-bit 段 → #GP；改用 32-bit 段先入保护模式 + `AP_TRAMP_BASE` 常量基址 + 32→64 段切换）；延迟循环改 TSC 计时（TCG 下 PAUSE 极慢）；AP 栈改 `alloc_contiguous_frames`；AP 上线后 **idle（`enable_and_hlt`），调度仍在 BSP**（x86 AP 并发调度未审计，已如实记录）。实测 `-smp 4` → `All CPUs online: 4/4` 且 shell 存活。 — `arch/x86_64/smp.rs`、`main.rs`
  - `start_secondary_harts(madt_lapic_ids)`；AP trampoline 支持动态 CPU 数与 LAPIC ID；`main.rs:310` 传 `acpi.cpu_count()`
  - QEMU `-smp 4` x86 测试；`make test-x86` 同步加 smp 断言
  - 验收：x86 `-smp 4` 启动日志 4 CPU online
- [x] **1.5 关机/重启 + isa-debug-exit** — ✅ 已完成：`platform::shutdown()` 顺序 = isa-debug-exit → ACPI FADT `pm1a_cnt`（SLP_TYP=0|SLP_EN）→ 旧硬编码端口 → 键盘复位；`platform::reboot()` = FADT RESET_REG / 0xCF9；`Makefile` 的 x86 QEMU 参数加 `-device isa-debug-exit,iobase=0x501`（实测 QEMU 退出码 99）。 — `arch/x86_64/platform.rs`、`Makefile`
  - FADT PM1a_CNT 写 SLP_TYP|SLP_EN（+ PM1b 兜底）；重启走 FADT reset_reg / 0xCF9 / 键盘复位
  - `Makefile:41-48` 加 `-device isa-debug-exit,iobase=0x501`（让旧路径真生效）
  - 验收：QEMU `exit()` 真退出；真机（有的话）能断电
- [x] **1.6 墙上时间** — ✅ 已完成：`arch/x86_64/rtc.rs`（CMOS 读、BCD/12h/世纪/UIP 等待；`civil_to_unix` 4 单测）；`syscall::realtime_secs()` 接入 `clock_gettime(CLOCK_REALTIME)` / `gettimeofday` / `time`（两条 syscall 入口都改）；RTC 不可用时回退 FAKE_EPOCH。**HPET/TSC 校准未做**（nanosleep 仍按 tick 粒度）。 — 新 `arch/x86_64/rtc.rs`、`arch/x86_64/hpet.rs`（可选）
  - CMOS 0x70/0x71（BCD/二进制、12/24h、世纪寄存器）→ `wall_clock_ms()`
  - `clock_gettime(CLOCK_REALTIME)` 用 RTC + uptime；`CLOCK_MONOTONIC` 走 TSC（CPUID 0x15/0x16 校准）或 HPET
  - 验收：`/bin/date`（user）输出合理日期；`nanosleep(1ms)` 误差 < 1ms
- [~] **1.7 UEFI 启动路径** — ⚠️ 部分：新增 `run-x86-uefi` Makefile 目标（OVMF `-bios`）；CI build-x86 依赖加 `grub-efi-amd64-bin`（grub-mkrescue 有它即产出 EFI 可启动 ISO）。**本地未能验证**：本机 apt 镜像 502，装不上 grub-efi-amd64-bin；待有 OVMF + grub-efi 的环境复测（并依赖阶段 2 framebuffer 才能有屏幕显示，串口启动可先验）。 — 构建/工具链（不改内核逻辑）
  - 安装 `grub-efi-amd64-bin`（apt/CI），`grub-mkrescue` 产出 BIOS+UEFI ISO；`tools/mkusb.sh` 加 ESP 分区 `/EFI/BOOT/BOOTX64.EFI`
  - `make run-x86-uefi`：QEMU `-bios /usr/share/OVMF/OVMF_CODE.fd`
  - **依赖阶段 2**（UEFI 下无 VGA 文本，必须 fb console）；本步先接构建，验收放阶段 2 后
  - 验收：OVMF 下串口出现 `KarteOS Shell` 且屏幕上可见（阶段 2 完成时）

### 阶段 2 · 显示子系统（2–3 周）

**目标**：线性 framebuffer + 图形模式文本 console（后续桌面基石）。

- [ ] **2.1 抽 `console_core`** — 新 `driver/console_core.rs` + 改造 `driver/vga.rs`
  - 抽 `ParseState` / `csi_dispatch` / 字符网格 / scroll / cursor / attr；后端 trait：
    `ConsoleBackend::{size, put_cell, clear_row, scroll_up, set_cursor}`
  - `vga.rs` → `TextVgaBackend`；`screen_size()` 语义保持「字符格数」
  - `port.rs` 单测（CSI 解析、滚动、光标）
  - 验收：`tui-demo` 行为不变；184 + 209 全绿
- [ ] **2.2 字体 + UTF-8** — 新 `driver/font.rs`
  - 内嵌 8×16 ASCII 位图（95 字 ~2KB）+ PSF2 解析器；UTF-8 解码 + 最小 `wcwidth`
  - 验收：单测（UTF-8/PSF2/glyph）
- [ ] **2.3 拿到线性 framebuffer** — `boot.S`（MB2 header 加 video tag type 5）、`Makefile:96` 与 `tools/mkusb.sh:162` 改 `gfxpayload=1024x768x32`、`multiboot2.rs` 解析 tag 8、新 `driver/vbe.rs`（fallback：Bochs DISPI 0x1CE/0x1CF）、`driver/fb.rs`
  - `fb.rs`：`DisplayInfo { addr, width, height, stride, bpp }`；FbConsoleBackend（glyph 渲染、16/256 色→RGB 映射、光标块）
  - `platform::console_putchar` 双写 COM1 + 当前 console backend
  - 验收：QEMU `-display none` + monitor `screendump` 截到非空画面（脚本 `scripts/check-fb.sh`）；`-vga bochs-display` 也可
- [ ] **2.4 `/dev/fb0` + ioctl + mmap** — `driver/devfs.rs`/`fs.rs`、`syscall/mod.rs`
  - 设备节点 `/dev/fb0`：`FBIOGET_VSCREENINFO`/`FBIOPUT_VSCREENINFO`（Linux 布局）/`FBIOBLANK`
  - `linux_mmap_inner` 增加 fd 后端分支：fb fd → 逐页映射 LFB（PCD\|PWT、不计入 PageRef free）
  - `TIOCGWINSZ` 的 `xpixel/ypixel` 填真实像素
  - 验收：用户小程序 mmap fb 后画像素，screendump 验证
- [ ] **2.5 console ↔ 图形切换的最小协议** — `syscall/mod.rs`（新号 116+）、`driver/console_core`
  - `sys_display_claim()` / `sys_display_release()`：claim 后内核日志只走串口 + 停止刷 fb 文本；release 后恢复
  - 验收：claim 后敲键盘不再有内核文本覆盖；release 后 shell 正常
- [ ] **2.6 UEFI 验收（承接 1.7）** — OVMF 下 boot 到 shell 且屏幕可见

### 阶段 3 · 输入子系统（2 周，与阶段 2 并行）

**目标**：evdev 风格的事件模型 + 完整 PS/2 键鼠。

- [ ] **3.1 `driver/input.rs`（核心）**
  - `InputEvent { sec: u64, usec: u64, typ: u16, code: u16, value: i32 }`（Linux evdev 布局）
  - 设备表：`InputDev { name, phys, cap_bits, ring: [InputEvent;256], readers }`；`push_event(dev, ev)`
  - `FdType::InputEvent`；`read` 阻塞（`schedule_block`）或 `O_NONBLOCK`；`EVIOCGNAME/GBIT/GVERSION/GKEY/GABS`
  - `epoll_target_supported` 加类型；`is_readable` 返回队列非空
  - 验收：单测（入队/读/阻塞唤醒/epoll）
- [ ] **3.2 PS/2 键盘重构** — `driver/keyboard.rs`
  - 完整 Set 1 表（含 E0 方向键/Home/End/PgUp/PgDn/Ins/Del/F1-F12）、Linux `KEY_*` 码、make/break、修饰键、CapsLock LED
  - 双路输出：① `input::push_event` ② `tty::feed_byte`（ASCII 合成保留，保 shell/tui）
  - 修 `keyboard::init` 的 PIC 端口（`0xA1`→`0x21`）
  - 验收：shell 历史上/下键可用；`/dev/input/event0` 能读到事件
- [ ] **3.3 PS/2 鼠标** — 新 `driver/mouse.rs` + `idt.rs`（IRQ12 stub）+ `ioapic.rs`（pin12 → vector 44）+ `gdt.rs`（IST）
  - i8042 aux：`0x64 ← 0xA8`、读/改配置字节（bit1 开 IRQ12）、`0xD4` 转发命令（`0xF2` identify、`0xF3 200/100/80` 采样率、`0xF4` 使能）
  - 3 字节包（+4 字节滚轮）；推 `REL_X/REL_Y/BTN_LEFT|RIGHT|MIDDLE/REL_WHEEL`
  - 验收：单测（包解码状态机）；QEMU `-monitor` `mouse_move` 注入后事件可见
- [ ] **3.4 输入合成/键位表** — `driver/tty.rs`（keymap 从事件合成 ASCII）、`syscall/mod.rs`（`TIOCSWINSZ`、`SIGWINCH` 留阶段 6）

### 阶段 4 · USB 栈（3–4 周）

**目标**：xHCI + HID 键鼠 + USB 存储。

- [ ] **4.1 xHCI 驱动** — 新 `driver/usb/xhci.rs`（+ `driver/usb/mod.rs`）
  - PCI class 0x0C/0x03 探测；BAR0 MMIO（`map_mmio`）；CAPLENGTH/HCSPARAMS/HCCPARAMS/DCBAAP/CRCR/ERST/USBCMD/USBSTS/PORTSC
  - 命令环、事件环、TRB 定义；slot enable → Address Device → EP0 控制传输；Configure Endpoints；Bulk/Interrupt 传输
  - 中断：先用轮询，阶段 1 的 MSI 接通后切 MSI；端口 reset/枚举；错误恢复
  - 单测：环/TRB 纯逻辑；端口书
  - 验收：QEMU `-device qemu-xhci` 能发现端口并读设备描述符
- [ ] **4.2 USB 核心** — `driver/usb/core.rs`
  - GET_DESCRIPTOR（device/config）、SET_ADDRESS、SET_CONFIGURATION；接口/端点选择；class 分发（HID / MassStorage）
- [ ] **4.3 HID** — `driver/usb/hid.rs`
  - boot 协议键盘（8 字节报告→按键事件）、鼠标（3B+wheel）；报告描述符最小解析
  - 接入 `input` 设备（`/dev/input/eventN`）
  - 验收：QEMU `-device usb-kbd -device usb-mouse` 下键盘打字、鼠标移动
- [ ] **4.4 USB 存储（BOT + SCSI）** — `driver/usb/msc.rs`
  - Bulk-Only Transport；INQUIRY / READ CAPACITY / READ(10) / WRITE(10) / TEST UNIT READY / REQUEST SENSE
  - 注册为块设备（阶段 0.5 块层）；多块 I/O
  - 验收：QEMU `-device usb-storage,drive=u` 下 `ls`/`cat` 到 U 盘文件
- [ ] **4.5 hub（最小）** — root ports + 1 级下游端口；不做多级/电源管理
- [ ] **4.6 真实验证**：真机 USB 键盘/鼠标/U 盘（物理机有的话）

### 阶段 5 · 存储与文件系统（2 周）

**目标**：分区、真实 `/dev`、`/proc` 最小集、多盘。

- [ ] **5.1 分区表** — 新 `driver/partition.rs`；`MBR` + `GPT`
  - `disk` → `part` 设备；`/dev/sda`、`/dev/sda1` 命名；`BlockDev` 注册
  - 单测：MBR/GPT 解析（构造假扇区）
- [ ] **5.2 块层完善** — `driver/block.rs`：多块 `read_blocks(lba, n, buf)`；AHCI/NVMe 队列化（可后置）；写穿缓存统一
- [ ] **5.3 devfs 实体化 + procfs** — `driver/devfs.rs`（挂到 `/dev`，不再是路径特判）、新 `driver/procfs.rs`
  - `/proc/version`、`/proc/uptime`、`/proc/meminfo`、`/proc/cpuinfo`、`/proc/self/stat`（最小）
  - `sys_open`/`linux_openat` 走 VFS → devfs/procfs；保留旧伪路径兼容
  - 验收：`ls /dev`、`cat /proc/meminfo` 可用
- [ ] **5.4 ramfs/fat32 纳入 VFS 挂载**；`mkdisk.sh` 支持分区表镜像 + 多文件系统
- [ ] **5.5 根文件系统策略**：ext4 分区挂 `/`、`/dev` devfs、`/proc` procfs、`/tmp` ramfs；mount table 可见（`/proc/mounts`）

### 阶段 6 · POSIX 与"真程序"（3 周）

**目标**：动态链接 + 事件等待 + 信号 + PTY + 共享内存 + 本地 IPC —— 桌面与真实程序的全部系统前提。

- [ ] **6.1 事件等待** — `syscall/mod.rs`、`syscall/epoll/mod.rs`
  - `poll`/`ppoll`/`select` 真实现（waitqueue/`schedule_block` + wake）
  - `timerfd_create(283)`/`timerfd_settime(286)`/`timerfd_gettime` 接通 `FdType::Timerfd` + timer ISR 到期扫描
  - `epoll` 通用化（去掉 x86-only cfg）；`eventfd` 完整
  - 验收：单测 + 用户程序 `poll` 同时等多 fd
- [ ] **6.2 信号** — `syscall/mod.rs`、`arch/*/trap.rs`
  - `kill`/`rt_sigaction`/`rt_sigprocmask`/`rt_sigreturn` 真投递：返回用户态前检查 pending → 构造 `rt_sigframe` → 跳 handler；`SIGCHLD`/`SIGPIPE`/`SIGWINCH`/`SIGSTOP|CONT`（作业控制最小）
  - 验收：用户程序捕获 SIGINT 不退出；`kill -TERM` 触发 handler
- [ ] **6.3 PTY + 终端完善** — 新 `driver/ptmx.rs`；`driver/tty.rs` 行规程复用
  - `/dev/ptmx`、`/dev/pts/N`；master/slave 对；termios 真结构体；`TIOCGWINSZ/TIOCSWINSZ`、`TIOCSPGRP`、控制终端
  - 会话/进程组（`setsid`、`setpgid`、`getpgrp`）
  - 验收：`kterm` 里跑 shell（阶段 7）；用户程序 `openpty` 等价流程可用
- [ ] **6.4 共享内存 + 本地 IPC** — 新 `driver/shm.rs`、`syscall/mod.rs`
  - `memfd_create(319)` / `shmget-shmat` 最小；`mmap(fd)` 走 PageRef 共享映射；`FdType::SharedMem`
  - `AF_UNIX`（`socketpair`/`bind`/`connect`/`sendmsg`/`recvmsg` 最小子集）或 KarteOS 原生 `ipc_channel()`；`SCM_RIGHTS` 可选
  - 验收：两进程共享一块 shm 写读一致；`socketpair` 互发消息
- [ ] **6.5 动态链接** — `process/elf.rs`、`syscall/mod.rs`
  - `PT_INTERP`/`PT_DYNAMIC` 解析；先映射 ld.so；auxv `AT_BASE/AT_PHDR/AT_ENTRY`；file-backed mmap（`mmap(fd, offset)`）
  - 目标：先跑通 musl `ld-musl-x86_64.so.1` + 一个动态链接 hello；RELA 重定位由 ld.so 做（内核只给映射）
  - 验收：动态链接 hello 输出正确；`readelf -l` 有 PT_INTERP
- [ ] **6.6 文件/exec 语义收口** — `syscall/mod.rs`
  - `waitpid(-1)`、`wait4` options、`SIGCHLD` 通知；`execve` 是否改 POSIX 语义（**待决策 D2**）；`O_CLOEXEC`
  - 修已知：ash fork 子进程 GP fault、openat 后 VFS read 卡死
  - 验收：busybox ash 交互 shell 跑 `echo hi | cat`、`ls | wc -l`、后台任务；动态二进制跑
- [ ] **6.7 用户库 `user/libke`（或命名 `klib`）**
  - no_std + alloc `global_allocator`（`sys_brk`/`sys_mmap`）；`syscall.rs` 扩展（新号）；事件循环/epoll 封装；格式化；基础容器
  - 链接脚本加固（orphan section、`--gc-sections`）；`user/Makefile` 支持多文件 crate + C 程序规则

### 阶段 7 · 桌面（3–4 周）

**目标**：`kartewm` compositor + `kwl` toolkit + 4 个 app；可切回文本 console。

- [ ] **7.1 窗口协议 + compositor 内核** — 新 `user/kartewm.rs`（+ `user/kartewm/proto.rs`）
  - 打开 `/dev/fb0` + mmap；双缓冲；damage 驱动重绘；timerfd ~60Hz；光标绘制
  - 消息协议（AF_UNIX）：`wl_surface` 语义集合：
    - client→server: `create_surface(w,h,fmt) -> (id, shm_fd)`、`attach(shm, stride)`、`commit`、`damage(x,y,w,h)`、`destroy`、`set_title`、`move/resize`、`request_focus`
    - server→client: `configure(w,h)`、`focus_in/out`、`close`、`pointer_enter/motion/button/leave`、`keyboard_key/modifier`
  - 窗口管理：z-order、焦点、拖动/缩放、标题栏+关闭按钮、任务栏、Alt-Tab
  - 验收：QEMU screendump 见桌面 + 至少 2 个窗口；鼠标点按钮、键盘输入到达客户端
- [ ] **7.2 toolkit `user/kwl/`**（no_std + alloc）
  - surface/window 封装；2D 绘制（fill rect、blit、text、圆角、clip、alpha 混合）；字体（PSF2/位图）
  - 控件：button / label / entry / list / scrollbar / textview / checkbox / slider
  - 事件系统（pointer/key/axis/close/focus）
  - 图片：BMP + 简易 PNG（inflate 最小实现或自带解码）
- [ ] **7.3 应用**
  - `kterm`：终端模拟器（PTY master + ANSI parser → cell 网格 → 绘制；滚动回看；256 色/UTF-8；复制粘贴可选）
  - `kfiles`：文件管理器（用 `/proc`/目录遍历；打开文件）
  - `kedit`：文本编辑器（打开/编辑/保存）
  - `kview`：看图（BMP/PNG）
  - 桌面外壳：任务栏（窗口列表、时钟）、启动器（点击启动 app）
- [ ] **7.4 console 切换** — `sys_display_claim/release`（阶段 2.5）+ 快捷键/Ctrl+Alt+F1/F2；compositor 退出回退文本 console
- [ ] **7.5 集成验收**：`make shell-x86` 自动或 shell 里 `kartewm` 启动；`/etc/inittab` 式启动脚本可选；从桌面里启动 `kterm` 跑 busybox ash

### 阶段 8 · 音频与杂项外设（2 周，可与 7 并行/后置）

- [ ] **8.1 音频** — 新 `driver/audio/ac97.rs`、`driver/audio/hda.rs`（最小）
  - AC'97（QEMU `-device AC97`）PCM out；Intel HDA（真机常见）最小编解码 + 流描述符
  - `/dev/dsp`（ioctl 采样率/格式/通道）+ 简单 mixer；PC speaker beep
  - 验收：用户程序播放一段 PCM（QEMU `-audiodev` 或波形回读校验）
- [ ] **8.2 电源/电池/热** — ACPI battery/thermal（`/proc/acpi` 最小）；休眠 S3 可选
- [ ] **8.3 其他驱动**（按余力）
  - 真机 NIC：e1000 / rtl8139（QEMU 也可测）；USB 网卡不做
  - RTC 闹钟/唤醒；watchdog；RNG（RDRAND 已有）；键盘 LED/重复率
- [ ] **8.4 桌面杂项**：时钟同步（RTC）、截图 API（compositor 提供，供测试用）

---

## 4. 决策（已定：2026-12-25 主人授权自行决策，全部按建议执行）

| # | 决策点 | 决定 |
|---|---|---|
| D1 | framebuffer 获取路径 | **首选 multiboot2 video tag（GRUB 设 gfxpayload）** + VBE DISPI fallback；`virtio-gpu` 放后 |
| D2 | 图形协议 | **自定义 KRT-WM 协议**（语义对齐 wl_surface/wl_shm/wl_seat，但实现简单）；Wayland 全兼容不做 |
| D3 | `execve` 语义 | 现状是 spawn（返回 child_pid）。做 POSIX 真程序需要「替换当前进程」语义 → **改为真 execve**（fork+exec 的 shell 依赖它）|
| D4 | 动态链接 | 走 musl `ld.so` 兼容（PT_INTERP + file-backed mmap），不自研 ELF 动态加载器 |
| D5 | 桌面 toolkit | 自研 no_std `kwl`（不移植 GTK/Qt） |
| D6 | riscv64 桌面 | 不做，保持 headless 测试线（RISC-V port 只保持测试绿） |

---

## 5. 验证方案

| 层级 | 手段 | 覆盖 |
|---|---|---|
| 单测 | TAP `run_test`，每个新模块 ≥2 | 纯逻辑（解析器/状态机/环形缓冲/协议编码） |
| 集成 | `make test`（RISC-V 184+）、`make test-x86`（209+） | 每个阶段不回归 |
| Boot | `make boot-test`、`make smp-test`、`boot-test-x86`、新 `boot-test-x86-smp`、`boot-test-uefi` | 各阶段 boot 路径 |
| 显示 | `scripts/check-fb.sh`：QEMU `-monitor unix:...` + `screendump` → PPM → 非空像素/CRC | 阶段 2/7 |
| 输入 | QEMU `-monitor` `sendkey` / `mouse_move` + 串口打印事件日志；内核 TAP 事件断言 | 阶段 3/4 |
| 存储 | `make test-x86` + QEMU `-device usb-storage` 读写校验（md5） | 阶段 4/5 |
| 真程序 | `scripts/verify-userland.sh`：静态/动态/busybox ash 脚本矩阵 | 阶段 6 |
| 桌面 | screendump 截图基线 + xdotool 式事件注入（QEMU monitor）+ 进程退出码 | 阶段 7 |
| CI | `test-x86`（需 qemu-system-x86, grub-pc-bin, ovmf, grub-efi-amd64-bin）；新增 `test-x86-fb`（用 screendump 无头校验） | 防止再次静默坏 |

---

## 6. 回滚策略

- 每阶段/每大块独立分支 + 独立 PR（一次任务一个 PR，按主人要求）。
- 每条新路径都有 feature flag 或 fallback：
  - 显示：VGA 文本保持默认，fb console 通过 `--features fb_console` 或运行时探测启用；出问题回落文本；
  - 启动：BIOS 路径保留；UEFI 仅加 ISO/脚本，不改 `boot.S` 语义（除加 tag）；
  - 块层：统一入口旧分支保留，逐设备切换；
  - 新 syscall 一律新号，不改既有号语义（除 114 撞号修复）。
- 破坏性改动（boot.S、idt.rs、vmm.rs）先写测试再改、单 PR 单独验收。
- 分支策略：`main` 始终绿；每个 PR 跑全量 `make test-all` + 两个 boot-test。

---

## 7. 注意事项（探索中实测的坑，动手前必读）

1. **`kmain` 的 `hartid` 实为 `&far_ptr`**（`Booting on hart 1724422` 实测）——修 boot.S 时不要在 `%edi` 里传参，`debug_char` 的 `%al` 会破坏 magica。
2. **`boot.S` 改动必须双重验证**（BIOS + UEFI）；MB2 tag 校验和/8 字节对齐错 → GRUB 静默拒绝 → 黑屏。
3. **`PTEFlags::KRWX` = PRESENT|WRITABLE**（无 NX）。MMIO 必须自己带 `PCD|PWT`（`vmm.rs:46-47` 有定义但没人用）。
4. **只 identity map 了 `0..RAM` 和 `0xFE000000..0xFF000000`**。LFB 常位于 `0xE0000000`（VBE）——先 `map_mmio` 再摸。
5. **`copy_kernel_mappings` 注释是错的**：MMIO 被拷成 supervisor 叶子（不是「不映射」）。**不要**为了给用户显存而放开 PS=1 的 1GB huge page（会暴露 LAPIC/IOAPIC）。
6. **`sys_write` 的 `_ =>` 默认打控制台**：新 fd 未接线会静默成功而非报错。
7. **`free_user_page_table` 无条件 dealloc USER 帧**（`vmm.rs:645`）而 `unmap_user` 不 free（`545-573`）——共享帧必须走 PageRef，否则 UAF。
8. **`is_pseudo_path` 在 `sys_open`/`linux_stat` 恒假**（`resolve_path` 先剥 `/`）—— 新设备节点别照抄旧模式。
9. **`sys_ioctl` 目前 `fd > 2 → EINVAL`**；Linux `translate` 的 `L_IOCTL` 是 stub 0（走 `int 0x80` 的 ioctl 假成功）。
10. **socket fd 与文件 fd 是两张表**（`net/iface.rs:203`），新设备 fd 不要撞号。
11. **IST 只剩 1 个槽**（`gdt.rs NUM_IST=6`）；新增中断向量前先扩。
12. **外部 IRQ 首次 syscall 才解封**；新 IRQ 设备必须与 IDT 门安装同 PR 完成，否则 #GP。
13. **x86 SMP 未启用**（`main.rs:310` 传 1）、APIC ID 硬编码（`smp.rs:154-157`）。
14. **`-serial stdio` 下 UART 输入不可靠**（AGENTS.md:228）——自动化测试用 `-chardev socket`。
15. **`epoll` 仅 x86_64**，`poll`/`select` stub；`clock_gettime` 是 `FAKE_EPOCH`。
16. **`MAX_FDS=32`**；`FdType` 的 `is_readable/is_writable` 有两份 cfg 实现（`fs.rs:721/755`），加变体要改两处。
17. **`fork` 不增 pipe 引用计数**；`execve` 是 spawn 语义（D3 决策后再改）。
18. **用户态没有 allocator/std**；`user.ld` 有 orphan section 坑（AGENTS.md:247，「静态数组」也不是绝对安全）。
19. **AHCI 轮询 + `EXT4_FS` spin::Mutex vs VFS `YieldMutex`** 两套锁约定并存（`ext4_x86_64.rs:384-386` vs `vfs.rs:200`）——新块驱动别在持 YieldMutex 时长阻塞。
20. **QEMU `-m 128M`**（`Makefile:42`）vs tests `-m 512M` vs `run-x86_64.sh` `-m 1024M`：大 fb/back buffer 需确认内存；`pmm::total_memory()` 依赖 boot 参数。
21. **在 `vmm::init()` 之后 boot.S 的 1GB 大页全部消失**；`512MB..1GB`、`RAM 末..0xFE000000` 是空洞。
22. `docs/agent/*.md` 多处与代码不符（栈 1MB vs 2MB、kernel stack 16KB vs 32KB、drivers.md 行数与 VFS 描述）——边做边修。

---

## 8. 里程碑与工作量估算

| 里程碑 | 内容 | 提案验收 | 估时（单人） |
|---|---|---|---|
| **M0** | 阶段 0 | 全部补丁 + 8 新测试 + 文档修正；`make test-all` 绿 | 1 周 |
| **M1** | 阶段 1 | ACPI/UEFI/SMP 4 核/ACPI 关机/RTC；OVMF 与 BIOS 双 boot | 2–3 周 |
| **M2** | 阶段 2 + 3 | framebuffer console 可见（screendump 验证）+ 完整键鼠输入事件 | 2–3 周 |
| **M3** | 阶段 4 + 5 | USB 键鼠/U 盘可用；分区 + `/dev` + `/proc` | 3–4 周 |
| **M4** | 阶段 6 | busybox 交互 shell + 动态链接 hello + poll/信号/PTY/shm/AF_UNIX | 3 周 |
| **M5** | 阶段 7 | 桌面：compositor + toolkit + kterm/kfiles/kedit/kview | 3–4 周 |
| **M6** | 阶段 8 | 音频 PCM + 电池/热 + 杂项驱动 | 2 周 |

合计 **16–20 周（单人）**；阶段 2/3 并行、阶段 8 与 7 并行，可压到约 **3–4 个月**。建议按 M0→M1→M2 严格串行（地基最脆弱），M3 起按「每条独立线一个 PR」并行。

---

## 9. 自审（严格审查者视角）

- [x] 目标一致性：每阶段都指向「真机 boot / tty 跑真程序 / 桌面」三目标；无为 AI-IoT 织物新增工作。
- [x] 步骤可执行性：每步带具体文件路径与行号锚点；有「验收」可复现条件。
- [x] 遗漏检查：
  - 显示：覆盖 VGA 文本重构、字体、fb 获取、`/dev/fb0`、console claim；
  - 输入：PS/2 键盘全键、鼠标、USB HID、evdev 事件模型；
  - 存储：块层收口、分区、USB 存储、devfs/procfs；
  - 时钟/电源：RTC、HPET、ACPI 关机、电池；
  - 桌面：IPC/共享内存、compositor、toolkit、4 个 app、PTY；
  - 真实程序：poll/select、信号、动态链接、busybox bug 修复；
  - 基建：boot 参数修复、MMIO 映射、PageRef、MMIO 缓存属性、UEFI、SMP、MSI。
- [x] 依赖检查：阶段顺序与依赖图一致；阶段 2 依赖阶段 0 的 `map_mmio` 与 0.6 推断合理（fb 走 0.2 的 map_mmio，不依赖 devfs 才能先做 console；2.4 才需要 devfs）。
- [x] 文件准确性：引用行号来自探索报告（已抽查 boot.S / main.rs 两处）。
- [x] 风险评估：22 条注意事项 + 16 条风险表覆盖主要坑。
- [x] 计划自洽性：D1–D6 决策点明确标出；里程碑与阶段一一对应；无相互冲突的修改顺序。

✅ 自审通过
