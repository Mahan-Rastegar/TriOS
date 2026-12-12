<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Debugging

## Reading a kernel panic

There are two kinds, both printed on the serial console with the banner `!KERNEL PANIC!`.

**A Rust panic** (a bug in the Rust core: failed assertion, out-of-range index, explicit `panic!`):

```text
!KERNEL PANIC! panicked at src/sched.rs:247:13:
Unhandled trap
```

The file, line and column are where the panic happened, followed by the message.

**A trap in kernel mode** (a bug in the assembly or C layer, or a stack overflow). The kernel must
never trap while running its own code, so this is always a bug:

```text
!KERNEL PANIC! trap in kernel mode
  scause=0x0000000000000007
  sepc=0x00000000802002c2
  stval=0x0000000000000000
  ra=0x000000008020003a
  t0=0x0000000080217910
```

| Field | Meaning |
|---|---|
| `scause` | why the trap happened (7 = store access fault, 2 = illegal instruction, 5 = load access fault, 13/15 = page faults, ...). See the RISC-V privileged spec, table "Supervisor cause register values" |
| `sepc` | address of the instruction that trapped |
| `stval` | extra information: the faulting address, or the faulting instruction bits |
| `ra` | return address register at the time: usually the caller of the faulting function |
| `t0` | the user/kernel `t0` that `trap_entry` had swapped away |

Turn `sepc` and `ra` into source lines:

```sh
riscv64-linux-gnu-addr2line -f -e build/kernel.elf 0x802002c2 0x8020003a
riscv64-linux-gnu-objdump -d build/kernel.elf | less    # then search for the address
```

## Tracing

`make TRACE=1` builds the kernel with the `trace` feature. Every trap and every scheduling decision is
printed with a `[trace]` prefix:

```text
[trace] trap scause=0x8 stval=0x0
[trace]   -> run thread 0
```

Trace output interleaves with the demo threads' output on the same serial port. Without the feature
the `ktrace!` calls compile to nothing.

## Printing from kernel code

`kprintln!("x = {:#x}", x)` prints a formatted line on the console (`src/kernel/src/console.rs`). It is
meant for the code that talks to the hardware (`ffi.rs`, the panic handler). The pure scheduler code in
`sched.rs` does not print: it returns events as data, so that it stays testable and verifiable.

## Using gdb

In one terminal:

```sh
make debug            # QEMU starts halted and waits for a debugger on localhost:1234
```

In another:

```sh
gdb-multiarch build/kernel.elf
(gdb) set architecture riscv:rv64
(gdb) target remote :1234
(gdb) break hal_main
(gdb) continue
(gdb) info registers
(gdb) x/8i $pc
(gdb) stepi
```

Useful starting points: `hal_main`, `trap_entry`, `hal_dispatch_trap`, `rust_kernel_handle_trap`.
`p/x $scause`, `p/x $sepc`, `p/x $stval` read the trap CSRs (try `info registers scause` if your gdb lacks the
aliases). `Ctrl-A x` quits QEMU from the first terminal.

QEMU itself can help: `-d int,cpu_reset -D qemu.log` logs every trap, and `-d in_asm` logs executed code.

## Checklist when the kernel does not boot

1. Is OpenSBI's banner printed? If not, QEMU is not running the firmware: check `qemu-system-riscv64 --version`.
2. Does it stop right after "Domain0 Next Mode: S-mode"? Then the kernel at `0x80200000` crashed before the
   UART worked: use `make debug` and break at `_start`.
3. Is output garbled or doubled? The UART is polled; make sure nothing else writes to it concurrently.
4. Did the smoke test fail? Run `make run` and read the console yourself.
