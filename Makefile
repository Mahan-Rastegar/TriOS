# SPDX-License-Identifier: GPL-3.0-or-later
CC          = riscv64-linux-gnu-gcc
LD          = riscv64-linux-gnu-ld
NM          = riscv64-linux-gnu-nm
READELF     = riscv64-linux-gnu-readelf
OBJDUMP     = riscv64-linux-gnu-objdump
CARGO       = cargo
QEMU        = qemu-system-riscv64

# Extra cargo features for the kernel, e.g. `make TRACE=1`.
FEATURES    =
ifeq ($(TRACE),1)
FEATURES   += trace
endif

RUST_TARGET = riscv64gc-unknown-none-elf
RUST_LIB    = src/kernel/target/$(RUST_TARGET)/release/libtrios_kernel.a

LDSCRIPT    = src/arch/riscv/linker.lds

# Platform: QEMU's "virt" machine (16550 UART, PLIC, CLINT via SBI).
# Spike could become a second platform later; it would live in plat/spike.
PLAT        = qemu-virt

CFLAGS      = -march=rv64gc -mabi=lp64d -mcmodel=medany \
              -ffreestanding -nostdlib -fno-builtin -fno-stack-protector -Wall -Wextra -O2 -MMD -MP \
              -Iinclude/abi -Iinclude/arch/riscv -Iinclude/plat/$(PLAT)

ASFLAGS     = -march=rv64gc -mabi=lp64d -mcmodel=medany -Iinclude/abi -MMD -MP

# `make KTEST=1 ...` builds the in-kernel test flavour in its own directory, so it never
# mixes with the normal build (see docs/dev/testing.md).
ifeq ($(KTEST),1)
BUILD_DIR   = build-ktest
FEATURES   += ktest
CFLAGS     += -DKTEST
USER_OBJS   = $(BUILD_DIR)/ktest.o
else
BUILD_DIR   = build
USER_OBJS   = $(BUILD_DIR)/ping_pong.o $(BUILD_DIR)/fault.o
endif
KERNEL_ELF  = $(BUILD_DIR)/kernel.elf

OBJS = \
	$(BUILD_DIR)/head.o \
	$(BUILD_DIR)/traps.o \
	$(BUILD_DIR)/arch_hardware.o \
	$(BUILD_DIR)/plat_hardware.o \
	$(USER_OBJS)

.PHONY: all rust run debug smoke smp-boot mem-scale ktest ktest-run test fmt-check license-check clippy clean

all: $(KERNEL_ELF)

# Header dependencies written by -MMD, so editing a header rebuilds its users.
-include $(OBJS:.o=.d)

rust:
	$(CARGO) build --manifest-path src/kernel/Cargo.toml --release --target $(RUST_TARGET) $(if $(strip $(FEATURES)),--features "$(strip $(FEATURES))")

$(BUILD_DIR)/head.o: src/arch/riscv/head.S
	@mkdir -p $(BUILD_DIR)
	$(CC) $(ASFLAGS) -c $< -o $@

$(BUILD_DIR)/traps.o: src/arch/riscv/traps.S
	@mkdir -p $(BUILD_DIR)
	$(CC) $(ASFLAGS) -c $< -o $@

$(BUILD_DIR)/arch_hardware.o: src/arch/riscv/machine/hardware.c
	@mkdir -p $(BUILD_DIR)
	$(CC) $(CFLAGS) -c $< -o $@

$(BUILD_DIR)/plat_hardware.o: src/plat/$(PLAT)/machine/hardware.c
	@mkdir -p $(BUILD_DIR)
	$(CC) $(CFLAGS) -c $< -o $@

$(BUILD_DIR)/ping_pong.o: user/ping_pong.S
	@mkdir -p $(BUILD_DIR)
	$(CC) $(ASFLAGS) -c $< -o $@

$(BUILD_DIR)/ktest.o: user/ktest.S
	@mkdir -p $(BUILD_DIR)
	$(CC) $(ASFLAGS) -c $< -o $@

$(BUILD_DIR)/fault.o: user/fault.S
	@mkdir -p $(BUILD_DIR)
	$(CC) $(ASFLAGS) -c $< -o $@

# --gc-sections drops every input section nothing refers to. Without it the Rust compiler's
# math library (about 5,000 floating-point instructions, none of them ever called) stays in
# the image; scripts/check-image-code.sh checks that none are left.
$(KERNEL_ELF): rust $(OBJS) $(LDSCRIPT)
	$(LD) --gc-sections -T $(LDSCRIPT) $(OBJS) $(RUST_LIB) -o $@

run: $(KERNEL_ELF)
	$(QEMU) -machine virt -nographic -kernel $(KERNEL_ELF)

# Start QEMU halted, waiting for gdb on localhost:1234 (see docs/dev/debugging.md).
debug: $(KERNEL_ELF)
	$(QEMU) -machine virt -nographic -kernel $(KERNEL_ELF) -s -S

# Boot under QEMU for a few seconds and check the PING/PONG output.
smoke: $(KERNEL_ELF)
	NM=$(NM) READELF=$(READELF) scripts/check-image-layout.sh $(KERNEL_ELF)
	NM=$(NM) OBJDUMP=$(OBJDUMP) scripts/check-image-code.sh $(KERNEL_ELF)
	QEMU=$(QEMU) KERNEL=$(KERNEL_ELF) scripts/smoke-test.sh

# Boot many times on a 4-hart machine: the firmware starts the kernel on a different hart from
# boot to boot, and every boot has to work (see scripts/smp-boot-test.sh).
smp-boot: $(KERNEL_ELF)
	QEMU=$(QEMU) KERNEL=$(KERNEL_ELF) scripts/smp-boot-test.sh

# Boot on machines with 128 MiB up to 300 GiB of RAM, and on machines with unusual memory maps
# (several banks, reserved ranges, RAM out of Sv39's reach): the memory bookkeeping has to stay the
# same size and nothing may be dropped silently (see scripts/mem-scale-test.sh, ADR-0011).
mem-scale: $(KERNEL_ELF)
	QEMU=$(QEMU) KERNEL=$(KERNEL_ELF) scripts/mem-scale-test.sh

# In-kernel tests: user-mode programs check the ABI, fault handling and preemption on
# real (emulated) hardware; the kernel powers QEMU off with the verdict. The second script boots
# once per kernel-mode fault (W^X, stack guard, unmapped page 0 ...) and checks each trap.
ktest:
	$(MAKE) KTEST=1 ktest-run

ktest-run: $(KERNEL_ELF)
	NM=$(NM) READELF=$(READELF) scripts/check-image-layout.sh $(KERNEL_ELF)
	NM=$(NM) OBJDUMP=$(OBJDUMP) scripts/check-image-code.sh $(KERNEL_ELF)
	QEMU=$(QEMU) KERNEL=$(KERNEL_ELF) scripts/ktest.sh
	QEMU=$(QEMU) KERNEL=$(KERNEL_ELF) scripts/kfault-test.sh

# Unit tests of the Rust core, run on the host (not under QEMU), with and without
# the `ktest` feature (which adds one more system call).
test:
	$(CARGO) test --manifest-path src/kernel/Cargo.toml
	$(CARGO) test --manifest-path src/kernel/Cargo.toml --features ktest

license-check:
	scripts/check-spdx.sh

fmt-check:
	$(CARGO) fmt --manifest-path src/kernel/Cargo.toml --check

# Lints the library and its tests on the host. The crate has no target-specific
# Rust code, so this is equivalent to linting for RISC-V and needs no extra target.
clippy:
	$(CARGO) clippy --manifest-path src/kernel/Cargo.toml --all-targets -- -D warnings

clean:
	rm -rf build build-ktest
	$(CARGO) clean --manifest-path src/kernel/Cargo.toml
