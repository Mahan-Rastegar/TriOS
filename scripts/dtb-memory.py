#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Rewrite the memory description of a device tree blob.

Used by the memory-scaling test (scripts/mem-scale-test.sh). QEMU writes the tree it would hand
to the guest when started with `-machine virt,dumpdtb=FILE`. This script replaces the tree's
`memory` nodes with the banks given on the command line and can add reserved ranges, and QEMU
then boots with the result through `-dtb`. That is how the test builds machines QEMU cannot
make by itself: several separate banks, RAM above 256 GiB, RAM inside the user window, reserved
areas in the middle of RAM.

There is no `dtc` on the build machines, so the flattened format (Devicetree Specification
v0.4, chapter 5) is read and written here. Standard library only.

usage: dtb-memory.py IN.dtb OUT.dtb [--ram BASE:SIZE]... [--reserve BASE:SIZE]...
                                    [--memreserve BASE:SIZE]...

  --ram         a RAM bank; replaces every `memory` node of the input (give it at least once)
  --reserve     a child of /reserved-memory (no-map), as firmware describes its own memory
  --memreserve  an entry of the /memreserve/ block

BASE and SIZE are numbers: 0x80000000, 4096, 128M, 64G (K, M, G, T are powers of 1024).
"""
import argparse
import struct
import sys

FDT_MAGIC = 0xD00DFEED
BEGIN_NODE, END_NODE, PROP, NOP, END = 1, 2, 3, 4, 9


class Node:
    def __init__(self, name):
        self.name = name
        self.props = []  # list of (name, bytes), in file order
        self.children = []

    def get(self, name):
        for key, value in self.props:
            if key == name:
                return value
        return None


def parse(blob):
    if len(blob) < 40:
        raise SystemExit("dtb-memory: input is too short to be a device tree")
    (magic, total, off_struct, off_strings, off_rsv, _version, _last, boot_cpu,
     size_strings, _size_struct) = struct.unpack(">10I", blob[:40])
    if magic != FDT_MAGIC:
        raise SystemExit("dtb-memory: input is not a device tree blob (bad magic)")
    if total > len(blob):
        raise SystemExit("dtb-memory: input is truncated")
    memreserve = []
    pos = off_rsv
    while True:
        base, size = struct.unpack(">QQ", blob[pos:pos + 16])
        pos += 16
        if base == 0 and size == 0:
            break
        memreserve.append((base, size))
    strings = blob[off_strings:off_strings + size_strings]
    pos = off_struct
    stack, root = [], None
    while True:
        (token,) = struct.unpack(">I", blob[pos:pos + 4])
        pos += 4
        if token == BEGIN_NODE:
            end = blob.index(b"\0", pos)
            node = Node(blob[pos:end].decode())
            pos = (end + 1 + 3) & ~3
            if stack:
                stack[-1].children.append(node)
            else:
                root = node
            stack.append(node)
        elif token == END_NODE:
            stack.pop()
        elif token == PROP:
            length, name_off = struct.unpack(">II", blob[pos:pos + 8])
            pos += 8
            data = blob[pos:pos + length]
            pos = (pos + length + 3) & ~3
            name = strings[name_off:strings.index(b"\0", name_off)].decode()
            stack[-1].props.append((name, data))
        elif token == NOP:
            pass
        elif token == END:
            break
        else:
            raise SystemExit(f"dtb-memory: unknown token {token} in the structure block")
    return root, memreserve, boot_cpu


def serialize(root, memreserve, boot_cpu):
    strings, offsets = bytearray(), {}

    def string_offset(name):
        if name not in offsets:
            offsets[name] = len(strings)
            strings.extend(name.encode() + b"\0")
        return offsets[name]

    body = bytearray()

    def pad():
        while len(body) % 4:
            body.append(0)

    def emit(node):
        body.extend(struct.pack(">I", BEGIN_NODE))
        body.extend(node.name.encode() + b"\0")
        pad()
        for name, data in node.props:
            body.extend(struct.pack(">III", PROP, len(data), string_offset(name)))
            body.extend(data)
            pad()
        for child in node.children:
            emit(child)
        body.extend(struct.pack(">I", END_NODE))

    emit(root)
    body.extend(struct.pack(">I", END))
    reservations = bytearray()
    for base, size in memreserve:
        reservations.extend(struct.pack(">QQ", base, size))
    reservations.extend(struct.pack(">QQ", 0, 0))
    off_rsv = 40
    off_struct = off_rsv + len(reservations)
    off_strings = off_struct + len(body)
    total = off_strings + len(strings)
    header = struct.pack(">10I", FDT_MAGIC, total, off_struct, off_strings, off_rsv,
                         17, 16, boot_cpu, len(strings), len(body))
    return header + reservations + bytes(body) + bytes(strings)


def number(text):
    scale = {"K": 1 << 10, "M": 1 << 20, "G": 1 << 30, "T": 1 << 40}
    factor = 1
    if text and text[-1].upper() in scale and not text.lower().startswith("0x"):
        factor, text = scale[text[-1].upper()], text[:-1]
    return int(text, 0) * factor


def pair(text):
    try:
        base, size = text.split(":")
        return number(base), number(size)
    except ValueError:
        raise argparse.ArgumentTypeError(f"expected BASE:SIZE, got '{text}'")


def cells(root, name, default):
    value = root.get(name)
    return struct.unpack(">I", value)[0] if value and len(value) == 4 else default


def reg(addr_cells, size_cells, base, size):
    def encode(value, n):
        if value >> (32 * n):
            raise SystemExit(f"dtb-memory: {value:#x} does not fit in {n} cell(s)")
        return value.to_bytes(4 * n, "big")
    return encode(base, addr_cells) + encode(size, size_cells)


def rewrite(root, memreserve, boot_cpu, rams, reserved, extra_memreserve):
    addr_cells = cells(root, "#address-cells", 2)
    size_cells = cells(root, "#size-cells", 2)
    memory_nodes = []
    for base, size in rams:
        node = Node(f"memory@{base:x}")
        node.props.append(("device_type", b"memory\0"))
        node.props.append(("reg", reg(addr_cells, size_cells, base, size)))
        memory_nodes.append(node)
    # Put the new nodes where the old memory nodes were, and drop those (and any old
    # /reserved-memory, which the new description replaces).
    children, placed = [], False
    for child in root.children:
        if child.name == "memory" or child.name.startswith("memory@"):
            if not placed:
                children.extend(memory_nodes)
                placed = True
        elif child.name == "reserved-memory" and reserved:
            continue
        else:
            children.append(child)
    if not placed:
        children.extend(memory_nodes)
    if reserved:
        holder = Node("reserved-memory")
        holder.props.append(("#address-cells", struct.pack(">I", addr_cells)))
        holder.props.append(("#size-cells", struct.pack(">I", size_cells)))
        holder.props.append(("ranges", b""))
        for base, size in reserved:
            child = Node(f"reserved@{base:x}")
            child.props.append(("reg", reg(addr_cells, size_cells, base, size)))
            child.props.append(("no-map", b""))
            holder.children.append(child)
        children.append(holder)
    root.children = children
    return root, memreserve + extra_memreserve, boot_cpu


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("input")
    ap.add_argument("output")
    ap.add_argument("--ram", type=pair, action="append", default=[], metavar="BASE:SIZE")
    ap.add_argument("--reserve", type=pair, action="append", default=[], metavar="BASE:SIZE")
    ap.add_argument("--memreserve", type=pair, action="append", default=[], metavar="BASE:SIZE")
    args = ap.parse_args()
    if not args.ram:
        ap.error("give at least one --ram BASE:SIZE")
    with open(args.input, "rb") as f:
        root, memreserve, boot_cpu = parse(f.read())
    root, memreserve, boot_cpu = rewrite(root, memreserve, boot_cpu, args.ram, args.reserve,
                                         args.memreserve)
    with open(args.output, "wb") as f:
        f.write(serialize(root, memreserve, boot_cpu))


if __name__ == "__main__":
    sys.exit(main())
