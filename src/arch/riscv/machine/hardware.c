/* SPDX-License-Identifier: GPL-3.0-or-later */
#include <arch/types.h>
#include <arch/machine/hardware.h>
#include <plat/machine/hardware.h>

_Static_assert(sizeof(TrapFrame) == 272, "TrapFrame size mismatch with traps.S");
_Static_assert(__builtin_offsetof(TrapFrame, sepc) == 256, "sepc offset mismatch");
_Static_assert(__builtin_offsetof(TrapFrame, sstatus) == 264, "sstatus offset mismatch");

extern void restore_user_context(TrapFrame *tf);
#ifdef KTEST
extern void user_ktest_check(void);
extern void user_ktest_fault(void);
extern void user_ktest_spin(void);
extern void user_ktest_exit(void);
extern void user_ktest_iso_a(void);
extern void user_ktest_iso_b(void);
extern void user_ktest_fault_unmapped(void);
extern void user_ktest_fault_kernel(void);
extern void user_ktest_fault_wtext(void);
extern void user_ktest_fault_exec(void);
#else
extern void user_ping(void);
extern void user_pong(void);
extern void user_fault(void);
#endif

#define SCAUSE_S_EXTERNAL ((1ULL << 63) | 9)

static const uint64_t user_entries[] = {
#ifdef KTEST
    (uint64_t)user_ktest_check,
    (uint64_t)user_ktest_fault,
    (uint64_t)user_ktest_spin,
    (uint64_t)user_ktest_exit,
    (uint64_t)user_ktest_iso_a,
    (uint64_t)user_ktest_iso_b,
    (uint64_t)user_ktest_fault_unmapped,
    (uint64_t)user_ktest_fault_kernel,
    (uint64_t)user_ktest_fault_wtext,
    (uint64_t)user_ktest_fault_exec,
#else
    (uint64_t)user_ping,
    (uint64_t)user_pong,
    (uint64_t)user_fault,
#endif
};

static void hal_puts(const char *s) {
    while (*s) {
        plat_uart_putc(*s++);
    }
}

static void hal_putdec(uint64_t v) {
    char digits[20];   /* UINT64_MAX has 20 digits */
    int n = 0;
    do {
        digits[n++] = (char)('0' + v % 10);
        v /= 10;
    } while (v != 0);
    while (n > 0) {
        plat_uart_putc(digits[--n]);
    }
}

static void hal_puthex(uint64_t v) {
    hal_puts("0x");
    for (int shift = 60; shift >= 0; shift -= 4) {
        plat_uart_putc("0123456789abcdef"[(v >> shift) & 0xf]);
    }
}

/*
 * A trap happened while the kernel itself was running (see traps.S). The kernel
 * must never trap, so this is a bug: report the registers and stop.
 */
void hal_kernel_fault(uint64_t scause, uint64_t sepc, uint64_t stval, uint64_t ra, uint64_t t0) {
    hal_puts("\r\n!KERNEL PANIC! trap in kernel mode\r\n");
    hal_puts("  scause="); hal_puthex(scause);
    hal_puts("\r\n  sepc=");  hal_puthex(sepc);
    hal_puts("\r\n  stval="); hal_puthex(stval);
    hal_puts("\r\n  ra=");    hal_puthex(ra);
    hal_puts("\r\n  t0=");    hal_puthex(t0);
    hal_puts("\r\n");
#ifdef KTEST
    hal_puts("KTEST FAIL: trap in kernel mode\r\n");
    plat_poweroff(1);
#endif
    for (;;) {
        asm volatile("wfi");
    }
}

/* Nothing left to run: say so and stop. Interrupts are off, so wfi never wakes. */
static void hal_halt(void) {
    hal_puts("\r\n[kernel] no runnable threads, halting\r\n");
#ifdef KTEST
    hal_puts("KTEST FAIL: no runnable threads before the checker finished\r\n");
    plat_poweroff(1);
#endif
    for (;;) {
        asm volatile("wfi");
    }
}

extern char _kernel_start[], _kernel_end[];
extern char _text_start[], _text_end[], _user_text_start[], _user_text_end[];
extern char _rodata_start[], _rodata_end[], _data_start[], _data_end[];
extern char _stack_guard_start[], _stack_guard_end[], _kernel_stack_bottom[], _kernel_stack_top[];

/*
 * hartid and dtb are the firmware's a0 and a1 at _start. hartid is whichever hart the firmware
 * started; it is not necessarily 0 (head.S makes sure only one hart gets here).
 */
void hal_main(uint64_t hartid, uint64_t dtb) {
    /* stvec and sscratch were already set up in head.S. */

    hal_puts("[kernel] boot hart ");
    hal_putdec(hartid);
    hal_puts("\r\n");

    rust_mem_init(dtb, (uint64_t)_kernel_start, (uint64_t)_kernel_end);

    const ImageLayout image = {
        (uint64_t)_text_start,        (uint64_t)_text_end,
        (uint64_t)_user_text_start,   (uint64_t)_user_text_end,
        (uint64_t)_rodata_start,      (uint64_t)_rodata_end,
        (uint64_t)_data_start,        (uint64_t)_data_end,
        (uint64_t)_stack_guard_start, (uint64_t)_stack_guard_end,
        (uint64_t)_kernel_stack_bottom, (uint64_t)_kernel_stack_top,
        (uint64_t)_kernel_end,
    };
    MmioRegion mmio[PLAT_MMIO_COUNT];
    plat_mmio_regions(hartid, mmio);
    uint64_t satp = rust_paging_init(&image, mmio, PLAT_MMIO_COUNT);
    if (satp == 0) {
        hal_halt();
    }
    setVSpaceRoot(satp);

    plat_plic_init(hartid);
    /* STIE (bit 5): timer, SEIE (bit 9): external interrupts. Both are only taken while in U-mode. */
    asm volatile("csrs sie, %0" :: "r"((1ULL << 5) | (1ULL << 9)));

    uint32_t first = rust_kernel_init(user_entries, sizeof(user_entries) / sizeof(user_entries[0]));
    if (first == NO_THREAD) {
        hal_halt();
    }

    sbi_set_timer(read_time() + TIMER_TICK_INTERVAL);

    /* Enter the first thread's address space (the kernel is mapped in it too). */
    uint64_t first_satp = rust_get_thread_satp(first);
    if (first_satp != 0) {
        setVSpaceRoot(first_satp);
    }
    restore_user_context(rust_get_thread_frame(first));
}

TrapFrame *hal_dispatch_trap(TrapFrame *current_frame, uint64_t scause, uint64_t stval) {
    uint32_t irq = 0;
    uint64_t irq_data = 0;
    if (scause == SCAUSE_S_EXTERNAL) {
        irq = plat_plic_claim();
        if (irq == UART0_IRQ) {
            int c = plat_uart_getc();
            irq_data = (c < 0) ? UINT64_MAX : (uint64_t)c;
        }
    }

    HalAction action = rust_kernel_handle_trap(current_frame, scause, stval, irq, irq_data);

    uint64_t cur_satp;
    asm volatile("csrr %0, satp" : "=r"(cur_satp));
    if (action.next_satp != 0 && action.next_satp != cur_satp) {
        setVSpaceRoot(action.next_satp);
    } else if (action.flush_tlb) {
        sfence_vma();
    }

    if (action.next_timer_cmp != 0) {
        sbi_set_timer(read_time() + action.next_timer_cmp);
    }

    if (action.ack_external_irq != 0) {
        plat_plic_complete(action.ack_external_irq);
    }

    if (action.next_thread_idx == NO_THREAD) {
        hal_halt();
    }

    return rust_get_thread_frame(action.next_thread_idx);
}
