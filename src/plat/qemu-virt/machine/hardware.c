/* SPDX-License-Identifier: GPL-3.0-or-later */
#include <plat/machine/hardware.h>

/* Must cover every register the code in this file touches, and nothing more. */
void plat_mmio_regions(uint64_t hartid, MmioRegion out[PLAT_MMIO_COUNT]) {
    out[0] = (MmioRegion){0x100000ULL, 0x1000};                                /* sifive_test finisher */
    out[1] = (MmioRegion){PLIC_BASE, PLIC_WINDOW_LEN(PLIC_S_CONTEXT(hartid))}; /* priorities .. claim/complete */
    out[2] = (MmioRegion){UART0_BASE, 0x1000};                                 /* UART0 */
}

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

/* The supervisor-mode PLIC context of the hart the kernel runs on; set by plat_plic_init. */
static uint64_t plic_context;

void plat_plic_init(uint64_t hartid) {
    plic_context = PLIC_S_CONTEXT(hartid);
    *PLIC_PRIORITY(UART0_IRQ) = 1;                 /* any priority above the threshold */
    *PLIC_ENABLE(plic_context) = 1u << UART0_IRQ;  /* UART0 only; irq 10 < 32 */
    *PLIC_THRESHOLD(plic_context) = 0;             /* deliver everything enabled */
    plat_uart_rx_irq_enable();
}

uint32_t plat_plic_claim(void) {
    return *PLIC_CLAIM_COMPLETE(plic_context);
}

void plat_plic_complete(uint32_t irq_id) {
    *PLIC_CLAIM_COMPLETE(plic_context) = irq_id;
}

void plat_plic_set_enabled(uint32_t irq_id, bool enabled) {
    if (irq_id == 0 || irq_id > 31 || irq_id == UART0_IRQ) {
        return;
    }
    if (enabled) {
        *PLIC_PRIORITY(irq_id) = 1;
        *PLIC_ENABLE(plic_context) |= 1u << irq_id;
    } else {
        *PLIC_ENABLE(plic_context) &= ~(1u << irq_id);
    }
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
