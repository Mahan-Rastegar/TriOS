#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Boot the kernel many times on a multi-hart QEMU machine and check that every boot works.
#
# With -smp N the firmware (OpenSBI) enters the kernel on one hart and keeps the others stopped,
# and which hart that is changes from boot to boot. The kernel has to work on whichever it is:
# it must not assume hart 0, and its interrupt setup must follow the hart it runs on.
#
# A boot passes when
#   - OpenSBI printed its banner (QEMU and the firmware started),
#   - the kernel printed "[kernel] boot hart N" and N is the hart OpenSBI says it booted on,
#   - the two demo threads printed their markers (traps, timer and context switches work),
#   - the typed input was echoed (the UART interrupt reached the hart the kernel runs on),
#   - there was no kernel panic.
# The test passes when every boot passed and at least one boot was on a hart other than 0.
# The firmware's choice is not under our control, so if it keeps picking hart 0 the script keeps
# booting, up to MAX_BOOTS, before it gives up and says the test did not test anything.
#
# Environment overrides:
#   QEMU         qemu binary                     (default: qemu-system-riscv64)
#   KERNEL       kernel ELF                      (default: build/kernel.elf)
#   SMP          harts in the machine            (default: 4)
#   BOOTS        boots to run                    (default: 12)
#   MAX_BOOTS    most boots while waiting for a hart other than 0   (default: 40)
#   TIMEOUT      seconds per boot                (default: 5)
#   INPUT_DELAY  seconds before typing           (default: 2)
set -u

QEMU="${QEMU:-qemu-system-riscv64}"
KERNEL="${KERNEL:-build/kernel.elf}"
SMP="${SMP:-4}"
BOOTS="${BOOTS:-12}"
MAX_BOOTS="${MAX_BOOTS:-40}"
TIMEOUT="${TIMEOUT:-5}"
INPUT_DELAY="${INPUT_DELAY:-2}"

if [ ! -f "$KERNEL" ]; then
    echo "smp-boot: kernel image '$KERNEL' not found (run 'make' first)" >&2
    exit 2
fi

out="$(mktemp)"
trap 'rm -f "$out"' EXIT

declare -A boots_on      # hart id -> number of boots on it
boots=0
failed=0
other=0                  # boots on a hart other than 0

# Print why the boot recorded in $out failed, or nothing if it passed.
check_boot() {
    if grep -aq 'KERNEL PANIC' "$out"; then echo "kernel panic"; return; fi
    if [ -z "$fw_hart" ]; then echo "no OpenSBI banner"; return; fi
    if [ -z "$kernel_hart" ]; then
        if grep -aq '^\[kernel\]' "$out"; then
            echo "the kernel did not report its boot hart"
        else
            echo "the kernel printed nothing (OpenSBI booted hart $fw_hart)"
        fi
        return
    fi
    if [ "$kernel_hart" != "$fw_hart" ]; then
        echo "the kernel says hart $kernel_hart, OpenSBI says hart $fw_hart"; return
    fi
    local ping pong
    ping=$(grep -ao '\[PING\]' "$out" | wc -l)
    pong=$(grep -ao '\[PONG\]' "$out" | wc -l)
    if [ "$ping" -lt 2 ] || [ "$pong" -lt 2 ]; then echo "threads did not run (PING=$ping PONG=$pong)"; return; fi
    if ! grep -aqF "[uart] rx 'H' (0x48)" "$out"; then echo "typed input was not echoed"; return; fi
}

while :; do
    if [ "$boots" -ge "$BOOTS" ] && { [ "$other" -gt 0 ] || [ "$boots" -ge "$MAX_BOOTS" ]; }; then
        break
    fi
    boots=$((boots + 1))

    # QEMU never exits on its own, so `timeout` ends it; status 124 is expected.
    ( sleep "$INPUT_DELAY"; printf 'Hi' ) | \
        timeout "$TIMEOUT" "$QEMU" -machine virt -smp "$SMP" -nographic -kernel "$KERNEL" >"$out" 2>&1
    rc=$?
    tr -d '\r' <"$out" >"$out.clean" && mv "$out.clean" "$out"

    fw_hart=$(grep -a 'Boot HART ID' "$out" | head -1 | sed 's/.*: *//')
    kernel_hart=$(grep -a '^\[kernel\] boot hart ' "$out" | head -1 | awk '{ print $4 }')

    why=""
    if [ "$rc" -ne 124 ] && [ "$rc" -ne 0 ]; then
        why="QEMU exited early with status $rc"
    else
        why="$(check_boot)"
    fi

    hart="${fw_hart:-?}"
    boots_on[$hart]=$(( ${boots_on[$hart]:-0} + 1 ))
    if [ "$hart" != "0" ] && [ "$hart" != "?" ]; then other=$((other + 1)); fi

    if [ -n "$why" ]; then
        failed=$((failed + 1))
        echo "smp-boot: boot $boots on hart $hart FAILED: $why" >&2
        if [ "$failed" -eq 1 ]; then
            echo "---- serial output of the first failed boot (last 12 lines) ----" >&2
            tail -n 12 "$out" >&2
            echo "-----------------------------------------------------------------" >&2
        fi
    fi
done

summary=""
for hart in $(printf '%s\n' "${!boots_on[@]}" | sort -n); do
    summary="$summary hart $hart: ${boots_on[$hart]};"
done

if [ "$failed" -ne 0 ]; then
    echo "smp-boot: FAILED, $failed of $boots boots on -smp $SMP did not work (boots by boot hart:$summary)" >&2
    exit 1
fi
if [ "$other" -eq 0 ]; then
    echo "smp-boot: all $boots boots passed, but OpenSBI always picked hart 0 (boots by boot hart:$summary)." >&2
    echo "smp-boot: that does not test the boot-hart handling; raise MAX_BOOTS or use more harts (SMP)." >&2
    exit 1
fi
echo "smp-boot: OK, $boots boots on -smp $SMP (boots by boot hart:$summary)"
