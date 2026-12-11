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

void plat_uart_putc(char c);
/* Next received byte, or -1 if none is waiting. */
int plat_uart_getc(void);
/* Ask the UART for an interrupt on every received byte. */
void plat_uart_rx_irq_enable(void);

/* Route the UART interrupt to hart 0's S-mode context. */
void plat_plic_init(void);
uint32_t plat_plic_claim(void);
void plat_plic_complete(uint32_t irq_id);

#endif
