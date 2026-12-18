<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ELF loading

User programs are ordinary statically linked RISC-V ELF64 files, built from the Rust crate in `user/` (one binary per
program: `ping`, `pong`, `bad`, `idle`). The Makefile embeds each file into the kernel image with `.incbin`
(`build/user_images.S`), so there is still no file system; Phase 6 replaces the embedding with a loader server.

## From source to a running thread

```mermaid
flowchart LR
    A["user/src/bin/NAME.rs\n+ user/user.ld"] --> B["NAME.elf\n(rustc, GNU ld)"]
    B --> C[".incbin in\nbuild/user_images.S"]
    C --> D["kernel image\n(.user_images in rodata)"]
    D --> E["elf::parse\n(checks everything)"]
    E --> F["aspace::build_user_space_elf\n(frames, page tables, copy)"]
    F --> G["thread runs in U-mode\nat the ELF entry point"]
```

## What the parser accepts and refuses

`elf::parse(bytes, window_start, window_end)` returns an `Image` (entry point and up to 8 `PT_LOAD` segments) or an
`ElfError`. It reads only the ELF header and the program headers; it never looks at sections, symbols or relocations.

| Accepted | Refused |
|---|---|
| ELF64, little-endian, version 1, `ET_EXEC`, machine RISC-V, 56-byte program headers | other classes or byte orders, `ET_DYN` (would need relocation), other machines |
| `PT_LOAD` inside the user window, not overlapping by page, aligned | `PT_INTERP` and `PT_DYNAMIC` (no dynamic linking), segments outside the window, overlapping pages, misaligned segments |
| read-only, read-write and read-execute segments | writable and executable together; writable without readable |
| entry point 2-byte aligned and inside an executable segment | an odd entry point or one outside code |
| `PT_NULL`, `PT_NOTE`, `PT_TLS` (ignored for now), `PT_GNU_*`, `PT_RISCV_ATTRIBUTES` | more than 8 loadable segments, more than 32 program headers, more than 1024 pages in total, any truncated or inconsistent header |

All arithmetic is checked, so a hostile header cannot make an offset wrap. A program may not reach the stack: its
pages must end below `PROGRAM_LIMIT`, one page under the stack bottom.

## Building the address space

`build_user_space_elf(mem, frames, kernel_root, bytes, asid)`:

1. parse the image;
2. create a root table that shares the kernel's entries;
3. for each segment, take a frame per page, zero it, map it with the segment's permissions, and copy in the part of
   the page that the file provides. The rest (`memsz` beyond `filesz`, so `.bss`) stays zero;
4. map four stack pages ending at `0x4020_0000`, leaving the page below unmapped as a guard.

If anything fails (no frames, bad table walk) every frame taken so far is given back and the error says why
(`LoadError::Elf` or `LoadError::Map`). Tests check that the pool is back at its starting size after each failure.

## Giving the memory back

A thread cannot free the page tables it is running on. When a thread dies, `KernelState::take_dead_space` hands its
`satp` out on a later trap, once, and never the space of the thread that is current. `destroy_user_space` walks the
tables, frees every user frame and every table, and returns the count. The boot log prints
`thread N address space freed: F frames, M free`; if the numbers do not add up the kernel prints `LEAK` (and the
in-kernel test fails).

## Linking a user program

`user/user.ld` puts text at `0x4000_0000` (R X), read-only data on its own page, and data plus bss at `0x4010_0000`
(R W), each segment page aligned, so no segment is both writable and executable. The runtime in `user/src/lib.rs` has
`_start`, the system call wrappers and a panic handler that exits with status 101; `trios::main!(run)` wires a
function to it. `scripts/check-user-abi.sh` keeps its system call numbers equal to `include/abi/trios_abi.h`, and
`scripts/check-image-code.sh` scans the ELF files for floating-point instructions and writable-and-executable segments.

## Not done yet

Position-independent executables, dynamic linking, thread-local storage, passing arguments or an environment to the
program, and reading programs from a file system. Compatibility with Linux and BSD binaries is a Phase 6 and later goal
(see the roadmap).
