CC          = riscv64-linux-gnu-gcc
LD          = riscv64-linux-gnu-ld
CARGO       = cargo
QEMU        = qemu-system-riscv64

RUST_TARGET = riscv64gc-unknown-none-elf
RUST_LIB    = src/kernel/target/$(RUST_TARGET)/release/libtrios_kernel.a

LDSCRIPT    = src/arch/riscv/linker.lds

# Platform: QEMU's "virt" machine (16550 UART, PLIC, CLINT via SBI).
# Spike could become a second platform later; it would live in plat/spike.
PLAT        = qemu-virt

CFLAGS      = -march=rv64gc -mabi=lp64d -mcmodel=medany \
              -ffreestanding -nostdlib -fno-builtin -fno-stack-protector -Wall -Wextra -O2 \
              -Iinclude/abi -Iinclude/arch/riscv -Iinclude/plat/$(PLAT)

ASFLAGS     = -march=rv64gc -mabi=lp64d -mcmodel=medany -Iinclude/abi

BUILD_DIR   = build
KERNEL_ELF  = $(BUILD_DIR)/kernel.elf

OBJS = \
	$(BUILD_DIR)/head.o \
	$(BUILD_DIR)/traps.o \
	$(BUILD_DIR)/arch_hardware.o \
	$(BUILD_DIR)/plat_hardware.o \
	$(BUILD_DIR)/ping_pong.o

.PHONY: all rust run smoke test fmt-check clippy clean

all: $(KERNEL_ELF)

rust:
	$(CARGO) build --manifest-path src/kernel/Cargo.toml --release --target $(RUST_TARGET)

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

$(KERNEL_ELF): rust $(OBJS) $(LDSCRIPT)
	$(LD) -T $(LDSCRIPT) $(OBJS) $(RUST_LIB) -o $@

run: $(KERNEL_ELF)
	$(QEMU) -machine virt -nographic -kernel $(KERNEL_ELF)

# Boot under QEMU for a few seconds and check the PING/PONG output.
smoke: $(KERNEL_ELF)
	QEMU=$(QEMU) KERNEL=$(KERNEL_ELF) scripts/smoke-test.sh

# Unit tests of the Rust core, run on the host (not under QEMU).
test:
	$(CARGO) test --manifest-path src/kernel/Cargo.toml

fmt-check:
	$(CARGO) fmt --manifest-path src/kernel/Cargo.toml --check

# Lints the library and its tests on the host. The crate has no target-specific
# Rust code, so this is equivalent to linting for RISC-V and needs no extra target.
clippy:
	$(CARGO) clippy --manifest-path src/kernel/Cargo.toml --all-targets -- -D warnings

clean:
	rm -rf $(BUILD_DIR)
	$(CARGO) clean --manifest-path src/kernel/Cargo.toml
