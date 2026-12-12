// SPDX-License-Identifier: GPL-3.0-or-later
//! Minimal flattened-device-tree (DTB) reader: finds the first `/memory` node.
//!
//! Only what the kernel needs at boot. No allocation, no `unsafe`: it works on a byte
//! slice and every offset is bounds-checked, because the blob comes from firmware.
//! Format: Devicetree Specification v0.4, chapter 5.

const FDT_MAGIC: u32 = 0xd00d_feed;
const FDT_BEGIN_NODE: u32 = 1;
const FDT_END_NODE: u32 = 2;
const FDT_PROP: u32 = 3;
const FDT_NOP: u32 = 4;
const FDT_END: u32 = 9;

/// A contiguous range of RAM.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct MemRegion {
    pub base: u64,
    pub size: u64,
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum DtbError {
    /// Too short for a header, or a block lies outside the blob.
    Truncated,
    BadMagic,
    /// Structure block is malformed (unknown token, unterminated string, ...).
    Malformed,
    /// No `memory` node with a usable `reg` property.
    NoMemory,
}

fn be32(b: &[u8], off: usize) -> Result<u32, DtbError> {
    let s = b.get(off..off.checked_add(4).ok_or(DtbError::Truncated)?);
    let s = s.ok_or(DtbError::Truncated)?;
    Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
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

/// Return the first range of the first `memory` node (name `memory` or `memory@...`).
pub fn parse_memory(dtb: &[u8]) -> Result<MemRegion, DtbError> {
    if dtb.len() < 40 {
        return Err(DtbError::Truncated);
    }
    if be32(dtb, 0)? != FDT_MAGIC {
        return Err(DtbError::BadMagic);
    }
    let total = be32(dtb, 4)? as usize;
    let off_struct = be32(dtb, 8)? as usize;
    let off_strings = be32(dtb, 12)? as usize;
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

    // Defaults from the specification; the root node normally overrides them.
    let (mut addr_cells, mut size_cells) = (2u32, 1u32);
    let mut depth = 0usize;
    let mut in_memory_at_depth = 0usize; // depth of the memory node, 0 = not inside one
    let mut pos = 0usize;

    loop {
        let token = be32(structure, pos)?;
        pos += 4;
        match token {
            FDT_BEGIN_NODE => {
                let name = cstr(structure, pos)?;
                pos = align4(pos + name.len() + 1);
                depth += 1;
                let is_memory = name == b"memory" || name.starts_with(b"memory@");
                if depth == 2 && is_memory && in_memory_at_depth == 0 {
                    in_memory_at_depth = depth;
                }
            }
            FDT_END_NODE => {
                if depth == 0 {
                    return Err(DtbError::Malformed);
                }
                if in_memory_at_depth == depth {
                    in_memory_at_depth = 0;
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
                if depth == 1 && name == b"#address-cells" && len == 4 {
                    addr_cells = be32(data, 0)?;
                } else if depth == 1 && name == b"#size-cells" && len == 4 {
                    size_cells = be32(data, 0)?;
                } else if in_memory_at_depth != 0 && depth == in_memory_at_depth && name == b"reg" {
                    let a = (addr_cells as usize) * 4;
                    let base = cells(data, addr_cells).ok_or(DtbError::NoMemory)?;
                    let size = data
                        .get(a..)
                        .and_then(|d| cells(d, size_cells))
                        .ok_or(DtbError::NoMemory)?;
                    return Ok(MemRegion { base, size });
                }
            }
            FDT_NOP => {}
            FDT_END => return Err(DtbError::NoMemory),
            _ => return Err(DtbError::Malformed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Produced by `qemu-system-riscv64 -machine virt,dumpdtb=... -m <size>` (QEMU 8.2.2).
    const DTB_128M: &[u8] = include_bytes!("../tests/fixtures/virt-128m.dtb");
    const DTB_512M: &[u8] = include_bytes!("../tests/fixtures/virt-512m.dtb");

    #[test]
    fn qemu_virt_128m() {
        assert_eq!(
            parse_memory(DTB_128M),
            Ok(MemRegion {
                base: 0x8000_0000,
                size: 128 << 20
            })
        );
    }

    #[test]
    fn qemu_virt_512m_two_harts() {
        assert_eq!(
            parse_memory(DTB_512M),
            Ok(MemRegion {
                base: 0x8000_0000,
                size: 512 << 20
            })
        );
    }

    #[test]
    fn rejects_bad_magic_and_short_input() {
        assert_eq!(parse_memory(&[]), Err(DtbError::Truncated));
        assert_eq!(parse_memory(&[0u8; 64]), Err(DtbError::BadMagic));
        let mut bad = DTB_128M.to_vec();
        bad[0] ^= 0xff;
        assert_eq!(parse_memory(&bad), Err(DtbError::BadMagic));
    }

    #[test]
    fn every_truncation_of_a_real_dtb_is_an_error_not_a_panic() {
        for len in 0..DTB_128M.len() {
            assert!(parse_memory(&DTB_128M[..len]).is_err(), "len {len}");
        }
    }

    #[test]
    fn corrupting_any_single_byte_never_panics() {
        for i in 0..DTB_128M.len() {
            let mut d = DTB_128M.to_vec();
            d[i] ^= 0xa5;
            let _ = parse_memory(&d); // result may be Ok or Err; it must not panic
        }
    }

    #[test]
    fn a_memory_node_without_reg_is_reported() {
        // Rename "reg" in the strings block so no memory node has a usable `reg`.
        let mut d = DTB_128M.to_vec();
        let strings_off = u32::from_be_bytes([d[12], d[13], d[14], d[15]]) as usize;
        let strings_len = u32::from_be_bytes([d[32], d[33], d[34], d[35]]) as usize;
        let hay = &d[strings_off..strings_off + strings_len];
        // "reg" appears as its own string and as the tail of "ranges"-like names; find the exact NUL-delimited one.
        let at = hay
            .windows(5)
            .position(|w| w == b"\0reg\0")
            .expect("reg string")
            + 1;
        d[strings_off + at] = b'x';
        assert_eq!(parse_memory(&d), Err(DtbError::NoMemory));
    }
}
