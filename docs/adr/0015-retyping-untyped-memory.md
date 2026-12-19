<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ADR-0015: Retyping untyped memory: a watermark per object, zeroed frames and reset on revoke

- **Status:** accepted by the author on 2026-12-19 as written (watermark per object, zeroed frames, reset on revoke; written 2026-12-19 with task T4.3)
- **Date:** 2026-12-19

## Context

ADR-0011 cuts all memory the kernel does not need into naturally aligned power-of-two blocks (untyped blocks) and says
how they will be used only in outline. ADR-0014 defines capabilities and gives `Untyped` and `Frame` as kinds without
meaning. T4.3 has to decide how a holder of an untyped capability turns it into something it can use, under three
constraints: the kernel has no heap (ADR-0009) and no allocator of its own for user memory; no byte may be handed out
to two owners at once; and a frame must not reveal what its previous owner left in it.

## Decision

1. **Every untyped block is an object** in a kernel table (`UntypedObjects`, 320 entries: the 256 boot blocks and room
   for 64 split-off objects). An `Untyped` capability names one by its index and carries the rights of ADR-0014.
2. **`SYS_UNTYPED_RETYPE(ut, kind, bits, dst)`** makes one new object out of the untyped object named by the capability
   in slot `ut`, which must have the `WRITE` right, and puts a capability to it in the empty slot `dst`. The new
   capability is a **child of the untyped capability** in the derivation tree, so revoking the untyped capability
   removes everything made from it. Kinds: `Frame` (2) of 2^12 or 2^21 bytes, and `Untyped` (1) of any size from 2^12
   up to, but not including, the size of the parent (a split).
3. **Memory is handed out by moving a watermark up** (seL4's free index): the request is aligned to its own size and
   placed at or above the watermark. No byte is handed out twice, and nothing is tracked per object beyond the
   watermark. If the aligned block does not fit, the call fails with `ERR_NO_MEMORY` and changes nothing. A split
   object is a new entry with its own watermark.
4. **A frame is zeroed when it is made.** The core stays free of memory access: the call returns an event
   (`Event::ZeroMemory { base, len }`) and the FFI layer fills the range with zeros before the thread runs again. The
   range is inside an untyped block, which lies in usable RAM that the kernel maps read-write (ADR-0010, ADR-0011).
   Frames are limited to 4 KiB and 2 MiB so that this work is bounded (the kernel is not interrupted, ADR-0008).
5. **A `Frame` capability's `object` is the physical address with the size in the low 12 bits** (`base | bits`; a frame
   is aligned to its size, so the low bits of the address are free). Frame rights are read and write, limited to the
   rights of the untyped capability.
6. **Memory is reusable only after a revoke, and only if nothing is left.** `SYS_CAP_REVOKE` on an untyped capability
   removes its descendants. If, afterwards, no capability anywhere names a frame inside the object's range or a
   smaller untyped object inside it, the watermark returns to 0 and the objects split from it are removed. If one
   remains (a frame below another capability to the same object, which only the kernel can create), the memory stays
   taken. `delete` and thread death never reset a watermark.
7. **Boot records the blocks as objects but hands out no capability.** `load_untyped` fills the table after
   `init_threads`; the root task receives capabilities to the blocks in T4.8.
8. New errors: `ERR_NO_MEMORY` (5), `ERR_NO_RIGHT` (6, the capability lacks `WRITE`). Out-of-range slots, unknown kinds
   and sizes, and a capability that is not untyped return `ERR_INVALID_ARG`.

## Alternatives considered

* **A buddy or free-list allocator in the kernel**: rejected in ADR-0011 for the same reasons: policy in the kernel
  and a much larger state.
* **Freeing individual objects** (return a frame to its untyped object when its last capability is deleted): needs
  reference counts or a scan on every delete, and the freed hole is below the watermark and unusable anyway, since the
  watermark only moves up. seL4 resets only on revoke, and so does this.
* **Zeroing on revoke instead of at retype**: leaves a window in which a thread could read a dead owner's data if a
  retype path ever skipped the zeroing. Zeroing at retype puts the guarantee in the one place that creates a frame.
* **Letting user space zero** its own frames: the kernel would have to trust it to do so.
* **Any power-of-two frame size**: a 1 GiB zeroing in a kernel that cannot be interrupted is a long stall.
* **Retype to every object kind now**: threads, endpoints and notifications are not created from untyped memory yet.
  They need a place in the object tables that this task does not change, so they come with T4.4 and T4.6.

## Consequences

* **Revoking is the only way to get memory back**, so a server that hands out memory to clients should keep one
  untyped capability per client and revoke it when the client leaves.
* **Memory held by a dead thread is not recovered** until someone with the untyped capability revokes it.
* **Waste from alignment is possible:** a large request after a small one skips the gap, as in seL4. User space
  controls the order, so it controls the waste.
* **Zeroing is a cost** of up to 2 MiB per call without interruption (well under a millisecond on QEMU; unmeasured on
  hardware).
* The table is state in `KernelState` (about 8 KiB).
* **Mapping a frame is not part of this ADR.** A frame capability can be made and held; mapping it into an address
  space is a later task, and until then user programs cannot touch the memory.

## Verification impact

`UntypedObjects::invariant_holds` states that every object is aligned to its size, inside the identity map, and has a
watermark within its size. The no-overlap property is tested (a random run checks that live frames never share a page
and that allocation never overlaps), and is the statement T5.6 should prove: after any sequence of retype and revoke,
the address ranges of live frames and live untyped objects that were made from the same parent are disjoint. The
capability invariant gained one clause: a child of an untyped capability may be a frame or an untyped object, without
a badge and with a subset of its rights.
