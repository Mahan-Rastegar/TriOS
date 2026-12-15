#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Check that the kernel's own protections hold: boot the test kernel once for each fault in the
# kernel-mode battery (hal_main in src/arch/riscv/machine/hardware.c) and look at the verdict.
#
# A boot with "kfault=N" on the kernel command line makes the kernel, with its page table active,
# store to its own code, load from page 0, jump into its data, overflow its stack and so on. The
# trap that follows must carry the right cause and the right address; the kernel compares them
# itself (numerically: the fault report zero-pads scause), prints "KTEST KFAULT PASS case N", and
# powers QEMU off with status 0. This script boots every case, so the battery cannot shrink
# unnoticed, and also checks that a boot that fails shows up as a failure.
#
# Environment overrides:
#   QEMU     qemu binary    (default: qemu-system-riscv64)
#   KERNEL   test kernel    (default: build-ktest/kernel.elf, from `make ktest`)
#   TIMEOUT  seconds per boot (default: 15)
set -u

QEMU="${QEMU:-qemu-system-riscv64}"
KERNEL="${KERNEL:-build-ktest/kernel.elf}"
TIMEOUT="${TIMEOUT:-15}"
# The battery has at least this many cases; fewer means someone removed one.
MIN_CASES=15

if [ ! -f "$KERNEL" ]; then
    echo "kfault: kernel image '$KERNEL' not found (run 'make ktest')" >&2
    exit 2
fi

out="$(mktemp)"
trap 'rm -f "$out"' EXIT

# boot N: run the kernel with kfault=N; sets rc and leaves the serial output, without CRs, in $out
boot() {
    timeout "$TIMEOUT" "$QEMU" -machine virt -nographic -kernel "$KERNEL" \
        -append "kfault=$1" </dev/null >"$out" 2>&1
    rc=$?
    tr -d '\r' <"$out" >"$out.clean"
    mv "$out.clean" "$out"
}

fail() {
    echo "kfault: FAIL: $1" >&2
    echo "---- serial output ----" >&2
    cat "$out" >&2
    exit 1
}

# Case 1 tells how many cases there are.
boot 1
cases="$(sed -n 's/^\[ktest\] kernel fault case 1 of \([0-9][0-9]*\):.*/\1/p' "$out" | head -n 1)"
[ -n "$cases" ] || fail "case 1 did not say how many cases there are (is this a test kernel, built with KTEST=1?)"
[ "$cases" -ge "$MIN_CASES" ] || fail "the battery has $cases cases, at least $MIN_CASES are expected"

n=1
while [ "$n" -le "$cases" ]; do
    [ "$n" -eq 1 ] || boot "$n"
    [ "$rc" -eq 124 ] && fail "case $n timed out after ${TIMEOUT}s"
    grep -aq "^\[ktest\] kernel fault case $n of $cases:" "$out" || fail "case $n did not start"
    grep -aq '^!KERNEL PANIC! trap in kernel mode' "$out" || fail "case $n: no trap report (the access did not fault?)"
    grep -aq "^KTEST KFAULT PASS case $n " "$out" || fail "case $n: wrong cause or address"
    [ "$rc" -eq 0 ] || fail "case $n: QEMU exited with status $rc"
    grep -aq 'KTEST PASS' "$out" && fail "case $n: the normal test ran after the fault"
    name="$(sed -n "s/^\[ktest\] kernel fault case $n of $cases: //p" "$out" | head -n 1)"
    echo "kfault: case $n: $name"
    n=$((n + 1))
done

# A request for a case that does not exist must fail, not pass quietly.
boot $((cases + 1))
[ "$rc" -ne 0 ] || fail "case $((cases + 1)) does not exist but the boot succeeded"
grep -aq "there is no case $((cases + 1))" "$out" || fail "no complaint about a missing case"

# Without kfault the normal test runs and no fault is provoked.
timeout "$TIMEOUT" "$QEMU" -machine virt -nographic -kernel "$KERNEL" </dev/null >"$out" 2>&1
rc=$?
tr -d '\r' <"$out" >"$out.clean"; mv "$out.clean" "$out"
[ "$rc" -eq 0 ] || fail "the normal test failed without kfault (status $rc)"
grep -aq 'kernel fault case' "$out" && fail "a fault was provoked without kfault"

echo "kfault: OK ($cases cases)"
