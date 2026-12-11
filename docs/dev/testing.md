# Testing

TriOS is tested at three levels. Each level catches a different class of bug.

| Level | Command | Runs on | What it covers |
|---|---|---|---|
| 1. Host unit tests | `make test` | your computer | the pure Rust logic: scheduler, thread state machine, syscall results |
| 2. Boot smoke test | `make smoke` | QEMU | the whole stack boots and the demo threads run |
| 3. In-kernel tests | `make ktest` | QEMU | user-mode programs check the real syscall ABI, fault handling and preemption (added later in Phase 1) |

## 1. Host unit tests

The Rust kernel core is a state machine with no hardware access, so it compiles
and runs on the host as an ordinary Rust test binary:

```sh
make test          # cargo test --manifest-path src/kernel/Cargo.toml
```

How it works:

* `src/kernel/src/lib.rs` is `#![cfg_attr(not(test), no_std)]`: `no_std` for the
  kernel, the normal standard library under `cargo test`.
* `ffi.rs` (the C boundary) and the panic handler are compiled only for the
  target (`#[cfg(not(test))]`).
* Tests live next to the code in `#[cfg(test)] mod tests`.

Guidelines:

* Test behaviour through the same entry point the hardware uses
  (`KernelState::handle_trap`), not through internals.
* When a rule is an invariant (for example "the scheduler never picks a thread that
  is not runnable"), write it as a function that returns `bool` and call it in tests.
  Those functions are the seeds of the Lean theorems in Phase 5.
* A test that documents behaviour you plan to change should say so in a comment.

## 2. Smoke test

See [CI](ci.md). `make smoke` boots the kernel for a few seconds and checks the serial output.
