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
