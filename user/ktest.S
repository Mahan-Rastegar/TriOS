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
 * Thread 10 ..._fault_below_stack stores below its stack page, as an overflow would -> store page fault
 * Thread 11 ..._fault_uart      stores to the UART (mapped for the kernel only)  -> store page fault
 * Thread 12 ..._fault_jump_kernel jumps to the kernel's first instruction        -> instruction page fault
 * Thread 13 ..._fault_noncanonical loads from 0x0000800000000000 (not an Sv39 address) -> load page fault
 * Thread 14 ..._fault_misaligned_amo does an amoadd.w on an odd address          -> address misaligned
 * Thread 15 ..._fault_csr       writes satp                                      -> illegal instruction
 * Thread 16 ..._fault_sret      executes sret                                    -> illegal instruction
 * Thread 17 ..._fault_ebreak    executes ebreak                                  -> breakpoint
 * Thread 18 ..._fault_fp        executes a floating-point instruction            -> illegal instruction
 *                               (sstatus.FS is off, HAL contract H17)
 *
 * Checks 79-105 (PROPOSED-4-H) write code into a frame through the root task's own boot
 * address-space capability at 0x40200000, unmap the writable view, and run a thread on that
 * frame read-execute in a new address space. That thread (20) never exits, so it is alive when
 * the test ends, like thread 0, the spinner (2) and child2 (19): survivors 0, 2, 19 and 20.
 *
 * The checker reports through SYS_KTEST_DONE (a test-build-only call): code 0 means
 * every check passed, any other value is the number of the failed check. The kernel
 * then also verifies which threads ended up dead (expected: 1, 3 and 4 to 18) before it
 * powers QEMU off with the verdict. scripts/ktest.sh checks why each of them died.
 *
 * user_ktest_fault_fp is the one place where a floating-point instruction is deliberate;
 * scripts/check-image-code.sh knows it by name.
 */
#include <trios_abi.h>

/* A system call with four arguments, and the error it must answer with (a1 is then 0). */
.macro CALL n, error, number, arg0, arg1=0, arg2=0, arg3=0
    li      a7, \number
    li      a0, \arg0
    li      a1, \arg1
    li      a2, \arg2
    li      a3, \arg3
    ecall
    EXPECT_RESULT \n, \error, 0
.endm

.text
/* The ELF needs an entry point; the kernel starts each test thread at its own symbol (see
 * user/ktest.entries), so this one only has to be valid code. */
.globl _start
.set _start, user_ktest_check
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
.globl user_ktest_fault_below_stack
.globl user_ktest_fault_uart
.globl user_ktest_fault_jump_kernel
.globl user_ktest_fault_noncanonical
.globl user_ktest_fault_misaligned_amo
.globl user_ktest_fault_csr
.globl user_ktest_fault_sret
.globl user_ktest_fault_ebreak
.globl user_ktest_fault_fp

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

    /*
     * 8-23: address spaces and mapping (ADR-0022) on the real page tables. This thread is the root
     * task: slot 1 is its largest untyped block, slots 6, 7 and 8 its three smallest (given up
     * here to make room), slot 14 is its own boot AddressSpace (ADR-0024) and slot 15 is the only
     * other free slot. Kinds: 2 frame, 8 page table, 9 address space.
     * Nothing runs in the space; a write the kernel's record does not allow stops the kernel.
     */
    li      a7, SYS_CAP_DELETE
    li      a0, 6
    ecall
    li      a7, SYS_CAP_DELETE
    li      a0, 7
    ecall
    li      a7, SYS_CAP_DELETE
    li      a0, 8
    ecall
    CALL 8,  ERR_OK,         SYS_UNTYPED_RETYPE, 1, 9, 12, 15      /* address space */
    CALL 9,  ERR_OK,         SYS_UNTYPED_RETYPE, 1, 8, 12, 7       /* level-1 table */
    CALL 10, ERR_OK,         SYS_PT_MAP,    7, 15, 0x40000000, 1
    CALL 11, ERR_OK,         SYS_UNTYPED_RETYPE, 1, 8, 12, 8       /* level-0 table */
    CALL 12, ERR_OK,         SYS_PT_MAP,    8, 15, 0x40000000, 0
    CALL 13, ERR_OK,         SYS_UNTYPED_RETYPE, 1, 2, 12, 6       /* frame */
    CALL 14, ERR_OK,         SYS_FRAME_MAP, 6, 15, 0x40003000, 3  /* read, write */
    CALL 15, ERR_MAPPED,     SYS_FRAME_MAP, 6, 15, 0x40003000, 1
    CALL 16, ERR_OK,         SYS_FRAME_UNMAP, 15, 0x40003000
    CALL 17, ERR_OK,         SYS_FRAME_MAP, 6, 15, 0x40003000, 1
    CALL 18, ERR_OK,         SYS_CAP_DELETE, 6                     /* takes the page with it */
    CALL 19, ERR_NOT_MAPPED, SYS_FRAME_UNMAP, 15, 0x40003000
    CALL 20, ERR_OK,         SYS_CAP_DELETE, 8                     /* takes the table with it */
    CALL 21, ERR_NOT_MAPPED, SYS_PT_UNMAP,  15, 0x40000000, 0
    CALL 22, ERR_OK,         SYS_PT_UNMAP,  15, 0x40000000, 1
    CALL 23, ERR_OK,         SYS_CAP_REVOKE, 1                     /* gives the memory back */

    /*
     * 24-35: threads from untyped memory (ADR-0023). Kind 3, size bits 10.
     * First a thread in this address space, which writes a word this thread then reads.
     */
    CALL 24, ERR_OK,          SYS_UNTYPED_RETYPE, 1, 3, 10, 15
    CALL 25, ERR_INVALID_ARG, SYS_THREAD_RESUME, 15               /* not configured */
    li      a7, SYS_THREAD_CONFIGURE
    li      a0, 15
    li      a1, -1                  /* this address space */
    lla     a2, user_ktest_child
    li      a3, 0
    ecall
    EXPECT_RESULT 26, ERR_OK, 0
    CALL 27, ERR_OK,          SYS_THREAD_RESUME, 15
    li      s5, 0x40100040          /* a word in this thread's data page */
    li      s6, 0x5A5A
    li      s4, 100
5:  li      a7, SYS_YIELD
    ecall
    ld      t0, 0(s5)
    beq     t0, s6, 6f
    addi    s4, s4, -1
    bnez    s4, 5b
    FAIL    28
6:
    /*
     * Then a thread in a new, empty address space. It faults on its first instruction, which
     * shows that the kernel runs on the new root table (its own entries are there) and that the
     * user part is empty. scripts/ktest.sh checks the fault.
     */
    CALL 29, ERR_OK,          SYS_UNTYPED_RETYPE, 1, 9, 12, 7
    CALL 30, ERR_OK,          SYS_UNTYPED_RETYPE, 1, 3, 10, 8
    CALL 31, ERR_OK,          SYS_THREAD_CONFIGURE, 8, 7, 0x40000000, 0
    CALL 32, ERR_OK,          SYS_THREAD_RESUME, 8
    li      s4, 6
7:  li      a7, SYS_YIELD
    ecall
    addi    s4, s4, -1
    bnez    s4, 7b
    CALL 33, ERR_OK,          SYS_CAP_REVOKE, 1                    /* both threads go */
    CALL 34, ERR_EMPTY_SLOT,  SYS_THREAD_RESUME, 15
    CALL 35, ERR_OK,          SYS_UNTYPED_RETYPE, 1, 3, 10, 15     /* and there is room again */
    CALL 36, ERR_OK,          SYS_CAP_REVOKE, 1

    /*
     * 37-78: ADR-0024. Slot 14 is this thread's own boot address space, so the boot ELF and stack
     * range 0x40000000-0x401fffff is reserved against link, map, unmap and unlink in it, while
     * 0x40200000 and above is free; a retyped space is not reserved at all. Then the boot
     * capability and every copy of it go away and the space, and this program, stay. Slots 6, 7,
     * 8 and 15 are free here (checks 8-36 left them so).
     *
     * Checks 79-105 are the end-to-end loader case (PROPOSED-4-H) and run between 72 and 73,
     * because 73 deletes the boot AddressSpace capability in slot 14 that they write through.
     * Their numbers are out of order on purpose: 73-78 keep the numbers and the expectations
     * they were written with.
     */
    li      s7, 0x40100000          /* the data page: no refused call may change it */
    ld      s8, 0(s7)
    CALL 37, ERR_OK,          SYS_UNTYPED_RETYPE, 1, 2, 12, 6   /* frame */
    CALL 38, ERR_OK,          SYS_UNTYPED_RETYPE, 1, 8, 12, 7   /* level-0 table */
    CALL 39, ERR_OK,          SYS_UNTYPED_RETYPE, 1, 8, 12, 8   /* level-1 table */

    /* map and unmap inside the reserved range: refused */
    CALL 40, ERR_INVALID_ARG, SYS_FRAME_MAP,  6, 14, 0x40100000, 3
    CALL 41, ERR_INVALID_ARG, SYS_FRAME_MAP,  6, 14, 0x40000000, 3
    CALL 42, ERR_INVALID_ARG, SYS_FRAME_UNMAP, 14, 0x40100000
    /* unlink inside the reserved range: refused, before anything is looked up */
    CALL 43, ERR_INVALID_ARG, SYS_PT_UNMAP,   14, 0x40100000, 0
    CALL 44, ERR_INVALID_ARG, SYS_PT_UNMAP,   14, 0x40000000, 1
    /*
     * Link inside the reserved range: refused. 0x40000000 is the only 2 MiB-aligned address in
     * it, so a level-0 link there can only be refused for being reserved, never for alignment.
     */
    CALL 45, ERR_INVALID_ARG, SYS_PT_MAP,     7, 14, 0x40000000, 0
    CALL 46, ERR_INVALID_ARG, SYS_PT_MAP,     8, 14, 0x40000000, 1
    /*
     * The kernel-created level-1 link has no page-table capability, so it cannot be unlinked at
     * any address: 0x40200000 is past the reserved range and still names that same link.
     */
    CALL 47, ERR_INVALID_ARG, SYS_PT_UNMAP,   14, 0x40200000, 1
    ld      t1, 0(s7)
    beq     t1, s8, 8f
    FAIL    48
8:

    /* Free from 0x40200000 up: link, map, use, unmap and unlink in the same space. */
    CALL 49, ERR_OK,          SYS_PT_MAP,     7, 14, 0x40200000, 0
    CALL 50, ERR_OK,          SYS_FRAME_MAP,  6, 14, 0x40200000, 3
    li      t1, 0x40200000
    li      t2, 0x5C5C
    sd      t2, 0(t1)
    ld      t3, 0(t1)
    EXPECT_REG 51, t3, 0x5C5C
    CALL 52, ERR_OK,          SYS_FRAME_UNMAP, 14, 0x40200000
    CALL 53, ERR_OK,          SYS_PT_UNMAP,   14, 0x40200000, 0

    /* The same range in a retyped address space: not reserved, it works normally. */
    CALL 54, ERR_OK,          SYS_UNTYPED_RETYPE, 1, 9, 12, 15  /* a new address space */
    CALL 55, ERR_OK,          SYS_PT_MAP,     8, 15, 0x40000000, 1
    CALL 56, ERR_OK,          SYS_PT_MAP,     7, 15, 0x40000000, 0
    CALL 57, ERR_OK,          SYS_FRAME_MAP,  6, 15, 0x40100000, 3
    CALL 58, ERR_OK,          SYS_FRAME_UNMAP, 15, 0x40100000
    CALL 59, ERR_OK,          SYS_PT_UNMAP,   15, 0x40000000, 0
    CALL 60, ERR_OK,          SYS_PT_UNMAP,   15, 0x40000000, 1
    CALL 61, ERR_OK,          SYS_CAP_DELETE, 15                 /* the space: nothing runs in it */

    /* Copies of the boot capability, here and in another thread's table: revoke takes them all. */
    CALL 62, ERR_OK,          SYS_CAP_COPY,   14, 15, 15
    CALL 63, ERR_OK,          SYS_CAP_GIVE,   11, 15, 1, 15      /* thread 2, slot 1 */
    CALL 64, ERR_OK,          SYS_CAP_REVOKE, 14
    CALL 65, ERR_EMPTY_SLOT,  SYS_CAP_INFO,   15                 /* the copy here is gone */
    CALL 66, ERR_OK,          SYS_CAP_GIVE,   11, 14, 1, 15      /* and so is the one there */
    CALL 67, ERR_OK,          SYS_CAP_REVOKE, 14

    /*
     * A live thread that runs in the boot space, then the last capability that names it goes.
     * The space and the kernel's level-1 table must stay in MapState, or this thread dies with it.
     */
    CALL 68, ERR_OK,          SYS_UNTYPED_RETYPE, 1, 3, 10, 15
    li      a7, SYS_THREAD_CONFIGURE
    li      a0, 15
    li      a1, 14                  /* this boot address space */
    lla     a2, user_ktest_child2
    li      a3, 0
    ecall
    EXPECT_RESULT 69, ERR_OK, 0
    li      s5, 0x40100048          /* the word the child keeps moving */
    sd      zero, 0(s5)
    CALL 70, ERR_OK,          SYS_THREAD_RESUME, 15
    li      s4, 100
9:  li      a7, SYS_YIELD
    ecall
    ld      t1, 0(s5)
    bnez    t1, 10f
    addi    s4, s4, -1
    bnez    s4, 9b
    FAIL    71
10:

    /* The boot capability, then none: root keeps running either way. */
    li      a7, SYS_CAP_INFO
    li      a0, 14
    ecall
    EXPECT_RESULT 72, ERR_OK, 777    /* AddressSpace, READ|WRITE (ADR-0024) */

    /*
     * 79-105: end-to-end loader (PROPOSED-4-H). Root writes code into a frame at 0x40200000
     * through its own boot AddressSpace capability, unmaps the writable view, runs fence.i and
     * runs a thread on that frame read-execute in a new address space. No frame is ever mapped
     * writable and executable at the same time: the code frame's writable view is gone (93)
     * before its read-execute one exists (94), and that read-execute view is gone (96) before
     * the code frame is next mapped read-execute, in the new space (101). Check 97 is a
     * different frame -- the word frame (slot 5) -- mapped writable at 0x40300000 in this
     * space, never executable. Checks 73-78 follow, unchanged and in their original order, so
     * no existing check number moves.
     */
    /* Give up the four untyped capabilities this task does not need, to make room in 16 slots. */
    CALL 79, ERR_OK,          SYS_CAP_DELETE, 2
    CALL 80, ERR_OK,          SYS_CAP_DELETE, 3
    CALL 81, ERR_OK,          SYS_CAP_DELETE, 4
    CALL 82, ERR_OK,          SYS_CAP_DELETE, 5
    /* The four objects the case needs, all retyped from the largest untyped block (slot 1). */
    CALL 83, ERR_OK,          SYS_UNTYPED_RETYPE, 1, 9, 12, 2   /* the new address space */
    CALL 84, ERR_OK,          SYS_UNTYPED_RETYPE, 1, 8, 12, 3   /* its level-0 table */
    CALL 85, ERR_OK,          SYS_UNTYPED_RETYPE, 1, 2, 12, 5   /* the frame the word goes in */
    CALL 86, ERR_OK,          SYS_UNTYPED_RETYPE, 1, 3, 10, 4   /* the thread that runs the code */
    /* Above the reserved range in this space: a level-0 table, then the frame read-write. */
    CALL 87, ERR_OK,          SYS_PT_MAP,     7, 14, 0x40200000, 0
    CALL 88, ERR_OK,          SYS_FRAME_MAP,  6, 14, 0x40200000, 3
    /* Copy the code the new thread will run out of this image and into that frame. */
    lla     t0, user_ktest_loader
    li      t1, 0x40200000
    lla     t2, user_ktest_loader_end
    sub     t2, t2, t0
    srli    t2, t2, 3                  /* both ends are 8-byte aligned, so this is whole words */
20: ld      t3, 0(t0)
    sd      t3, 0(t1)
    addi    t0, t0, 8
    addi    t1, t1, 8
    addi    t2, t2, -1
    bnez    t2, 20b
    /* 89: every word of the frame holds the bytes the image holds. */
    lla     t0, user_ktest_loader
    li      t1, 0x40200000
    lla     t2, user_ktest_loader_end
    sub     t2, t2, t0
    srli    t2, t2, 3                  /* whole words, as the copy loop counted them */
25: ld      t3, 0(t0)
    ld      t4, 0(t1)
    bne     t3, t4, 26f
    addi    t0, t0, 8
    addi    t1, t1, 8
    addi    t2, t2, -1
    bnez    t2, 25b
    j       21f
26: FAIL    89
21:
    /* Write and execute are never both set, and read is always needed (spec: access bits). */
    CALL 90, ERR_INVALID_ARG, SYS_FRAME_MAP,  6, 14, 0x40200000, 6
    CALL 91, ERR_INVALID_ARG, SYS_FRAME_MAP,  6, 14, 0x40200000, 7
    CALL 92, ERR_INVALID_ARG, SYS_FRAME_MAP,  6, 14, 0x40200000, 2
    /* 93: the writable view goes. 94 fails with ERR_MAPPED if it did not really go. */
    CALL 93, ERR_OK,          SYS_FRAME_UNMAP, 14, 0x40200000
    fence.i
    CALL 94, ERR_OK,          SYS_FRAME_MAP,  6, 14, 0x40200000, 5   /* read + execute */
    /* Run the routine from the copy: the answer proves the copied bytes are executable here. */
    lla     t1, user_ktest_loader
    lla     t2, user_ktest_loader_fn
    sub     t2, t2, t1
    li      t1, 0x40200000
    add     t1, t1, t2
    jalr    ra, t1, 0
    EXPECT_REG 95, a0, 0x4C4F4144
    CALL 96, ERR_OK,          SYS_FRAME_UNMAP, 14, 0x40200000
    /* The word the new thread writes, readable here through the same frame capability. */
    CALL 97, ERR_OK,          SYS_FRAME_MAP,  5, 14, 0x40300000, 3
    /* The new space has no level-1 table linked, so its level-0 table cannot be linked yet. */
    CALL 98, ERR_NO_TABLE,    SYS_PT_MAP,     3, 2, 0x40200000, 0
    CALL 99, ERR_OK,          SYS_PT_MAP,     8, 2, 0x40000000, 1   /* level 1 */
    CALL 100, ERR_OK,         SYS_PT_MAP,     3, 2, 0x40200000, 0   /* level 0 above it */
    CALL 101, ERR_OK,         SYS_FRAME_MAP,  6, 2, 0x40200000, 5   /* the code, read + execute */
    CALL 102, ERR_OK,         SYS_FRAME_MAP,  5, 2, 0x40300000, 3   /* the word, read + write */
    CALL 103, ERR_OK,         SYS_THREAD_CONFIGURE, 4, 2, 0x40200000, 0
    CALL 104, ERR_OK,         SYS_THREAD_RESUME, 4
    /* Wait for the word. The thread never exits, so it is still alive when the test ends. */
    li      s4, 200
22: li      a7, SYS_YIELD
    ecall
    li      t1, 0x40300000
    ld      t2, 0(t1)
    li      t3, 0x4F4B4F4B
    beq     t2, t3, 23f
    addi    s4, s4, -1
    bnez    s4, 22b
    FAIL    105
23:

    CALL 73, ERR_OK,          SYS_CAP_DELETE, 14
    CALL 74, ERR_EMPTY_SLOT,  SYS_CAP_INFO,   14
    ld      s6, 0(s5)               /* what the counter said before the collect */
    /* 106: the word frame's mapping at 0x40300000 is still live here, under the table 75
     * deletes. Slot 14 went at 73, so no map call can name this space any more: it is read. */
    li      t0, 0x40300000
    ld      t1, 0(t0)
    li      t2, 0x4F4B4F4B           /* the word the loader thread wrote */
    beq     t1, t2, 27f
    FAIL    106
27:
    /* 75: any capability delete runs MapState::collect. The 4-H case left table 7 linked and
     * carrying the mapping 106 just proved live, so this collect unlinks the table and drops
     * that mapping as well; checks 76-78 then show the boot space, its live thread and root's
     * own data all survived it. */
    CALL 75, ERR_OK,          SYS_CAP_DELETE, 7
    li      s4, 100
11: li      a7, SYS_YIELD
    ecall
    ld      t1, 0(s5)
    sub     t2, t1, s6
    li      t3, 3
    bge     t2, t3, 12f             /* the child is still running */
    addi    s4, s4, -1
    bnez    s4, 11b
    FAIL    76
12:

    /* Root, its registers and its data page are intact. */
    li      a7, SYS_GETTID
    ecall
    EXPECT_RESULT 77, ERR_OK, 0
    ld      t1, 0(s7)
    beq     t1, s8, 13f
    FAIL    78
13:

    /* all checks passed */
    li      a7, SYS_KTEST_DONE
    li      a0, 0
    ecall
    j       .

/* Started by the checker in its own address space. */
user_ktest_child:
    li      t0, 0x40100040
    li      t1, 0x5A5A
    sd      t1, 0(t0)
    li      a7, SYS_EXIT
    li      a0, 0
    ecall
    j       .

/*
 * Started by the checker in the checker's own boot address space (ADR-0024) and never exits: it
 * moves a word on every turn so the checker can tell that it is still running after the last
 * capability that names the boot space has been deleted.
 */
user_ktest_child2:
    li      t0, 0x40100048
    li      t1, 0x1000
    sd      t1, 0(t0)
1:  ld      t2, 0(t0)
    addi    t2, t2, 1
    sd      t2, 0(t0)
    li      a7, SYS_YIELD
    ecall
    j       1b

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

/*
 * More things a user program must not be able to do. Each is killed with the cause noted in
 * the header; scripts/ktest.sh checks the cause and the address.
 */
user_ktest_fault_below_stack:
    li      t0, 0x4010
    sub     sp, sp, t0              /* sp = 0x401fbff0: the unmapped guard page under the 4 stack pages */
    sd      zero, 0(sp)
    j       .

user_ktest_fault_uart:
    li      t0, 0x10000000          /* UART0: mapped for the kernel, not user-accessible */
    sb      zero, 0(t0)
    j       .

user_ktest_fault_jump_kernel:
    li      t0, 0x80200000          /* the kernel's first instruction */
    jr      t0

user_ktest_fault_noncanonical:
    li      t0, 1
    slli    t0, t0, 47              /* 0x0000800000000000: bit 47 set, bit 38 clear */
    ld      t1, 0(t0)
    j       .

user_ktest_fault_misaligned_amo:
    li      t0, 0x40100001          /* inside the data page, but odd */
    amoadd.w t1, zero, (t0)
    j       .

user_ktest_fault_csr:
    csrw    satp, zero
    j       .

user_ktest_fault_sret:
    sret
    j       .

user_ktest_fault_ebreak:
    ebreak
    j       .

user_ktest_fault_fp:
    fadd.d  ft0, ft0, ft0           /* sstatus.FS is off, so this must trap */
    j       .

/*
 * The end-to-end loader case (PROPOSED-4-H). Check 88 maps this frame read-write at 0x40200000
 * through root's own boot AddressSpace capability and copies the two routines below into it, so
 * the frame holds code that only that mapping could have put there. Check 94 maps the same frame
 * read-execute and the code at check 95 runs `user_ktest_loader_fn` as a function in root's own
 * space; checks 101 and 102 map the frame read-execute in a new address space and checks 103 and
 * 104 start a thread at `user_ktest_loader` in it.
 *
 * The thread prints a marker the checker greps for, writes a word the checker waits for, and then
 * never exits: the in-kernel test expects thread 20 to still be alive when it finishes
 * (KTEST_EXPECTED_DEAD_MASK), and it is the only thread that starts here.
 */
.balign 8
user_ktest_loader:
    li      a7, SYS_PUTC
    li      a0, 'L'
    ecall
    li      a0, 'O'
    ecall
    li      a0, 'A'
    ecall
    li      a0, 'D'
    ecall
    li      a0, 'E'
    ecall
    li      a0, 'R'
    ecall
    li      a0, ':'
    ecall
    li      a0, 'O'
    ecall
    li      a0, 'K'
    ecall
    li      a0, 10
    ecall
    li      t0, 0x40300000          /* the frame check 97 mapped read-write here */
    li      t1, 0x4F4B4F4B
    sd      t1, 0(t0)
24: li      a7, SYS_YIELD
    ecall
    j       24b

/* The same bytes, run as a function by the checker: the answer proves the copy is executable. */
.balign 8
user_ktest_loader_fn:
    li      a0, 0x4C4F4144
    ret

.balign 8
user_ktest_loader_end:

/*
 * The data page at USER_DATA (0x4010_0000, where user.ld places .data): the isolation and
 * several fault tests use it. One page, read-write, not executable.
 */
.section .data
.balign 4096
user_ktest_data:
    .space  4096
