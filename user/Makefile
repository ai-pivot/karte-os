ARCH ?= x86_64

ifeq ($(ARCH),riscv64)
    CROSS = riscv64-linux-gnu-
    RUSTC_TARGET = riscv64gc-unknown-none-elf
    LD_SCRIPT = user.ld
else ifeq ($(ARCH),x86_64)
    CROSS =
    RUSTC_TARGET = x86_64-unknown-none
    LD_SCRIPT = user-x86_64.ld
endif

AS = $(CROSS)as
LD = $(CROSS)ld
OBJCOPY = $(CROSS)objcopy

# The kernel embeds shell.elf via include_bytes!, so it must be built here too
# (otherwise `make build` / CI fails after `make clean`).
RUSTC = rustc
RUSTFLAGS_USER = --edition 2024 --target $(RUSTC_TARGET) \
	-C panic=abort -C opt-level=2 -C relocation-model=static -C link-arg=-T$(LD_SCRIPT) --crate-type bin

# Assembly programs (RISC-V only)
ifeq ($(ARCH),riscv64)
ASM_TARGETS = hello.elf heap_test.elf file_test.elf spawn_test.elf
else
ASM_TARGETS =
endif

RUST_TARGETS = shell.elf ls.elf cat.elf echo.elf mkdir.elf rm.elf env.elf pwd.elf \
 grep.elf sed.elf wc.elf head.elf tail.elf tui-demo.elf dmesg.elf vadd.elf

TARGETS = $(ASM_TARGETS) $(RUST_TARGETS)

all: $(TARGETS)

# ── Optional binaries (NOT part of `all`) ──────────────────────────────────
#
# llm.elf embeds tools/llm/weights.bin (3.2 MB of trained weights, produced by
# tools/llm/train_char_gpt.py). The weights are generated, not source, and are
# gitignored (`*.bin`), so llm.elf must NOT be in the default build: a clean
# checkout has no weights and the build failed on CI (2026-10-09..2026-12).
# Build it explicitly when you need a `--features llm_demo` kernel:
#     python3 tools/llm/train_char_gpt.py
#     make -C user ARCH=riscv64 llm.elf

shell.elf: shell.rs syscall.rs $(LD_SCRIPT)
	$(RUSTC) $(RUSTFLAGS_USER) -o $@ shell.rs

ls.elf: ls.rs syscall.rs $(LD_SCRIPT)
	$(RUSTC) $(RUSTFLAGS_USER) -o $@ ls.rs

# RVV vector-add smoke test: built WITH the V feature so the vector path
# compiles in (M0-V③). Needs QEMU >= 7 (`make run-rvv`) to actually execute.
vadd.elf: vadd.rs syscall.rs $(LD_SCRIPT)
	$(RUSTC) $(RUSTFLAGS_USER) -C target-feature=+v -o $@ vadd.rs

# M1 char-level GPT inference: hot loops dominate under TCG, build at O3.
llm.elf: llm.rs syscall.rs $(LD_SCRIPT)
	@test -f ../tools/llm/weights.bin || { \
		echo "error: ../tools/llm/weights.bin is missing (generated, gitignored)."; \
		echo "       generate it first: python3 tools/llm/train_char_gpt.py"; \
		exit 1; }
	$(RUSTC) $(RUSTFLAGS_USER) -C opt-level=3 -o $@ llm.rs

toolserver.elf: toolserver.rs syscall.rs $(LD_SCRIPT)
	$(RUSTC) $(RUSTFLAGS_USER) -C opt-level=1 -o $@ toolserver.rs

mqtt.elf: mqtt.rs syscall.rs $(LD_SCRIPT)
	$(RUSTC) $(RUSTFLAGS_USER) -C opt-level=1 -o $@ mqtt.rs

cat.elf: cat.rs syscall.rs $(LD_SCRIPT)
	$(RUSTC) $(RUSTFLAGS_USER) -o $@ cat.rs

echo.elf: echo.rs syscall.rs $(LD_SCRIPT)
	$(RUSTC) $(RUSTFLAGS_USER) -o $@ echo.rs

mkdir.elf: mkdir.rs syscall.rs $(LD_SCRIPT)
	$(RUSTC) $(RUSTFLAGS_USER) -o $@ mkdir.rs

rm.elf: rm.rs syscall.rs $(LD_SCRIPT)
	$(RUSTC) $(RUSTFLAGS_USER) -o $@ rm.rs

env.elf: env.rs syscall.rs $(LD_SCRIPT)
	$(RUSTC) $(RUSTFLAGS_USER) -o $@ env.rs

pwd.elf: pwd.rs syscall.rs $(LD_SCRIPT)
	$(RUSTC) $(RUSTFLAGS_USER) -o $@ pwd.rs

grep.elf: grep.rs syscall.rs $(LD_SCRIPT)
	$(RUSTC) $(RUSTFLAGS_USER) -o $@ grep.rs

sed.elf: sed.rs syscall.rs $(LD_SCRIPT)
	$(RUSTC) $(RUSTFLAGS_USER) -o $@ sed.rs

wc.elf: wc.rs syscall.rs $(LD_SCRIPT)
	$(RUSTC) $(RUSTFLAGS_USER) -o $@ wc.rs

head.elf: head.rs syscall.rs $(LD_SCRIPT)
	$(RUSTC) $(RUSTFLAGS_USER) -o $@ head.rs

tail.elf: tail.rs syscall.rs $(LD_SCRIPT)
	$(RUSTC) $(RUSTFLAGS_USER) -o $@ tail.rs

tui-demo.elf: tui-demo.rs syscall.rs $(LD_SCRIPT)
	$(RUSTC) $(RUSTFLAGS_USER) -o $@ tui-demo.rs

dmesg.elf: dmesg.rs syscall.rs $(LD_SCRIPT)
	$(RUSTC) $(RUSTFLAGS_USER) -o $@ dmesg.rs

# Assembly programs (RISC-V only)
ifeq ($(ARCH),riscv64)
hello.o: hello.S
	$(AS) -march=rv64gc -o $@ $<

hello.elf: hello.o
	$(LD) -T $(LD_SCRIPT) -o $@ $<

heap_test.o: heap_test.S
	$(AS) -march=rv64gc -o $@ $<

heap_test.elf: heap_test.o
	$(LD) -T $(LD_SCRIPT) -o $@ $<

file_test.o: file_test.S
	$(AS) -march=rv64gc -o $@ $<

file_test.elf: file_test.o
	$(LD) -T $(LD_SCRIPT) -o $@ $<

spawn_test.o: spawn_test.S
	$(AS) -march=rv64gc -o $@ $<

spawn_test.elf: spawn_test.o
	$(LD) -T $(LD_SCRIPT) -o $@ $<
endif

clean:
	rm -f *.o *.elf
