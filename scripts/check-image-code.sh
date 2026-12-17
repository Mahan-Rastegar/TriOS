#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Check properties of the code in the linked kernel ELF that no source-level test can see.
#
# 1. No floating-point instruction. The kernel never saves or restores floating-point
#    registers and keeps sstatus.FS off, so a floating-point instruction either traps (in
#    the kernel) or would leak state between threads (in user code). The compiler targets
#    (`riscv64gc`, `-march=rv64gc`) allow such instructions, and a link that keeps unused
#    sections drags hundreds of them in from the compiler's math routines, so this is
#    checked on the final image and not on the sources.
#
# 2. Integer overflow is checked. The release profile sets `overflow-checks = true`, so
#    arithmetic that overflows reaches the panic handler instead of wrapping silently into
#    a plausible wrong address. The image then contains the panic functions the compiler
#    calls for that; if the profile setting is lost, they disappear.
#
# 3. The same two code checks hold for the user programs embedded in the image, which are ELF
#    files of their own (user/): no floating-point instruction, and no loadable segment is both
#    writable and executable (the kernel's loader refuses such a program anyway).
#
# usage: scripts/check-image-code.sh [kernel.elf [user.elf ...]]
set -eu
ELF="${1:-build/kernel.elf}"
[ "$#" -gt 0 ] && shift
READELF="${READELF:-riscv64-linux-gnu-readelf}"
OBJDUMP="${OBJDUMP:-riscv64-linux-gnu-objdump}"
NM="${NM:-riscv64-linux-gnu-nm}"

[ -f "$ELF" ] || { echo "image: '$ELF' not found" >&2; exit 2; }

# Disassemble the kernel's code section and print "<function> <mnemonic>" for every floating-point
# instruction. Every RISC-V floating-point mnemonic starts with 'f' (or 'c.f' when compressed);
# the only integer ones that do are fence, fence.i and fence.tso.
#
# One function is allowed to have one: user_ktest_fault_fp, in the test build's user program
# (user/ktest.S), executes a single floating-point instruction on purpose, to check that a user
# thread, which starts with sstatus.FS off, is killed for it. It is matched by exact name.
fp_scan() {
    "$OBJDUMP" -d "$@" | awk -F'\t' '
    /^[0-9a-f]+ <.*>:/ { sym = $0; sub(/^[0-9a-f]+ </, "", sym); sub(/>:.*$/, "", sym); next }
    NF >= 3 {
        split($3, m, " ")
        if (m[1] ~ /^(c\.)?f/ && m[1] !~ /^fence/ && sym != "user_ktest_fault_fp") print sym " " m[1]
    }'
}

report_fp() {
    what="$1"; fp="$2"
    count=$(printf '%s\n' "$fp" | wc -l)
    funcs=$(printf '%s\n' "$fp" | awk '{ print $1 }' | sort -u | wc -l)
    echo "image: $count floating-point instructions in $funcs functions of $what:" >&2
    printf '%s\n' "$fp" | awk '{ print $1 }' | sort | uniq -c | sort -rn | head -8 >&2
    echo "image: the kernel does not save floating-point state (HAL contract H17)" >&2
    exit 1
}

fp="$(fp_scan -j .text "$ELF")"
[ -z "$fp" ] || report_fp "the kernel code" "$fp"

for user in "$@"; do
    [ -f "$user" ] || { echo "image: user program '$user' not found" >&2; exit 2; }
    fp="$(fp_scan -j .text "$user")"
    [ -z "$fp" ] || report_fp "user program $user" "$fp"
    # The flags are the columns between the sizes and the alignment, e.g. "R E" or "RW".
    wx="$("$READELF" -lW "$user" | awk '$1 == "LOAD" {
        f = ""; for (i = 7; i < NF; i++) f = f $i
        if (f ~ /W/ && f ~ /E/) print }')"
    if [ -n "$wx" ]; then
        echo "image: user program $user has a segment that is writable and executable:" >&2
        echo "$wx" >&2
        exit 1
    fi
done

if ! "$NM" "$ELF" | grep -q 'panic_const_add_overflow'; then
    echo "image: no overflow-check panic function in the image; is 'overflow-checks = true' still" >&2
    echo "image: set in [profile.release] of src/kernel/Cargo.toml?" >&2
    exit 1
fi
echo "image: OK (no floating-point instructions, overflow checks compiled in, $# user program(s) checked)"
