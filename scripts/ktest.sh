#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Run the in-kernel test build under QEMU and check its verdict.
#
# The test kernel (make KTEST=1) runs user-mode checks, prints KTEST PASS or
# KTEST FAIL, and powers QEMU off through the test finisher device, so QEMU's own
# exit status is the verdict: 0 = pass, anything else = fail. A hang (for example
# broken preemption) ends in the timeout and also fails.
#
# Environment overrides:
#   QEMU     qemu binary    (default: qemu-system-riscv64)
#   KERNEL   kernel ELF     (default: build-ktest/kernel.elf)
#   TIMEOUT  seconds allowed (default: 20)
set -u

QEMU="${QEMU:-qemu-system-riscv64}"
KERNEL="${KERNEL:-build-ktest/kernel.elf}"
TIMEOUT="${TIMEOUT:-20}"

if [ ! -f "$KERNEL" ]; then
    echo "ktest: kernel image '$KERNEL' not found (run 'make ktest')" >&2
    exit 2
fi

out="$(mktemp)"
trap 'rm -f "$out"' EXIT

timeout "$TIMEOUT" "$QEMU" -machine virt -nographic -kernel "$KERNEL" \
    </dev/null >"$out" 2>&1
rc=$?

tr -d '\r' <"$out" >"$out.clean"
mv "$out.clean" "$out"

fail() {
    echo "ktest: FAIL: $1" >&2
    echo "---- serial output ----" >&2
    cat "$out" >&2
    exit 1
}

[ "$rc" -eq 124 ] && fail "timed out after ${TIMEOUT}s (hang or broken preemption)"
[ "$rc" -ne 0 ] && fail "QEMU exited with status $rc"
grep -aq 'KTEST PASS' "$out" || fail "no KTEST PASS line"
grep -aq 'KTEST FAIL' "$out" && fail "kernel reported a failure"
grep -aq 'KERNEL PANIC' "$out" && fail "kernel panic"
grep -aqF 'thread 1 killed: scause=0x2' "$out" || fail "faulting thread was not reported killed"
grep -aqF 'thread 1 address space freed' "$out" || fail "the killed thread's address space was not freed"
grep -aqF 'LEAK' "$out" && fail "an address space did not return exactly the frames it took"
grep -aqF 'thread 3 exited with status 7' "$out" || fail "exiting thread was not reported"
grep -aqF 'thread 4 exited with status 0' "$out" || fail "isolation thread 4 did not pass (status 99 = its memory was changed)"
grep -aqF 'thread 5 exited with status 0' "$out" || fail "isolation thread 5 did not pass (status 99 = its memory was changed)"

# Memory protection: each misbehaving thread must be killed for the right reason, at the
# right address (see user/ktest.S).
expect_kill() {  # thread scause stval name
    grep -aqE "thread $1 killed: scause=$2 sepc=0x[0-9a-f]+ stval=$3 " "$out" \
        || fail "thread $1 ($4) was not killed with scause=$2 stval=$3"
}
expect_kill 6 0xd 0x40010000 "load from unmapped user address"
expect_kill 7 0xd 0x80200000 "load from kernel memory"
expect_kill 8 0xf 0x40000000 "store to own code"
expect_kill 9 0xc 0x40100000 "execute from data"
# Everything else a user program should not be able to do. The patterns are regular expressions.
any_value='0x[0-9a-f]+'
expect_kill 10 0xf 0x401fbff0 "store below the stack page (overflow)"
expect_kill 11 0xf 0x10000000 "store to the UART"
expect_kill 12 0xc 0x80200000 "jump to kernel code"
expect_kill 13 0xd 0x800000000000 "load from a non-canonical address"
# The specification says store/AMO address misaligned (6); QEMU 8.2 reports load misaligned (4).
expect_kill 14 '0x[46]' 0x40100001 "misaligned AMO"
expect_kill 15 0x2 "$any_value" "write to satp (illegal instruction)"
expect_kill 16 0x2 "$any_value" "sret in user mode (illegal instruction)"
expect_kill 17 0x3 "$any_value" "ebreak (breakpoint)"
expect_kill 18 0x2 "$any_value" "floating-point instruction with sstatus.FS off (illegal instruction)"

# Threads made from untyped memory by thread 0: the first two free slots are 19 and, because the
# dead thread 19 is still named by its capability, 20.
grep -aqF 'thread 19 exited with status 0' "$out" || fail "the thread made in the checker's space did not run"
expect_kill 20 0xc 0x40000000 "first instruction of a thread in an empty address space"

# The end-to-end loader case (PROPOSED-4-H): thread 0 wrote code into a frame at 0x40200000
# through its own boot address-space capability, mapped that frame read-execute in a new address
# space and started a thread on it. The marker is printed by that code and by nothing else.
# That thread is the second user of thread slot 20, which expect_kill 20 above already saw die;
# the in-kernel test then requires slot 20 to be alive again at the end (KTEST_EXPECTED_DEAD_MASK).
grep -aqF 'LOADER:OK' "$out" \
    || fail "the code written at 0x40200000 did not run in the new address space"

echo "ktest: OK"
