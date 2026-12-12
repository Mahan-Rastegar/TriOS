<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ADR-0007: System call result convention: error in a0, value in a1

- **Status:** accepted
- **Date:** 2026-12-11

## Context

Phase 1 needs one convention for how every system call reports success and failure
before more calls are added. The roadmap suggested either "value in a0, error in a1" or
negative-errno style. The kernel is meant to be small, capability-based (ADR-0001) and verified.

## Decision

* The call number is in `a7`, arguments in `a0`-`a5`.
* On return `a0` holds an **error code** (0 = success) and `a1` holds the **result value**
  (0 on error). All other registers, including `a7`, are preserved.
* Number 0 is invalid; 1-63 are native calls; 64 and up are reserved for personality servers.

## Alternatives considered

* **Value in `a0`, error in `a1`:** the shape of Go's and some L4 calls. Callers must check
  `a1` even for calls whose value looks valid, which invites ignoring errors.
* **Negative errno in `a0` (Linux):** compact, but it makes the value range ambiguous (a 64-bit
  value in the negative range is indistinguishable from an error) and ties TriOS to Linux's numbers.
* **Error code only, values through memory:** seL4 style. More uniform, but needs the IPC buffer, which
  does not exist until Phase 4. The error-in-`a0` rule is compatible with moving there later.

## Consequences

* "Did it fail?" is always `bnez a0`.
* A Linux personality must translate results (error in `a0`, value in `a1` to a single signed `a0`).
* Preserving all registers except `a0`/`a1` is a promise the verification must keep: it is a
  simple frame condition on the Rust function that handles calls.

## Verification impact

The result convention is a pure function of the thread's saved frame, with a frame condition ("only
x10 and x11 change") that is easy to state as a Lean theorem and is already covered by a unit test.
