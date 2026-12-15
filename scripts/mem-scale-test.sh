#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Boot the kernel on machines with different amounts and shapes of RAM, and check what it says.
#
# The kernel's memory bookkeeping has to cost the same on a 128 MiB machine as on a 64 GiB one
# (ADR-0011), and nothing the firmware reports may be dropped without a word. This script checks
# both on the real kernel, under QEMU:
#
#   - plain machines of 128 MiB up to 300 GiB (QEMU gives the guest the memory lazily, so it
#     costs the host almost nothing; the kernel only ever touches the first 18 MiB or so);
#   - machines QEMU cannot make by itself, built by rewriting the device tree
#     (scripts/dtb-memory.py): separate banks, RAM above what Sv39 reaches, RAM inside the user
#     window, ranges the firmware reserves, more banks than the kernel keeps, and a tree that
#     puts the kernel outside RAM, which must stop the boot.
#
# A boot passes when the log has the lines the scenario expects, the bookkeeping is bounded
# (pool, frame table and untyped table do not grow with RAM, and usable memory = pool + untyped
# memory), the demo threads ran (PING and PONG appear), and there is no kernel panic. The
# scenario that must fail passes when the kernel panics with the expected message and runs
# nothing.
#
# Environment overrides:
#   QEMU      qemu binary                  (default: qemu-system-riscv64)
#   KERNEL    kernel ELF                   (default: build/kernel.elf)
#   PYTHON    python 3 interpreter         (default: python3)
#   TIMEOUT   seconds to wait for a boot   (default: 12)
#   ONLY      run only the scenarios whose name contains this text
set -u

QEMU="${QEMU:-qemu-system-riscv64}"
KERNEL="${KERNEL:-build/kernel.elf}"
PYTHON="${PYTHON:-python3}"
TIMEOUT="${TIMEOUT:-12}"
ONLY="${ONLY:-}"

here="$(cd "$(dirname "$0")" && pwd)"
if [ ! -f "$KERNEL" ]; then
    echo "mem-scale: kernel image '$KERNEL' not found (run 'make' first)" >&2
    exit 2
fi
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
log="$work/boot.log"

ran=0
failed=0
reason=""   # why the current scenario failed

fail() { reason="${reason:+$reason; }$1"; }

# Boot until the demo threads have run (or the kernel has stopped, or TIMEOUT passes).
#   boot MEM [DTB_ARGS...]    MEM is what QEMU is asked for; DTB_ARGS, if any, rewrite the tree.
boot() {
    local mem="$1"
    shift
    local args=(-nographic -kernel "$KERNEL")
    if [ "$mem" = 128M ]; then
        args+=(-machine virt -m "$mem")
    else
        # No reservation of host memory: only what the guest touches is ever allocated.
        args+=(-machine virt,memory-backend=m0 -m "$mem"
               -object "memory-backend-ram,id=m0,size=$mem,reserve=off")
    fi
    if [ "$#" -gt 0 ]; then
        "$QEMU" -machine virt,dumpdtb="$work/base.dtb" -m 128M -nographic >/dev/null 2>&1
        "$PYTHON" -I "$here/dtb-memory.py" "$work/base.dtb" "$work/test.dtb" "$@" || return 1
        args+=(-dtb "$work/test.dtb")
    fi
    : >"$log"
    "$QEMU" "${args[@]}" >"$log" 2>&1 &
    local pid=$! waited=0
    while kill -0 "$pid" 2>/dev/null && [ "$waited" -lt $((TIMEOUT * 10)) ]; do
        if grep -aq 'KERNEL PANIC' "$log" || grep -aq '\[PONG\]' "$log"; then
            sleep 0.3 # let the rest of the line out
            break
        fi
        sleep 0.1
        waited=$((waited + 1))
    done
    kill "$pid" 2>/dev/null
    wait "$pid" 2>/dev/null
    tr -d '\r' <"$log" >"$log.clean"
    return 0
}

has() { grep -aqF -- "$1" "$log.clean"; }

expect() { has "$1" || fail "missing: $1"; }

reject() { ! has "$1" || fail "unexpected: $1"; }

# The demo threads ran and the kernel did not panic.
expect_running() {
    reject 'KERNEL PANIC'
    expect '[kernel] threads:'
    expect '[PING]'
    expect '[PONG]'
}

# The kernel's bookkeeping does not depend on the amount of RAM, and adds up.
expect_bounded_bookkeeping() {
    local usable_mib ranges pool_kib blocks untyped_mib total
    read -r usable_mib ranges pool_kib < <(
        sed -n -E 's/^\[kernel\] memory: ([0-9]+) MiB usable in ([0-9]+) range\(s\), pool 0x[0-9a-f]+\.\.0x[0-9a-f]+ \(([0-9]+) KiB\)$/\1 \2 \3/p' "$log.clean" | head -n 1)
    read -r blocks untyped_mib < <(
        sed -n -E 's/^\[kernel\] untyped: ([0-9]+) blocks, ([0-9]+) MiB .*$/\1 \2/p' "$log.clean" | head -n 1)
    total="$(sed -n -E 's/^\[kernel\] frames: [0-9]+ free of ([0-9]+) .*$/\1/p' "$log.clean" | head -n 1)"
    if [ -z "${usable_mib:-}" ] || [ -z "${blocks:-}" ] || [ -z "${total:-}" ]; then
        fail "the memory summary lines are missing or changed"
        return
    fi
    # The pool is at most 16 MiB plus 2 MiB of rounding; the frame table holds 8192 frames.
    [ "$pool_kib" -le 18432 ] || fail "pool is $pool_kib KiB, over 18432"
    [ "$total" -le 8192 ] || fail "$total frames, over the table size of 8192"
    [ "$blocks" -le 64 ] || fail "$blocks untyped blocks, more than a real machine needs"
    # usable = pool + untyped, to within the rounding of the printed MiB values (under 1 MiB).
    local diff=$((untyped_mib * 1024 + pool_kib - usable_mib * 1024))
    [ "${diff#-}" -lt 1024 ] || fail "usable $usable_mib MiB != pool $pool_kib KiB + untyped $untyped_mib MiB"
    BOOKKEEPING="usable $usable_mib MiB in $ranges range(s), pool $pool_kib KiB, $total frames, $blocks untyped blocks"
}

scenario() {
    local name="$1"
    shift
    if [ -n "$ONLY" ] && [[ "$name" != *"$ONLY"* ]]; then
        return 1
    fi
    ran=$((ran + 1))
    reason=""
    BOOKKEEPING=""
    return 0
}

finish() {
    if [ -z "$reason" ]; then
        printf 'ok    %-38s %s\n' "$1" "$BOOKKEEPING"
    else
        printf 'FAIL  %-38s %s\n' "$1" "$reason"
        failed=$((failed + 1))
        echo "----- serial output of the failed boot (last 30 lines) -----" >&2
        tail -n 30 "$log.clean" >&2
        echo "-----" >&2
    fi
}

# plain NAME MEM RAM_LINE [EXPECTED_TEXT [UNEXPECTED_TEXT]]: an ordinary QEMU machine with MEM
# of RAM (QEMU puts it at 0x80000000).
plain() {
    local name="$1" mem="$2" ram="$3" extra="${4:-}" unwanted="${5:-}"
    scenario "plain $name" || return 0
    boot "$mem" || fail "could not start QEMU"
    expect "[kernel] memory: RAM $ram"
    [ -z "$extra" ] || expect "$extra"
    [ -z "$unwanted" ] || reject "$unwanted"
    expect_running
    expect_bounded_bookkeeping
    finish "plain $name"
}

# patched NAME EXPECTED_TEXT... -- DTB_ARGS...: QEMU with 128 MiB and a rewritten device tree.
patched() {
    local name="$1"
    shift
    local expected=()
    while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do
        expected+=("$1")
        shift
    done
    shift
    scenario "tree $name" || return 0
    boot 128M "$@" || fail "could not build the device tree"
    local text
    for text in "${expected[@]}"; do
        expect "$text"
    done
    expect_running
    expect_bounded_bookkeeping
    finish "tree $name"
}

plain "128 MiB (the default)" 128M "0x80000000..0x88000000 (128 MiB), kernel 0x80200000.."
plain "2 GiB" 2G "0x80000000..0x100000000 (2048 MiB)"
plain "4 GiB" 4G "0x80000000..0x180000000 (4096 MiB)"
plain "16 GiB" 16G "0x80000000..0x480000000 (16384 MiB)"
plain "64 GiB" 64G "0x80000000..0x1080000000 (65536 MiB)"
# RAM starts at 2 GiB, so 254 GiB of it ends exactly where Sv39's identity map does (256 GiB).
plain "254 GiB (all Sv39 reaches)" 254G "0x80000000..0x4000000000 (260096 MiB)" \
    "" "cannot be identity-mapped"
plain "255 GiB (1 GiB too much, said so)" 255G "0x80000000..0x4000000000 (260096 MiB)" \
    "[kernel] warning: 1024 MiB of RAM at or above 0x4000000000 cannot be identity-mapped"
plain "300 GiB (46 GiB too much, said so)" 300G "0x80000000..0x4000000000 (260096 MiB)" \
    "[kernel] warning: 47104 MiB of RAM at or above 0x4000000000 cannot be identity-mapped"

patched "two banks, one 128 GiB away" \
    "[kernel] memory: RAM 0x80000000..0x88000000 (128 MiB)" \
    "[kernel] memory: RAM 0x2000000000..0x3000000000 (65536 MiB)" \
    -- --ram 0x80000000:128M --ram 0x2000000000:64G

patched "reserved ranges split free memory" \
    "[kernel] memory: reserved by the device tree 0x81000000..0x81004000" \
    "[kernel] memory: reserved by the device tree 0x82000000..0x82001000" \
    " usable in 4 range(s)" \
    -- --ram 0x80000000:128M --reserve 0x81000000:0x4000 --memreserve 0x82000000:0x1000

patched "bank above the Sv39 limit" \
    "[kernel] warning: 4096 MiB of RAM at or above 0x4000000000 cannot be identity-mapped" \
    -- --ram 0x80000000:128M --ram 0x4000000000:4G

patched "bank in the user window" \
    "[kernel] warning: 128 MiB of RAM inside the user window 0x40000000..0x80000000 is not used" \
    -- --ram 0x40000000:128M --ram 0x80000000:128M

patched "ten banks, the kernel keeps eight" \
    "[kernel] warning: 2 RAM range(s) in the device tree beyond the first 8 are ignored" \
    -- --ram 0x80000000:128M --ram 0x1000000000:1G --ram 0x1100000000:1G --ram 0x1200000000:1G \
       --ram 0x1300000000:1G --ram 0x1400000000:1G --ram 0x1500000000:1G --ram 0x1600000000:1G \
       --ram 0x1700000000:1G --ram 0x1800000000:1G

# The kernel is not in the RAM the tree describes: the boot must stop, loudly, and run nothing.
if scenario "tree kernel outside RAM stops the boot"; then
    boot 128M --ram 0x90000000:128M || fail "could not build the device tree"
    expect 'KERNEL PANIC'
    expect 'memory plan failed: KernelOutsideRam'
    reject '[PING]'
    reject '[kernel] paging:'
    finish "tree kernel outside RAM stops the boot"
fi

if [ "$ran" -eq 0 ]; then
    echo "mem-scale: no scenario matches ONLY='$ONLY'" >&2
    exit 2
fi
if [ "$failed" -ne 0 ]; then
    echo "mem-scale: $failed of $ran scenarios FAILED"
    exit 1
fi
echo "mem-scale: OK ($ran scenarios)"
