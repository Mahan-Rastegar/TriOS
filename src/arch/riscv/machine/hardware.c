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
extern void user_ktest_fault_below_stack(void);
extern void user_ktest_fault_uart(void);
extern void user_ktest_fault_jump_kernel(void);
extern void user_ktest_fault_noncanonical(void);
extern void user_ktest_fault_misaligned_amo(void);
extern void user_ktest_fault_csr(void);
extern void user_ktest_fault_sret(void);
extern void user_ktest_fault_ebreak(void);
extern void user_ktest_fault_fp(void);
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
    (uint64_t)user_ktest_fault_below_stack,
    (uint64_t)user_ktest_fault_uart,
    (uint64_t)user_ktest_fault_jump_kernel,
    (uint64_t)user_ktest_fault_noncanonical,
    (uint64_t)user_ktest_fault_misaligned_amo,
    (uint64_t)user_ktest_fault_csr,
    (uint64_t)user_ktest_fault_sret,
    (uint64_t)user_ktest_fault_ebreak,
    (uint64_t)user_ktest_fault_fp,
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

extern char _kernel_start[], _kernel_end[];
extern char _text_start[], _text_end[], _user_text_start[], _user_text_end[];
extern char _rodata_start[], _rodata_end[], _data_start[], _data_end[];
extern char _stack_guard_start[], _stack_guard_end[], _kernel_stack_bottom[], _kernel_stack_top[];

#ifdef KTEST
/*
 * Kernel-mode fault battery (test build only, run by scripts/kfault-test.sh).
 *
 * The kernel's own protections (W^X, the stack guard, the unmapped page 0, the unmapped firmware
 * and device ranges) are only worth anything if a bad access in the kernel really faults. A boot
 * with "kfault=N" on the kernel command line provokes fault number N of the table below, in
 * kernel mode with the kernel's page table active, and hal_kernel_fault checks that the trap
 * reports the right cause and the right address. The verdict goes to the serial console and to
 * QEMU's exit status. Addresses come from the linker symbols, so the table follows the layout.
 */
enum { KF_STORE, KF_LOAD, KF_EXEC, KF_OVERFLOW };

typedef struct {
    const char *name;
    int kind;
    uint64_t scause;    /* 0xf store page fault, 0xd load page fault, 0xc instruction page fault */
    uint64_t lo, hi;    /* stval must lie in [lo, hi) */
} KfaultCase;

#define KF_AT(a) (uint64_t)(a), (uint64_t)(a) + 1
#define KF_QEMU_RAM_END 0x88000000ULL   /* the end of RAM when scripts/kfault-test.sh runs QEMU's default 128 MiB */

static const KfaultCase kfault_cases[] = {
    { "store to kernel code (W^X)",            KF_STORE,    0xf, KF_AT(_text_start) },
    { "store to read-only data",               KF_STORE,    0xf, KF_AT(_rodata_start) },
    { "store to the user-code templates",      KF_STORE,    0xf, KF_AT(_user_text_start) },
    { "store to the first word of the stack guard", KF_STORE, 0xf, KF_AT(_stack_guard_start) },
    { "store to the last word of the stack guard",  KF_STORE, 0xf, KF_AT((uint64_t)_stack_guard_end - 8) },
    { "load from page 0",                      KF_LOAD,     0xd, KF_AT(0) },
    { "load from the firmware (start of RAM)", KF_LOAD,     0xd, KF_AT(0x80000000ULL) },
    { "load from the page below the kernel",   KF_LOAD,     0xd, KF_AT((uint64_t)_kernel_start - 4096) },
    { "load from the first address past RAM",  KF_LOAD,     0xd, KF_AT(KF_QEMU_RAM_END) },
    { "load from a device that is not mapped", KF_LOAD,     0xd, KF_AT(UART0_BASE + 0x1000) },
    { "load from a non-canonical address",     KF_LOAD,     0xd, KF_AT(0x0000800000000000ULL) },
    { "execute kernel data",                   KF_EXEC,     0xc, KF_AT(_data_start) },
    { "execute RAM above the kernel image",    KF_EXEC,     0xc, KF_AT(_kernel_end) },
    { "execute the kernel stack",              KF_EXEC,     0xc, KF_AT(_kernel_stack_bottom) },
    { "run off the end of the kernel stack",   KF_OVERFLOW, 0xf, (uint64_t)_stack_guard_start, (uint64_t)_stack_guard_end },
};
#define KFAULT_COUNT (sizeof(kfault_cases) / sizeof(kfault_cases[0]))

static uint64_t kfault_active;   /* 1-based number of the case being provoked, 0 = none */

static volatile uint64_t kfault_never;

/* Grows the stack by about 0.5 KiB a call until it runs into the guard page. */
static uint64_t __attribute__((noinline)) kfault_overflow(uint64_t depth) {
    volatile uint64_t pad[64];
    pad[0] = depth;
    if (kfault_never) {
        return pad[0];   /* never taken; keeps the compiler from seeing an endless recursion */
    }
    return kfault_overflow(depth + 1) + pad[0];
}

static void kfault_verdict(uint64_t scause, uint64_t sepc, uint64_t stval) __attribute__((noreturn));
static void kfault_verdict(uint64_t scause, uint64_t sepc, uint64_t stval) {
    const KfaultCase *c = &kfault_cases[kfault_active - 1];
    int ok = scause == c->scause && stval >= c->lo && stval < c->hi;
    if (c->kind == KF_EXEC && sepc != stval) {
        ok = 0;   /* an instruction fetch fault happens at the address that was jumped to */
    }
    hal_puts("KTEST KFAULT ");
    hal_puts(ok ? "PASS" : "FAIL");
    hal_puts(" case ");
    hal_putdec(kfault_active);
    hal_puts(" (");
    hal_puts(c->name);
    hal_puts(")\r\n");
    if (!ok) {
        hal_puts("  expected scause="); hal_puthex(c->scause);
        hal_puts(" stval in ");         hal_puthex(c->lo);
        hal_puts("..");                 hal_puthex(c->hi);
        hal_puts("\r\n");
    }
    plat_poweroff(ok ? 0 : 1);
}

/* Provoke case n (1-based). The fault arrives in hal_kernel_fault. */
static void kfault_run(uint64_t n) {
    if (n > KFAULT_COUNT) {
        hal_puts("KTEST KFAULT FAIL: there is no case ");
        hal_putdec(n);
        hal_puts(" (the battery has ");
        hal_putdec(KFAULT_COUNT);
        hal_puts(")\r\n");
        plat_poweroff(1);
    }
    const KfaultCase *c = &kfault_cases[n - 1];
    hal_puts("[ktest] kernel fault case ");
    hal_putdec(n);
    hal_puts(" of ");
    hal_putdec(KFAULT_COUNT);
    hal_puts(": ");
    hal_puts(c->name);
    hal_puts("\r\n");
    kfault_active = n;
    switch (c->kind) {
    case KF_STORE:
        asm volatile("sd zero, 0(%0)" :: "r"(c->lo) : "memory");
        break;
    case KF_LOAD: {
        uint64_t v;
        asm volatile("ld %0, 0(%1)" : "=r"(v) : "r"(c->lo) : "memory");
        break;
    }
    case KF_EXEC:
        asm volatile("jalr ra, 0(%0)" :: "r"(c->lo) : "ra", "memory");
        break;
    case KF_OVERFLOW:
        kfault_overflow(0);
        break;
    }
    /* Still here: the access did not fault. */
    hal_puts("KTEST KFAULT FAIL: case ");
    hal_putdec(n);
    hal_puts(" did not fault\r\n");
    plat_poweroff(1);
}
#endif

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
    if (kfault_active != 0) {
        kfault_verdict(scause, sepc, stval);
    }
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
#ifdef KTEST
    /* The device-tree blob is not mapped once paging is on, so read the command line now. */
    uint64_t kfault = rust_ktest_fault_case(dtb);
#endif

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

#ifdef KTEST
    if (kfault != 0) {
        kfault_run(kfault);   /* does not return */
    }
#endif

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
