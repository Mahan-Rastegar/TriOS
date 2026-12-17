/* SPDX-License-Identifier: GPL-3.0-or-later */
OUTPUT_ARCH("riscv")
ENTRY(_start)

/*
 * Every region the kernel page table maps with its own permissions starts and ends on a
 * 4 KiB boundary, and the symbols below say where (see docs/kernel/memory.md):
 *
 *   _text_start.._text_end              kernel code            R X
 *   _rodata_start.._rodata_end          read-only data         R   (includes the embedded user
 *                                       programs, .rodata.user_images)
 *   _data_start.._data_end              .data and .bss         R W
 *   _stack_guard_start.._stack_guard_end  never mapped: a stack overflow faults here
 *   _kernel_stack_bottom.._kernel_stack_top  64 KiB kernel stack  R W
 *
 * The Makefile links with --gc-sections, so input sections that nothing refers to are dropped.
 * KEEP marks the one that is used without being referred to by name: the boot code (the
 * entry point must stay first). The user programs are ELF files in .rodata.user_images; the
 * boot code refers to them by symbol, so they stay.
 */
SECTIONS {
    . = 0x80200000;
    _kernel_start = .;

    .text : {
        _text_start = .;
        KEEP(*(.boot.text))
        *(.text .text.*)
        . = ALIGN(4096);
        _text_end = .;
    }

    .rodata : ALIGN(4096) {
        _rodata_start = .;
        *(.rodata .rodata.* .srodata .srodata.*)
        *(.eh_frame)
        . = ALIGN(4096);
        _rodata_end = .;
    }

    .data : ALIGN(4096) {
        _data_start = .;
        /* gp points 2 KiB into the small-data area so gp-relative accesses reach it. */
        PROVIDE(__global_pointer$ = . + 0x800);
        *(.sdata .sdata.*)
        *(.data .data.*)
    }

    .bss : {
        . = ALIGN(8);
        _bss_start = .;
        *(.sbss .sbss.* .bss .bss.*)
        *(COMMON)
        . = ALIGN(8);
        _bss_end = .;
        . = ALIGN(4096);
        _data_end = .;
    }

    .stack (NOLOAD) : ALIGN(4096) {
        _stack_guard_start = .;
        . += 4096;                  /* guard page: left unmapped */
        _stack_guard_end = .;
        _kernel_stack_bottom = .;
        . += 65536;                 /* 64 KiB S-mode kernel stack */
        _kernel_stack_top = .;
    }

    . = ALIGN(4096);
    _kernel_end = .;
}
