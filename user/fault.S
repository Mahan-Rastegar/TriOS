/* SPDX-License-Identifier: GPL-3.0-or-later */
/*
 * Demo thread that misbehaves on purpose: it prints "[BAD] " and then executes
 * an illegal instruction. The kernel must terminate this thread and nothing else
 * (task T1.2): PING and PONG keep running.
 */
#include <trios_abi.h>

.section .user.text, "ax"
.globl user_fault

user_fault:
    li      a7, SYS_PUTC
    li      a0, '['
    ecall
    li      a0, 'B'
    ecall
    li      a0, 'A'
    ecall
    li      a0, 'D'
    ecall
    li      a0, ']'
    ecall
    li      a0, ' '
    ecall

    .word   0x00000000          /* all-zero encoding: defined to be illegal */
1:  j       1b                  /* not reached */
