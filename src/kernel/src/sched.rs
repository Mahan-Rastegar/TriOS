//! Thread table, scheduler and trap handling: the pure, hardware-free kernel core.
//!
//! Everything here is a deterministic function of the kernel state and the trap
//! that just happened. Hardware effects are described as data (`HalAction`) and
//! carried out by the C HAL. Keep it that way: this is the part that will be
//! translated to Lean (see ADR-0002 and ADR-0003).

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
}

/// Size of the fixed thread table.
pub const MAX_THREADS: usize = 8;

/// Value of `HalAction::next_thread_idx` when no thread is runnable.
pub const NO_THREAD: u32 = u32::MAX;

const SCAUSE_INTERRUPT_BIT: u64 = 1 << 63;
const SCAUSE_SUPERVISOR_TIMER: u64 = SCAUSE_INTERRUPT_BIT | 5;
const SCAUSE_ECALL_FROM_U: u64 = 8;

const UMODE_INITIAL_SSTATUS: u64 = 1 << 5;

const TIMER_TICK_INTERVAL: u64 = 1_000_000;

const SYS_PUTC: u64 = 1;
const SYS_YIELD: u64 = 2;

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
    /// Waiting for an event (not used yet: IPC and interrupts come in Phase 4).
    Blocked,
    /// Finished or killed; the slot is not reused yet.
    Dead,
}

#[derive(Copy, Clone)]
pub struct Thread {
    pub frame: TrapFrame,
    pub state: ThreadState,
}

impl Thread {
    pub const fn new() -> Self {
        Self {
            frame: TrapFrame::new(),
            state: ThreadState::Inactive,
        }
    }
}

impl Default for Thread {
    fn default() -> Self {
        Self::new()
    }
}

pub struct KernelState {
    pub threads: [Thread; MAX_THREADS],
    /// Index of the thread that is (or was last) running.
    pub current: usize,
}

impl KernelState {
    pub const fn new() -> Self {
        Self {
            threads: [Thread::new(); MAX_THREADS],
            current: 0,
        }
    }

    /// Create one runnable user thread per entry point (at most `MAX_THREADS`)
    /// and make the first one `Running`. Returns its index, or `NO_THREAD` if
    /// there are no entry points.
    pub fn init(&mut self, entries: &[u64]) -> u32 {
        *self = Self::new();
        for (slot, &entry) in self.threads.iter_mut().zip(entries) {
            slot.frame.sepc = entry;
            slot.frame.sstatus = UMODE_INITIAL_SSTATUS;
            slot.state = ThreadState::Runnable;
        }
        self.current = 0;
        if self.threads[0].state == ThreadState::Runnable {
            self.threads[0].state = ThreadState::Running;
            0
        } else {
            NO_THREAD
        }
    }

    /// Round-robin: the first `Runnable` thread after `current`, wrapping around.
    /// `current` itself is considered last, so a lone runnable thread keeps running.
    fn pick_next(&self) -> Option<usize> {
        (1..=MAX_THREADS)
            .map(|offset| (self.current + offset) % MAX_THREADS)
            .find(|&i| self.threads[i].state == ThreadState::Runnable)
    }

    /// Give the CPU to the next runnable thread. The current thread, if it is
    /// still `Running`, becomes `Runnable`. Returns the chosen index or `NO_THREAD`.
    fn schedule(&mut self) -> u32 {
        if self.threads[self.current].state == ThreadState::Running {
            self.threads[self.current].state = ThreadState::Runnable;
        }
        match self.pick_next() {
            Some(next) => {
                self.threads[next].state = ThreadState::Running;
                self.current = next;
                next as u32
            }
            None => NO_THREAD,
        }
    }

    /// Mark the current thread `Dead`. The caller must reschedule afterwards.
    pub fn kill_current(&mut self) {
        self.threads[self.current].state = ThreadState::Dead;
    }

    /// The scheduler invariant, checked in tests (and in the in-kernel test build).
    ///
    /// 1. At most one thread is `Running`, and if one is, it is `current`.
    /// 2. The scheduler is work-conserving: if any thread is `Runnable`, one is `Running`.
    pub fn invariant_holds(&self) -> bool {
        let running = self
            .threads
            .iter()
            .filter(|t| t.state == ThreadState::Running)
            .count();
        let any_runnable = self
            .threads
            .iter()
            .any(|t| t.state == ThreadState::Runnable);
        self.current < MAX_THREADS
            && running <= 1
            && (running == 0 || self.threads[self.current].state == ThreadState::Running)
            && (!any_runnable || running == 1)
    }

    pub fn handle_trap(&mut self, scause: u64, _stval: u64) -> (HalAction, Option<u8>) {
        let mut out_char: Option<u8> = None;
        let mut next_timer_cmp: u64 = 0;
        let mut switch = false;

        if scause == SCAUSE_ECALL_FROM_U {
            let frame = &mut self.threads[self.current].frame;
            frame.sepc = frame.sepc.wrapping_add(4);

            let syscall_id = frame.x[17];
            let arg0 = frame.x[10];

            match syscall_id {
                SYS_PUTC => {
                    out_char = Some((arg0 & 0xFF) as u8);
                }
                SYS_YIELD => {
                    switch = true;
                }
                _ => {
                    frame.x[10] = u64::MAX;
                }
            }
        } else if scause == SCAUSE_SUPERVISOR_TIMER {
            switch = true;
            next_timer_cmp = TIMER_TICK_INTERVAL;
        } else {
            panic!("Unhandled trap");
        }

        let next_thread_idx = if switch || self.threads[self.current].state != ThreadState::Running
        {
            self.schedule()
        } else {
            self.current as u32
        };

        let action = HalAction {
            next_satp: 0,
            next_timer_cmp,
            next_thread_idx,
            flush_tlb: 0,
            ack_external_irq: 0,
        };

        (action, out_char)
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
    fn ecall(k: &mut KernelState, id: u64, a0: u64) -> (HalAction, Option<u8>) {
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
        assert_eq!(out, Some(0x41));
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

    #[test]
    fn unknown_syscall_returns_all_ones_in_a0() {
        let mut k = kernel();
        let (_, out) = ecall(&mut k, 999, 0);
        assert_eq!(out, None);
        assert_eq!(k.threads[0].frame.x[10], u64::MAX);
    }

    #[test]
    fn timer_interrupt_rotates_and_rearms_the_timer() {
        let mut k = kernel();
        let (a, out) = k.handle_trap(SCAUSE_SUPERVISOR_TIMER, 0);
        assert_eq!(out, None);
        assert_eq!(a.next_thread_idx, 1);
        assert_eq!(a.next_timer_cmp, TIMER_TICK_INTERVAL);
    }

    #[test]
    #[should_panic(expected = "Unhandled trap")]
    fn unexpected_trap_panics_today() {
        // Documents current behaviour; replaced by "the thread is killed" in T1.2.
        let mut k = kernel();
        k.handle_trap(2, 0);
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
                let action = match rng.next() % 5 {
                    0 => ecall(&mut k, SYS_YIELD, 0).0,
                    1 => ecall(&mut k, SYS_PUTC, rng.next()).0,
                    2 => ecall(&mut k, rng.next() % 50, 0).0,
                    3 => {
                        k.kill_current();
                        k.handle_trap(SCAUSE_SUPERVISOR_TIMER, 0).0
                    }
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
}
