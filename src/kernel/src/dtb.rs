// SPDX-License-Identifier: GPL-3.0-or-later
//! Minimal flattened-device-tree (DTB) reader: finds the memory map.
//!
//! Only what the kernel needs at boot: every RAM range (`memory` nodes) and every range the
//! firmware asks the kernel to leave alone (`/memreserve/` entries and the children of
//! `/reserved-memory`). No allocation, no `unsafe`: it works on a byte slice and every offset
//! is bounds-checked, because the blob comes from firmware.
//! Format: Devicetree Specification v0.4, chapter 5 (flattened format) and section 3.5
//! (memory nodes), section 3.5.4 (reserved memory).

const FDT_MAGIC: u32 = 0xd00d_feed;
const FDT_BEGIN_NODE: u32 = 1;
const FDT_END_NODE: u32 = 2;
const FDT_PROP: u32 = 3;
const FDT_NOP: u32 = 4;
const FDT_END: u32 = 9;

/// Most RAM ranges kept. A machine has a handful of banks.
pub const MAX_RAM_RANGES: usize = 8;
/// Most reserved ranges kept.
pub const MAX_RESERVED_RANGES: usize = 16;

/// A contiguous range of physical memory, as the firmware describes it.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct MemRegion {
    pub base: u64,
    pub size: u64,
}

impl MemRegion {
    const EMPTY: MemRegion = MemRegion { base: 0, size: 0 };
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum DtbError {
    /// The pointer the firmware gave is not 4-byte aligned.
    Misaligned,
    /// Too short for a header, or a block lies outside the blob.
    Truncated,
    BadMagic,
    /// The size in the header is below the smallest possible blob or above what the kernel reads.
    BadSize,
    /// Structure block is malformed (unknown token, unterminated string, ...).
    Malformed,
    /// No `memory` node with a usable, non-empty `reg` property.
    NoMemory,
}

/// What the device tree says about physical memory.
///
/// If the tree holds more ranges than the arrays do, `ram_total` or `reserved_total` is bigger
/// than the matching `_count`, so the caller can say that some were ignored.
pub struct DtbMemory {
    ram: [MemRegion; MAX_RAM_RANGES],
    pub ram_count: usize,
    pub ram_total: usize,
    reserved: [MemRegion; MAX_RESERVED_RANGES],
    pub reserved_count: usize,
    pub reserved_total: usize,
}

impl DtbMemory {
    pub const fn empty() -> Self {
        Self {
            ram: [MemRegion::EMPTY; MAX_RAM_RANGES],
            ram_count: 0,
            ram_total: 0,
            reserved: [MemRegion::EMPTY; MAX_RESERVED_RANGES],
            reserved_count: 0,
            reserved_total: 0,
        }
    }

    /// RAM ranges, in the order the tree lists them.
    pub fn ram(&self) -> &[MemRegion] {
        &self.ram[..self.ram_count]
    }

    /// Ranges not to be used: `/memreserve/` entries, then `/reserved-memory` children.
    pub fn reserved(&self) -> &[MemRegion] {
        &self.reserved[..self.reserved_count]
    }

    pub fn add_ram(&mut self, base: u64, size: u64) {
        if size == 0 {
            return;
        }
        if self.ram_count < MAX_RAM_RANGES {
            self.ram[self.ram_count] = MemRegion { base, size };
            self.ram_count += 1;
        }
        self.ram_total += 1;
    }

    pub fn add_reserved(&mut self, base: u64, size: u64) {
        if size == 0 {
            return;
        }
        if self.reserved_count < MAX_RESERVED_RANGES {
            self.reserved[self.reserved_count] = MemRegion { base, size };
            self.reserved_count += 1;
        }
        self.reserved_total += 1;
    }
}

fn be32(b: &[u8], off: usize) -> Result<u32, DtbError> {
    let s = b.get(off..off.checked_add(4).ok_or(DtbError::Truncated)?);
    let s = s.ok_or(DtbError::Truncated)?;
    Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn be64(b: &[u8], off: usize) -> Result<u64, DtbError> {
    let hi = be32(b, off)? as u64;
    let lo = be32(b, off.checked_add(4).ok_or(DtbError::Truncated)?)? as u64;
    Ok(hi << 32 | lo)
}

/// Read `cells` big-endian 32-bit cells (1 or 2) as one number.
fn cells(b: &[u8], cells: u32) -> Option<u64> {
    match cells {
        1 if b.len() >= 4 => Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as u64),
        2 if b.len() >= 8 => Some(u64::from_be_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ])),
        _ => None,
    }
}

/// NUL-terminated string starting at `off`; returns the bytes without the NUL.
fn cstr(b: &[u8], off: usize) -> Result<&[u8], DtbError> {
    let rest = b.get(off..).ok_or(DtbError::Malformed)?;
    let len = rest
        .iter()
        .position(|&c| c == 0)
        .ok_or(DtbError::Malformed)?;
    Ok(&rest[..len])
}

fn align4(x: usize) -> usize {
    (x + 3) & !3
}

/// Smallest blob: the header (40 bytes) and one empty memory-reservation entry.
pub const MIN_DTB_SIZE: usize = 40;

/// Check the first eight bytes of a blob and return its total size.
///
/// The size is capped at `max_size` so a corrupt header cannot make the kernel read all of
/// memory.
pub fn header_size(head: &[u8; 8], max_size: usize) -> Result<usize, DtbError> {
    let magic = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
    let size = u32::from_be_bytes([head[4], head[5], head[6], head[7]]) as usize;
    if magic != FDT_MAGIC {
        return Err(DtbError::BadMagic);
    }
    if !(MIN_DTB_SIZE..=max_size).contains(&size) {
        return Err(DtbError::BadSize);
    }
    Ok(size)
}

/// Which child of the root node the parser is inside.
#[derive(Copy, Clone, PartialEq, Eq)]
enum Node {
    Other,
    Memory,
    Reserved,
}

/// Append every complete `(address, size)` entry of a `reg` property to `out`.
fn for_each_reg(data: &[u8], addr_cells: u32, size_cells: u32, mut f: impl FnMut(u64, u64)) {
    if !(1..=2).contains(&addr_cells) || !(1..=2).contains(&size_cells) {
        return;
    }
    let a = addr_cells as usize * 4;
    let stride = a + size_cells as usize * 4;
    for entry in data.chunks_exact(stride) {
        if let (Some(base), Some(size)) = (cells(entry, addr_cells), cells(&entry[a..], size_cells))
        {
            f(base, size);
        }
    }
}

/// The parts of a blob that every reader needs, once the header says they lie inside it.
struct Sections<'a> {
    /// The whole blob, as long as the header says it is.
    blob: &'a [u8],
    /// The structure block (nodes and properties).
    structure: &'a [u8],
    /// The strings block (property names).
    strings: &'a [u8],
    /// Offset of the memory reservation block from the start of the blob.
    rsvmap: usize,
}

/// Check the header of `dtb` and cut out the blocks the readers walk. Nothing is trusted:
/// every offset and size is checked against the blob before it is used.
fn sections(dtb: &[u8]) -> Result<Sections<'_>, DtbError> {
    if dtb.len() < MIN_DTB_SIZE {
        return Err(DtbError::Truncated);
    }
    if be32(dtb, 0)? != FDT_MAGIC {
        return Err(DtbError::BadMagic);
    }
    let total = be32(dtb, 4)? as usize;
    let off_struct = be32(dtb, 8)? as usize;
    let off_strings = be32(dtb, 12)? as usize;
    let rsvmap = be32(dtb, 16)? as usize;
    let size_strings = be32(dtb, 32)? as usize;
    let size_struct = be32(dtb, 36)? as usize;
    let blob = dtb.get(..total).ok_or(DtbError::Truncated)?;
    let structure = blob
        .get(
            off_struct
                ..off_struct
                    .checked_add(size_struct)
                    .ok_or(DtbError::Truncated)?,
        )
        .ok_or(DtbError::Truncated)?;
    let strings = blob
        .get(
            off_strings
                ..off_strings
                    .checked_add(size_strings)
                    .ok_or(DtbError::Truncated)?,
        )
        .ok_or(DtbError::Truncated)?;
    Ok(Sections {
        blob,
        structure,
        strings,
        rsvmap,
    })
}

/// Collect the memory map from a device tree: the ranges of all `memory` nodes, the
/// `/memreserve/` block and the children of `/reserved-memory`.
///
/// Fails if the blob is malformed, or if it describes no RAM at all.
pub fn parse_memory_map(dtb: &[u8]) -> Result<DtbMemory, DtbError> {
    let Sections {
        blob,
        structure,
        strings,
        rsvmap,
    } = sections(dtb)?;

    let mut mem = DtbMemory::empty();

    // The memory reservation block: (address, size) pairs of 64 bits, ended by (0, 0).
    let mut at = rsvmap;
    loop {
        let base = be64(blob, at)?;
        let size = be64(blob, at.checked_add(8).ok_or(DtbError::Truncated)?)?;
        at = at.checked_add(16).ok_or(DtbError::Truncated)?;
        if base == 0 && size == 0 {
            break;
        }
        mem.add_reserved(base, size);
    }

    // Defaults from the specification; the root node normally overrides them.
    let (mut addr_cells, mut size_cells) = (2u32, 1u32);
    // `/reserved-memory` has cell counts of its own for its children.
    let (mut resv_addr_cells, mut resv_size_cells) = (addr_cells, size_cells);
    let mut depth = 0usize;
    let mut node = Node::Other; // the child of the root we are inside, if any
    let mut pos = 0usize;

    loop {
        let token = be32(structure, pos)?;
        pos += 4;
        match token {
            FDT_BEGIN_NODE => {
                let name = cstr(structure, pos)?;
                pos = align4(pos + name.len() + 1);
                depth += 1;
                if depth == 2 {
                    node = if name == b"memory" || name.starts_with(b"memory@") {
                        Node::Memory
                    } else if name == b"reserved-memory" {
                        resv_addr_cells = addr_cells;
                        resv_size_cells = size_cells;
                        Node::Reserved
                    } else {
                        Node::Other
                    };
                }
            }
            FDT_END_NODE => {
                if depth == 0 {
                    return Err(DtbError::Malformed);
                }
                if depth == 2 {
                    node = Node::Other;
                }
                depth -= 1;
            }
            FDT_PROP => {
                let len = be32(structure, pos)? as usize;
                let name_off = be32(structure, pos + 4)? as usize;
                pos += 8;
                let data = structure
                    .get(pos..pos.checked_add(len).ok_or(DtbError::Malformed)?)
                    .ok_or(DtbError::Malformed)?;
                pos = align4(pos + len);
                let name = cstr(strings, name_off)?;
                let is_cells = len == 4;
                match (depth, node) {
                    (1, _) if name == b"#address-cells" && is_cells => addr_cells = be32(data, 0)?,
                    (1, _) if name == b"#size-cells" && is_cells => size_cells = be32(data, 0)?,
                    (2, Node::Memory) if name == b"reg" => {
                        for_each_reg(data, addr_cells, size_cells, |b, s| mem.add_ram(b, s));
                    }
                    (2, Node::Reserved) if name == b"#address-cells" && is_cells => {
                        resv_addr_cells = be32(data, 0)?
                    }
                    (2, Node::Reserved) if name == b"#size-cells" && is_cells => {
                        resv_size_cells = be32(data, 0)?
                    }
                    (3, Node::Reserved) if name == b"reg" => {
                        for_each_reg(data, resv_addr_cells, resv_size_cells, |b, s| {
                            mem.add_reserved(b, s)
                        });
                    }
                    _ => {}
                }
            }
            FDT_NOP => {}
            FDT_END => {
                return if mem.ram_total == 0 {
                    Err(DtbError::NoMemory)
                } else {
                    Ok(mem)
                };
            }
            _ => return Err(DtbError::Malformed),
        }
    }
}

/// The kernel command line: the `bootargs` property of the `/chosen` node, without its
/// terminating NUL. `Ok(None)` if the tree has no such property.
///
/// Only a `chosen` node that is a child of the root counts, and the first `bootargs` in it wins.
pub fn bootargs(dtb: &[u8]) -> Result<Option<&[u8]>, DtbError> {
    let Sections {
        structure, strings, ..
    } = sections(dtb)?;
    let mut depth = 0usize;
    let mut in_chosen = false;
    let mut pos = 0usize;
    loop {
        let token = be32(structure, pos)?;
        pos += 4;
        match token {
            FDT_BEGIN_NODE => {
                let name = cstr(structure, pos)?;
                pos = align4(pos + name.len() + 1);
                depth += 1;
                if depth == 2 {
                    in_chosen = name == b"chosen";
                }
            }
            FDT_END_NODE => {
                if depth == 0 {
                    return Err(DtbError::Malformed);
                }
                if depth == 2 {
                    in_chosen = false;
                }
                depth -= 1;
            }
            FDT_PROP => {
                let len = be32(structure, pos)? as usize;
                let name_off = be32(structure, pos + 4)? as usize;
                pos += 8;
                let data = structure
                    .get(pos..pos.checked_add(len).ok_or(DtbError::Malformed)?)
                    .ok_or(DtbError::Malformed)?;
                pos = align4(pos + len);
                if depth == 2 && in_chosen && cstr(strings, name_off)? == b"bootargs" {
                    let end = data.iter().position(|&c| c == 0).unwrap_or(data.len());
                    return Ok(Some(&data[..end]));
                }
            }
            FDT_NOP => {}
            FDT_END => return Ok(None),
            _ => return Err(DtbError::Malformed),
        }
    }
}

/// The value of `key=<decimal number>` in a command line of space-separated words.
///
/// `None` if the key is absent, has no digits after the `=`, has anything after the digits, or the
/// number does not fit in 64 bits. The first word with that key decides.
pub fn bootarg_u64(args: &[u8], key: &[u8]) -> Option<u64> {
    let word = args
        .split(|c| c.is_ascii_whitespace())
        .find(|w| w.len() > key.len() && w.starts_with(key) && w[key.len()] == b'=')?;
    let digits = &word[key.len() + 1..];
    if digits.is_empty() {
        return None;
    }
    let mut value = 0u64;
    for &d in digits {
        if !d.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(u64::from(d - b'0'))?;
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{dtb_with_memory, FdtBuilder};

    // Produced by `qemu-system-riscv64 -machine virt,dumpdtb=... -m <size>` (QEMU 8.2.2).
    const DTB_128M: &[u8] = include_bytes!("../tests/fixtures/virt-128m.dtb");
    const DTB_512M: &[u8] = include_bytes!("../tests/fixtures/virt-512m.dtb");
    // The same machine started with `-kernel <elf> -append "kfault=3 console=ttyS0"`.
    const DTB_BOOTARGS: &[u8] = include_bytes!("../tests/fixtures/virt-128m-bootargs.dtb");

    const MIB: u64 = 1 << 20;
    const GIB: u64 = 1 << 30;

    fn region(base: u64, size: u64) -> MemRegion {
        MemRegion { base, size }
    }

    #[test]
    fn qemu_virt_128m() {
        let m = parse_memory_map(DTB_128M).unwrap();
        assert_eq!(m.ram(), [region(0x8000_0000, 128 * MIB)]);
        assert_eq!((m.ram_total, m.reserved_total), (1, 0));
    }

    #[test]
    fn qemu_virt_512m_two_harts() {
        let m = parse_memory_map(DTB_512M).unwrap();
        assert_eq!(m.ram(), [region(0x8000_0000, 512 * MIB)]);
    }

    #[test]
    fn every_memory_node_and_every_pair_in_a_reg_property_counts() {
        let banks = [
            (0x8000_0000, 2 * GIB),
            (0x2_0000_0000, 4 * GIB),
            (0x10_0000_0000, 64 * GIB),
        ];
        let m = parse_memory_map(&dtb_with_memory(2, 2, &banks, &[], &[])).unwrap();
        assert_eq!(m.ram().len(), 3);
        for (r, &(base, size)) in m.ram().iter().zip(&banks) {
            assert_eq!(*r, region(base, size));
        }

        // One node with two pairs in its `reg`.
        let mut b = FdtBuilder::new();
        b.begin("");
        b.prop_u32("#address-cells", 2);
        b.prop_u32("#size-cells", 2);
        b.begin("memory@80000000");
        b.prop_reg("reg", 2, 2, &[(0x8000_0000, GIB), (0x2_0000_0000, GIB)]);
        b.end();
        b.end();
        let m = parse_memory_map(&b.finish()).unwrap();
        assert_eq!(
            m.ram(),
            [region(0x8000_0000, GIB), region(0x2_0000_0000, GIB)]
        );
    }

    #[test]
    fn one_cell_addresses_and_sizes_are_supported() {
        let m = parse_memory_map(&dtb_with_memory(
            1,
            1,
            &[(0x8000_0000, 256 * MIB)],
            &[],
            &[],
        ))
        .unwrap();
        assert_eq!(m.ram(), [region(0x8000_0000, 256 * MIB)]);
    }

    #[test]
    fn nodes_that_are_not_memory_are_ignored_even_with_a_reg() {
        // dtb_with_memory puts a uart node with a `reg` before the memory nodes.
        let m = parse_memory_map(&dtb_with_memory(2, 2, &[(0x8000_0000, GIB)], &[], &[])).unwrap();
        assert_eq!(m.ram_total, 1);
    }

    #[test]
    fn reserved_ranges_come_from_memreserve_and_from_reserved_memory() {
        let m = parse_memory_map(&dtb_with_memory(
            2,
            2,
            &[(0x8000_0000, GIB)],
            &[(0x8000_0000, 0x8_0000), (0x8008_0000, 0x8_0000)],
            &[(0x9000_0000, 0x1000)],
        ))
        .unwrap();
        assert_eq!(
            m.reserved(),
            [
                region(0x9000_0000, 0x1000), // /memreserve/ first
                region(0x8000_0000, 0x8_0000),
                region(0x8008_0000, 0x8_0000),
            ]
        );
        assert_eq!(m.ram(), [region(0x8000_0000, GIB)]);
    }

    #[test]
    fn empty_ranges_are_ignored() {
        let m = parse_memory_map(&dtb_with_memory(
            2,
            2,
            &[(0x8000_0000, 0), (0x9000_0000, MIB)],
            &[(0x9000_0000, 0)],
            &[(0x1000, 0)],
        ))
        .unwrap();
        assert_eq!(m.ram(), [region(0x9000_0000, MIB)]);
        assert_eq!(m.reserved_total, 0);
    }

    #[test]
    fn more_ranges_than_fit_are_counted() {
        let banks: Vec<(u64, u64)> = (0..MAX_RAM_RANGES as u64 + 3)
            .map(|i| (0x8000_0000 + i * 2 * GIB, GIB))
            .collect();
        let resv: Vec<(u64, u64)> = (0..MAX_RESERVED_RANGES as u64 + 2)
            .map(|i| (0x8000_0000 + i * 0x10_0000, 0x1000))
            .collect();
        let m = parse_memory_map(&dtb_with_memory(2, 2, &banks, &resv, &[])).unwrap();
        assert_eq!(
            (m.ram_count, m.ram_total),
            (MAX_RAM_RANGES, MAX_RAM_RANGES + 3)
        );
        assert_eq!(
            (m.reserved_count, m.reserved_total),
            (MAX_RESERVED_RANGES, MAX_RESERVED_RANGES + 2)
        );
        assert_eq!(
            m.ram()[0],
            region(banks[0].0, banks[0].1),
            "the first ones are kept"
        );
    }

    #[test]
    fn a_reg_of_the_wrong_shape_gives_no_ram() {
        // A partial trailing entry is ignored, and three cells is not a supported width.
        let mut b = FdtBuilder::new();
        b.begin("");
        b.prop_u32("#address-cells", 2);
        b.prop_u32("#size-cells", 2);
        b.begin("memory@0");
        b.prop("reg", &[0u8; 12]); // less than one 16-byte entry
        b.end();
        b.end();
        assert_eq!(
            parse_memory_map(&b.finish()).err(),
            Some(DtbError::NoMemory)
        );

        let mut b = FdtBuilder::new();
        b.begin("");
        b.prop_u32("#address-cells", 3);
        b.prop_u32("#size-cells", 2);
        b.begin("memory@0");
        b.prop("reg", &[0u8; 20]);
        b.end();
        b.end();
        assert_eq!(
            parse_memory_map(&b.finish()).err(),
            Some(DtbError::NoMemory)
        );
    }

    #[test]
    fn a_tree_without_memory_is_reported() {
        let mut b = FdtBuilder::new();
        b.begin("");
        b.end();
        assert_eq!(
            parse_memory_map(&b.finish()).err(),
            Some(DtbError::NoMemory)
        );
    }

    #[test]
    fn rejects_bad_magic_and_short_input() {
        assert_eq!(parse_memory_map(&[]).err(), Some(DtbError::Truncated));
        assert_eq!(parse_memory_map(&[0u8; 64]).err(), Some(DtbError::BadMagic));
        let mut bad = DTB_128M.to_vec();
        bad[0] ^= 0xff;
        assert_eq!(parse_memory_map(&bad).err(), Some(DtbError::BadMagic));
    }

    #[test]
    fn header_size_checks_magic_and_size() {
        let head = |magic: u32, size: u32| {
            let mut h = [0u8; 8];
            h[..4].copy_from_slice(&magic.to_be_bytes());
            h[4..].copy_from_slice(&size.to_be_bytes());
            h
        };
        let max = 2 << 20;
        assert_eq!(header_size(&head(FDT_MAGIC, 4806), max), Ok(4806));
        assert_eq!(header_size(&head(FDT_MAGIC, 40), max), Ok(40));
        assert_eq!(
            header_size(&head(FDT_MAGIC, 39), max),
            Err(DtbError::BadSize)
        );
        assert_eq!(
            header_size(&head(FDT_MAGIC, 0), max),
            Err(DtbError::BadSize)
        );
        assert_eq!(
            header_size(&head(FDT_MAGIC, max as u32 + 1), max),
            Err(DtbError::BadSize)
        );
        assert_eq!(
            header_size(&head(FDT_MAGIC, u32::MAX), max),
            Err(DtbError::BadSize)
        );
        assert_eq!(header_size(&head(0, 4806), max), Err(DtbError::BadMagic));
    }

    #[test]
    fn every_truncation_of_a_real_dtb_is_an_error_not_a_panic() {
        for len in 0..DTB_128M.len() {
            assert!(parse_memory_map(&DTB_128M[..len]).is_err(), "len {len}");
        }
    }

    #[test]
    fn corrupting_any_single_byte_never_panics() {
        for i in 0..DTB_128M.len() {
            let mut d = DTB_128M.to_vec();
            d[i] ^= 0xa5;
            let _ = parse_memory_map(&d); // result may be Ok or Err; it must not panic
        }
    }

    #[test]
    fn a_tree_with_reserved_memory_survives_truncation_and_corruption() {
        let tree = dtb_with_memory(
            2,
            2,
            &[(0x8000_0000, GIB), (0x2_0000_0000, GIB)],
            &[(0x8000_0000, 0x8_0000)],
            &[(0x9000_0000, 0x1000)],
        );
        for len in 0..tree.len() {
            assert!(parse_memory_map(&tree[..len]).is_err(), "len {len}");
        }
        for i in 0..tree.len() {
            for flip in [0x01u8, 0x80, 0xff] {
                let mut d = tree.clone();
                d[i] ^= flip;
                let _ = parse_memory_map(&d);
            }
        }
    }

    #[test]
    fn a_memory_node_without_reg_is_reported() {
        let mut b = FdtBuilder::new();
        b.begin("");
        b.prop_u32("#address-cells", 2);
        b.prop_u32("#size-cells", 2);
        b.begin("memory@80000000");
        b.prop("device_type", b"memory\0");
        b.end();
        b.end();
        assert_eq!(
            parse_memory_map(&b.finish()).err(),
            Some(DtbError::NoMemory)
        );
    }

    #[test]
    fn the_blob_may_be_longer_than_the_size_in_its_header() {
        // The caller hands over a slice that may hold more than the tree (e.g. a whole page).
        let mut padded = DTB_128M.to_vec();
        padded.extend_from_slice(&[0xaa; 1000]);
        let m = parse_memory_map(&padded).unwrap();
        assert_eq!(m.ram(), [region(0x8000_0000, 128 * MIB)]);
    }

    // ---- the command line ----

    /// A tree with `/chosen` holding the given properties, plus one RAM bank.
    fn tree_with_chosen(props: &[(&str, &[u8])]) -> Vec<u8> {
        let mut b = FdtBuilder::new();
        b.begin("");
        b.prop_u32("#address-cells", 2);
        b.prop_u32("#size-cells", 2);
        b.begin("chosen");
        for &(name, data) in props {
            b.prop(name, data);
        }
        b.end();
        b.begin("memory@80000000");
        b.prop("device_type", b"memory\0");
        b.prop_reg("reg", 2, 2, &[(0x8000_0000, 128 * MIB)]);
        b.end();
        b.end();
        b.finish()
    }

    #[test]
    fn qemu_puts_the_command_line_in_chosen() {
        let args = bootargs(DTB_BOOTARGS).unwrap().unwrap();
        assert_eq!(args, b"kfault=3 console=ttyS0");
        assert_eq!(bootarg_u64(args, b"kfault"), Some(3));
        // The same tree still gives its memory.
        let m = parse_memory_map(DTB_BOOTARGS).unwrap();
        assert_eq!(m.ram(), [region(0x8000_0000, 128 * MIB)]);
    }

    #[test]
    fn a_tree_made_without_a_command_line_has_none() {
        assert_eq!(bootargs(DTB_128M), Ok(None));
        assert_eq!(bootargs(DTB_512M), Ok(None));
    }

    #[test]
    fn the_command_line_ends_at_its_nul_and_may_be_empty() {
        let t = tree_with_chosen(&[("bootargs", b"a=1 b=2\0junk after the nul\0")]);
        assert_eq!(bootargs(&t), Ok(Some(&b"a=1 b=2"[..])));
        let t = tree_with_chosen(&[("bootargs", b"\0")]);
        assert_eq!(bootargs(&t), Ok(Some(&b""[..])));
        // A property that lacks the terminator is taken whole rather than refused.
        let t = tree_with_chosen(&[("bootargs", b"x=7")]);
        assert_eq!(bootargs(&t), Ok(Some(&b"x=7"[..])));
    }

    #[test]
    fn only_bootargs_of_the_chosen_child_of_the_root_counts() {
        // Other properties of /chosen come first and are skipped.
        let t = tree_with_chosen(&[("stdout-path", b"/uart\0"), ("bootargs", b"k=1\0")]);
        assert_eq!(bootargs(&t), Ok(Some(&b"k=1"[..])));

        // `chosen` one level too deep, and `bootargs` in another node: both ignored.
        let mut b = FdtBuilder::new();
        b.begin("");
        b.begin("soc");
        b.begin("chosen");
        b.prop("bootargs", b"deep=1\0");
        b.end();
        b.end();
        b.begin("cpus");
        b.prop("bootargs", b"wrong=1\0");
        b.end();
        b.begin("chosen-not");
        b.prop("bootargs", b"neither=1\0");
        b.end();
        b.end();
        assert_eq!(bootargs(&b.finish()), Ok(None));

        // The first `bootargs` wins.
        let t = tree_with_chosen(&[("bootargs", b"first=1\0"), ("bootargs", b"second=2\0")]);
        assert_eq!(bootargs(&t), Ok(Some(&b"first=1"[..])));
    }

    #[test]
    fn the_command_line_reader_survives_truncation_and_corruption() {
        for tree in [
            DTB_BOOTARGS.to_vec(),
            tree_with_chosen(&[("bootargs", b"k=1\0")]),
        ] {
            for len in 0..tree.len() {
                assert!(bootargs(&tree[..len]).is_err(), "len {len}");
            }
            for i in 0..tree.len() {
                for flip in [0x01u8, 0x80, 0xff] {
                    let mut d = tree.clone();
                    d[i] ^= flip;
                    let _ = bootargs(&d); // may be Ok or Err; must not panic
                }
            }
        }
    }

    #[test]
    fn a_number_is_found_among_the_words_of_a_command_line() {
        let find = |args: &[u8]| bootarg_u64(args, b"kfault");
        assert_eq!(find(b"kfault=13"), Some(13));
        assert_eq!(find(b"console=ttyS0 kfault=7 quiet"), Some(7));
        assert_eq!(find(b"quiet\tkfault=0042\nroot=/dev/x"), Some(42));
        assert_eq!(find(b"kfault=18446744073709551615"), Some(u64::MAX));
        // The first word with the key decides, even if it is bad.
        assert_eq!(find(b"kfault=2 kfault=3"), Some(2));
        assert_eq!(find(b"kfault=x kfault=3"), None);
    }

    #[test]
    fn a_number_is_not_found_in_the_wrong_word_or_a_bad_value() {
        let find = |args: &[u8]| bootarg_u64(args, b"kfault");
        assert_eq!(find(b""), None);
        assert_eq!(find(b"kfault"), None); // no `=`
        assert_eq!(find(b"kfault="), None); // no digits
        assert_eq!(find(b"kfault=3x"), None); // trailing junk
        assert_eq!(find(b"kfault=-3"), None);
        assert_eq!(find(b"kfault=0x10"), None); // decimal only
        assert_eq!(find(b"kfault=18446744073709551616"), None); // 2^64 does not fit
        assert_eq!(find(b"kfault=99999999999999999999999"), None);
        assert_eq!(find(b"kfaults=3"), None); // longer key
        assert_eq!(find(b"xkfault=3"), None); // longer key
        assert_eq!(find(b"kfaul=3"), None); // shorter key
        assert_eq!(find(b"a=kfault=3"), None); // not at the start of a word
    }
}
