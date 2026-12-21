#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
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
#   EXPECT    texts that must all appear, separated by '|' (default: the kernel
#             killing the faulty demo thread, and the echo of typed input)
#   INPUT     text typed into the serial console after INPUT_DELAY seconds
#             (default: Hi; set empty to type nothing and drop the echo check)
#   INPUT_DELAY  seconds before typing (default: 3)
set -u

QEMU="${QEMU:-qemu-system-riscv64}"
KERNEL="${KERNEL:-build/kernel.elf}"
TIMEOUT="${TIMEOUT:-8}"
MIN_COUNT="${MIN_COUNT:-2}"
EXPECT="${EXPECT:-[kernel] memory: RAM 0x80000000..0x88000000 (128 MiB)|thread 4 killed: scause=0x2|[kernel] thread 4 address space freed|[uart] rx 'H' (0x48)}"
INPUT="${INPUT-Hi}"
INPUT_DELAY="${INPUT_DELAY:-3}"

if [ ! -f "$KERNEL" ]; then
    echo "smoke: kernel image '$KERNEL' not found (run 'make' first)" >&2
    exit 2
fi

out="$(mktemp)"
trap 'rm -f "$out"' EXIT

# QEMU never exits on its own, so `timeout` ends it; exit status 124 is expected.
# The subshell types INPUT into the serial console, which exercises the UART interrupt.
( sleep "$INPUT_DELAY"; printf '%s' "$INPUT" ) | \
    timeout "$TIMEOUT" "$QEMU" -machine virt -nographic -kernel "$KERNEL" >"$out" 2>&1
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
idle=$(grep -ao '\[IDLE\]' "$out" | wc -l)
hello=$(grep -ao '\[HELLO\] #[0-9]*: the server says "hello" (badge 7)' "$out" | wc -l)
# PING and PONG sleep between lines, so the lowest-priority thread must get the CPU meanwhile.
if [ "$ping" -lt "$MIN_COUNT" ] || [ "$pong" -lt "$MIN_COUNT" ] || [ "$idle" -lt "$MIN_COUNT" ]; then
    echo "smoke: expected >= $MIN_COUNT of each marker, saw PING=$ping PONG=$pong IDLE=$idle" >&2
    echo "---- serial output ----" >&2
    cat "$out" >&2
    exit 1
fi
# The root task makes an endpoint and gives it to the client, which calls the server over IPC.
if ! grep -aq '\[INIT\] hello server ready' "$out" || [ "$hello" -lt "$MIN_COUNT" ]; then
    echo "smoke: the hello server did not answer the client over IPC (answers seen: $hello)" >&2
    echo "---- serial output ----" >&2
    cat "$out" >&2
    exit 1
fi

if [ -z "$INPUT" ]; then
    EXPECT="${EXPECT%%|*}"   # without input there is no echo to look for
fi
IFS='|' read -ra wanted <<<"$EXPECT"
for text in "${wanted[@]}"; do
    if ! grep -aqF -- "$text" "$out"; then
        echo "smoke: expected text not found: $text" >&2
        echo "---- serial output ----" >&2
        cat "$out" >&2
        exit 1
    fi
done

echo "smoke: OK (PING=$ping PONG=$pong IDLE=$idle HELLO=$hello in ${TIMEOUT}s)"
