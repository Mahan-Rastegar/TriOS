/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef PLAT_QEMU_VIRT_MACHINE_HARDWARE_H
#define PLAT_QEMU_VIRT_MACHINE_HARDWARE_H

#include <stdbool.h>
#include <stdint.h>

#define UART0_BASE          0x10000000ULL
#define UART0_THR           ((volatile uint8_t *)(UART0_BASE + 0x00))
#define UART0_LSR           ((volatile uint8_t *)(UART0_BASE + 0x05))
#define UART0_RBR           ((volatile uint8_t *)(UART0_BASE + 0x00))  /* receive buffer (read) */
#define UART0_IER           ((volatile uint8_t *)(UART0_BASE + 0x01))  /* interrupt enable */
#define UART0_LSR_TX_EMPTY  0x20
#define UART0_LSR_RX_READY  0x01
#define UART0_IER_RX        0x01   /* interrupt when a byte has been received */
#define UART0_IRQ           10     /* PLIC source number of UART0 on QEMU virt */

#define PLIC_BASE                   0x0C000000ULL
/*
 * QEMU virt gives every hart two PLIC contexts, machine mode first, so the supervisor-mode
 * context of hart h is 2h + 1. Each context has an enable block and a threshold and
 * claim/complete block (SiFive PLIC layout).
 */
#define PLIC_S_CONTEXT(hartid)      (2ULL * (hartid) + 1)
#define PLIC_PRIORITY(irq)          ((volatile uint32_t *)(PLIC_BASE + 4ULL * (irq)))
#define PLIC_ENABLE(ctx)            ((volatile uint32_t *)(PLIC_BASE + 0x2000ULL + 0x80ULL * (ctx)))
#define PLIC_THRESHOLD(ctx)         ((volatile uint32_t *)(PLIC_BASE + 0x200000ULL + 0x1000ULL * (ctx)))
#define PLIC_CLAIM_COMPLETE(ctx)    ((volatile uint32_t *)(PLIC_BASE + 0x200004ULL + 0x1000ULL * (ctx)))
/* From the PLIC base to the end of the page holding a context's claim/complete register. */
#define PLIC_WINDOW_LEN(ctx)        (0x200000ULL + 0x1000ULL * ((ctx) + 1))

#define TIMER_TICK_INTERVAL 1000000ULL  /* ~100ms on QEMU 10MHz timer */

/* QEMU's test finisher (sifive_test): lets the guest end the emulation with an exit status. */
#define TEST_FINISHER       ((volatile uint32_t *)0x100000ULL)
#define TEST_FINISHER_PASS  0x5555u
#define TEST_FINISHER_FAIL  0x3333u

/*
 * Device register windows the kernel maps (and nothing else outside RAM) when it runs on
 * hart `hartid`: the PLIC window reaches that hart's supervisor context and no further.
 */
#include <arch/types.h>
#define PLAT_MMIO_COUNT 3
void plat_mmio_regions(uint64_t hartid, MmioRegion out[PLAT_MMIO_COUNT]);

void plat_uart_putc(char c);
/* Power QEMU off: status 0 exits with 0, anything else exits with that status. */
void plat_poweroff(uint32_t status) __attribute__((noreturn));
/* Next received byte, or -1 if none is waiting. */
int plat_uart_getc(void);
/* Ask the UART for an interrupt on every received byte. */
void plat_uart_rx_irq_enable(void);

/*
 * Route the UART interrupt to the supervisor-mode context of hart `hartid`, the hart the kernel
 * runs on. plat_plic_claim and plat_plic_complete use the same context afterwards.
 */
void plat_plic_init(uint64_t hartid);
uint32_t plat_plic_claim(void);
void plat_plic_complete(uint32_t irq_id);
/* Enable or disable interrupt irq_id (1 to 31) for the kernel's hart. The UART stays enabled. */
void plat_plic_set_enabled(uint32_t irq_id, bool enabled);

#endif
