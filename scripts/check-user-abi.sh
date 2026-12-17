#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# The Rust runtime for user programs (user/src/lib.rs) repeats the system call numbers and error
# codes of include/abi/trios_abi.h, because Rust cannot include a C header. This compares the
# two so that they cannot drift apart.
#
# usage: scripts/check-user-abi.sh
set -eu
HDR=include/abi/trios_abi.h
RS=user/src/lib.rs

# "#define SYS_PUTC      1   /* ... */"  ->  "SYS_PUTC 1"
from_header=$(sed -n 's/^#define \(SYS_[A-Z_]*\|ERR_[A-Z_]*\)[[:space:]]\+\([0-9]\+\).*/\1 \2/p' "$HDR" |
    grep -v -e '^SYS_NATIVE_MAX ' -e '^SYS_PERSONALITY_MIN ' -e '^SYS_KTEST_DONE ' | sort)
# "pub const SYS_PUTC: usize = 1;"  ->  "SYS_PUTC 1"
from_rust=$(sed -n 's/^pub const \(SYS_[A-Z_]*\|ERR_[A-Z_]*\): usize = \([0-9]\+\);/\1 \2/p' "$RS" | sort)

# The Rust side defines only what a user program can use today; each of its constants must
# match the header exactly.
status=0
echo "$from_rust" | while read -r name value; do
    want=$(echo "$from_header" | awk -v n="$name" '$1 == n { print $2 }')
    if [ "$want" != "$value" ]; then
        echo "abi: $name is $value in $RS but '${want:-missing}' in $HDR" >&2
        echo bad > "$RS.abi-bad"
    fi
done
if [ -f "$RS.abi-bad" ]; then rm -f "$RS.abi-bad"; exit 1; fi
n=$(echo "$from_rust" | wc -l)
[ "$n" -ge 5 ] || { echo "abi: found only $n constants in $RS (parse problem?)" >&2; exit 1; }
echo "abi: OK ($n constants match $HDR)"
