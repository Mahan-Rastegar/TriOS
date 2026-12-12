# SPDX-License-Identifier: GPL-3.0-or-later
# Development environment for TriOS: cross toolchain, QEMU, pinned Rust.
#   docker build -t trios-dev .
#   docker run --rm -it -v "$PWD":/work -w /work trios-dev make run
FROM ubuntu:24.04

ENV DEBIAN_FRONTEND=noninteractive

RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates curl git make \
      gcc-riscv64-linux-gnu binutils-riscv64-linux-gnu \
      qemu-system-misc gdb-multiarch \
 && rm -rf /var/lib/apt/lists/*

# Ubuntu 24.04 ships an unprivileged user `ubuntu` (uid 1000).
USER ubuntu
ENV HOME=/home/ubuntu
ENV PATH=/home/ubuntu/.cargo/bin:$PATH

# Install rustup without a toolchain, then let it install exactly what
# rust-toolchain.toml asks for (compiler, target, rustfmt, clippy).
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
      | sh -s -- -y --default-toolchain none --profile minimal
COPY --chown=ubuntu:ubuntu rust-toolchain.toml /tmp/toolchain/rust-toolchain.toml
RUN cd /tmp/toolchain && rustup show active-toolchain || rustup toolchain install \
 && rm -rf /tmp/toolchain

# Phase 5 will add: elan (Lean 4), Charon and Aeneas at pinned commits.

WORKDIR /work
CMD ["bash"]
