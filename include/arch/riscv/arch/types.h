/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef ARCH_RISCV_TYPES_H
#define ARCH_RISCV_TYPES_H

#include <stdint.h>

typedef struct __attribute__((packed, aligned(16))) {
    uint64_t x[32];
    uint64_t sepc;
    uint64_t sstatus;
} TrapFrame;

typedef struct {
    uint64_t next_satp;
    uint64_t next_timer_cmp;
    uint32_t next_thread_idx;
    uint8_t  flush_tlb;
    uint8_t  ack_external_irq;
    uint32_t irq_enable_mask;  /* bit n: enable PLIC interrupt n (bound or acknowledged) */
    uint32_t irq_disable_mask; /* bit n: disable PLIC interrupt n (fired, waiting for its ack) */
} HalAction;

/* Value of HalAction.next_thread_idx / rust_kernel_init() when no thread can run. */
#define NO_THREAD 0xFFFFFFFFu

/* Memory setup: dtb is the firmware's device-tree pointer (may be 0); [kernel_start,
 * kernel_end) is the kernel image. Prints the memory map and initialises the frame
 * allocator. Must be called once, before rust_kernel_init(). */
void rust_mem_init(uint64_t dtb, uint64_t kernel_start, uint64_t kernel_end);
#ifdef KTEST
/* Test build only: the number after "kfault=" in the kernel command line, or 0. Must be called
 * while the MMU is still off, because the device-tree blob is not mapped afterwards. */
uint64_t rust_ktest_fault_case(uint64_t dtb);
#endif
/* Section boundaries of the kernel image, from linker.lds. Same layout as ImageLayout in
 * src/kernel/src/layout.rs. */
typedef struct {
    uint64_t text_start, text_end;
    uint64_t rodata_start, rodata_end;
    uint64_t data_start, data_end;
    uint64_t stack_guard_start, stack_guard_end;
    uint64_t stack_bottom, stack_top;
    uint64_t image_end;
} ImageLayout;

/* A device register window the kernel must be able to touch (MmioRegion in layout.rs). */
typedef struct {
    uint64_t base, len;
} MmioRegion;

/* Build the kernel page table; returns the satp value to activate it, or 0 on failure. */
uint64_t rust_paging_init(const ImageLayout *image, const MmioRegion *mmio, uint32_t mmio_count);
uint64_t rust_get_thread_satp(uint32_t thread_idx);
/* A user program (an ELF file) embedded in the kernel's read-only data. */
typedef struct {
    uint64_t start, end;   /* [start, end) */
} UserImage;
/* One thread to create: which image to load, its scheduling parameters, and where to start
 * (0 = the ELF entry point). priority 0..255, 255 highest; slice_ticks 0 means 1. */
typedef struct {
    uint32_t image;
    uint8_t  priority;
    uint8_t  slice_ticks;
    uint16_t reserved;
    uint64_t entry;
} ThreadSpec;
uint32_t rust_kernel_init(const UserImage *images, uint32_t nimages,
                          const ThreadSpec *specs, uint32_t nspecs);
/*
 * irq and irq_data describe a claimed external interrupt (0 if none): the HAL claims
 * the interrupt and, for the UART, reads the received byte (UINT64_MAX if none).
 */
HalAction rust_kernel_handle_trap(TrapFrame *current_frame, uint64_t scause, uint64_t stval,
                                  uint32_t irq, uint64_t irq_data);
TrapFrame *rust_get_thread_frame(uint32_t thread_idx);

#endif
