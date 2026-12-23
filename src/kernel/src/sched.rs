// SPDX-License-Identifier: GPL-3.0-or-later
//! Thread table, scheduler and trap handling: the pure, hardware-free kernel core.
//!
//! Everything here is a deterministic function of the kernel state and the trap
//! that just happened. Hardware effects are described as data (`HalAction`) and
//! carried out by the C HAL. Keep it that way: this is the part that will be
//! translated to Lean (see ADR-0002 and ADR-0003).

use crate::aspace::{destroy_user_space, UserSpace};
use crate::caps::{frame_base, frame_object, Cap, CapError, CapSpace, ObjectType, Rights, CSLOTS};
use crate::frames::FrameAllocator;
use crate::ipc::{EndpointTable, ENDPOINT_BITS};
use crate::mapping::MapState;
use crate::notify::{IrqTable, NotificationTable, NOTIFICATION_BITS};
use crate::sv39::PhysMem;
use crate::threads::satp_root;
use crate::untyped::{RetypeError, UntypedObjects, UntypedTable};

#[repr(C, align(16))]
#[derive(Copy, Clone)]
pub struct TrapFrame {
    pub x: [u64; 32],
    pub sepc: u64,
    pub sstatus: u64,
}

impl TrapFrame {
    pub const fn new() -> Self {
        Self {
            x: [0; 32],
            sepc: 0,
            sstatus: 0,
        }
    }
}

impl Default for TrapFrame {
    fn default() -> Self {
        Self::new()
    }
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct HalAction {
    pub next_satp: u64,
    pub next_timer_cmp: u64,
    /// Index of the thread to run next, or `NO_THREAD` if nothing can run.
    pub next_thread_idx: u32,
    pub flush_tlb: u8,
    pub ack_external_irq: u8,
    /// Bit `n` set: enable interrupt `n` in the PLIC (a bound interrupt was bound or acknowledged).
    pub irq_enable_mask: u32,
    /// Bit `n` set: disable interrupt `n` in the PLIC (it fired and waits for its acknowledgement).
    pub irq_disable_mask: u32,
}

/// Something worth telling the outside world about. The core returns it as data;
/// the FFI layer decides how to print it (the core never touches the console).
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Event {
    None,
    /// Print this byte (`SYS_PUTC`).
    PutChar(u8),
    /// A byte arrived on the UART.
    UartInput(u8),
    /// The in-kernel test program finished (`ktest` builds only). `dead_mask` has
    /// bit `i` set when thread `i` is `Dead`.
    KtestDone {
        code: u64,
        dead_mask: u32,
    },
    /// Fill this physical memory with zeros: a frame has just been made from untyped memory, and
    /// whatever was in it before must not be readable (`SYS_UNTYPED_RETYPE`).
    ZeroMemory {
        base: u64,
        len: u64,
    },
    /// A new address space: zero its root table and copy the kernel's entries into it.
    InitSpace {
        root: u64,
    },
    /// Point an entry of `root`'s tables at the page table `table` (ADR-0022).
    LinkTable {
        root: u64,
        va: u64,
        level: u8,
        table: u64,
    },
    UnlinkTable {
        root: u64,
        va: u64,
        level: u8,
    },
    /// Write the entry for a page (`perm` as in `SYS_FRAME_MAP`).
    MapPage {
        root: u64,
        va: u64,
        pa: u64,
        size: u64,
        perm: u64,
    },
    UnmapPage {
        root: u64,
        va: u64,
    },
    /// A thread called `SYS_EXIT`.
    ThreadExited {
        tid: u32,
        status: u64,
    },
    /// A thread caused an exception in user mode and was terminated.
    ThreadKilled {
        tid: u32,
        scause: u64,
        sepc: u64,
        stval: u64,
    },
}

/// Human-readable name of a synchronous exception cause (RISC-V privileged spec, table of
/// `scause` values). Interrupts (top bit set) and reserved codes give "unknown".
pub fn exception_name(scause: u64) -> &'static str {
    match scause {
        0 => "instruction address misaligned",
        1 => "instruction access fault",
        2 => "illegal instruction",
        3 => "breakpoint",
        4 => "load address misaligned",
        5 => "load access fault",
        6 => "store address misaligned",
        7 => "store access fault",
        8 => "environment call from U-mode",
        12 => "instruction page fault",
        13 => "load page fault",
        15 => "store page fault",
        _ => "unknown",
    }
}

/// Size of the fixed thread table. The test build has more slots because `user/ktest.S` runs one
/// thread for every misbehaviour it checks.
pub const MAX_THREADS: usize = if cfg!(feature = "ktest") { 24 } else { 16 };

/// Value of `HalAction::next_thread_idx` when no thread is runnable.
pub const NO_THREAD: u32 = u32::MAX;

const SCAUSE_INTERRUPT_BIT: u64 = 1 << 63;
pub(crate) const SCAUSE_SUPERVISOR_TIMER: u64 = SCAUSE_INTERRUPT_BIT | 5;
pub(crate) const SCAUSE_SUPERVISOR_EXTERNAL: u64 = SCAUSE_INTERRUPT_BIT | 9;
pub(crate) const SCAUSE_ECALL_FROM_U: u64 = 8;

/// PLIC source number of the UART on QEMU `virt` (platform knowledge; it moves
/// to the console driver once drivers live in user space).
pub(crate) const UART_IRQ: u32 = 10;

pub(crate) const UMODE_INITIAL_SSTATUS: u64 = 1 << 5;

const TIMER_TICK_INTERVAL: u64 = 1_000_000;

/// Priority of a thread that was not given one. Priorities run from 0 (lowest, the idle level)
/// to 255 (highest), as in seL4; see ADR-0012.
pub const DEFAULT_PRIORITY: u8 = 0;
/// Timer ticks a thread may run before the next thread of its priority gets the CPU.
pub const DEFAULT_SLICE_TICKS: u8 = 1;
/// Number of scheduling domains (time partitions), numbered `0..NUM_DOMAINS`; see ADR-0012.
pub const NUM_DOMAINS: usize = 4;
/// Longest domain schedule: how many windows one round of the schedule may have.
pub const MAX_DOMAIN_WINDOWS: usize = 8;
/// Highest priority a thread may set, unless it was given less: its maximum controlled priority.
pub const DEFAULT_MCP: u8 = 255;

/// Why a scheduling change was refused.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum SchedError {
    /// The thread slot is unused, or out of range.
    NoThread,
    /// The caller's maximum controlled priority is below the value asked for.
    NotPermitted,
    /// A domain number or a window of the schedule is out of range.
    BadArgument,
}

/// One window of the static domain schedule: the domain that owns the CPU, and for how many ticks.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct DomainWindow {
    pub domain: u8,
    pub ticks: u8,
}

// System call numbers and error codes. `include/abi/trios_abi.h` is the shared
// definition; a unit test checks that these constants match it.
pub const SYS_PUTC: u64 = 1;
pub const SYS_YIELD: u64 = 2;
pub const SYS_EXIT: u64 = 3;
pub const SYS_GETTID: u64 = 4;
pub const SYS_SLEEP: u64 = 5;
pub const SYS_CAP_COPY: u64 = 6;
pub const SYS_CAP_MINT: u64 = 7;
pub const SYS_CAP_DELETE: u64 = 8;
pub const SYS_CAP_REVOKE: u64 = 9;
pub const SYS_CAP_INFO: u64 = 10;
pub const SYS_UNTYPED_RETYPE: u64 = 11;
pub const SYS_SEND: u64 = 12;
pub const SYS_RECV: u64 = 13;
pub const SYS_CALL: u64 = 14;
pub const SYS_REPLY: u64 = 15;
pub const SYS_REPLY_RECV: u64 = 16;
pub const SYS_SIGNAL: u64 = 17;
pub const SYS_WAIT: u64 = 18;
pub const SYS_POLL: u64 = 19;
pub const SYS_IRQ_BIND: u64 = 20;
pub const SYS_IRQ_ACK: u64 = 21;
pub const SYS_SET_FAULT_HANDLER: u64 = 22;
pub const SYS_IRQ_GET: u64 = 23;
pub const SYS_CAP_GIVE: u64 = 24;
pub const SYS_PT_MAP: u64 = 25;
pub const SYS_FRAME_MAP: u64 = 26;
pub const SYS_FRAME_UNMAP: u64 = 27;
pub const SYS_PT_UNMAP: u64 = 28;
pub const SYS_THREAD_CONFIGURE: u64 = 29;
pub const SYS_THREAD_RESUME: u64 = 30;
/// Only exists when built with the `ktest` feature; otherwise it is `ERR_NOSYS`.
pub const SYS_KTEST_DONE: u64 = 63;

pub const ERR_OK: u64 = 0;
pub const ERR_NOSYS: u64 = 1;
pub const ERR_INVALID_ARG: u64 = 2;
pub const ERR_EMPTY_SLOT: u64 = 3;
pub const ERR_SLOT_IN_USE: u64 = 4;
pub const ERR_NO_MEMORY: u64 = 5;
pub const ERR_NO_RIGHT: u64 = 6;
pub const ERR_NO_REPLY: u64 = 7;
pub const ERR_IPC_CANCELED: u64 = 8;
/// A message was delivered, but the capability that came with it was not (no usable slot in `a6`
/// on the receiving side, or the sender no longer held the capability).
pub const ERR_NO_TRANSFER: u64 = 9;
/// Label of the message a fault handler receives for an exception in user mode.
pub const FAULT_USER_EXCEPTION: u64 = 1;

/// Life cycle of a thread slot.
///
/// ```text
///   Inactive --init--> Runnable <--preempt/yield-- Running
///                         |  ^                       |
///                         |  +----- wake ------ Blocked
///                         +--- scheduled ----------->|
///                                                    +--> Dead
/// ```
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum ThreadState {
    /// Unused slot.
    Inactive,
    /// Ready to run, waiting for the CPU.
    Runnable,
    /// Executing now; at most one thread is in this state.
    Running,
    /// Waiting for an event; `Thread::block` says which (IPC and interrupts come in Phase 4).
    Blocked,
    /// Made by retyping and not yet started (ADR-0023).
    Stopped,
    /// Finished or killed; the slot is not reused while a capability names it.
    Dead,
}

/// What a `Blocked` thread is waiting for.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum BlockReason {
    /// Not blocked.
    None,
    /// `SYS_SLEEP`: until the tick counter reaches `Thread::wake_at`.
    Sleep,
    /// `SYS_SEND` to endpoint `n`, waiting for a receiver.
    Send(u8),
    /// `SYS_CALL` to endpoint `n`, waiting for a receiver (the reply comes after).
    Call(u8),
    /// `SYS_RECV` at endpoint `n`, waiting for a sender.
    Recv(u8),
    /// `SYS_WAIT` at notification `n`, while it has no bits set.
    Wait(u8),
    /// A call that has been received by thread `n`, waiting for its reply.
    Reply(u8),
}

/// What giving back one dead thread's address space did. `freed` is the number of frames
/// `destroy_user_space` reported returning; `returned` is how many the kernel frame pool
/// actually gained. They must both match the cost recorded when the space was built.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct ReapedSpace {
    pub tid: usize,
    pub freed: usize,
    pub returned: usize,
}

impl ReapedSpace {
    /// Whether the space gave back exactly the frames it took and every one reached the pool.
    pub fn matches_cost(self, expected: usize) -> bool {
        self.freed == expected && self.returned == self.freed
    }
}

#[derive(Copy, Clone)]
pub struct Thread {
    pub frame: TrapFrame,
    pub state: ThreadState,
    /// Status given to `SYS_EXIT`; meaningful only once the thread is `Dead` by exiting.
    pub exit_status: u64,
    /// Value for the `satp` register while this thread runs (its address space), or 0
    /// when the thread has none of its own and runs in whatever space is active.
    pub satp: u64,
    /// Scheduling priority, 0 (lowest) to 255 (highest). Fixed while the thread lives for now:
    /// changing it will need a capability (Phase 4).
    pub priority: u8,
    /// Maximum controlled priority (seL4's MCP): the highest priority this thread may give to
    /// any thread, itself included, through `set_priority_as`.
    pub mcp: u8,
    /// The scheduling domain (time partition) the thread belongs to. It only runs while the
    /// domain schedule has the CPU in its domain.
    pub domain: u8,
    /// Length of a time slice in timer ticks (at least 1) and the ticks left in the current one.
    pub slice: u8,
    pub slice_left: u8,
    /// Position in the ready queue of its priority: the smaller, the earlier it runs. Only
    /// meaningful while `Runnable`. See `KernelState::enqueue_tail`.
    pub queued: i64,
    /// Why the thread is `Blocked` (`BlockReason::None` in every other state).
    pub block: BlockReason,
    /// For `BlockReason::Sleep`: the value of `KernelState::ticks` at which the thread wakes.
    pub wake_at: u64,
    /// Arrival number at an endpoint: of two threads waiting there, the smaller goes first.
    pub ipc_seq: u64,
    /// The badge of the capability a blocked sender used, delivered with its message.
    pub ipc_badge: u64,
    /// The thread that is waiting for this one's `SYS_REPLY` (it called, and this thread received).
    pub reply_to: Option<u8>,
    /// Where to send this thread's faults: endpoint number and the badge to deliver (ADR-0019).
    pub fault: Option<(u8, u64)>,
    /// The thread has faulted and waits, blocked in a call, for its handler. Its own registers
    /// are kept as they were; the message the handler sees is in `fault_msg`.
    pub faulted: bool,
    /// Label and four words of the fault message.
    pub fault_msg: [u64; 5],
    /// For a thread made by retyping: the untyped memory that paid for it. `None` for the
    /// threads of the boot image.
    pub base: Option<u64>,
    /// The root of the `AddressSpace` object the thread runs in, if it runs in one. The thread
    /// ends when the space does.
    pub space_root: Option<u64>,
}

impl Thread {
    /// The thread exists and has not finished: it has a capability table that can be given things.
    pub fn is_live(&self) -> bool {
        !matches!(self.state, ThreadState::Inactive | ThreadState::Dead)
    }
}

impl Thread {
    pub const fn new() -> Self {
        Self {
            frame: TrapFrame::new(),
            state: ThreadState::Inactive,
            exit_status: 0,
            satp: 0,
            priority: DEFAULT_PRIORITY,
            mcp: DEFAULT_MCP,
            domain: 0,
            slice: DEFAULT_SLICE_TICKS,
            slice_left: DEFAULT_SLICE_TICKS,
            queued: 0,
            block: BlockReason::None,
            wake_at: 0,
            ipc_seq: 0,
            ipc_badge: 0,
            reply_to: None,
            fault: None,
            faulted: false,
            fault_msg: [0; 5],
            base: None,
            space_root: None,
        }
    }
}

impl Default for Thread {
    fn default() -> Self {
        Self::new()
    }
}

/// The error code and value that a capability system call returns (ADR-0014). All slot numbers
/// refer to the caller's own table.
#[allow(clippy::too_many_arguments)]
fn cap_call(
    caps: &mut CapSpace,
    untyped: &mut UntypedObjects,
    endpoints: &EndpointTable,
    notifications: &NotificationTable,
    thread_bases: &[Option<u64>; MAX_THREADS],
    me: usize,
    number: u64,
    a: [u64; 4],
) -> (u64, u64) {
    let slot = |v: u64| usize::try_from(v).ok().filter(|&s| s < CSLOTS);
    let code = cap_code;
    let Some(first) = slot(a[0]) else {
        return (ERR_INVALID_ARG, 0);
    };
    let result = match number {
        SYS_CAP_DELETE => caps.delete(me, first).map(|_| 0),
        SYS_CAP_REVOKE => {
            let held = caps.lookup(me, first);
            let r = caps.revoke(me, first).map(|_| 0);
            // When the last capability to anything carved from an untyped object is gone, the
            // object's memory is free to be handed out again.
            if let (Ok(c), Ok(_)) = (held, r) {
                if c.kind == ObjectType::Untyped
                    && !has_live_children(
                        caps,
                        untyped,
                        endpoints,
                        notifications,
                        thread_bases,
                        c.object,
                    )
                {
                    let range = usize::try_from(c.object)
                        .ok()
                        .and_then(|i| untyped.get(i).map(|r| (i, r)));
                    if let Some((idx, _)) = range {
                        untyped.reset(idx);
                    }
                }
            }
            r
        }
        SYS_CAP_INFO => caps.lookup(me, first).map(|c| {
            // Untyped capabilities also tell their size, as a power of two, in bits 16 and up.
            let size = match c.kind {
                ObjectType::Untyped => usize::try_from(c.object)
                    .ok()
                    .and_then(|i| untyped.get(i))
                    .map_or(0, |(_, bits)| u64::from(bits)),
                _ => 0,
            };
            u64::from(c.kind as u8) | (u64::from(c.rights.0) << 8) | (size << 16)
        }),
        _ => {
            let Some(second) = slot(a[1]) else {
                return (ERR_INVALID_ARG, 0);
            };
            // Bits above the rights field are not allowed, so that they can mean something later.
            let Ok(mask) = u8::try_from(a[2]).map(Rights) else {
                return (ERR_INVALID_ARG, 0);
            };
            if mask.0 & !Rights::ALL.0 != 0 {
                return (ERR_INVALID_ARG, 0);
            }
            if number == SYS_CAP_COPY {
                caps.copy((me, first), (me, second), mask).map(|_| 0)
            } else {
                caps.mint((me, first), (me, second), mask, a[3]).map(|_| 0)
            }
        }
    };
    match result {
        Ok(v) => (ERR_OK, v),
        Err(e) => (code(e), 0),
    }
}

/// Whether any capability names memory that was carved out of untyped object `idx` (a frame or a
/// smaller untyped object inside its range).
fn has_live_children(
    caps: &CapSpace,
    untyped: &UntypedObjects,
    endpoints: &EndpointTable,
    notifications: &NotificationTable,
    thread_bases: &[Option<u64>; MAX_THREADS],
    idx: u64,
) -> bool {
    let Some((lo, bits)) = usize::try_from(idx).ok().and_then(|i| untyped.get(i)) else {
        return false;
    };
    let hi = lo + (1u64 << bits);
    caps.any(|c| match c.kind {
        ObjectType::Frame => (lo..hi).contains(&frame_base(c.object)),
        ObjectType::PageTable | ObjectType::AddressSpace => (lo..hi).contains(&c.object),
        ObjectType::Thread => usize::try_from(c.object)
            .ok()
            .and_then(|i| thread_bases.get(i).copied().flatten())
            .is_some_and(|b| (lo..hi).contains(&b)),
        ObjectType::Endpoint => usize::try_from(c.object)
            .ok()
            .and_then(|i| endpoints.base(i))
            .is_some_and(|b| (lo..hi).contains(&b)),
        ObjectType::Notification => usize::try_from(c.object)
            .ok()
            .and_then(|i| notifications.base(i))
            .is_some_and(|b| (lo..hi).contains(&b)),
        ObjectType::Untyped => {
            c.object != idx
                && usize::try_from(c.object)
                    .ok()
                    .and_then(|i| untyped.get(i))
                    .is_some_and(|(b, n)| b >= lo && b + (1u64 << n) <= hi)
        }
        _ => false,
    })
}

/// `SYS_UNTYPED_RETYPE` (ADR-0015): `a0` = slot of an untyped capability with the `WRITE` right,
/// `a1` = kind of the new object (`Untyped` 1 or `Frame` 2), `a2` = its size as a power of two
/// (frames: 12 or 21), `a3` = an empty slot for the new capability. The new capability is a child
/// of the untyped one. A frame is returned with the range to fill with zeros.
fn retype_call(
    caps: &mut CapSpace,
    untyped: &mut UntypedObjects,
    endpoints: &mut EndpointTable,
    notifications: &mut NotificationTable,
    maps: &mut MapState,
    me: usize,
    a: [u64; 4],
) -> (u64, u64, Option<(u64, u64)>) {
    const BAD: (u64, u64, Option<(u64, u64)>) = (ERR_INVALID_ARG, 0, None);
    let slot = |v: u64| usize::try_from(v).ok().filter(|&s| s < CSLOTS);
    let (Some(src), Some(dst)) = (slot(a[0]), slot(a[3])) else {
        return BAD;
    };
    let Ok(bits) = u32::try_from(a[2]) else {
        return BAD;
    };
    let ut = match caps.lookup(me, src) {
        Ok(c) if c.kind == ObjectType::Untyped => c,
        Ok(_) => return BAD,
        Err(e) => return (cap_code(e), 0, None),
    };
    if ut.rights.and(Rights::WRITE) != Rights::WRITE {
        return (ERR_NO_RIGHT, 0, None);
    }
    if caps.lookup(me, dst).is_ok() {
        return (ERR_SLOT_IN_USE, 0, None);
    }
    let Ok(idx) = usize::try_from(ut.object) else {
        return BAD;
    };
    let fail = |e: RetypeError| match e {
        RetypeError::NoMemory => ERR_NO_MEMORY,
        RetypeError::NoObject | RetypeError::BadSize => ERR_INVALID_ARG,
    };
    let (new, zero) = match a[1] {
        2 => {
            if bits != 12 && bits != 21 {
                return BAD;
            }
            match untyped.alloc(idx, bits) {
                Ok(base) => (
                    Cap {
                        kind: ObjectType::Frame,
                        object: frame_object(base, bits),
                        rights: Rights(Rights::READ.0 | Rights::WRITE.0),
                        badge: 0,
                    },
                    Some((base, 1u64 << bits)),
                ),
                Err(e) => return (fail(e), 0, None),
            }
        }
        1 => match untyped.split(idx, bits) {
            Ok((child, _)) => (
                Cap {
                    kind: ObjectType::Untyped,
                    object: child as u64,
                    rights: Rights::ALL,
                    badge: 0,
                },
                None,
            ),
            Err(e) => return (fail(e), 0, None),
        },
        4 => {
            if bits != ENDPOINT_BITS {
                return BAD;
            }
            if !endpoints.has_free() {
                return (ERR_NO_MEMORY, 0, None);
            }
            match untyped.alloc_object(idx, bits) {
                Ok(base) => {
                    let ep = endpoints.create(base).unwrap_or(0);
                    (
                        Cap {
                            kind: ObjectType::Endpoint,
                            object: ep as u64,
                            rights: Rights::ALL,
                            badge: 0,
                        },
                        None,
                    )
                }
                Err(e) => return (fail(e), 0, None),
            }
        }
        5 => {
            if bits != NOTIFICATION_BITS {
                return BAD;
            }
            if !notifications.has_free() {
                return (ERR_NO_MEMORY, 0, None);
            }
            match untyped.alloc_object(idx, bits) {
                Ok(base) => {
                    let n = notifications.create(base).unwrap_or(0);
                    (
                        Cap {
                            kind: ObjectType::Notification,
                            object: n as u64,
                            rights: Rights::ALL,
                            badge: 0,
                        },
                        None,
                    )
                }
                Err(e) => return (fail(e), 0, None),
            }
        }
        8 | 9 => {
            if bits != 12 {
                return BAD;
            }
            let space = a[1] == 9;
            let free = if space {
                maps.has_free_space()
            } else {
                maps.has_free_table()
            };
            if !free {
                return (ERR_NO_MEMORY, 0, None);
            }
            match untyped.alloc(idx, bits) {
                Ok(base) => {
                    let kind = if space {
                        maps.add_space(base);
                        ObjectType::AddressSpace
                    } else {
                        maps.add_table(base);
                        ObjectType::PageTable
                    };
                    (
                        Cap {
                            kind,
                            object: base,
                            rights: Rights::ALL,
                            badge: 0,
                        },
                        Some((base, 1u64 << bits)),
                    )
                }
                Err(e) => return (fail(e), 0, None),
            }
        }
        _ => return BAD,
    };
    // The destination was checked to be empty and the source to be an untyped capability, so
    // this cannot fail; if it somehow did, the memory would stay unusable, never handed out twice.
    match caps.insert_child((me, src), (me, dst), new) {
        Ok(()) => (ERR_OK, 0, zero),
        Err(e) => (cap_code(e), 0, None),
    }
}

pub(crate) fn cap_code(e: CapError) -> u64 {
    match e {
        CapError::OutOfRange | CapError::BadBadge => ERR_INVALID_ARG,
        CapError::EmptySlot => ERR_EMPTY_SLOT,
        CapError::SlotInUse => ERR_SLOT_IN_USE,
    }
}

/// How to start one thread: where it begins, its initial stack pointer and address space.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct ThreadInit {
    pub entry: u64,
    /// Initial `sp`; 0 for a thread that has no stack.
    pub sp: u64,
    /// `satp` value of the thread's address space; 0 for none.
    pub satp: u64,
}

pub struct KernelState {
    pub threads: [Thread; MAX_THREADS],
    /// Index of the thread that is (or was last) running.
    pub current: usize,
    /// Next position at the back and at the front of the ready queues. A thread that becomes
    /// runnable gets `tail` (and `tail` grows); one that is preempted by a higher priority gets
    /// the front (`head` shrinks), so it resumes before its peers.
    tail: i64,
    head: i64,
    /// Timer ticks since boot (the kernel's clock; `SYS_SLEEP` counts in these).
    pub ticks: u64,
    /// The capability tables of all threads (ADR-0014).
    pub caps: CapSpace,
    /// The untyped memory objects and how much of each has been handed out (ADR-0015).
    pub untyped: UntypedObjects,
    /// The endpoints (ADR-0016) and the counter that orders arrivals at them.
    pub endpoints: EndpointTable,
    /// The notifications and the interrupts bound to them (ADR-0018).
    pub notifications: NotificationTable,
    pub irqs: IrqTable,
    /// Address spaces made from untyped memory and what is mapped in them (ADR-0022).
    pub maps: MapState,
    /// Interrupts to enable and to disable in the PLIC, handed to the HAL by the next trap return.
    pub(crate) irq_enable_mask: u32,
    pub(crate) irq_disable_mask: u32,
    pub ipc_clock: u64,
    /// The static domain schedule (ADR-0012): `windows[..window_count]` repeated forever. With
    /// one window (the default, domain 0) there is no partitioning and nothing changes.
    windows: [DomainWindow; MAX_DOMAIN_WINDOWS],
    window_count: usize,
    /// Index of the window in force, the domain that owns the CPU, and the ticks left in it.
    window: usize,
    pub domain: u8,
    domain_left: u8,
}

impl KernelState {
    pub const fn new() -> Self {
        Self {
            threads: [Thread::new(); MAX_THREADS],
            current: 0,
            tail: 0,
            head: 0,
            ticks: 0,
            caps: CapSpace::new(),
            untyped: UntypedObjects::new(),
            endpoints: EndpointTable::new(),
            notifications: NotificationTable::new(),
            maps: MapState::new(),
            irqs: IrqTable::new(),
            irq_enable_mask: 0,
            irq_disable_mask: 0,
            ipc_clock: 0,
            windows: [DomainWindow {
                domain: 0,
                ticks: 1,
            }; MAX_DOMAIN_WINDOWS],
            window_count: 1,
            window: 0,
            domain: 0,
            domain_left: 1,
        }
    }

    /// Install the static domain schedule: the windows run in order, forever, starting with the
    /// first. At least one window; every domain below `NUM_DOMAINS`; every window at least one tick.
    /// Done at boot (changing the schedule will need a capability, as in seL4).
    pub fn set_domain_schedule(&mut self, windows: &[DomainWindow]) -> Result<(), SchedError> {
        if windows.is_empty()
            || windows.len() > MAX_DOMAIN_WINDOWS
            || windows
                .iter()
                .any(|w| w.ticks == 0 || usize::from(w.domain) >= NUM_DOMAINS)
        {
            return Err(SchedError::BadArgument);
        }
        self.windows[..windows.len()].copy_from_slice(windows);
        self.window_count = windows.len();
        self.window = 0;
        self.domain = windows[0].domain;
        self.domain_left = windows[0].ticks;
        Ok(())
    }

    /// Record the untyped blocks from boot as objects `0..n`. Call after `init_threads` (which
    /// starts the state afresh). No thread is given a capability to them here: the root task gets
    /// them in T4.8, and until then only kernel code can do so (`caps.insert_root`).
    pub fn load_untyped(&mut self, table: &UntypedTable) -> usize {
        self.untyped.load(table)
    }

    /// Put an existing thread into a domain.
    pub fn set_domain(&mut self, tid: usize, domain: u8) -> Result<(), SchedError> {
        if usize::from(domain) >= NUM_DOMAINS {
            return Err(SchedError::BadArgument);
        }
        match self.threads.get_mut(tid) {
            Some(t) if t.state != ThreadState::Inactive => {
                t.domain = domain;
                Ok(())
            }
            _ => Err(SchedError::NoThread),
        }
    }

    /// The window of the domain schedule is over: the next window's domain gets the CPU.
    fn next_domain_window(&mut self) {
        self.window = (self.window + 1) % self.window_count;
        self.domain = self.windows[self.window].domain;
        self.domain_left = self.windows[self.window].ticks;
    }

    pub(crate) fn enqueue_tail(&mut self, i: usize) {
        self.threads[i].queued = self.tail;
        self.tail += 1;
    }

    fn enqueue_head(&mut self, i: usize) {
        self.head -= 1;
        self.threads[i].queued = self.head;
    }

    /// Advance the clock by one tick and make every sleeper whose time has come runnable, at the
    /// back of the queue of its priority (so threads that wake in the same tick run in index order).
    fn tick_clock(&mut self) {
        self.ticks += 1;
        for i in 0..MAX_THREADS {
            let t = &self.threads[i];
            if t.state == ThreadState::Blocked
                && t.block == BlockReason::Sleep
                && t.wake_at <= self.ticks
            {
                self.threads[i].state = ThreadState::Runnable;
                self.threads[i].block = BlockReason::None;
                self.enqueue_tail(i);
            }
        }
    }

    /// Set the priority of an existing thread. Returns `false` for an unused slot.
    pub fn set_priority(&mut self, tid: usize, priority: u8) -> bool {
        match self.threads.get_mut(tid) {
            Some(t) if t.state != ThreadState::Inactive => {
                t.priority = priority;
                true
            }
            _ => false,
        }
    }

    /// Set a thread's priority on behalf of thread `caller`, the way a system call will in
    /// Phase 4: allowed only up to the caller's maximum controlled priority (seL4's rule).
    pub fn set_priority_as(
        &mut self,
        caller: usize,
        tid: usize,
        priority: u8,
    ) -> Result<(), SchedError> {
        let mcp = match self.threads.get(caller) {
            Some(t) if t.state != ThreadState::Inactive => t.mcp,
            _ => return Err(SchedError::NoThread),
        };
        if priority > mcp {
            return Err(SchedError::NotPermitted);
        }
        if self.set_priority(tid, priority) {
            Ok(())
        } else {
            Err(SchedError::NoThread)
        }
    }

    /// Set the maximum controlled priority of a thread on behalf of `caller`; it cannot exceed
    /// the caller's own, so authority over priorities can only shrink down a chain of threads.
    pub fn set_mcp_as(&mut self, caller: usize, tid: usize, mcp: u8) -> Result<(), SchedError> {
        let own = match self.threads.get(caller) {
            Some(t) if t.state != ThreadState::Inactive => t.mcp,
            _ => return Err(SchedError::NoThread),
        };
        if mcp > own {
            return Err(SchedError::NotPermitted);
        }
        match self.threads.get_mut(tid) {
            Some(t) if t.state != ThreadState::Inactive => {
                t.mcp = mcp;
                Ok(())
            }
            _ => Err(SchedError::NoThread),
        }
    }

    /// Set the time slice of an existing thread, in timer ticks (0 is taken as 1).
    pub fn set_slice(&mut self, tid: usize, ticks: u8) -> bool {
        match self.threads.get_mut(tid) {
            Some(t) if t.state != ThreadState::Inactive => {
                t.slice = ticks.max(1);
                t.slice_left = t.slice;
                true
            }
            _ => false,
        }
    }

    /// Choose the thread to start first once priorities are set: the highest priority, and
    /// among equals the lowest index. Returns its index, or `NO_THREAD`.
    pub fn begin(&mut self) -> u32 {
        for i in 0..MAX_THREADS {
            if self.threads[i].state == ThreadState::Running {
                self.threads[i].state = ThreadState::Runnable;
            }
            if self.threads[i].state == ThreadState::Runnable {
                self.enqueue_tail(i);
            }
        }
        self.pick_and_run()
    }

    /// Create one runnable user thread per entry point (at most `MAX_THREADS`)
    /// and make the first one `Running`. Returns its index, or `NO_THREAD` if
    /// there are no entry points.
    pub fn init(&mut self, entries: &[u64]) -> u32 {
        let mut specs = [ThreadInit {
            entry: 0,
            sp: 0,
            satp: 0,
        }; MAX_THREADS];
        let n = entries.len().min(MAX_THREADS);
        for (spec, &entry) in specs.iter_mut().zip(entries) {
            spec.entry = entry;
        }
        self.init_threads(&specs[..n])
    }

    /// Like `init`, but each thread also gets a stack pointer and an address space.
    pub fn init_threads(&mut self, specs: &[ThreadInit]) -> u32 {
        *self = Self::new();
        for (slot, spec) in self.threads.iter_mut().zip(specs) {
            slot.frame.sepc = spec.entry;
            slot.frame.x[2] = spec.sp;
            slot.frame.sstatus = UMODE_INITIAL_SSTATUS;
            slot.satp = spec.satp;
            slot.state = ThreadState::Runnable;
        }
        // Every thread starts with one capability: to itself, in slot 0 (as seL4 does with its TCB
        // capability). The root task's other capabilities come with T4.8.
        for tid in 0..specs.len().min(MAX_THREADS) {
            let own = Cap {
                kind: ObjectType::Thread,
                object: tid as u64,
                rights: Rights::ALL,
                badge: 0,
            };
            let _ = self.caps.insert_root(tid, 0, own);
        }
        // Thread i is i-th in line; all have the default priority until `set_priority`.
        for i in 0..MAX_THREADS {
            if self.threads[i].state == ThreadState::Runnable {
                self.enqueue_tail(i);
            }
        }
        self.current = 0;
        self.pick_and_run()
    }

    /// The thread that should run next: the highest priority among the runnable threads, and
    /// among those the one that has waited longest (round-robin within a priority).
    fn pick_next(&self) -> Option<usize> {
        (0..MAX_THREADS)
            .filter(|&i| {
                self.threads[i].state == ThreadState::Runnable
                    && self.threads[i].domain == self.domain
            })
            .min_by_key(|&i| {
                (
                    core::cmp::Reverse(self.threads[i].priority),
                    self.threads[i].queued,
                )
            })
    }

    /// Whether some runnable thread has a higher priority than the running one.
    fn higher_priority_waiting(&self) -> bool {
        let me = self.threads[self.current].priority;
        self.threads
            .iter()
            .any(|t| t.state == ThreadState::Runnable && t.domain == self.domain && t.priority > me)
    }

    /// Run the best runnable thread, starting a fresh time slice for it.
    fn pick_and_run(&mut self) -> u32 {
        match self.pick_next() {
            Some(next) => {
                self.threads[next].state = ThreadState::Running;
                self.threads[next].slice_left = self.threads[next].slice;
                self.current = next;
                next as u32
            }
            None => NO_THREAD,
        }
    }

    /// Give the CPU to the next thread. The current thread, if it is still `Running`, becomes
    /// `Runnable` at the back of its priority's queue (its slice is over or it yielded), or at the
    /// front when `front` is set (a higher-priority thread took the CPU: it has not used up
    /// its turn). Returns the chosen index or `NO_THREAD`.
    fn schedule(&mut self, front: bool) -> u32 {
        let cur = self.current;
        if self.threads[cur].state == ThreadState::Running {
            self.threads[cur].state = ThreadState::Runnable;
            if front {
                self.enqueue_head(cur);
            } else {
                self.enqueue_tail(cur);
            }
        }
        self.pick_and_run()
    }

    /// Bit `i` is set when thread `i` is `Dead`.
    pub fn dead_mask(&self) -> u32 {
        self.threads
            .iter()
            .enumerate()
            .filter(|(_, t)| t.state == ThreadState::Dead)
            .fold(0, |mask, (i, _)| mask | (1 << i))
    }

    /// Hand out the address space of one dead thread whose space is no longer in use, as
    /// `(tid, satp)`, and forget it so that it is handed out only once (task T3.3). `None` when
    /// there is nothing to give back.
    ///
    /// A thread cannot free the page tables it is running on, so a dying thread's space is
    /// returned by a later trap, when another thread (or none) is running. The space of the
    /// current thread is never handed out, even if the thread is dead: its `satp` is the one
    /// still loaded in the hardware until the HAL switches to the next thread.
    pub fn take_dead_space(&mut self) -> Option<(usize, u64)> {
        let active = self.threads[self.current].satp;
        // Only boot threads own the space they run in; a thread made later may still run in it.
        let tid = (0..MAX_THREADS).find(|&i| {
            let t = &self.threads[i];
            t.state == ThreadState::Dead
                && t.base.is_none()
                && t.satp != 0
                && satp_root(t.satp) != satp_root(active)
                && !self
                    .threads
                    .iter()
                    .any(|o| o.is_live() && satp_root(o.satp) == satp_root(t.satp))
        })?;
        let satp = core::mem::take(&mut self.threads[tid].satp);
        Some((tid, satp))
    }

    /// Give back one dead thread's address space if one is ready (see `take_dead_space`).
    ///
    /// Before destroying the space, every capability naming it and every `MapState` record
    /// naming it are removed, so frames and page tables made from untyped memory stay with
    /// their capabilities and only the frames the kernel took to build the space return to
    /// the frame pool (ADR-0024). Returns `None` when no dead space can be given back yet.
    pub fn reap_dead_space<M: PhysMem>(
        &mut self,
        mem: &mut M,
        frames: &mut FrameAllocator,
    ) -> Option<ReapedSpace> {
        let (tid, satp) = self.take_dead_space()?;
        let space = UserSpace::from_satp(satp);
        // Remove capabilities and records first: `destroy_user_space` walks the page tables
        // and returns every frame it finds that came from the kernel frame pool.
        self.purge_boot_space(space.root);
        let free_before = frames.free_count();
        let freed = destroy_user_space(mem, frames, space);
        let returned = frames.free_count() - free_before;
        Some(ReapedSpace {
            tid,
            freed,
            returned,
        })
    }

    /// Mark the current thread `Dead`. The caller must reschedule afterwards.
    pub fn kill_current(&mut self) {
        self.threads[self.current].state = ThreadState::Dead;
        self.release_thread(self.current);
    }

    /// The scheduler invariant, checked in tests (and in the in-kernel test build).
    ///
    /// 1. At most one thread is `Running`, and if one is, it is `current`.
    /// 2. The scheduler is work-conserving: if any thread is `Runnable`, one is `Running`.
    /// 3. Strict priority: no `Runnable` thread of the current domain has a higher priority than
    ///    the `Running` one.
    /// 5. IPC bookkeeping is consistent (`ipc_invariant_holds`).
    /// 6. Notification waiters and interrupt bindings are consistent (`notify_invariant_holds`).
    /// 4. Domains: only a thread of the domain that owns the CPU runs, and work conservation
    ///    holds inside that domain (a domain with nothing to run idles for its window).
    pub fn invariant_holds(&self) -> bool {
        let running = self
            .threads
            .iter()
            .filter(|t| t.state == ThreadState::Running)
            .count();
        let any_runnable = self
            .threads
            .iter()
            .any(|t| t.state == ThreadState::Runnable && t.domain == self.domain);
        self.current < MAX_THREADS
            && running <= 1
            && (running == 0
                || (self.threads[self.current].state == ThreadState::Running
                    && self.threads[self.current].domain == self.domain))
            && (!any_runnable || running == 1)
            // 3. Strict priority: nothing runnable outranks the running thread.
            && (running == 0 || !self.higher_priority_waiting())
            // 5. IPC: a thread waits for a reply from `s` exactly when `s` is to give one to it,
            //    and a thread waits at an endpoint only if the endpoint exists.
            && self.ipc_invariant_holds()
            && self.notify_invariant_holds()
            && self.maps.invariant_holds()
            && self.maps.backed_by(&self.caps)
            // Threads made by retyping exist only while a capability names them.
            && self.threads.iter().enumerate().all(|(i, t)| {
                t.base.is_none()
                    || self
                        .caps
                        .any(|c| c.kind == ObjectType::Thread && c.object == i as u64)
            })
    }

    /// Execute the system call that the current thread just made.
    ///
    /// Returns the event to report and whether the CPU should be given up.
    /// ABI: number in a7, argument in a0; result `a0 = error code`, `a1 = value`.
    /// Every other register is left untouched.
    fn syscall(&mut self) -> (Event, bool) {
        let tid = self.current as u64;
        let thread_bases: [Option<u64>; MAX_THREADS] =
            core::array::from_fn(|i| self.threads[i].base);
        let thread = &mut self.threads[self.current];
        // Resume after the `ecall` instruction.
        thread.frame.sepc = thread.frame.sepc.wrapping_add(4);

        let number = thread.frame.x[17];
        let arg0 = thread.frame.x[10];
        if number == SYS_IRQ_GET {
            return self.irq_get_syscall();
        }
        if number == SYS_CAP_GIVE {
            return self.give_syscall();
        }
        if number == SYS_UNTYPED_RETYPE && thread.frame.x[11] == ObjectType::Thread as u64 {
            return self.retype_thread_syscall();
        }
        if number == SYS_THREAD_CONFIGURE || number == SYS_THREAD_RESUME {
            return self.thread_syscall(number == SYS_THREAD_CONFIGURE);
        }
        if (SYS_PT_MAP..=SYS_PT_UNMAP).contains(&number) {
            return self.map_syscall(number);
        }
        if number == SYS_SET_FAULT_HANDLER {
            return self.fault_syscall();
        }
        if (SYS_SEND..=SYS_REPLY_RECV).contains(&number) {
            return self.ipc_syscall(number);
        }
        if (SYS_SIGNAL..=SYS_IRQ_ACK).contains(&number) {
            return self.notify_syscall(number);
        }

        let mut event = Event::None;
        let mut yield_cpu = false;
        let (error, value) = match number {
            SYS_PUTC => {
                event = Event::PutChar((arg0 & 0xFF) as u8);
                (ERR_OK, 0)
            }
            SYS_YIELD => {
                yield_cpu = true;
                (ERR_OK, 0)
            }
            SYS_EXIT => {
                thread.exit_status = arg0;
                thread.state = ThreadState::Dead;
                event = Event::ThreadExited {
                    tid: tid as u32,
                    status: arg0,
                };
                (ERR_OK, 0)
            }
            SYS_GETTID => (ERR_OK, tid),
            SYS_SLEEP => {
                // Sleeping for 0 ticks is a yield. Otherwise the thread blocks until `arg0`
                // ticks from now have passed (it wakes at the tick that completes them).
                if arg0 == 0 {
                    yield_cpu = true;
                } else {
                    thread.state = ThreadState::Blocked;
                    thread.block = BlockReason::Sleep;
                    thread.wake_at = self.ticks.saturating_add(arg0);
                }
                (ERR_OK, 0)
            }
            SYS_CAP_COPY | SYS_CAP_MINT | SYS_CAP_DELETE | SYS_CAP_REVOKE | SYS_CAP_INFO => {
                let me = self.current;
                let x = &thread.frame.x;
                cap_call(
                    &mut self.caps,
                    &mut self.untyped,
                    &self.endpoints,
                    &self.notifications,
                    &thread_bases,
                    me,
                    number,
                    [x[10], x[11], x[12], x[13]],
                )
            }
            SYS_UNTYPED_RETYPE => {
                let me = self.current;
                let x = &thread.frame.x;
                let (e, v, zero) = retype_call(
                    &mut self.caps,
                    &mut self.untyped,
                    &mut self.endpoints,
                    &mut self.notifications,
                    &mut self.maps,
                    me,
                    [x[10], x[11], x[12], x[13]],
                );
                if let Some((base, len)) = zero {
                    event = if x[11] == 9 {
                        Event::InitSpace { root: base }
                    } else {
                        Event::ZeroMemory { base, len }
                    };
                }
                (e, v)
            }
            SYS_KTEST_DONE if cfg!(feature = "ktest") => {
                event = Event::KtestDone {
                    code: arg0,
                    dead_mask: 0, // filled in below, once `thread` is no longer borrowed
                };
                (ERR_OK, 0)
            }
            _ => (ERR_NOSYS, 0),
        };
        thread.frame.x[10] = error;
        thread.frame.x[11] = value;
        if thread.state == ThreadState::Dead {
            // A dead thread holds no capabilities; what was derived from them stays valid.
            self.release_thread(self.current);
        }
        if matches!(number, SYS_CAP_DELETE | SYS_CAP_REVOKE) {
            self.collect_endpoints();
        }
        if let Event::KtestDone { code, .. } = event {
            event = Event::KtestDone {
                code,
                dead_mask: self.dead_mask(),
            };
        }
        (event, yield_cpu)
    }

    /// A synchronous exception in user mode other than a system call: the
    /// thread is terminated, everything else carries on.
    fn kill_faulting_thread(&mut self, scause: u64, stval: u64) -> Event {
        let tid = self.current as u32;
        let sepc = self.threads[self.current].frame.sepc;
        // A thread with a fault handler is not killed: it waits while the handler looks at it.
        if self.deliver_fault(scause, sepc, stval) {
            return Event::None;
        }
        self.kill_current();
        Event::ThreadKilled {
            tid,
            scause,
            sepc,
            stval,
        }
    }

    /// Handle one trap from user mode and decide who runs next.
    ///
    /// Traps taken in kernel mode never get here (see `traps.S`).
    pub fn handle_trap(&mut self, scause: u64, stval: u64) -> (HalAction, Event) {
        self.handle_trap_with_irq(scause, stval, 0, 0)
    }

    /// Like `handle_trap`, for a trap that may be an external interrupt.
    ///
    /// `irq` is the interrupt number the HAL claimed from the PLIC (0 if none) and
    /// `irq_data` the byte it read from the UART (`u64::MAX` if there was none).
    pub fn handle_trap_with_irq(
        &mut self,
        scause: u64,
        stval: u64,
        irq: u32,
        irq_data: u64,
    ) -> (HalAction, Event) {
        let mut next_timer_cmp: u64 = 0;
        let mut ack_external_irq: u8 = 0;

        let (event, switch) = if scause == SCAUSE_ECALL_FROM_U {
            self.syscall()
        } else if scause == SCAUSE_SUPERVISOR_TIMER {
            next_timer_cmp = TIMER_TICK_INTERVAL;
            self.tick_clock();
            // One tick of the running thread's slice is used up; when the slice is over the
            // thread goes to the back of its queue.
            let t = &mut self.threads[self.current];
            t.slice_left = t.slice_left.saturating_sub(1);
            let slice_over = t.slice_left == 0;
            // One tick of the domain window is used up too (only when there is a schedule).
            let mut window_over = false;
            if self.window_count > 1 {
                self.domain_left -= 1;
                if self.domain_left == 0 {
                    self.next_domain_window();
                    window_over = true;
                }
            }
            if window_over {
                // The running thread, if any, belongs to the old domain. It resumes first when its
                // domain comes round again, unless its slice ended on this very tick (then it
                // has had its turn and goes behind its peers).
                let cur = self.current;
                if self.threads[cur].state == ThreadState::Running {
                    self.threads[cur].state = ThreadState::Runnable;
                    if slice_over {
                        self.enqueue_tail(cur);
                    } else {
                        self.enqueue_head(cur);
                    }
                }
            }
            (Event::None, slice_over || window_over)
        } else if scause == SCAUSE_SUPERVISOR_EXTERNAL {
            // Complete every claimed interrupt, even unknown ones, or the PLIC
            // would keep it pending forever. The interrupted thread keeps running.
            ack_external_irq = u8::try_from(irq).unwrap_or(0);
            let event = if irq == UART_IRQ && irq_data <= 0xFF {
                Event::UartInput(irq_data as u8)
            } else {
                // A device bound to a notification: tell the handler.
                self.irq_fired(irq);
                Event::None
            };
            (event, false)
        } else if scause & SCAUSE_INTERRUPT_BIT != 0 {
            // An interrupt we did not enable: ignore it.
            (Event::None, false)
        } else {
            (self.kill_faulting_thread(scause, stval), false)
        };

        let running = self.threads[self.current].state == ThreadState::Running;
        // A thread that was moved to another domain while running must not keep the CPU.
        let out_of_domain = running && self.threads[self.current].domain != self.domain;
        let next_thread_idx = if switch || !running || out_of_domain {
            self.schedule(false)
        } else if self.higher_priority_waiting() {
            self.schedule(true)
        } else {
            self.current as u32
        };

        let next_satp = self
            .threads
            .get(next_thread_idx as usize)
            .map_or(0, |t| t.satp);

        let action = HalAction {
            next_satp,
            next_timer_cmp,
            next_thread_idx,
            // A change to a page table must not be hidden by a translation the hart has cached.
            flush_tlb: u8::from(
                self.maps.has_removals()
                    || matches!(
                        event,
                        Event::LinkTable { .. }
                            | Event::UnlinkTable { .. }
                            | Event::MapPage { .. }
                            | Event::UnmapPage { .. }
                    ),
            ),
            ack_external_irq,
            irq_enable_mask: core::mem::take(&mut self.irq_enable_mask),
            irq_disable_mask: core::mem::take(&mut self.irq_disable_mask),
        };

        (action, event)
    }
}

impl Default for KernelState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTRY0: u64 = 0x1000;
    const ENTRY1: u64 = 0x2000;

    fn kernel_with(n: usize) -> KernelState {
        let entries: Vec<u64> = (0..n as u64).map(|i| 0x1000 * (i + 1)).collect();
        let mut k = KernelState::new();
        k.init(&entries);
        k
    }

    fn kernel() -> KernelState {
        kernel_with(2)
    }

    /// Make the current thread execute `ecall` with the given syscall id and a0.
    fn ecall(k: &mut KernelState, id: u64, a0: u64) -> (HalAction, Event) {
        let cur = k.current;
        k.threads[cur].frame.x[17] = id;
        k.threads[cur].frame.x[10] = a0;
        k.handle_trap(SCAUSE_ECALL_FROM_U, 0)
    }

    #[test]
    fn init_creates_runnable_user_threads_and_runs_the_first() {
        let mut k = KernelState::new();
        assert_eq!(k.init(&[ENTRY0, ENTRY1]), 0);
        assert_eq!(k.current, 0);
        assert_eq!(k.threads[0].frame.sepc, ENTRY0);
        assert_eq!(k.threads[1].frame.sepc, ENTRY1);
        assert_eq!(k.threads[0].frame.sstatus, UMODE_INITIAL_SSTATUS);
        assert_eq!(k.threads[0].state, ThreadState::Running);
        assert_eq!(k.threads[1].state, ThreadState::Runnable);
        assert_eq!(k.threads[2].state, ThreadState::Inactive);
        assert!(k.invariant_holds());
    }

    #[test]
    fn exception_names_cover_the_causes_user_code_can_trigger() {
        assert_eq!(exception_name(2), "illegal instruction");
        assert_eq!(exception_name(12), "instruction page fault");
        assert_eq!(exception_name(13), "load page fault");
        assert_eq!(exception_name(15), "store page fault");
        assert_eq!(exception_name(14), "unknown", "reserved code");
        assert_eq!(
            exception_name(1 << 63 | 5),
            "unknown",
            "interrupts are not exceptions"
        );
    }

    #[test]
    fn init_threads_sets_sp_and_address_space() {
        let mut k = KernelState::new();
        let specs = [
            ThreadInit {
                entry: 0x4000_0000,
                sp: 0x4020_0000,
                satp: 0x8000_0000_0000_1111,
            },
            ThreadInit {
                entry: 0x4000_0010,
                sp: 0x4020_0000,
                satp: 0x8000_0000_0000_2222,
            },
        ];
        assert_eq!(k.init_threads(&specs), 0);
        assert_eq!(k.threads[1].frame.x[2], 0x4020_0000);
        assert_eq!(k.threads[1].frame.sepc, 0x4000_0010);
        assert_eq!(k.threads[0].satp, 0x8000_0000_0000_1111);
        assert_eq!(k.threads[1].satp, 0x8000_0000_0000_2222);
    }

    #[test]
    fn switching_threads_reports_the_next_threads_address_space() {
        let mut k = KernelState::new();
        let specs = [
            ThreadInit {
                entry: 0x1000,
                sp: 0,
                satp: 0xaaa,
            },
            ThreadInit {
                entry: 0x1000,
                sp: 0,
                satp: 0xbbb,
            },
        ];
        k.init_threads(&specs);
        let (a, _) = ecall(&mut k, SYS_YIELD, 0);
        assert_eq!((a.next_thread_idx, a.next_satp), (1, 0xbbb));
        let (a, _) = ecall(&mut k, SYS_YIELD, 0);
        assert_eq!((a.next_thread_idx, a.next_satp), (0, 0xaaa));
        // Exiting the last other thread leaves nothing to run: no address space either.
        k.threads[1].state = ThreadState::Dead;
        let (a, _) = ecall(&mut k, SYS_EXIT, 0);
        assert_eq!((a.next_thread_idx, a.next_satp), (NO_THREAD, 0));
    }

    #[test]
    fn threads_without_an_address_space_report_satp_zero() {
        let mut k = kernel();
        let (a, _) = ecall(&mut k, SYS_YIELD, 0);
        assert_eq!(a.next_satp, 0);
    }

    #[test]
    fn init_with_no_entries_has_nothing_to_run() {
        let mut k = KernelState::new();
        assert_eq!(k.init(&[]), NO_THREAD);
    }

    #[test]
    fn init_ignores_entries_beyond_the_table_size() {
        let entries = [1u64; MAX_THREADS + 3];
        let mut k = KernelState::new();
        k.init(&entries);
        assert!(k.threads.iter().all(|t| t.state != ThreadState::Inactive));
    }

    #[test]
    fn putc_outputs_low_byte_and_skips_the_ecall() {
        let mut k = kernel();
        let (action, out) = ecall(&mut k, SYS_PUTC, 0x1_41);
        assert_eq!(out, Event::PutChar(0x41));
        assert_eq!(k.threads[0].frame.sepc, ENTRY0 + 4);
        assert_eq!(action.next_thread_idx, 0);
        assert_eq!(action.next_timer_cmp, 0);
    }

    #[test]
    fn yield_rotates_round_robin() {
        let mut k = kernel();
        let (a, _) = ecall(&mut k, SYS_YIELD, 0);
        assert_eq!(a.next_thread_idx, 1);
        assert_eq!(k.threads[0].state, ThreadState::Runnable);
        assert_eq!(k.threads[1].state, ThreadState::Running);
        let (a, _) = ecall(&mut k, SYS_YIELD, 0);
        assert_eq!(a.next_thread_idx, 0);
    }

    #[test]
    fn round_robin_visits_every_runnable_thread_in_order() {
        let mut k = kernel_with(4);
        let order: Vec<u32> = (0..8)
            .map(|_| ecall(&mut k, SYS_YIELD, 0).0.next_thread_idx)
            .collect();
        assert_eq!(order, vec![1, 2, 3, 0, 1, 2, 3, 0]);
    }

    #[test]
    fn a_lone_thread_keeps_running_when_it_yields() {
        let mut k = kernel_with(1);
        let (a, _) = ecall(&mut k, SYS_YIELD, 0);
        assert_eq!(a.next_thread_idx, 0);
        assert_eq!(k.threads[0].state, ThreadState::Running);
    }

    #[test]
    fn dead_and_blocked_threads_are_skipped() {
        let mut k = kernel_with(4);
        k.threads[1].state = ThreadState::Dead;
        k.threads[2].state = ThreadState::Blocked;
        let (a, _) = ecall(&mut k, SYS_YIELD, 0);
        assert_eq!(a.next_thread_idx, 3);
        let (a, _) = ecall(&mut k, SYS_YIELD, 0);
        assert_eq!(a.next_thread_idx, 0);
        assert!(k.invariant_holds());
    }

    #[test]
    fn killing_the_current_thread_hands_the_cpu_on() {
        let mut k = kernel();
        k.kill_current();
        let (a, _) = k.handle_trap(SCAUSE_SUPERVISOR_TIMER, 0);
        assert_eq!(a.next_thread_idx, 1);
        assert_eq!(k.threads[0].state, ThreadState::Dead);
        assert!(k.invariant_holds());
    }

    #[test]
    fn when_everything_is_dead_there_is_nothing_to_run() {
        let mut k = kernel();
        k.kill_current();
        let (a, _) = k.handle_trap(SCAUSE_SUPERVISOR_TIMER, 0);
        assert_eq!(a.next_thread_idx, 1);
        k.kill_current();
        let (a, _) = k.handle_trap(SCAUSE_SUPERVISOR_TIMER, 0);
        assert_eq!(a.next_thread_idx, NO_THREAD);
        assert!(k.invariant_holds());
    }

    fn result(k: &KernelState, tid: usize) -> (u64, u64) {
        (k.threads[tid].frame.x[10], k.threads[tid].frame.x[11])
    }

    #[test]
    fn unknown_syscalls_fail_with_nosys_and_zero_value() {
        for number in [0, 31, 62, 64, 65, 999, u64::MAX] {
            let mut k = kernel();
            let (_, out) = ecall(&mut k, number, 7);
            assert_eq!(out, Event::None, "syscall {number}");
            assert_eq!(result(&k, 0), (ERR_NOSYS, 0), "syscall {number}");
            assert_eq!(k.threads[0].state, ThreadState::Running);
        }
    }

    #[test]
    fn successful_calls_return_ok() {
        let mut k = kernel();
        ecall(&mut k, SYS_PUTC, b'x'.into());
        assert_eq!(result(&k, 0), (ERR_OK, 0));
        ecall(&mut k, SYS_YIELD, 0);
        assert_eq!(
            result(&k, 0),
            (ERR_OK, 0),
            "result lands in the yielding thread"
        );
    }

    #[test]
    fn gettid_returns_the_caller_index() {
        let mut k = kernel_with(3);
        ecall(&mut k, SYS_YIELD, 0);
        ecall(&mut k, SYS_YIELD, 0);
        assert_eq!(k.current, 2);
        ecall(&mut k, SYS_GETTID, 0);
        assert_eq!(result(&k, 2), (ERR_OK, 2));
    }

    #[test]
    fn exit_kills_the_caller_records_the_status_and_reschedules() {
        let mut k = kernel();
        let (a, ev) = ecall(&mut k, SYS_EXIT, 42);
        assert_eq!(ev, Event::ThreadExited { tid: 0, status: 42 });
        assert_eq!(k.threads[0].state, ThreadState::Dead);
        assert_eq!(k.threads[0].exit_status, 42);
        assert_eq!(a.next_thread_idx, 1);
        assert!(k.invariant_holds());
    }

    #[test]
    fn syscalls_change_only_a0_and_a1() {
        for number in [
            SYS_PUTC,
            SYS_YIELD,
            SYS_GETTID,
            SYS_IRQ_GET,
            SYS_CAP_GIVE,
            SYS_PT_MAP,
            SYS_FRAME_UNMAP,
            999,
        ] {
            let mut k = kernel();
            for (i, r) in k.threads[0].frame.x.iter_mut().enumerate() {
                *r = 0x1111_0000 + i as u64;
            }
            let before = k.threads[0].frame;
            ecall(&mut k, number, 5);
            let after = k.threads[0].frame;
            for i in 0..32 {
                if i != 10 && i != 11 && i != 17 {
                    assert_eq!(after.x[i], before.x[i], "x{i} changed by syscall {number}");
                }
            }
            assert_eq!(after.x[17], number, "a7 must be preserved");
            assert_eq!(after.sepc, before.sepc + 4);
        }
    }

    // ---- capability system calls (task T4.2) ----

    fn cap_ecall(k: &mut KernelState, id: u64, args: [u64; 4]) -> (u64, u64) {
        let cur = k.current;
        k.threads[cur].frame.x[17] = id;
        k.threads[cur].frame.x[10..14].copy_from_slice(&args);
        k.handle_trap(SCAUSE_ECALL_FROM_U, 0);
        (k.threads[cur].frame.x[10], k.threads[cur].frame.x[11])
    }

    #[test]
    fn every_thread_starts_with_a_capability_to_itself_in_slot_zero() {
        let k = kernel_with(3);
        for tid in 0..3 {
            let c = k.caps.lookup(tid, 0).unwrap();
            assert_eq!(
                (c.kind, c.object, c.rights),
                (ObjectType::Thread, tid as u64, Rights::ALL)
            );
            assert!(k.caps.lookup(tid, 1).is_err());
        }
        assert_eq!(k.caps.count(), 3);
    }

    #[test]
    fn cap_info_reports_type_and_rights_and_nothing_else() {
        let mut k = kernel();
        assert_eq!(
            cap_ecall(&mut k, SYS_CAP_INFO, [0; 4]),
            (ERR_OK, 3 | (15 << 8))
        );
        assert_eq!(
            cap_ecall(&mut k, SYS_CAP_INFO, [1, 0, 0, 0]),
            (ERR_EMPTY_SLOT, 0)
        );
        assert_eq!(
            cap_ecall(&mut k, SYS_CAP_INFO, [CSLOTS as u64, 0, 0, 0]),
            (ERR_INVALID_ARG, 0)
        );
        assert_eq!(
            cap_ecall(&mut k, SYS_CAP_INFO, [u64::MAX, 0, 0, 0]),
            (ERR_INVALID_ARG, 0)
        );
    }

    #[test]
    fn cap_copy_shrinks_rights_and_refuses_what_it_should() {
        let mut k = kernel();
        assert_eq!(cap_ecall(&mut k, SYS_CAP_COPY, [0, 1, 1, 0]), (ERR_OK, 0));
        assert_eq!(
            cap_ecall(&mut k, SYS_CAP_INFO, [1, 0, 0, 0]),
            (ERR_OK, 3 | (1 << 8))
        );
        assert_eq!(
            cap_ecall(&mut k, SYS_CAP_COPY, [0, 1, 1, 0]),
            (ERR_SLOT_IN_USE, 0)
        );
        assert_eq!(
            cap_ecall(&mut k, SYS_CAP_COPY, [5, 2, 1, 0]),
            (ERR_EMPTY_SLOT, 0)
        );
        assert_eq!(
            cap_ecall(&mut k, SYS_CAP_COPY, [0, CSLOTS as u64, 1, 0]),
            (ERR_INVALID_ARG, 0)
        );
        assert_eq!(
            cap_ecall(&mut k, SYS_CAP_COPY, [0, 2, 16, 0]),
            (ERR_INVALID_ARG, 0),
            "unknown right bit"
        );
        assert_eq!(
            cap_ecall(&mut k, SYS_CAP_COPY, [0, 2, 256, 0]),
            (ERR_INVALID_ARG, 0)
        );
        // Rights never come back through a copy of the copy.
        assert_eq!(cap_ecall(&mut k, SYS_CAP_COPY, [1, 2, 15, 0]), (ERR_OK, 0));
        assert_eq!(
            cap_ecall(&mut k, SYS_CAP_INFO, [2, 0, 0, 0]),
            (ERR_OK, 3 | (1 << 8))
        );
        assert!(k.caps.invariant_holds());
    }

    #[test]
    fn cap_mint_needs_a_badgeable_capability_and_a_badge() {
        let mut k = kernel();
        // Slot 0 is a thread capability: it cannot carry a badge.
        assert_eq!(
            cap_ecall(&mut k, SYS_CAP_MINT, [0, 1, 15, 7]),
            (ERR_INVALID_ARG, 0)
        );
        let cur = k.current;
        k.caps
            .insert_root(
                cur,
                4,
                Cap {
                    kind: ObjectType::Endpoint,
                    object: 3,
                    rights: Rights::ALL,
                    badge: 0,
                },
            )
            .unwrap();
        assert_eq!(
            cap_ecall(&mut k, SYS_CAP_MINT, [4, 5, 15, 0]),
            (ERR_INVALID_ARG, 0),
            "badge 0 is a copy"
        );
        assert_eq!(cap_ecall(&mut k, SYS_CAP_MINT, [4, 5, 15, 7]), (ERR_OK, 0));
        assert_eq!(
            cap_ecall(&mut k, SYS_CAP_MINT, [5, 6, 15, 8]),
            (ERR_INVALID_ARG, 0),
            "already badged"
        );
        assert_eq!(k.caps.lookup(cur, 5).unwrap().badge, 7);
    }

    #[test]
    fn cap_delete_and_revoke_work_on_the_callers_own_table() {
        let mut k = kernel();
        cap_ecall(&mut k, SYS_CAP_COPY, [0, 1, 15, 0]);
        cap_ecall(&mut k, SYS_CAP_COPY, [1, 2, 15, 0]);
        assert_eq!(cap_ecall(&mut k, SYS_CAP_REVOKE, [0, 0, 0, 0]), (ERR_OK, 0));
        assert_eq!(
            cap_ecall(&mut k, SYS_CAP_INFO, [2, 0, 0, 0]),
            (ERR_EMPTY_SLOT, 0)
        );
        assert_eq!(cap_ecall(&mut k, SYS_CAP_DELETE, [0, 0, 0, 0]), (ERR_OK, 0));
        assert_eq!(
            cap_ecall(&mut k, SYS_CAP_DELETE, [0, 0, 0, 0]),
            (ERR_EMPTY_SLOT, 0)
        );
        assert_eq!(
            cap_ecall(&mut k, SYS_CAP_REVOKE, [3, 0, 0, 0]),
            (ERR_EMPTY_SLOT, 0)
        );
        assert_eq!(
            cap_ecall(&mut k, SYS_CAP_DELETE, [99, 0, 0, 0]),
            (ERR_INVALID_ARG, 0)
        );
    }

    #[test]
    fn a_thread_cannot_name_the_capabilities_of_another() {
        let mut k = kernel_with(2);
        let cur = k.current;
        let other = 1 - cur;
        k.caps
            .insert_root(
                other,
                7,
                Cap {
                    kind: ObjectType::Endpoint,
                    object: 9,
                    rights: Rights::ALL,
                    badge: 0,
                },
            )
            .unwrap();
        // The same slot number in the caller's own table is empty, so the call fails.
        assert_eq!(
            cap_ecall(&mut k, SYS_CAP_INFO, [7, 0, 0, 0]),
            (ERR_EMPTY_SLOT, 0)
        );
        assert_eq!(
            cap_ecall(&mut k, SYS_CAP_DELETE, [7, 0, 0, 0]),
            (ERR_EMPTY_SLOT, 0)
        );
        assert!(k.caps.lookup(other, 7).is_ok());
    }

    #[test]
    fn capability_calls_change_only_a0_and_a1() {
        let mut k = kernel();
        for (i, r) in k.threads[0].frame.x.iter_mut().enumerate() {
            *r = 0x2222_0000 + i as u64;
        }
        for n in [
            SYS_CAP_COPY,
            SYS_CAP_MINT,
            SYS_CAP_DELETE,
            SYS_CAP_REVOKE,
            SYS_CAP_INFO,
        ] {
            let mut k2 = kernel();
            k2.threads[0].frame = k.threads[0].frame;
            k2.threads[0].frame.x[10] = 0;
            k2.threads[0].frame.x[11] = 1;
            k2.threads[0].frame.x[12] = 15;
            k2.threads[0].frame.x[13] = 1;
            let before = k2.threads[0].frame;
            k2.threads[0].frame.x[17] = n;
            k2.handle_trap(SCAUSE_ECALL_FROM_U, 0);
            let after = k2.threads[0].frame;
            for i in 0..32 {
                if i != 10 && i != 11 && i != 17 {
                    assert_eq!(after.x[i], before.x[i], "x{i} changed by call {n}");
                }
            }
        }
    }

    #[test]
    fn a_thread_that_exits_or_is_killed_loses_its_capabilities_but_not_what_it_handed_out() {
        let mut k = kernel_with(3);
        let (a, b) = (0, 1);
        assert_eq!(k.current, a);
        // Thread a hands a copy of its own thread capability to b (a kernel-side stand-in for IPC grant).
        k.caps.copy((a, 0), (b, 3), Rights::READ).unwrap();
        ecall(&mut k, SYS_EXIT, 0);
        assert!(k.caps.lookup(a, 0).is_err(), "a's table is empty");
        assert_eq!(
            k.caps.lookup(b, 3).unwrap().rights,
            Rights::READ,
            "b keeps its copy"
        );
        assert!(k.caps.invariant_holds());
        // A fault does the same.
        let victim = k.current;
        assert!(k.caps.lookup(victim, 0).is_ok());
        k.handle_trap(13, 0x1234);
        assert!(k.caps.lookup(victim, 0).is_err());
        assert!(k.caps.invariant_holds());
    }

    // ---- retyping untyped memory (task T4.3) ----

    /// A kernel with one thread that holds an untyped capability to a 1 MiB block in slot 1.
    fn kernel_with_untyped() -> KernelState {
        let mut k = kernel();
        let mut t = UntypedTable::new();
        crate::untyped::carve(
            &{
                let mut r = crate::regions::RegionSet::new();
                r.insert(0x8100_0000, 0x8110_0000).unwrap();
                r
            },
            &mut t,
        );
        assert_eq!(k.load_untyped(&t), 1);
        let cur = k.current;
        k.caps
            .insert_root(
                cur,
                1,
                Cap {
                    kind: ObjectType::Untyped,
                    object: 0,
                    rights: Rights::ALL,
                    badge: 0,
                },
            )
            .unwrap();
        k
    }

    fn retype(k: &mut KernelState, ut: u64, kind: u64, bits: u64, dst: u64) -> (u64, u64) {
        cap_ecall(k, SYS_UNTYPED_RETYPE, [ut, kind, bits, dst])
    }

    #[test]
    fn retype_makes_a_zeroed_frame_capability_below_the_untyped_one() {
        let mut k = kernel_with_untyped();
        let cur = k.current;
        k.threads[cur].frame.x[17] = SYS_UNTYPED_RETYPE;
        k.threads[cur].frame.x[10..14].copy_from_slice(&[1, 2, 12, 2]);
        let (_, event) = k.handle_trap(SCAUSE_ECALL_FROM_U, 0);
        assert_eq!(
            event,
            Event::ZeroMemory {
                base: 0x8100_0000,
                len: 4096
            }
        );
        assert_eq!(k.threads[cur].frame.x[10], ERR_OK);
        let c = k.caps.lookup(cur, 2).unwrap();
        assert_eq!(c.kind, ObjectType::Frame);
        assert_eq!(crate::caps::frame_base(c.object), 0x8100_0000);
        assert_eq!(crate::caps::frame_bits(c.object), 12);
        assert_eq!(c.rights, Rights(3), "read and write, not grant");
        assert!(k.caps.invariant_holds() && k.untyped.invariant_holds());
        // The next frame is the next page.
        retype(&mut k, 1, 2, 12, 3);
        assert_eq!(
            crate::caps::frame_base(k.caps.lookup(cur, 3).unwrap().object),
            0x8100_1000
        );
    }

    #[test]
    fn a_two_mebibyte_frame_is_not_available_in_a_one_mebibyte_block() {
        let mut k = kernel_with_untyped();
        assert_eq!(retype(&mut k, 1, 2, 21, 2), (ERR_NO_MEMORY, 0));
        assert_eq!(k.caps.lookup(k.current, 2), Err(CapError::EmptySlot));
        assert_eq!(k.untyped.watermark(0), Some(0), "nothing was taken");
    }

    #[test]
    fn retype_refuses_bad_arguments_and_changes_nothing() {
        let mut k = kernel_with_untyped();
        let before = k.caps.count();
        assert_eq!(
            retype(&mut k, 1, 2, 13, 2),
            (ERR_INVALID_ARG, 0),
            "frame sizes are 12 and 21"
        );
        assert_eq!(
            retype(&mut k, 1, 3, 12, 2),
            (ERR_INVALID_ARG, 0),
            "unknown kind"
        );
        assert_eq!(retype(&mut k, 1, 0, 12, 2), (ERR_INVALID_ARG, 0));
        assert_eq!(retype(&mut k, 1, 2, u64::MAX, 2), (ERR_INVALID_ARG, 0));
        assert_eq!(
            retype(&mut k, 1, 2, 12, CSLOTS as u64),
            (ERR_INVALID_ARG, 0)
        );
        assert_eq!(
            retype(&mut k, CSLOTS as u64, 2, 12, 2),
            (ERR_INVALID_ARG, 0)
        );
        assert_eq!(
            retype(&mut k, 0, 2, 12, 2),
            (ERR_INVALID_ARG, 0),
            "slot 0 is a thread, not untyped"
        );
        assert_eq!(retype(&mut k, 5, 2, 12, 2), (ERR_EMPTY_SLOT, 0));
        assert_eq!(retype(&mut k, 1, 2, 12, 1), (ERR_SLOT_IN_USE, 0));
        assert_eq!(
            retype(&mut k, 1, 1, 20, 2),
            (ERR_INVALID_ARG, 0),
            "a split must be smaller"
        );
        assert_eq!(k.untyped.watermark(0), Some(0));
        assert_eq!(k.caps.count(), before, "no capability was made");
    }

    #[test]
    fn retype_needs_the_write_right_on_the_untyped_capability() {
        let mut k = kernel_with_untyped();
        assert_eq!(cap_ecall(&mut k, SYS_CAP_COPY, [1, 4, 1, 0]), (ERR_OK, 0)); // read only
        assert_eq!(retype(&mut k, 4, 2, 12, 5), (ERR_NO_RIGHT, 0));
        assert_eq!(cap_ecall(&mut k, SYS_CAP_COPY, [1, 6, 2, 0]), (ERR_OK, 0)); // write only
        assert_eq!(retype(&mut k, 6, 2, 12, 5), (ERR_OK, 0));
        // The frame cannot have more rights than the capability it came from.
        let c = k.caps.lookup(k.current, 5).unwrap();
        assert_eq!(c.rights, Rights::WRITE);
    }

    #[test]
    fn splitting_an_untyped_object_gives_an_untyped_capability_for_the_smaller_one() {
        let mut k = kernel_with_untyped();
        let cur = k.current;
        assert_eq!(retype(&mut k, 1, 1, 16, 2), (ERR_OK, 0));
        let c = k.caps.lookup(cur, 2).unwrap();
        assert_eq!((c.kind, c.object), (ObjectType::Untyped, 1));
        assert_eq!(k.untyped.get(1), Some((0x8100_0000, 16)));
        // Frames cut from the child lie inside it, and the parent's next block lies after it.
        assert_eq!(retype(&mut k, 2, 2, 12, 3), (ERR_OK, 0));
        assert_eq!(
            crate::caps::frame_base(k.caps.lookup(cur, 3).unwrap().object),
            0x8100_0000
        );
        assert_eq!(retype(&mut k, 1, 2, 12, 4), (ERR_OK, 0));
        assert_eq!(
            crate::caps::frame_base(k.caps.lookup(cur, 4).unwrap().object),
            0x8101_0000
        );
        assert!(k.caps.invariant_holds() && k.untyped.invariant_holds());
    }

    #[test]
    fn revoking_the_untyped_capability_frees_its_memory_for_reuse() {
        let mut k = kernel_with_untyped();
        let cur = k.current;
        retype(&mut k, 1, 2, 12, 2);
        retype(&mut k, 1, 1, 16, 3);
        assert_eq!(cap_ecall(&mut k, SYS_CAP_REVOKE, [1, 0, 0, 0]), (ERR_OK, 0));
        assert_eq!(k.caps.lookup(cur, 2), Err(CapError::EmptySlot));
        assert_eq!(k.caps.lookup(cur, 3), Err(CapError::EmptySlot));
        assert_eq!(k.untyped.watermark(0), Some(0));
        assert_eq!(k.untyped.get(1), None, "the split object is gone");
        // The same address is handed out again, after the frame was revoked.
        retype(&mut k, 1, 2, 12, 2);
        assert_eq!(
            crate::caps::frame_base(k.caps.lookup(cur, 2).unwrap().object),
            0x8100_0000
        );
    }

    #[test]
    fn memory_is_not_reused_while_a_frame_from_another_capability_to_the_object_exists() {
        let mut k = kernel_with_untyped();
        let cur = k.current;
        // Two independent root capabilities for the same untyped object. Only the kernel can make
        // them: a copy would be a child of slot 1 and be revoked with it.
        k.caps
            .insert_root(
                cur,
                7,
                Cap {
                    kind: ObjectType::Untyped,
                    object: 0,
                    rights: Rights::ALL,
                    badge: 0,
                },
            )
            .unwrap();
        retype(&mut k, 7, 2, 12, 2); // a frame, a child of the capability in slot 7
                                     // Revoking slot 1 removes only slot 1's own descendants. The frame below slot 7 lives on,
                                     // so the memory must not be handed out again.
        assert_eq!(cap_ecall(&mut k, SYS_CAP_REVOKE, [1, 0, 0, 0]), (ERR_OK, 0));
        assert!(k.caps.lookup(cur, 2).is_ok());
        assert_ne!(k.untyped.watermark(0), Some(0), "still in use");
        retype(&mut k, 1, 2, 12, 3);
        let a = crate::caps::frame_base(k.caps.lookup(cur, 2).unwrap().object);
        let b = crate::caps::frame_base(k.caps.lookup(cur, 3).unwrap().object);
        assert_ne!(a, b, "two live frames never share memory");
    }

    #[test]
    fn a_split_object_whose_capability_survives_blocks_a_reset() {
        let mut k = kernel_with_untyped();
        let cur = k.current;
        k.caps
            .insert_root(
                cur,
                7,
                Cap {
                    kind: ObjectType::Untyped,
                    object: 0,
                    rights: Rights::ALL,
                    badge: 0,
                },
            )
            .unwrap();
        retype(&mut k, 7, 1, 16, 2); // a child untyped object in slot 2, below slot 7
        assert_eq!(cap_ecall(&mut k, SYS_CAP_REVOKE, [1, 0, 0, 0]), (ERR_OK, 0));
        assert_eq!(
            k.untyped.get(1),
            Some((0x8100_0000, 16)),
            "the child object is still there"
        );
        assert!(k.caps.lookup(cur, 2).is_ok());
        assert_eq!(
            k.untyped.watermark(0),
            Some(0x1_0000),
            "its memory stays taken"
        );
    }

    #[test]
    fn retyped_memory_never_overlaps_over_a_random_run() {
        let mut k = kernel_with_untyped();
        let cur = k.current;
        let mut x = 0x1234_5678_9abc_def1u64;
        let mut ok = 0;
        for _ in 0..20_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let slot = 2 + (x >> 8) % 6;
            match x % 5 {
                0 | 1 => {
                    let r = retype(&mut k, 1, 2, 12, slot);
                    if r.0 == ERR_OK {
                        ok += 1;
                    }
                }
                2 => {
                    retype(&mut k, 1, 1, 12 + (x >> 20) % 6, slot);
                }
                3 => {
                    cap_ecall(&mut k, SYS_CAP_DELETE, [slot, 0, 0, 0]);
                }
                _ => {
                    cap_ecall(&mut k, SYS_CAP_REVOKE, [1, 0, 0, 0]);
                }
            }
            assert!(k.caps.invariant_holds() && k.untyped.invariant_holds());
            // No two live frame capabilities share a page.
            let mut pages: Vec<u64> = Vec::new();
            for s in 0..CSLOTS {
                if let Ok(c) = k.caps.lookup(cur, s) {
                    if c.kind == ObjectType::Frame {
                        let b = crate::caps::frame_base(c.object);
                        assert!(!pages.contains(&b), "frame {b:#x} handed out twice");
                        pages.push(b);
                    }
                }
            }
        }
        assert!(ok > 50, "{ok}");
    }

    #[test]
    fn retype_changes_only_a0_and_a1() {
        let mut k = kernel_with_untyped();
        let cur = k.current;
        for (i, r) in k.threads[cur].frame.x.iter_mut().enumerate() {
            *r = 0x3333_0000 + i as u64;
        }
        k.threads[cur].frame.x[10..14].copy_from_slice(&[1, 2, 12, 2]);
        let before = k.threads[cur].frame;
        k.threads[cur].frame.x[17] = SYS_UNTYPED_RETYPE;
        k.handle_trap(SCAUSE_ECALL_FROM_U, 0);
        let after = k.threads[cur].frame;
        for i in 0..32 {
            if ![10, 11, 17].contains(&i) {
                assert_eq!(after.x[i], before.x[i], "x{i}");
            }
        }
    }

    #[test]
    fn dead_mask_lists_dead_threads() {
        let mut k = kernel_with(4);
        assert_eq!(k.dead_mask(), 0);
        k.threads[1].state = ThreadState::Dead;
        k.threads[3].state = ThreadState::Dead;
        assert_eq!(k.dead_mask(), 0b1010);
    }

    #[cfg(not(feature = "ktest"))]
    #[test]
    fn the_test_harness_call_does_not_exist_in_normal_builds() {
        let mut k = kernel();
        let (_, ev) = ecall(&mut k, SYS_KTEST_DONE, 0);
        assert_eq!(ev, Event::None);
        assert_eq!(result(&k, 0), (ERR_NOSYS, 0));
    }

    #[cfg(feature = "ktest")]
    #[test]
    fn the_test_harness_call_reports_the_code_and_dead_threads() {
        let mut k = kernel_with(3);
        k.threads[2].state = ThreadState::Dead;
        let (_, ev) = ecall(&mut k, SYS_KTEST_DONE, 5);
        assert_eq!(
            ev,
            Event::KtestDone {
                code: 5,
                dead_mask: 0b100
            }
        );
    }

    #[test]
    fn constants_match_the_shared_c_header() {
        let header = include_str!("../../../include/abi/trios_abi.h");
        let defined = |name: &str| -> u64 {
            header
                .lines()
                .find_map(|l| {
                    let mut it = l.split_whitespace();
                    (it.next() == Some("#define") && it.next() == Some(name))
                        .then(|| it.next().unwrap().parse().unwrap())
                })
                .unwrap_or_else(|| panic!("{name} missing from trios_abi.h"))
        };
        assert_eq!(defined("SYS_PUTC"), SYS_PUTC);
        assert_eq!(defined("SYS_YIELD"), SYS_YIELD);
        assert_eq!(defined("SYS_EXIT"), SYS_EXIT);
        assert_eq!(defined("SYS_GETTID"), SYS_GETTID);
        assert_eq!(defined("SYS_SLEEP"), SYS_SLEEP);
        assert_eq!(defined("SYS_CAP_COPY"), SYS_CAP_COPY);
        assert_eq!(defined("SYS_CAP_MINT"), SYS_CAP_MINT);
        assert_eq!(defined("SYS_CAP_DELETE"), SYS_CAP_DELETE);
        assert_eq!(defined("SYS_CAP_REVOKE"), SYS_CAP_REVOKE);
        assert_eq!(defined("SYS_CAP_INFO"), SYS_CAP_INFO);
        assert_eq!(defined("ERR_EMPTY_SLOT"), ERR_EMPTY_SLOT);
        assert_eq!(defined("ERR_SLOT_IN_USE"), ERR_SLOT_IN_USE);
        assert_eq!(defined("SYS_UNTYPED_RETYPE"), SYS_UNTYPED_RETYPE);
        assert_eq!(defined("ERR_NO_MEMORY"), ERR_NO_MEMORY);
        assert_eq!(defined("ERR_NO_RIGHT"), ERR_NO_RIGHT);
        assert_eq!(defined("ERR_NO_REPLY"), ERR_NO_REPLY);
        assert_eq!(defined("ERR_IPC_CANCELED"), ERR_IPC_CANCELED);
        assert_eq!(defined("ERR_NO_TRANSFER"), ERR_NO_TRANSFER);
        assert_eq!(defined("SYS_SIGNAL"), SYS_SIGNAL);
        assert_eq!(defined("SYS_WAIT"), SYS_WAIT);
        assert_eq!(defined("SYS_POLL"), SYS_POLL);
        assert_eq!(defined("SYS_IRQ_BIND"), SYS_IRQ_BIND);
        assert_eq!(defined("SYS_IRQ_ACK"), SYS_IRQ_ACK);
        assert_eq!(defined("SYS_SET_FAULT_HANDLER"), SYS_SET_FAULT_HANDLER);
        assert_eq!(defined("SYS_IRQ_GET"), SYS_IRQ_GET);
        assert_eq!(defined("SYS_CAP_GIVE"), SYS_CAP_GIVE);
        assert_eq!(defined("SYS_PT_MAP"), SYS_PT_MAP);
        assert_eq!(defined("SYS_FRAME_MAP"), SYS_FRAME_MAP);
        assert_eq!(defined("SYS_FRAME_UNMAP"), SYS_FRAME_UNMAP);
        assert_eq!(defined("SYS_PT_UNMAP"), SYS_PT_UNMAP);
        assert_eq!(defined("FAULT_USER_EXCEPTION"), FAULT_USER_EXCEPTION);
        assert_eq!(defined("SYS_SEND"), SYS_SEND);
        assert_eq!(defined("SYS_RECV"), SYS_RECV);
        assert_eq!(defined("SYS_CALL"), SYS_CALL);
        assert_eq!(defined("SYS_REPLY"), SYS_REPLY);
        assert_eq!(defined("SYS_REPLY_RECV"), SYS_REPLY_RECV);
        assert_eq!(defined("SYS_KTEST_DONE"), SYS_KTEST_DONE);
        assert_eq!(defined("ERR_OK"), ERR_OK);
        assert_eq!(defined("ERR_NOSYS"), ERR_NOSYS);
        assert_eq!(defined("ERR_INVALID_ARG"), ERR_INVALID_ARG);
    }

    #[test]
    fn timer_interrupt_rotates_and_rearms_the_timer() {
        let mut k = kernel();
        let (a, out) = k.handle_trap(SCAUSE_SUPERVISOR_TIMER, 0);
        assert_eq!(out, Event::None);
        assert_eq!(a.next_thread_idx, 1);
        assert_eq!(a.next_timer_cmp, TIMER_TICK_INTERVAL);
    }

    const ILLEGAL_INSTRUCTION: u64 = 2;
    const LOAD_PAGE_FAULT: u64 = 13;

    #[test]
    fn a_user_fault_kills_only_the_faulting_thread() {
        let mut k = kernel_with(3);
        ecall(&mut k, SYS_YIELD, 0); // run thread 1
        let (a, ev) = k.handle_trap(ILLEGAL_INSTRUCTION, 0xdead);
        assert_eq!(
            ev,
            Event::ThreadKilled {
                tid: 1,
                scause: ILLEGAL_INSTRUCTION,
                sepc: 0x2000,
                stval: 0xdead
            }
        );
        assert_eq!(k.threads[1].state, ThreadState::Dead);
        assert_eq!(k.threads[0].state, ThreadState::Runnable);
        assert_eq!(k.threads[2].state, ThreadState::Running);
        assert_eq!(a.next_thread_idx, 2);
        assert_eq!(a.next_timer_cmp, 0, "the timer is left alone");
        assert!(k.invariant_holds());
    }

    #[test]
    fn a_killed_thread_is_never_scheduled_again() {
        let mut k = kernel_with(3);
        ecall(&mut k, SYS_YIELD, 0);
        k.handle_trap(LOAD_PAGE_FAULT, 0);
        let order: Vec<u32> = (0..6)
            .map(|_| ecall(&mut k, SYS_YIELD, 0).0.next_thread_idx)
            .collect();
        assert!(order.iter().all(|&t| t != 1), "{order:?}");
    }

    #[test]
    fn every_exception_cause_other_than_ecall_kills() {
        for cause in [0u64, 1, 2, 3, 4, 5, 6, 7, 12, 13, 15] {
            let mut k = kernel();
            let (_, ev) = k.handle_trap(cause, 0);
            assert!(matches!(ev, Event::ThreadKilled { .. }), "cause {cause}");
            assert_eq!(k.threads[0].state, ThreadState::Dead);
        }
    }

    #[test]
    fn the_last_thread_dying_leaves_nothing_to_run() {
        let mut k = kernel_with(1);
        let (a, ev) = k.handle_trap(ILLEGAL_INSTRUCTION, 0);
        assert!(matches!(ev, Event::ThreadKilled { tid: 0, .. }));
        assert_eq!(a.next_thread_idx, NO_THREAD);
        assert!(k.invariant_holds());
    }

    #[test]
    fn a_uart_interrupt_reports_the_byte_acknowledges_it_and_keeps_the_thread_running() {
        let mut k = kernel();
        let (a, ev) = k.handle_trap_with_irq(SCAUSE_SUPERVISOR_EXTERNAL, 0, UART_IRQ, b'H' as u64);
        assert_eq!(ev, Event::UartInput(b'H'));
        assert_eq!(a.ack_external_irq, UART_IRQ as u8);
        assert_eq!(a.next_thread_idx, 0);
        assert_eq!(k.threads[0].state, ThreadState::Running);
        assert_eq!(
            k.threads[0].frame.sepc, ENTRY0,
            "the interrupted pc is untouched"
        );
    }

    #[test]
    fn a_uart_interrupt_without_data_or_an_unknown_source_is_acknowledged_silently() {
        let mut k = kernel();
        let (a, ev) = k.handle_trap_with_irq(SCAUSE_SUPERVISOR_EXTERNAL, 0, UART_IRQ, u64::MAX);
        assert_eq!((ev, a.ack_external_irq), (Event::None, UART_IRQ as u8));
        let (a, ev) = k.handle_trap_with_irq(SCAUSE_SUPERVISOR_EXTERNAL, 0, 33, 0);
        assert_eq!((ev, a.ack_external_irq), (Event::None, 33));
        let (a, ev) = k.handle_trap_with_irq(SCAUSE_SUPERVISOR_EXTERNAL, 0, 0, 0);
        assert_eq!(
            (ev, a.ack_external_irq),
            (Event::None, 0),
            "spurious: nothing to complete"
        );
    }

    #[test]
    fn an_unexpected_interrupt_is_ignored() {
        let mut k = kernel();
        let (a, ev) = k.handle_trap(SCAUSE_INTERRUPT_BIT | 1, 0);
        assert_eq!(ev, Event::None);
        assert_eq!(a.next_thread_idx, 0);
        assert_eq!(k.threads[0].state, ThreadState::Running);
    }

    /// Small deterministic generator so the randomized test is reproducible.
    struct XorShift(u64);
    impl XorShift {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
    }

    #[test]
    fn random_events_never_break_the_invariant_or_pick_a_non_runnable_thread() {
        for seed in 1..=200u64 {
            let mut rng = XorShift(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let mut k = kernel_with(1 + (rng.next() % MAX_THREADS as u64) as usize);
            for _ in 0..200 {
                if k.threads[k.current].state != ThreadState::Running {
                    break; // everything is dead: nothing left to schedule
                }
                let action = match rng.next() % 6 {
                    0 => ecall(&mut k, SYS_YIELD, 0).0,
                    1 => ecall(&mut k, SYS_PUTC, rng.next()).0,
                    2 => ecall(&mut k, rng.next() % 50, 0).0,
                    3 => {
                        k.kill_current();
                        k.handle_trap(SCAUSE_SUPERVISOR_TIMER, 0).0
                    }
                    4 => k.handle_trap(rng.next() % 16, 0).0,
                    _ => k.handle_trap(SCAUSE_SUPERVISOR_TIMER, 0).0,
                };
                assert!(k.invariant_holds(), "invariant broken (seed {seed})");
                if action.next_thread_idx == NO_THREAD {
                    assert!(k.threads.iter().all(|t| t.state != ThreadState::Runnable));
                    break;
                }
                let next = action.next_thread_idx as usize;
                assert_eq!(k.threads[next].state, ThreadState::Running);
                assert_eq!(next, k.current);
            }
        }
    }

    // ---- giving back the address space of a dead thread (task T3.3) ----

    fn three_threads_with_spaces() -> KernelState {
        let mut k = KernelState::new();
        let specs: Vec<ThreadInit> = (1..=3)
            .map(|i| ThreadInit {
                entry: 0x4000_0000,
                sp: 0x4020_0000,
                satp: 0x8000_0000_0000_0000 | (i << 44) | (0x1000 + i),
            })
            .collect();
        k.init_threads(&specs);
        k
    }

    #[test]
    fn nothing_is_given_back_while_every_thread_is_alive() {
        let mut k = three_threads_with_spaces();
        assert_eq!(k.take_dead_space(), None);
        ecall(&mut k, SYS_YIELD, 0);
        assert_eq!(k.take_dead_space(), None);
    }

    #[test]
    fn the_space_of_the_running_thread_is_never_given_back_even_when_it_just_died() {
        let mut k = three_threads_with_spaces();
        let before = k.threads[0].satp;
        // Thread 0 exits; the trap switches to thread 1. The next trap starts with thread 1
        // current, so thread 0's space can go.
        ecall(&mut k, SYS_EXIT, 5);
        assert_eq!(k.current, 1);
        assert_eq!(k.take_dead_space(), Some((0, before)));
        assert_eq!(k.threads[0].satp, 0);
        // Only once.
        assert_eq!(k.take_dead_space(), None);
        // A dead thread that is still `current` (nothing else could run) keeps its space.
        let mut k = KernelState::new();
        k.init_threads(&[ThreadInit {
            entry: 0x1000,
            sp: 0,
            satp: 0xabc,
        }]);
        ecall(&mut k, SYS_EXIT, 0);
        assert_eq!(k.threads[0].state, ThreadState::Dead);
        assert_eq!(k.take_dead_space(), None);
    }

    #[test]
    fn a_faulting_thread_gives_its_space_back_too_and_each_space_once() {
        let mut k = three_threads_with_spaces();
        let (s0, s1) = (k.threads[0].satp, k.threads[1].satp);
        k.handle_trap(0x2, 0); // illegal instruction in thread 0: killed
        assert_eq!(k.current, 1);
        // Thread 1 is current: thread 0's space is free, its own is not.
        k.threads[1].state = ThreadState::Dead;
        let mut got = vec![];
        while let Some(x) = k.take_dead_space() {
            got.push(x);
        }
        assert_eq!(
            got,
            vec![(0, s0)],
            "thread 1 is current, so only thread 0's goes"
        );
        // After switching to thread 2, thread 1's space is free too.
        k.current = 2;
        k.threads[2].state = ThreadState::Running;
        assert_eq!(k.take_dead_space(), Some((1, s1)));
        assert_eq!(k.take_dead_space(), None);
    }

    #[test]
    fn threads_without_a_space_and_live_threads_are_skipped() {
        let mut k = kernel();
        k.threads[1].state = ThreadState::Dead;
        assert_eq!(k.threads[1].satp, 0);
        assert_eq!(k.take_dead_space(), None);
        let mut k = three_threads_with_spaces();
        k.threads[2].state = ThreadState::Blocked;
        k.threads[1].state = ThreadState::Runnable;
        assert_eq!(k.take_dead_space(), None);
    }

    #[test]
    fn giving_back_spaces_does_not_disturb_scheduling() {
        let mut k = three_threads_with_spaces();
        ecall(&mut k, SYS_EXIT, 0);
        let order: Vec<u32> = (0..4)
            .map(|_| ecall(&mut k, SYS_YIELD, 0).0.next_thread_idx)
            .collect();
        assert_eq!(order, vec![2, 1, 2, 1]);
        assert!(k.take_dead_space().is_some());
        let order: Vec<u32> = (0..4)
            .map(|_| ecall(&mut k, SYS_YIELD, 0).0.next_thread_idx)
            .collect();
        assert_eq!(order, vec![2, 1, 2, 1]);
        assert!(k.invariant_holds());
    }

    // ---- fixed priorities and time slices (task T3.4) ----
    //
    // These are small scheduling experiments in the style of the OSTEP scheduling homework:
    // feed the scheduler a workload of always-runnable threads, tick the clock, and count who
    // got the CPU.

    fn prio_kernel(prios: &[u8]) -> KernelState {
        let mut k = kernel_with(prios.len());
        for (i, &p) in prios.iter().enumerate() {
            assert!(k.set_priority(i, p));
        }
        k.begin();
        k
    }

    fn tick(k: &mut KernelState) -> u32 {
        k.handle_trap(SCAUSE_SUPERVISOR_TIMER, 0).0.next_thread_idx
    }

    /// Run `ticks` timer ticks; returns how many ticks each thread was running at the moment the
    /// tick arrived (that is, how much CPU time it had).
    fn run_ticks(k: &mut KernelState, ticks: usize) -> Vec<usize> {
        let mut got = vec![0; MAX_THREADS];
        for _ in 0..ticks {
            got[k.current] += 1;
            tick(k);
            assert!(k.invariant_holds());
        }
        got
    }

    #[test]
    fn equal_priorities_share_the_cpu_equally() {
        let mut k = prio_kernel(&[3, 3, 3]);
        let got = run_ticks(&mut k, 300);
        assert_eq!(&got[..3], &[100, 100, 100]);
    }

    #[test]
    fn a_higher_priority_thread_takes_all_the_cpu_from_lower_ones() {
        let mut k = prio_kernel(&[1, 5, 5, 0]);
        let got = run_ticks(&mut k, 200);
        assert_eq!(
            &got[..4],
            &[0, 100, 100, 0],
            "low priorities starve while 5 is runnable"
        );
    }

    #[test]
    fn lower_priorities_run_when_the_higher_ones_cannot() {
        let mut k = prio_kernel(&[1, 5, 5, 0]);
        // Both priority-5 threads wait for something.
        k.threads[1].state = ThreadState::Blocked;
        k.threads[2].state = ThreadState::Dead;
        tick(&mut k);
        assert_eq!(k.current, 0, "priority 1 beats priority 0");
        let got = run_ticks(&mut k, 50);
        assert_eq!(&got[..4], &[50, 0, 0, 0]);
        k.threads[0].state = ThreadState::Dead;
        tick(&mut k);
        assert_eq!(k.current, 3);
    }

    #[test]
    fn a_longer_slice_gives_proportionally_more_ticks() {
        let mut k = prio_kernel(&[2, 2]);
        assert!(k.set_slice(0, 3));
        assert!(k.set_slice(1, 1));
        let got = run_ticks(&mut k, 400);
        assert_eq!(&got[..2], &[300, 100], "3:1 for slices of 3 and 1 ticks");
        // And the turns come in whole slices: 0,0,0,1,0,0,0,1,...
        let mut k = prio_kernel(&[2, 2]);
        k.set_slice(0, 3);
        let order: Vec<usize> = (0..8)
            .map(|_| {
                let who = k.current;
                tick(&mut k);
                who
            })
            .collect();
        assert_eq!(order, [0, 0, 0, 1, 0, 0, 0, 1]);
    }

    #[test]
    fn system_calls_do_not_use_up_the_slice_and_a_zero_slice_means_one() {
        let mut k = prio_kernel(&[2, 2]);
        k.set_slice(0, 2);
        for _ in 0..10 {
            ecall(&mut k, SYS_PUTC, b'x' as u64);
            assert_eq!(k.current, 0);
        }
        tick(&mut k);
        assert_eq!(k.current, 0, "one tick of two used");
        tick(&mut k);
        assert_eq!(k.current, 1);
        k.set_slice(1, 0);
        assert_eq!(k.threads[1].slice, 1);
        assert!(!k.set_slice(MAX_THREADS - 1, 5), "unused slot");
        assert!(!k.set_slice(MAX_THREADS, 5), "out of range");
        assert!(!k.set_priority(MAX_THREADS - 1, 5));
    }

    #[test]
    fn begin_starts_the_highest_priority_thread_first() {
        let mut k = kernel_with(4);
        k.set_priority(2, 9);
        k.set_priority(3, 9);
        assert_eq!(k.begin(), 2, "first of the highest priority");
        assert_eq!(k.current, 2);
        assert!(k.invariant_holds());
        let mut k = kernel_with(3);
        assert_eq!(k.begin(), 0, "all equal: the first one");
        let mut k = KernelState::new();
        assert_eq!(k.begin(), NO_THREAD);
    }

    #[test]
    fn yield_hands_over_within_a_priority_but_never_downwards() {
        let mut k = prio_kernel(&[4, 4, 1]);
        let order: Vec<u32> = (0..6)
            .map(|_| ecall(&mut k, SYS_YIELD, 0).0.next_thread_idx)
            .collect();
        assert_eq!(order, [1, 0, 1, 0, 1, 0]);
        // Alone at its level, a yielding thread just keeps the CPU.
        let mut k = prio_kernel(&[7, 1, 1]);
        for _ in 0..5 {
            assert_eq!(ecall(&mut k, SYS_YIELD, 0).0.next_thread_idx, 0);
        }
    }

    #[test]
    fn a_thread_that_becomes_more_important_preempts_at_the_next_trap_and_the_victim_goes_first_again(
    ) {
        let mut k = prio_kernel(&[1, 1, 0]);
        assert_eq!(k.current, 0);
        // Thread 2 is raised above the others (a stand-in for a wake-up of an important thread).
        k.set_priority(2, 9);
        assert_eq!(ecall(&mut k, SYS_PUTC, b'a' as u64).0.next_thread_idx, 2);
        // When it is done, thread 0 resumes before thread 1: it was preempted, not out of turn.
        assert_eq!(ecall(&mut k, SYS_EXIT, 0).0.next_thread_idx, 0);
        assert_eq!(tick(&mut k), 1);
        assert_eq!(tick(&mut k), 0);
    }

    #[test]
    fn fifo_order_survives_a_death_and_a_new_arrival_goes_to_the_back() {
        let mut k = prio_kernel(&[1, 1, 1, 1]);
        let mut order = vec![];
        for step in 0..8 {
            order.push(k.current);
            if step == 2 {
                k.threads[k.current].state = ThreadState::Dead; // thread 2 dies
            }
            tick(&mut k);
        }
        assert_eq!(order, [0, 1, 2, 3, 0, 1, 3, 0]);
    }

    // ---- domains and maximum controlled priority (ADR-0012, seL4 classic scheduler) ----

    fn domain_kernel(domains: &[u8], prios: &[u8], windows: &[(u8, u8)]) -> KernelState {
        let mut k = kernel_with(domains.len());
        for (i, (&d, &p)) in domains.iter().zip(prios).enumerate() {
            k.set_domain(i, d).unwrap();
            assert!(k.set_priority(i, p));
        }
        let w: Vec<DomainWindow> = windows
            .iter()
            .map(|&(domain, ticks)| DomainWindow { domain, ticks })
            .collect();
        k.set_domain_schedule(&w).unwrap();
        k.begin();
        k
    }

    #[test]
    fn domain_windows_split_the_cpu_in_proportion_to_their_length() {
        let mut k = domain_kernel(&[0, 1], &[1, 1], &[(0, 2), (1, 3)]);
        let got = run_ticks(&mut k, 100);
        assert_eq!(&got[..2], &[40, 60], "2:3 for windows of 2 and 3 ticks");
    }

    #[test]
    fn a_high_priority_in_another_domain_does_not_take_the_cpu() {
        // Thread 1 outranks thread 0 by far, but it only runs in its own window.
        let mut k = domain_kernel(&[0, 1], &[1, 200], &[(0, 3), (1, 1)]);
        let got = run_ticks(&mut k, 100);
        assert_eq!(&got[..2], &[75, 25]);
    }

    #[test]
    fn a_domain_with_nothing_to_run_idles_for_its_window() {
        let mut k = domain_kernel(&[0], &[1], &[(0, 1), (1, 1)]);
        assert_eq!(k.current, 0);
        assert_eq!(tick(&mut k), NO_THREAD, "window of domain 1: nobody to run");
        assert!(k.invariant_holds());
        assert_eq!(tick(&mut k), 0, "back to domain 0");
        let mut ran = 0;
        for _ in 0..100 {
            if k.threads[k.current].state == ThreadState::Running {
                ran += 1;
            }
            tick(&mut k);
        }
        assert_eq!(ran, 50, "half of the time is idle");
    }

    #[test]
    fn a_thread_cut_off_by_its_window_resumes_first_unless_its_slice_just_ended() {
        // Two peers in domain 0, window of 3 ticks, slices of 1 tick: 0,1,0 | other | 1,0,1 | ...
        let mut k = domain_kernel(&[0, 0, 1], &[1, 1, 1], &[(0, 3), (1, 1)]);
        let mut order = Vec::new();
        for _ in 0..12 {
            order.push(k.current);
            tick(&mut k);
        }
        assert_eq!(order, [0, 1, 0, 2, 1, 0, 1, 2, 0, 1, 0, 2]);
        // With a slice of 2, thread 0 is cut off in the middle of its slice at the end of a
        // one-tick window and goes first when domain 0 comes round again.
        let mut k = domain_kernel(&[0, 0, 1], &[1, 1, 1], &[(0, 1), (1, 1)]);
        k.set_slice(0, 2);
        let mut order = Vec::new();
        for _ in 0..4 {
            order.push(k.current);
            tick(&mut k);
        }
        assert_eq!(order, [0, 2, 0, 2], "thread 0 keeps its turn over thread 1");
    }

    #[test]
    fn a_woken_thread_waits_for_its_own_domain() {
        let mut k = domain_kernel(&[0, 1], &[1, 1], &[(0, 1), (1, 1)]);
        // Thread 1 (domain 1) sleeps through one of its windows and wakes during domain 0's.
        k.threads[1].state = ThreadState::Blocked;
        k.threads[1].block = BlockReason::Sleep;
        k.threads[1].wake_at = k.ticks + 2;
        assert_eq!(
            tick(&mut k),
            NO_THREAD,
            "domain 1 window with its thread asleep"
        );
        // It wakes on the next tick, which belongs to domain 0: thread 0 runs, not thread 1.
        assert_eq!(tick(&mut k), 0);
        assert_eq!(k.threads[1].state, ThreadState::Runnable);
        assert_eq!(tick(&mut k), 1, "it runs in its own window");
        assert!(k.invariant_holds());
    }

    #[test]
    fn without_a_schedule_domain_zero_runs_as_before() {
        let mut k = prio_kernel(&[2, 2]);
        assert_eq!(k.domain, 0);
        assert_eq!(&run_ticks(&mut k, 10)[..2], &[5, 5]);
    }

    #[test]
    fn domain_arguments_are_checked() {
        let mut k = kernel_with(2);
        assert_eq!(
            k.set_domain(0, NUM_DOMAINS as u8),
            Err(SchedError::BadArgument)
        );
        assert_eq!(k.set_domain(MAX_THREADS - 1, 1), Err(SchedError::NoThread));
        assert_eq!(k.set_domain(MAX_THREADS, 1), Err(SchedError::NoThread));
        assert_eq!(k.set_domain(0, 1), Ok(()));
        let w = |domain, ticks| DomainWindow { domain, ticks };
        assert_eq!(k.set_domain_schedule(&[]), Err(SchedError::BadArgument));
        assert_eq!(
            k.set_domain_schedule(&[w(0, 0)]),
            Err(SchedError::BadArgument)
        );
        assert_eq!(
            k.set_domain_schedule(&[w(NUM_DOMAINS as u8, 1)]),
            Err(SchedError::BadArgument)
        );
        assert_eq!(
            k.set_domain_schedule(&[w(0, 1); MAX_DOMAIN_WINDOWS + 1]),
            Err(SchedError::BadArgument)
        );
        assert_eq!(
            k.set_domain_schedule(&[w(0, 1); MAX_DOMAIN_WINDOWS]),
            Ok(())
        );
        assert_eq!(k.set_domain_schedule(&[w(2, 5)]), Ok(()));
        assert_eq!(k.domain, 2, "the first window is in force at once");
    }

    #[test]
    fn priorities_can_be_set_only_up_to_the_callers_mcp() {
        let mut k = kernel_with(3);
        k.set_mcp_as(0, 1, 10).unwrap();
        assert_eq!(k.set_priority_as(1, 2, 10), Ok(()));
        assert_eq!(k.threads[2].priority, 10);
        assert_eq!(k.set_priority_as(1, 2, 11), Err(SchedError::NotPermitted));
        assert_eq!(k.threads[2].priority, 10, "refused change leaves it alone");
        assert_eq!(k.set_priority_as(1, 1, 11), Err(SchedError::NotPermitted));
        assert_eq!(
            k.set_priority_as(0, 2, 255),
            Ok(()),
            "the default MCP is the top"
        );
        assert_eq!(
            k.set_priority_as(1, MAX_THREADS - 1, 1),
            Err(SchedError::NoThread)
        );
        assert_eq!(
            k.set_priority_as(MAX_THREADS - 1, 2, 1),
            Err(SchedError::NoThread)
        );
    }

    #[test]
    fn an_mcp_can_only_shrink_down_a_chain_of_threads() {
        let mut k = kernel_with(3);
        k.set_mcp_as(0, 1, 50).unwrap();
        assert_eq!(k.set_mcp_as(1, 2, 51), Err(SchedError::NotPermitted));
        assert_eq!(k.set_mcp_as(1, 2, 50), Ok(()));
        assert_eq!(k.set_mcp_as(1, 1, 49), Ok(()), "a thread may lower its own");
        assert_eq!(
            k.set_mcp_as(1, 1, 50),
            Err(SchedError::NotPermitted),
            "but not raise it again"
        );
        assert_eq!(
            k.set_mcp_as(0, MAX_THREADS - 1, 1),
            Err(SchedError::NoThread)
        );
    }

    #[test]
    fn the_invariants_hold_under_random_operations_with_domains() {
        let mut k = domain_kernel(
            &[0, 1, 2, 0, 1, 2, 3, 0],
            &[0, 1, 2, 3, 3, 1, 0, 2],
            &[(0, 2), (1, 1), (2, 3), (3, 1), (0, 1)],
        );
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        let mut ran = [0u32; MAX_THREADS];
        for _ in 0..30_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            match x % 9 {
                0..=4 => {
                    tick(&mut k);
                }
                5 => {
                    ecall(&mut k, SYS_YIELD, 0);
                }
                6 => {
                    let t = (x >> 8) as usize % 8;
                    match k.threads[t].state {
                        ThreadState::Blocked => {
                            k.threads[t].state = ThreadState::Runnable;
                            k.enqueue_tail(t);
                        }
                        ThreadState::Runnable if t != k.current => {
                            k.threads[t].state = ThreadState::Blocked
                        }
                        _ => {}
                    }
                    ecall(&mut k, SYS_PUTC, 0);
                }
                7 => {
                    let t = (x >> 8) as usize % 8;
                    k.set_priority(t, (x >> 16) as u8 % 4);
                    k.set_domain(t, (x >> 24) as u8 % NUM_DOMAINS as u8)
                        .unwrap();
                    ecall(&mut k, SYS_PUTC, 0);
                }
                _ => {
                    tick(&mut k);
                }
            }
            assert!(k.invariant_holds());
            if k.threads[k.current].state == ThreadState::Running {
                assert_eq!(k.threads[k.current].domain, k.domain);
                ran[k.current] += 1;
            }
        }
        assert!(ran.iter().filter(|&&n| n > 0).count() >= 4, "{ran:?}");
    }

    #[test]
    fn the_scheduler_invariants_hold_under_random_operations() {
        // A deterministic pseudo-random walk over ticks, yields, exits, blocking, waking and
        // priority changes. After every step: at most one running thread, work conservation,
        // strict priority, and nothing but the highest-priority runnable work is ever skipped.
        let mut k = prio_kernel(&[0, 1, 2, 3, 3, 1, 0, 2]);
        let mut x = 0x2545_f491_4f6c_dd1du64;
        let mut ran = [0u32; MAX_THREADS];
        for _ in 0..30_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            match x % 11 {
                0..=4 => {
                    tick(&mut k);
                }
                5 | 6 => {
                    ecall(&mut k, SYS_YIELD, 0);
                }
                7 => {
                    // Wake a blocked thread (tail of its queue) or block a random thread.
                    let t = (x >> 8) as usize % 8;
                    match k.threads[t].state {
                        ThreadState::Blocked => {
                            k.threads[t].state = ThreadState::Runnable;
                            k.enqueue_tail(t);
                        }
                        ThreadState::Runnable if t != k.current => {
                            k.threads[t].state = ThreadState::Blocked
                        }
                        _ => {}
                    }
                    ecall(&mut k, SYS_PUTC, 0);
                }
                8 => {
                    let t = (x >> 8) as usize % 8;
                    k.set_priority(t, (x >> 16) as u8 % 4);
                    ecall(&mut k, SYS_PUTC, 0);
                }
                9 => {
                    // Keep at least two threads alive so the walk stays interesting.
                    let alive = k.threads[..8]
                        .iter()
                        .filter(|t| t.state != ThreadState::Dead)
                        .count();
                    if alive > 2 && (x >> 8).is_multiple_of(7) {
                        ecall(&mut k, SYS_EXIT, 0);
                    } else {
                        ecall(&mut k, SYS_PUTC, 0);
                    }
                }
                _ => {
                    let t = (x >> 8) as usize % 8;
                    if k.threads[t].state == ThreadState::Runnable {
                        k.set_slice(t, 1 + (x >> 20) as u8 % 3);
                    }
                    tick(&mut k);
                }
            }
            assert!(k.invariant_holds());
            if k.threads[k.current].state == ThreadState::Running {
                ran[k.current] += 1;
            }
        }
        assert!(ran.iter().filter(|&&n| n > 0).count() >= 3, "{ran:?}");
    }

    // ---- Sleeping (task T3.5) ------------------------------------------------------------

    #[test]
    fn sleep_blocks_the_caller_and_wakes_it_after_exactly_that_many_ticks() {
        let mut k = prio_kernel(&[5, 0]);
        let (a, _) = ecall(&mut k, SYS_SLEEP, 3);
        assert_eq!(
            a.next_thread_idx, 1,
            "the lower-priority thread gets the CPU"
        );
        assert_eq!(k.threads[0].state, ThreadState::Blocked);
        assert_eq!(k.threads[0].block, BlockReason::Sleep);
        assert_eq!(k.threads[0].frame.x[10], ERR_OK);
        assert!(k.invariant_holds());
        assert_eq!(tick(&mut k), 1, "tick 1: still asleep");
        assert_eq!(tick(&mut k), 1, "tick 2: still asleep");
        assert_eq!(
            tick(&mut k),
            0,
            "tick 3: awake, and it outranks thread 1, so it preempts"
        );
        assert_eq!(k.threads[0].block, BlockReason::None);
        assert!(k.invariant_holds());
    }

    #[test]
    fn sleep_zero_is_a_yield() {
        let mut k = prio_kernel(&[1, 1]);
        let (a, _) = ecall(&mut k, SYS_SLEEP, 0);
        assert_eq!(a.next_thread_idx, 1);
        assert_eq!(k.threads[0].state, ThreadState::Runnable);
        assert_eq!(k.threads[0].block, BlockReason::None);
    }

    #[test]
    fn a_woken_thread_waits_for_its_turn_if_it_does_not_outrank_the_runner() {
        let mut k = prio_kernel(&[3, 3]);
        ecall(&mut k, SYS_SLEEP, 1); // thread 0 sleeps, thread 1 runs
        assert_eq!(k.current, 1);
        // The tick wakes thread 0 and also ends thread 1's one-tick slice: 0 goes first.
        assert_eq!(tick(&mut k), 0);
        assert_eq!(k.threads[1].state, ThreadState::Runnable);
    }

    #[test]
    fn sleepers_that_wake_in_the_same_tick_run_in_the_order_they_went_to_sleep_by_index() {
        let mut k = prio_kernel(&[9, 9, 9, 0]);
        ecall(&mut k, SYS_SLEEP, 2); // thread 0
        assert_eq!(k.current, 1);
        ecall(&mut k, SYS_SLEEP, 2); // thread 1 (wakes one tick later than 0 in clock terms)
        assert_eq!(k.current, 2);
        ecall(&mut k, SYS_SLEEP, 1); // thread 2
        assert_eq!(k.current, 3);
        assert_eq!(tick(&mut k), 2, "thread 2 wakes first");
        ecall(&mut k, SYS_SLEEP, 5);
        assert_eq!(k.current, 3);
        assert_eq!(
            tick(&mut k),
            0,
            "threads 0 and 1 wake in the same tick; index order"
        );
        assert_eq!(k.threads[1].state, ThreadState::Runnable);
    }

    #[test]
    fn a_sleeping_thread_never_runs_and_the_clock_counts_ticks() {
        let mut k = prio_kernel(&[2, 1]);
        ecall(&mut k, SYS_SLEEP, 1000);
        for _ in 0..500 {
            assert_eq!(tick(&mut k), 1);
        }
        assert_eq!(k.ticks, 500);
        assert_eq!(k.threads[0].state, ThreadState::Blocked);
    }

    #[test]
    fn a_huge_sleep_does_not_overflow() {
        let mut k = prio_kernel(&[2, 1]);
        k.ticks = u64::MAX - 1;
        ecall(&mut k, SYS_SLEEP, u64::MAX);
        assert_eq!(k.threads[0].wake_at, u64::MAX, "saturates");
        assert_eq!(k.threads[0].state, ThreadState::Blocked);
    }

    #[test]
    fn nothing_runnable_while_everyone_sleeps_reports_no_thread_and_wakes_later() {
        // The production system keeps a lowest-priority idle thread, so this is a corner case:
        // the core reports NO_THREAD, and the sleeper still wakes if the HAL keeps ticking.
        let mut k = prio_kernel(&[1]);
        let (a, _) = ecall(&mut k, SYS_SLEEP, 2);
        assert_eq!(a.next_thread_idx, NO_THREAD);
        assert_eq!(tick(&mut k), NO_THREAD);
        assert_eq!(tick(&mut k), 0);
        assert_eq!(k.threads[0].state, ThreadState::Running);
    }

    #[test]
    fn a_dead_thread_is_never_woken() {
        let mut k = prio_kernel(&[1, 0]);
        ecall(&mut k, SYS_SLEEP, 1);
        k.threads[0].state = ThreadState::Dead;
        assert_eq!(tick(&mut k), 1);
        assert_eq!(k.threads[0].state, ThreadState::Dead);
    }

    #[test]
    fn a_woken_thread_queues_behind_peers_that_were_already_waiting() {
        let mut k = prio_kernel(&[3, 3, 3]);
        ecall(&mut k, SYS_SLEEP, 1); // thread 0 sleeps; 1 runs, 2 has been waiting since boot
        assert_eq!(k.current, 1);
        // The tick wakes 0 and ends 1's slice. Order of arrival: 2 (long ago), 0 (woke), 1.
        assert_eq!(tick(&mut k), 2);
        assert_eq!(tick(&mut k), 0);
        assert_eq!(tick(&mut k), 1);
    }
}
