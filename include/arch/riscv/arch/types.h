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
} HalAction;

/* Value of HalAction.next_thread_idx / rust_kernel_init() when no thread can run. */
#define NO_THREAD 0xFFFFFFFFu

uint32_t rust_kernel_init(const uint64_t *entries, uint32_t count);
/*
 * irq and irq_data describe a claimed external interrupt (0 if none): the HAL claims
 * the interrupt and, for the UART, reads the received byte (UINT64_MAX if none).
 */
HalAction rust_kernel_handle_trap(TrapFrame *current_frame, uint64_t scause, uint64_t stval,
                                  uint32_t irq, uint64_t irq_data);
TrapFrame *rust_get_thread_frame(uint32_t thread_idx);

#endif
