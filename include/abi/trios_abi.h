/* SPDX-License-Identifier: GPL-3.0-or-later */
/*
 * TriOS system call ABI, shared by assembly, C and (through a test) Rust.
 * Normative description: docs/spec/syscall-abi.md.
 *
 * Only preprocessor definitions here, so that .S files can include it.
 */
#ifndef TRIOS_ABI_H
#define TRIOS_ABI_H

/* System call numbers (register a7). 0 is invalid on purpose. */
#define SYS_PUTC      1   /* a0 = byte to print                                  */
#define SYS_YIELD     2   /* give up the CPU                                     */
#define SYS_EXIT      3   /* a0 = exit status; does not return                   */
#define SYS_GETTID    4   /* returns the caller's thread id in a1                */
#define SYS_SLEEP     5   /* a0 = ticks; blocks that long (0 = yield)            */
#define SYS_CAP_COPY   6  /* a0 = source slot, a1 = empty destination slot, a2 = rights mask */
#define SYS_CAP_MINT   7  /* as COPY, and a3 = badge (not 0)                     */
#define SYS_CAP_DELETE 8  /* a0 = slot                                           */
#define SYS_CAP_REVOKE 9  /* a0 = slot; removes everything derived from it       */
#define SYS_CAP_INFO   10 /* a0 = slot; returns object type | rights << 8 (| size bits << 16 for untyped) in a1 */
#define SYS_UNTYPED_RETYPE 11 /* a0 = untyped slot, a1 = kind (1 untyped, 2 frame), a2 = size bits, a3 = empty slot */
#define SYS_SEND       12 /* a0 = endpoint slot, a1 = label, a2..a5 = words, a6 = slot of a capability to send (needs GRANT) or all ones; returns at once if a receiver waits, else blocks */
#define SYS_RECV       13 /* a0 = endpoint slot, a6 = empty slot for a capability or all ones; returns a1 = label, a2..a5 = words, a6 = badge */
#define SYS_CALL       14 /* like SYS_SEND, then waits for the reply (same result registers as SYS_RECV) */
#define SYS_REPLY      15 /* a1 = label, a2..a5 = words; answers the caller this thread is serving */
#define SYS_REPLY_RECV 16 /* SYS_REPLY, then SYS_RECV on endpoint slot a0 */
#define SYS_SIGNAL     17 /* a0 = notification slot (WRITE); sets the capability's badge bits (bit 0 if unbadged) */
#define SYS_WAIT       18 /* a0 = notification slot (READ); returns the bits in a1 and clears them, blocks while zero */
#define SYS_POLL       19 /* like SYS_WAIT, but returns 0 in a1 instead of blocking */
#define SYS_IRQ_BIND   20 /* a0 = irq slot (WRITE), a1 = notification slot (WRITE); the interrupt signals it */
#define SYS_IRQ_ACK    21 /* a0 = irq slot (WRITE); unmask the interrupt after handling it */
#define SYS_SET_FAULT_HANDLER 22 /* a0 = thread slot (WRITE), a1 = endpoint slot (WRITE) or all ones to remove */
#define SYS_IRQ_GET    23 /* a0 = IrqControl slot (WRITE), a1 = irq number, a2 = empty slot for the new Irq capability */
#define SYS_CAP_GIVE   24 /* a0 = Thread slot (GRANT), a1 = source slot, a2 = empty slot in that thread, a3 = rights to keep */
#define SYS_PT_MAP      25 /* a0 = PageTable slot, a1 = AddressSpace slot, a2 = address, a3 = level (1 or 0) */
#define SYS_FRAME_MAP   26 /* a0 = Frame slot, a1 = AddressSpace slot, a2 = address, a3 = rights (1 R, 2 W, 4 X) */
#define SYS_FRAME_UNMAP 27 /* a0 = AddressSpace slot, a1 = address of the page */
#define SYS_PT_UNMAP    28 /* a0 = AddressSpace slot, a1 = address, a2 = level (1 or 0) */
#define SYS_THREAD_CONFIGURE 29 /* thread, address space or all ones, pc, sp */
#define SYS_THREAD_RESUME    30 /* thread */

/* Fault messages: the handler receives label FAULT_USER_EXCEPTION, words scause, sepc, stval, 0,
 * and the badge of the endpoint capability it was set with. It answers with label 0 to resume the
 * thread (the faulting instruction runs again) or any other label to end it. */
#define FAULT_USER_EXCEPTION 1
#define FAULT_REPLY_RESUME   0

/* Test builds only (`make ktest`): the checker reports its verdict. a0 = 0 for pass,
 * otherwise the number of the failed check. Normal builds answer ERR_NOSYS. */
#define SYS_KTEST_DONE 63

/* 1..63: native TriOS calls. 64..: reserved for personality servers. */
#define SYS_NATIVE_MAX      63
#define SYS_PERSONALITY_MIN 64

/* Error codes returned in a0. 0 means success; anything else is a failure. */
#define ERR_OK            0
#define ERR_NOSYS         1   /* no such system call                             */
#define ERR_INVALID_ARG   2   /* an argument is out of range                     */
#define ERR_EMPTY_SLOT    3   /* the capability slot holds nothing               */
#define ERR_SLOT_IN_USE   4   /* the destination capability slot is taken        */
#define ERR_NO_MEMORY     5   /* the untyped object has too little room left     */
#define ERR_NO_RIGHT      6   /* the capability lacks the right the call needs   */
#define ERR_NO_REPLY      7   /* SYS_REPLY with no caller waiting for this thread */
#define ERR_IPC_CANCELED  8   /* the peer died or the endpoint was destroyed      */
#define ERR_NO_TRANSFER   9   /* the message arrived, the capability with it did not */
#define ERR_MAPPED        10  /* the address or the table is already in use       */
#define ERR_NOT_MAPPED    11  /* nothing is mapped there                          */
#define ERR_NO_TABLE      12  /* a page table on the way has not been linked      */

#endif
