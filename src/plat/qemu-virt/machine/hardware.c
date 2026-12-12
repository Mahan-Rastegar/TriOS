/* SPDX-License-Identifier: GPL-3.0-or-later */
#include <plat/machine/hardware.h>

/* Must cover every register the code in this file touches, and nothing more. */
const MmioRegion plat_mmio_regions[] = {
    {0x100000ULL, 0x1000},          /* sifive_test finisher */
    {PLIC_BASE, 0x202000},          /* priorities .. S-mode context 1 claim/complete */
    {UART0_BASE, 0x1000},           /* UART0 */
};
const uint32_t plat_mmio_region_count = sizeof(plat_mmio_regions) / sizeof(plat_mmio_regions[0]);

void plat_uart_putc(char c) {
    while ((*UART0_LSR & UART0_LSR_TX_EMPTY) == 0) {}
    *UART0_THR = (uint8_t)c;
}

int plat_uart_getc(void) {
    if ((*UART0_LSR & UART0_LSR_RX_READY) == 0) {
        return -1;
    }
    return *UART0_RBR;
}

void plat_uart_rx_irq_enable(void) {
    *UART0_IER = UART0_IER_RX;
}

void plat_plic_init(void) {
    *PLIC_PRIORITY(UART0_IRQ) = 1;                 /* any priority above the threshold */
    *PLIC_S_ENABLE_HART0 = 1u << UART0_IRQ;        /* UART0 only; irq 10 < 32 */
    *PLIC_S_THRESHOLD_HART0 = 0;                   /* deliver everything enabled */
    plat_uart_rx_irq_enable();
}

uint32_t plat_plic_claim(void) {
    return *PLIC_S_CLAIM_COMPLETE_HART0;
}

void plat_plic_complete(uint32_t irq_id) {
    *PLIC_S_CLAIM_COMPLETE_HART0 = irq_id;
}

void plat_poweroff(uint32_t status) {
    if (status == 0) {
        *TEST_FINISHER = TEST_FINISHER_PASS;
    } else {
        *TEST_FINISHER = (status << 16) | TEST_FINISHER_FAIL;
    }
    for (;;) {
        asm volatile("wfi");
    }
}
