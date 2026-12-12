/* SPDX-License-Identifier: GPL-3.0-or-later */
.section .boot.text, "ax"
.globl _start

_start:
    bnez    a0, 3f

    csrw    sie, zero
    csrw    sip, zero

    # sscratch == 0 means "the kernel itself is running" (see trap_entry). Do not
    # rely on what the firmware left there. Point stvec at trap_entry right away so
    # that a fault in the code below is reported instead of jumping to address 0.
    csrw    sscratch, zero
    la      t0, trap_entry
    csrw    stvec, t0

.option push
.option norelax
    la      gp, __global_pointer$
.option pop

    la      t0, _bss_start
    la      t1, _bss_end
1:  bgeu    t0, t1, 2f
    sd      zero, 0(t0)
    addi    t0, t0, 8
    j       1b

2:
    la      sp, _kernel_stack_top
    # OpenSBI passes the device-tree pointer in a1; hal_main(dtb) takes it in a0.
    # (a1 is untouched above: only t0/t1/gp/sp were used.)
    mv      a0, a1
    call    hal_main

3:  wfi
    j       3b
