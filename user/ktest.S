/* SPDX-License-Identifier: GPL-3.0-or-later */
/*
 * User programs for the in-kernel test build (`make ktest`, KTEST=1).
 *
 * Thread 0  user_ktest_check   checks the system call ABI from real user mode
 * Thread 1  user_ktest_fault   executes an illegal instruction (must be killed)
 * Thread 2  user_ktest_spin    never yields: only the timer can take the CPU from it
 * Thread 3  user_ktest_exit    calls SYS_EXIT(7)
 * Thread 4  user_ktest_iso_a   stores 0xAAAA at the same user addresses as thread 5 ...
 * Thread 5  user_ktest_iso_b   ... stores 0xBBBB; each yields and checks its own value is intact
 * Thread 6  ..._fault_unmapped  loads from an unmapped user address     -> load page fault
 * Thread 7  ..._fault_kernel    loads from a kernel address (0x80200000) -> load page fault
 * Thread 8  ..._fault_wtext     stores to its own (read-execute) code    -> store page fault
 * Thread 9  ..._fault_exec      jumps into its (non-executable) data page -> instruction page fault
 *
 * The checker reports through SYS_KTEST_DONE (a test-build-only call): code 0 means
 * every check passed, any other value is the number of the failed check. The kernel
 * then also verifies which threads ended up dead (expected: 1, 3 and 4 to 9) before it
 * powers QEMU off with the verdict.
 */
#include <trios_abi.h>

.section .user.text, "ax"
.globl user_ktest_check
.globl user_ktest_fault
.globl user_ktest_spin
.globl user_ktest_exit
.globl user_ktest_iso_a
.globl user_ktest_iso_b
.globl user_ktest_fault_unmapped
.globl user_ktest_fault_kernel
.globl user_ktest_fault_wtext
.globl user_ktest_fault_exec

/* Report failure number \n and stop. */
.macro FAIL n
    li      a7, SYS_KTEST_DONE
    li      a0, \n
    ecall
    j       .
.endm

/* Expect a0 == error and a1 == value after a system call. */
.macro EXPECT_RESULT n, error, value
    li      t0, \error
    beq     a0, t0, 1f
    FAIL    \n
1:  li      t0, \value
    beq     a1, t0, 2f
    FAIL    \n
2:
.endm

/* Expect register \reg to hold \value (uses t0 as scratch; do not pass t0). */
.macro EXPECT_REG n, reg, value
    li      t0, \value
    beq     \reg, t0, 3f
    FAIL    \n
3:
.endm

user_ktest_check:
    /* 1-3: numbers that are not system calls fail with ERR_NOSYS and value 0 */
    li      a7, 999
    ecall
    EXPECT_RESULT 1, ERR_NOSYS, 0
    li      a7, 0
    ecall
    EXPECT_RESULT 2, ERR_NOSYS, 0
    li      a7, SYS_PERSONALITY_MIN
    ecall
    EXPECT_RESULT 3, ERR_NOSYS, 0

    /* 4: SYS_PUTC succeeds */
    li      a7, SYS_PUTC
    li      a0, 'K'
    ecall
    EXPECT_RESULT 4, ERR_OK, 0

    /* 5: SYS_GETTID returns this thread's id (0) */
    li      a7, SYS_GETTID
    ecall
    EXPECT_RESULT 5, ERR_OK, 0

    /* 6: every register except a0 and a1 survives a call, including a7 */
    li      s1, 0x1111
    li      s2, 0x2222
    li      t1, 0x3333
    li      t2, 0x4444
    li      a2, 0x5555
    li      a3, 0x6666
    li      a4, 0x7777
    li      a5, 0x8888
    li      a7, SYS_GETTID
    ecall
    EXPECT_REG 6, s1, 0x1111
    EXPECT_REG 6, s2, 0x2222
    EXPECT_REG 6, t1, 0x3333
    EXPECT_REG 6, t2, 0x4444
    EXPECT_REG 6, a2, 0x5555
    EXPECT_REG 6, a3, 0x6666
    EXPECT_REG 6, a4, 0x7777
    EXPECT_REG 6, a5, 0x8888
    EXPECT_REG 6, a7, SYS_GETTID

    /*
     * 7: yield six times. The faulting and exiting threads run and end; the spinning
     * thread keeps the CPU until the timer interrupt takes it away. If preemption were
     * broken this loop would never finish and the test would time out.
     */
    li      s4, 6
4:  li      a7, SYS_YIELD
    ecall
    EXPECT_RESULT 7, ERR_OK, 0
    addi    s4, s4, -1
    bnez    s4, 4b

    /* all checks passed */
    li      a7, SYS_KTEST_DONE
    li      a0, 0
    ecall
    j       .

user_ktest_fault:
    .word   0x00000000          /* illegal instruction */
    j       .

user_ktest_spin:
    j       .

user_ktest_exit:
    li      a7, SYS_EXIT
    li      a0, 7
    ecall
    j       .

/*
 * Address-space isolation. Both threads write a different value to the SAME virtual
 * addresses (the data page at 0x40100000 and the top of their stack), yield so the other
 * thread runs and writes its own value, and then check that theirs is still there.
 * Exit status 0 = isolated, 99 = a value changed under us. If both threads shared a
 * frame, the second writer would overwrite the first one's value and the check fails.
 */
.macro ISO_THREAD value
    li      s1, 0x40100000          /* USER_DATA */
    li      s2, \value
    addi    sp, sp, -16
    sd      s2, 0(s1)               /* data page */
    sd      s2, 0(sp)               /* stack page */
    li      s3, 3
1:  li      a7, SYS_YIELD
    ecall
    ld      t0, 0(s1)
    bne     t0, s2, 2f
    ld      t0, 0(sp)
    bne     t0, s2, 2f
    addi    s3, s3, -1
    bnez    s3, 1b
    li      a7, SYS_EXIT
    li      a0, 0
    ecall
    j       .
2:  li      a7, SYS_EXIT
    li      a0, 99
    ecall
    j       .
.endm

user_ktest_iso_a:
    ISO_THREAD 0xAAAA

user_ktest_iso_b:
    ISO_THREAD 0xBBBB

/* Memory protection: each of these must be killed by the kernel with the cause noted. */
user_ktest_fault_unmapped:
    li      t0, 0x40010000          /* inside the user window, but nothing is mapped */
    ld      t1, 0(t0)
    j       .

user_ktest_fault_kernel:
    li      t0, 0x80200000          /* kernel text: mapped, but not user-accessible */
    ld      t1, 0(t0)
    j       .

user_ktest_fault_wtext:
    li      t0, 0x40000000          /* USER_BASE: this thread's own code, read+execute only */
    sd      zero, 0(t0)
    j       .

user_ktest_fault_exec:
    li      t0, 0x40100000          /* USER_DATA: read+write, not executable */
    jr      t0
