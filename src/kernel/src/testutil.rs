// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared helpers for host unit tests.

use crate::sv39::PhysMem;
use std::collections::HashMap;

/// Sparse simulated physical memory (unwritten words read as zero).
#[derive(Default)]
pub struct SimMem {
    pub words: HashMap<u64, u64>,
}

impl PhysMem for SimMem {
    fn read_u64(&self, pa: u64) -> u64 {
        assert_eq!(pa % 8, 0);
        *self.words.get(&pa).unwrap_or(&0)
    }
    fn write_u64(&mut self, pa: u64, v: u64) {
        assert_eq!(pa % 8, 0);
        self.words.insert(pa, v);
    }
    fn zero_frame(&mut self, pa: u64) {
        for i in 0..512 {
            self.words.remove(&(pa + i * 8));
        }
    }
}

/// Deterministic pseudo-random numbers (xorshift64), so randomized tests are reproducible.
pub struct XorShift(pub u64);

impl XorShift {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// A number in `0..n` (`n` must not be 0).
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// Builds a flattened device tree blob (Devicetree Specification v0.4, chapter 5) for tests.
#[derive(Default)]
pub struct FdtBuilder {
    structure: Vec<u8>,
    strings: Vec<u8>,
    memrsv: Vec<(u64, u64)>,
}

impl FdtBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add an entry to the `/memreserve/` block.
    pub fn memreserve(&mut self, addr: u64, size: u64) -> &mut Self {
        self.memrsv.push((addr, size));
        self
    }

    fn word(&mut self, w: u32) {
        self.structure.extend_from_slice(&w.to_be_bytes());
    }

    fn pad(&mut self) {
        while self.structure.len() & 3 != 0 {
            self.structure.push(0);
        }
    }

    pub fn begin(&mut self, name: &str) -> &mut Self {
        self.word(1);
        self.structure.extend_from_slice(name.as_bytes());
        self.structure.push(0);
        self.pad();
        self
    }

    pub fn end(&mut self) -> &mut Self {
        self.word(2);
        self
    }

    fn name_offset(&mut self, name: &str) -> u32 {
        let needle: Vec<u8> = name.bytes().chain(std::iter::once(0)).collect();
        let mut i = 0;
        while i < self.strings.len() {
            let end = i + self.strings[i..].iter().position(|&c| c == 0).unwrap() + 1;
            if self.strings[i..end] == needle[..] {
                return i as u32;
            }
            i = end;
        }
        let off = self.strings.len() as u32;
        self.strings.extend_from_slice(&needle);
        off
    }

    pub fn prop(&mut self, name: &str, data: &[u8]) -> &mut Self {
        let off = self.name_offset(name);
        self.word(3);
        self.word(data.len() as u32);
        self.word(off);
        self.structure.extend_from_slice(data);
        self.pad();
        self
    }

    pub fn prop_u32(&mut self, name: &str, value: u32) -> &mut Self {
        self.prop(name, &value.to_be_bytes())
    }

    /// A property holding `(address, size)` pairs encoded with the given cell counts.
    pub fn prop_reg(
        &mut self,
        name: &str,
        addr_cells: u32,
        size_cells: u32,
        pairs: &[(u64, u64)],
    ) -> &mut Self {
        let mut data = Vec::new();
        for &(a, s) in pairs {
            for (value, cells) in [(a, addr_cells), (s, size_cells)] {
                if cells == 2 {
                    data.extend_from_slice(&value.to_be_bytes());
                } else {
                    data.extend_from_slice(&(value as u32).to_be_bytes());
                }
            }
        }
        self.prop(name, &data)
    }

    /// The finished blob: header, memory reservation block, structure block, strings block.
    pub fn finish(&self) -> Vec<u8> {
        let off_rsv = 40usize;
        let rsv_len = (self.memrsv.len() + 1) * 16;
        let off_struct = off_rsv + rsv_len;
        let struct_len = self.structure.len() + 4; // plus FDT_END
        let off_strings = off_struct + struct_len;
        let total = off_strings + self.strings.len();
        let mut out = Vec::with_capacity(total);
        for w in [
            0xd00d_feedu32,
            total as u32,
            off_struct as u32,
            off_strings as u32,
            off_rsv as u32,
            17,
            16,
            0,
            self.strings.len() as u32,
            struct_len as u32,
        ] {
            out.extend_from_slice(&w.to_be_bytes());
        }
        for &(a, s) in &self.memrsv {
            out.extend_from_slice(&a.to_be_bytes());
            out.extend_from_slice(&s.to_be_bytes());
        }
        out.extend_from_slice(&[0u8; 16]);
        out.extend_from_slice(&self.structure);
        out.extend_from_slice(&9u32.to_be_bytes());
        out.extend_from_slice(&self.strings);
        assert_eq!(out.len(), total);
        out
    }
}

/// A device tree like QEMU's, reduced to what the memory code reads: a root with the given cell
/// counts, one `memory@...` node per bank, and (if `reserved` is not empty) a `reserved-memory`
/// node with one child per reserved range. `memreserve` fills the `/memreserve/` block.
pub fn dtb_with_memory(
    addr_cells: u32,
    size_cells: u32,
    banks: &[(u64, u64)],
    reserved: &[(u64, u64)],
    memreserve: &[(u64, u64)],
) -> Vec<u8> {
    let mut b = FdtBuilder::new();
    for &(a, s) in memreserve {
        b.memreserve(a, s);
    }
    b.begin("");
    b.prop_u32("#address-cells", addr_cells);
    b.prop_u32("#size-cells", size_cells);
    // A node that is not memory, and has a `reg`, to be sure it is ignored.
    b.begin("uart@10000000");
    b.prop_reg("reg", addr_cells, size_cells, &[(0x1000_0000, 0x100)]);
    b.end();
    for &(base, size) in banks {
        b.begin(&format!("memory@{base:x}"));
        b.prop("device_type", b"memory\0");
        b.prop_reg("reg", addr_cells, size_cells, &[(base, size)]);
        b.end();
    }
    if !reserved.is_empty() {
        b.begin("reserved-memory");
        b.prop_u32("#address-cells", addr_cells);
        b.prop_u32("#size-cells", size_cells);
        b.prop("ranges", &[]);
        for &(base, size) in reserved {
            b.begin(&format!("resv@{base:x}"));
            b.prop_reg("reg", addr_cells, size_cells, &[(base, size)]);
            b.prop("no-map", &[]);
            b.end();
        }
        b.end();
    }
    b.end();
    b.finish()
}
