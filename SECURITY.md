<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Security Policy

TriOS is **research software** and is not suitable for protecting real
assets. No release is audited, and the formal-verification work is incomplete:
see [docs/verification/claims.md](docs/verification/claims.md) for what is, and
what is not, claimed.

## Reporting a vulnerability

Please report suspected vulnerabilities privately rather than in a public
issue, using GitHub's private vulnerability reporting
(*Security* tab, then *Report a vulnerability*) on the repository
`Mahan-Rastegar/TriOS`.

Include the commit hash, how to reproduce, and what you believe the impact is.
You can expect an acknowledgement within 14 days. Fixes for confirmed issues
are credited in the commit message unless you prefer otherwise.

## Scope

In scope: the kernel in `src/`, the user-space components in `user/` and any
that are added later. Out of scope: vulnerabilities in QEMU, OpenSBI, the Rust
toolchain or the documentation site's third-party dependencies (report those
upstream).

## Supported versions

Only the latest commit on `master` is supported.
