#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Check that every allocated section of the kernel ELF lies inside one of the regions the
# kernel page table maps (see linker.lds and docs/kernel/memory.md). A section outside them
# (for example a stray .srodata or .sbss that the linker placed as an "orphan") would fault
# the first time the kernel touched it.
#
# usage: scripts/check-image-layout.sh [kernel.elf]
set -eu
ELF="${1:-build/kernel.elf}"
NM="${NM:-riscv64-linux-gnu-nm}"
READELF="${READELF:-riscv64-linux-gnu-readelf}"

[ -f "$ELF" ] || { echo "layout: '$ELF' not found" >&2; exit 2; }

sym() { "$NM" "$ELF" | awk -v s="$1" '$3 == s { print "0x" $1 }'; }

# name start end
regions="text $(sym _text_start) $(sym _text_end)
user_text $(sym _user_text_start) $(sym _user_text_end)
rodata $(sym _rodata_start) $(sym _rodata_end)
data $(sym _data_start) $(sym _data_end)
stack $(sym _stack_guard_start) $(sym _kernel_stack_top)"

bad=0
# Allocated sections: lines with an 'A' flag and a non-zero size.
"$READELF" -S -W "$ELF" | sed 's/^ *\[ *[0-9]*\] *//' | awk '
    $1 ~ /^\./ && $2 ~ /^[A-Z_]+$/ && $3 ~ /^[0-9a-f]+$/ && $5 ~ /^[0-9a-f]+$/ {
        for (i = 6; i <= NF; i++) if ($i ~ /^[WAXMSILGTExOop]+$/) { if ($i ~ /A/) print $1, $3, $5; break }
    }' | while read -r name addr size; do
    [ "$size" = "000000" ] && continue
    start=$((0x$addr)); end=$((start + 0x$size)); ok=0
    echo "$regions" | while read -r rname rs re; do
        if [ "$start" -ge $((rs)) ] && [ "$end" -le $((re)) ]; then echo "$rname"; fi
    done | grep -q . && ok=1
    if [ "$ok" -ne 1 ]; then
        echo "layout: section $name (0x$addr + 0x$size) is outside every mapped region" >&2
        echo bad >> "$ELF.layout-bad"
    fi
done
if [ -f "$ELF.layout-bad" ]; then rm -f "$ELF.layout-bad"; exit 1; fi

# The guard page must be exactly one page and directly below the stack.
gs=$(( $(sym _stack_guard_start) )); ge=$(( $(sym _stack_guard_end) )); sb=$(( $(sym _kernel_stack_bottom) ))
[ $((ge - gs)) -eq 4096 ] && [ "$ge" -eq "$sb" ] || { echo "layout: stack guard is not one page below the stack" >&2; exit 1; }
echo "layout: OK"
