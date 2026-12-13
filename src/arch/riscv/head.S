/* SPDX-License-Identifier: GPL-3.0-or-later */
.section .boot.text, "ax"
.globl _start

# Entered in S-mode by the firmware with a0 = the id of this hart and a1 = the device-tree pointer.
#
# Which hart the firmware starts here is the firmware's choice, and it is not always hart 0:
# OpenSBI on QEMU picks a different one on some boots, and on some boards hart 0 cannot run
# supervisor code at all. Other firmware may start several harts here at once. So no hart id is
# special: the first hart to increment boot_lottery is the boot hart and carries on to
# hal_main(hartid, dtb) with a0 and a1 as it received them, and every hart that arrives later
# parks (the kernel runs on one hart, see ADR-0005).
_start:
.option push
.option norelax
    # No relaxation: gp is not set yet, and boot_lottery is within reach of it.
    la      t0, boot_lottery
.option pop
    li      t1, 1
    amoadd.w t1, t1, (t0)
    bnez    t1, 3f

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
    # a0 (hart id) and a1 (device-tree pointer) are untouched above: only t0/t1/gp/sp were used.
    call    hal_main

3:  wfi
    j       3b

# Initialised data, not .bss: the boot hart clears .bss, and a hart that arrives meanwhile must
# not have its increment wiped (or wipe the winner's).
.section .data
.balign 4
boot_lottery:
    .word   0
