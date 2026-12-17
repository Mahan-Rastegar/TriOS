/* SPDX-License-Identifier: GPL-3.0-or-later */
/*
 * Link script for every user program (Rust or assembly).
 *
 *   0x4000_0000  code           R X
 *                read-only data R
 *   0x4010_0000  data and bss   R W      (USER_DATA; at least one page, see aspace.rs)
 *
 * Three segments, each starting on its own page, so no page is both writable and executable.
 * The stack is not part of the image: the kernel maps it below 0x4020_0000.
 */
ENTRY(_start)

PHDRS {
    text   PT_LOAD FLAGS(5);   /* R X */
    rodata PT_LOAD FLAGS(4);   /* R   */
    data   PT_LOAD FLAGS(6);   /* R W */
}

SECTIONS {
    . = 0x40000000;
    .text : {
        *(.text._start)
        *(.text .text.*)
    } :text

    . = ALIGN(4096);
    .rodata : {
        *(.rodata .rodata.* .srodata .srodata.*)
    } :rodata

    . = 0x40100000;
    .data : {
        *(.data .data.* .sdata .sdata.*)
    } :data
    .bss : {
        *(.sbss .sbss.* .bss .bss.* COMMON)
        . = ALIGN(4096);
    } :data

    /DISCARD/ : {
        *(.eh_frame .eh_frame_hdr .comment)
    }
}
