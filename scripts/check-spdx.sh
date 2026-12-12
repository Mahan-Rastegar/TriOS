#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Check that every tracked source, script, config and documentation file carries the
# project's licence identifier (ADR-0006). Binary files, lock files, JSON, ignore files
# and the LICENSE text itself are exempt.
#
# usage: scripts/check-spdx.sh        (run from the repository root)
set -eu
ID="SPDX-License-Identifier: GPL-3.0-or-later"
bad=0
for f in $(git ls-files); do
    case "$f" in
        LICENSE|*.lock|*.json|*.dtb|.gitignore|.dockerignore) continue ;;
    esac
    if ! head -3 "$f" | grep -qF "$ID"; then
        echo "spdx: missing or wrong identifier in $f" >&2
        bad=1
    fi
done
[ "$bad" -eq 0 ] && echo "spdx: OK"
exit "$bad"
