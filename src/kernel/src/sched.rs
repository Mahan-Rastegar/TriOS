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

#[repr(C)]
#[derive(Copy, Clone)]
pub struct HalAction {
    pub next_satp: u64,
    pub next_timer_cmp: u64,
    pub next_thread_idx: u32,
    pub flush_tlb: u8,
    pub ack_external_irq: u8,
}

pub const NUM_THREADS: usize = 2;

const SCAUSE_INTERRUPT_BIT: u64 = 1 << 63;
const SCAUSE_SUPERVISOR_TIMER: u64 = SCAUSE_INTERRUPT_BIT | 5;
const SCAUSE_ECALL_FROM_U: u64 = 8;

const UMODE_INITIAL_SSTATUS: u64 = 1 << 5;

const TIMER_TICK_INTERVAL: u64 = 1_000_000;

const SYS_PUTC: u64 = 1;
const SYS_YIELD: u64 = 2;

pub struct KernelState {
    pub threads: [TrapFrame; NUM_THREADS],
    pub current: usize,
}

impl KernelState {
    pub const fn new() -> Self {
        Self {
            threads: [TrapFrame::new(), TrapFrame::new()],
            current: 0,
        }
    }

    pub fn init(&mut self, entry0: u64, entry1: u64) {
        self.threads[0] = TrapFrame::new();
        self.threads[0].sepc = entry0;
        self.threads[0].sstatus = UMODE_INITIAL_SSTATUS;

        self.threads[1] = TrapFrame::new();
        self.threads[1].sepc = entry1;
        self.threads[1].sstatus = UMODE_INITIAL_SSTATUS;

        self.current = 0;
    }

    pub fn handle_trap(&mut self, scause: u64, _stval: u64) -> (HalAction, Option<u8>) {
        let mut out_char: Option<u8> = None;
        let mut next_timer_cmp: u64 = 0;

        if scause == SCAUSE_ECALL_FROM_U {
            self.threads[self.current].sepc = self.threads[self.current].sepc.wrapping_add(4);

            let syscall_id = self.threads[self.current].x[17];
            let arg0 = self.threads[self.current].x[10];

            match syscall_id {
                SYS_PUTC => {
                    out_char = Some((arg0 & 0xFF) as u8);
                }
                SYS_YIELD => {
                    self.current = (self.current + 1) % NUM_THREADS;
                }
                _ => {
                    self.threads[self.current].x[10] = u64::MAX;
                }
            }
        } else if scause == SCAUSE_SUPERVISOR_TIMER {
            self.current = (self.current + 1) % NUM_THREADS;
            next_timer_cmp = TIMER_TICK_INTERVAL;
        } else {
            panic!("Unhandled trap");
        }

        let action = HalAction {
            next_satp: 0,
            next_timer_cmp,
            next_thread_idx: self.current as u32,
            flush_tlb: 0,
            ack_external_irq: 0,
        };

        (action, out_char)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTRY0: u64 = 0x1000;
    const ENTRY1: u64 = 0x2000;

    fn kernel() -> KernelState {
        let mut k = KernelState::new();
        k.init(ENTRY0, ENTRY1);
        k
    }

    /// Make the current thread execute `ecall` with the given syscall id and a0.
    fn ecall(k: &mut KernelState, id: u64, a0: u64) -> (HalAction, Option<u8>) {
        let cur = k.current;
        k.threads[cur].x[17] = id;
        k.threads[cur].x[10] = a0;
        k.handle_trap(SCAUSE_ECALL_FROM_U, 0)
    }

    #[test]
    fn init_sets_entry_points_and_user_mode_status() {
        let k = kernel();
        assert_eq!(k.current, 0);
        assert_eq!(k.threads[0].sepc, ENTRY0);
        assert_eq!(k.threads[1].sepc, ENTRY1);
        assert_eq!(k.threads[0].sstatus, UMODE_INITIAL_SSTATUS);
        assert_eq!(k.threads[1].sstatus, UMODE_INITIAL_SSTATUS);
    }

    #[test]
    fn putc_outputs_low_byte_and_skips_the_ecall() {
        let mut k = kernel();
        let (action, out) = ecall(&mut k, SYS_PUTC, 0x1_41);
        assert_eq!(out, Some(0x41));
        assert_eq!(k.threads[0].sepc, ENTRY0 + 4);
        assert_eq!(action.next_thread_idx, 0);
        assert_eq!(action.next_timer_cmp, 0);
    }

    #[test]
    fn yield_rotates_round_robin() {
        let mut k = kernel();
        let (a, _) = ecall(&mut k, SYS_YIELD, 0);
        assert_eq!(a.next_thread_idx, 1);
        let (a, _) = ecall(&mut k, SYS_YIELD, 0);
        assert_eq!(a.next_thread_idx, 0);
    }

    #[test]
    fn unknown_syscall_returns_all_ones_in_a0() {
        let mut k = kernel();
        let (_, out) = ecall(&mut k, 999, 0);
        assert_eq!(out, None);
        assert_eq!(k.threads[0].x[10], u64::MAX);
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
}
