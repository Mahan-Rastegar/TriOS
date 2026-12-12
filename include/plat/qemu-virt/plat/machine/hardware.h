/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef PLAT_QEMU_VIRT_MACHINE_HARDWARE_H
#define PLAT_QEMU_VIRT_MACHINE_HARDWARE_H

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
/* QEMU virt: PLIC context 0 is hart 0 M-mode, context 1 is hart 0 S-mode. */
#define PLIC_PRIORITY(irq)          ((volatile uint32_t *)(PLIC_BASE + 4ULL * (irq)))
#define PLIC_S_ENABLE_HART0         ((volatile uint32_t *)(PLIC_BASE + 0x2080ULL))
#define PLIC_S_THRESHOLD_HART0      ((volatile uint32_t *)(PLIC_BASE + 0x201000ULL))
#define PLIC_S_CLAIM_COMPLETE_HART0 ((volatile uint32_t *)(PLIC_BASE + 0x201004ULL))

#define TIMER_TICK_INTERVAL 1000000ULL  /* ~100ms on QEMU 10MHz timer */

/* QEMU's test finisher (sifive_test): lets the guest end the emulation with an exit status. */
#define TEST_FINISHER       ((volatile uint32_t *)0x100000ULL)
#define TEST_FINISHER_PASS  0x5555u
#define TEST_FINISHER_FAIL  0x3333u

/* Device register windows the kernel maps (and nothing else outside RAM). */
#include <arch/types.h>
extern const MmioRegion plat_mmio_regions[];
extern const uint32_t plat_mmio_region_count;

void plat_uart_putc(char c);
/* Power QEMU off: status 0 exits with 0, anything else exits with that status. */
void plat_poweroff(uint32_t status) __attribute__((noreturn));
/* Next received byte, or -1 if none is waiting. */
int plat_uart_getc(void);
/* Ask the UART for an interrupt on every received byte. */
void plat_uart_rx_irq_enable(void);

/* Route the UART interrupt to hart 0's S-mode context. */
void plat_plic_init(void);
uint32_t plat_plic_claim(void);
void plat_plic_complete(uint32_t irq_id);

#endif
