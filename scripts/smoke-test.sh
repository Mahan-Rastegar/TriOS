#!/usr/bin/env bash
# Boot the kernel under QEMU for a few seconds and check the serial output.
#
# Passes when the two demo threads have each printed their marker at least
# MIN_COUNT times (boot, traps, the timer, syscalls and context switching work)
# and the kernel reported killing the deliberately faulty third thread.
# Fails (non-zero exit) on missing output, a kernel panic banner, or QEMU
# failing to start.
#
# Environment overrides:
#   QEMU      qemu binary         (default: qemu-system-riscv64)
#   KERNEL    kernel ELF          (default: build/kernel.elf)
#   TIMEOUT   seconds to run      (default: 8)
#   MIN_COUNT markers required    (default: 2)
#   EXPECT    extra text that must appear (default: the kernel killing the
#             faulting demo thread, which proves a user fault is not fatal)
set -u

QEMU="${QEMU:-qemu-system-riscv64}"
KERNEL="${KERNEL:-build/kernel.elf}"
TIMEOUT="${TIMEOUT:-8}"
MIN_COUNT="${MIN_COUNT:-2}"
EXPECT="${EXPECT:-thread 2 killed: scause=0x2}"

if [ ! -f "$KERNEL" ]; then
    echo "smoke: kernel image '$KERNEL' not found (run 'make' first)" >&2
    exit 2
fi

out="$(mktemp)"
trap 'rm -f "$out"' EXIT

# QEMU never exits on its own, so `timeout` ends it; exit status 124 is expected.
timeout "$TIMEOUT" "$QEMU" -machine virt -nographic -kernel "$KERNEL" \
    </dev/null >"$out" 2>&1
rc=$?
if [ "$rc" -ne 124 ] && [ "$rc" -ne 0 ]; then
    echo "smoke: QEMU exited early with status $rc" >&2
    cat "$out" >&2
    exit 1
fi

# Strip carriage returns so the greps behave the same everywhere.
tr -d '\r' <"$out" >"$out.clean"
mv "$out.clean" "$out"

if grep -aq 'KERNEL PANIC' "$out"; then
    echo "smoke: kernel panic" >&2
    cat "$out" >&2
    exit 1
fi

ping=$(grep -ao '\[PING\]' "$out" | wc -l)
pong=$(grep -ao '\[PONG\]' "$out" | wc -l)
if [ "$ping" -lt "$MIN_COUNT" ] || [ "$pong" -lt "$MIN_COUNT" ]; then
    echo "smoke: expected >= $MIN_COUNT of each marker, saw PING=$ping PONG=$pong" >&2
    echo "---- serial output ----" >&2
    cat "$out" >&2
    exit 1
fi

if [ -n "$EXPECT" ] && ! grep -aqF "$EXPECT" "$out"; then
    echo "smoke: expected text not found: $EXPECT" >&2
    echo "---- serial output ----" >&2
    cat "$out" >&2
    exit 1
fi

echo "smoke: OK (PING=$ping PONG=$pong in ${TIMEOUT}s)"
