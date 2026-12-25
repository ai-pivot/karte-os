# AP (Application Processor) trampoline code for x86_64 SMP boot.
#
# Copied to physical address 0x7000 at boot time. The BSP sends INIT + SIPI
# IPIs; the AP starts here in 16-bit real mode (CS:IP = 0700:0000) and goes:
#
#   real mode -> protected mode (32-bit code descriptor) -> long mode
#   (64-bit code descriptor) -> Rust entry point
#
# IMPORTANT: the code runs at 0x7000, not at its link-time address. All data
# references therefore use an explicit trampoline base (in %ebp/%rbp) or a
# base fixed up in the GDT descriptor — never the link-time symbol address.
#
# Data area (written by the BSP before sending SIPI), offsets from
# ap_trampoline_start:
#   trampoline_stack:  AP kernel stack pointer (8 bytes)
#   trampoline_entry:  Rust entry point (8 bytes)
#   trampoline_cr3:    Page table root (8 bytes)
#   trampoline_cpu_id: CPU ID (8 bytes, passed in RDI)

.set AP_TRAMP_BASE, 0x7000

.section .text
.global ap_trampoline_start
.global ap_trampoline_data
.global ap_trampoline_end
.type ap_trampoline_start, @function
.align 16

.code16
ap_trampoline_start:
    cli
    xor %ax, %ax
    mov %ax, %ds
    mov %ax, %es

    # Load the trampoline GDT (CS-relative: CS base is 0x7000 in real mode)
    lgdt %cs:(gdt64_desc - ap_trampoline_start)

    # Enter protected mode (CR0.PE = 1)
    mov %cr0, %eax
    or $1, %eax
    mov %eax, %cr0

    # Far jump to the flat 32-bit code descriptor (selector 0x08).
    # The descriptor has base 0, so the target must be the absolute 0x7xxx
    # address (2:32 far jump; .code16 + ljmpl emits the 0x66 operand prefix).
    ljmpl $0x08, $(AP_TRAMP_BASE + (pm_entry - ap_trampoline_start))

.code32
pm_entry:
    mov $0x10, %ax
    mov %ax, %ds
    mov %ax, %es
    mov %ax, %fs
    mov %ax, %gs
    mov %ax, %ss

    # The trampoline always runs at AP_TRAMP_BASE (0x7000); no stack is
    # available yet (the AP comes out of reset with a garbage SS:SP), so the
    # base is a constant — never a call/pop trick.
    mov $AP_TRAMP_BASE, %ebp

    # Load page table (CR3)
    mov (trampoline_cr3 - ap_trampoline_start)(%ebp), %eax
    mov %eax, %cr3

    # Enable PAE (bit 5), OSFXSR (bit 9), OSXMMEXCPT (bit 10); disable CET
    mov %cr4, %eax
    or $((1 << 5) | (1 << 9) | (1 << 10)), %eax
    and $~(1 << 23), %eax
    mov %eax, %cr4

    # Enable long mode (EFER.LME = bit 8)
    mov $0xC0000080, %ecx
    rdmsr
    or $(1 << 8), %eax
    wrmsr

    # Enable paging (CR0.PG = 1) + MP, clear EM/TS for SSE
    mov %cr0, %eax
    or $((1 << 31) | (1 << 1)), %eax
    and $~((1 << 2) | (1 << 3)), %eax
    mov %eax, %cr0

    # Far jump to the 64-bit code descriptor (selector 0x18): base 0, so the
    # target is again the absolute 0x7xxx address.
    ljmpl $0x18, $(AP_TRAMP_BASE + (lm_entry - ap_trampoline_start))

.code64
lm_entry:
    # Zero-extend the trampoline base into %rbp (upper 32 bits are not
    # guaranteed to be zero after the protected-mode -> long-mode switch).
    mov %ebp, %ebp
    mov (trampoline_stack - ap_trampoline_start)(%rbp), %rsp
    mov (trampoline_entry - ap_trampoline_start)(%rbp), %rax
    mov (trampoline_cpu_id - ap_trampoline_start)(%rbp), %rdi

    # Jump to the Rust AP entry point (never returns).
    jmp *%rax
1:  hlt
    jmp 1b

.align 8
gdt64_start:
    .quad 0                    # 0x00 null
    .quad 0x00CF9A000000FFFF   # 0x08 32-bit code (flat, D=1)
    .quad 0x00CF92000000FFFF   # 0x10 32-bit data (flat)
    .quad 0x00209A0000000000   # 0x18 64-bit code (L=1)
gdt64_end:

gdt64_desc:
    .word gdt64_end - gdt64_start - 1
    .long AP_TRAMP_BASE + (gdt64_start - ap_trampoline_start)
    .long 0

.align 8
ap_trampoline_data:
trampoline_stack:
    .quad 0     # AP kernel stack pointer
trampoline_entry:
    .quad 0     # Rust entry function address
trampoline_cr3:
    .quad 0     # CR3 (page table root)
trampoline_cpu_id:
    .quad 0     # CPU ID (passed as rdi to the entry function)

ap_trampoline_end:
    nop

.size ap_trampoline_start, . - ap_trampoline_start
