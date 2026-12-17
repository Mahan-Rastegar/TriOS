// SPDX-License-Identifier: GPL-3.0-or-later
//! A parser for statically linked ELF64 programs for RISC-V (task T3.2).
//!
//! The kernel loads user programs from byte slices it did not write, so this parser trusts
//! nothing: every offset and length is checked before it is used, all arithmetic is checked,
//! and anything the loader cannot place exactly as described is an error, not a guess. It reads
//! only what loading needs (the ELF header and the `PT_LOAD` program headers). It never touches
//! section headers, symbols or relocations.
//!
//! What is accepted:
//!
//! * little-endian, 64-bit, version 1, `ET_EXEC` (a fixed address, no relocation), machine
//!   RISC-V (`EM_RISCV`, 243), and 56-byte program headers;
//! * `PT_LOAD` segments whose pages lie inside the window given by the caller (the user
//!   window in practice), do not overlap each other, and never combine write and execute;
//! * an entry point that lies inside an executable segment and is 2-byte aligned (the C
//!   extension is on);
//! * `PT_NULL`, `PT_NOTE`, `PT_PHDR`, `PT_TLS` (ignored: no thread-local storage yet),
//!   `PT_RISCV_ATTRIBUTES` and `PT_GNU_*` entries, which carry no loading work.
//!
//! What is refused: dynamic linking (`PT_INTERP`, `PT_DYNAMIC`), `ET_DYN` (position-independent
//! executables would need relocation), segments that are too many or too large, and everything
//! malformed.

use crate::frames::PAGE_SIZE;

/// At most this many `PT_LOAD` segments (code, read-only data, data+bss, and some room).
pub const MAX_SEGMENTS: usize = 8;
/// At most this many program headers of any kind (bounds the table that is read).
pub const MAX_PHDRS: usize = 32;
/// Total pages a program may occupy once loaded (4 MiB): a bound so that a hostile header
/// cannot ask for the whole of RAM.
pub const MAX_PAGES: u64 = 1024;

const EHDR_SIZE: usize = 64;
const PHDR_SIZE: usize = 56;

const ET_EXEC: u16 = 2;
const EM_RISCV: u16 = 243;

const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;

const PF_X: u32 = 1;
const PF_W: u32 = 2;
const PF_R: u32 = 4;

/// Why an image was refused.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum ElfError {
    /// Shorter than an ELF header, or a header table or segment reaches past the end.
    Truncated,
    /// Does not start with `\x7fELF`.
    BadMagic,
    /// Not 64-bit, not little-endian, or an unknown version.
    BadIdent,
    /// Not `ET_EXEC` (shared objects and relocatable files are not loaded).
    NotExecutable,
    /// Not a RISC-V program.
    WrongMachine,
    /// Program header size or count is not one the loader understands.
    BadHeaderTable,
    /// Needs a dynamic linker.
    Dynamic,
    /// No `PT_LOAD` segment at all.
    NoSegments,
    /// More than `MAX_SEGMENTS` loadable segments.
    TooManySegments,
    /// `p_filesz > p_memsz`, a zero-length segment that claims file bytes, or the like.
    BadSegmentSize,
    /// `p_vaddr` and `p_offset` differ modulo the page size, so the file cannot be mapped.
    Misaligned,
    /// A segment (rounded out to pages) leaves the allowed window or wraps around.
    OutOfWindow,
    /// Two segments share a page.
    Overlap,
    /// A segment that is writable and executable, writable but not readable, or has no access.
    BadPermissions,
    /// The program wants more than `MAX_PAGES` pages.
    TooLarge,
    /// The entry point is not inside an executable segment, or not 2-byte aligned.
    BadEntry,
}

/// One loadable segment, with the numbers the loader needs.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Segment {
    /// First virtual address (not necessarily page aligned).
    pub vaddr: u64,
    /// Offset of the first file byte in the image.
    pub offset: usize,
    /// Number of bytes to copy from the file.
    pub filesz: usize,
    /// Size in memory; bytes after `filesz` are zero (`.bss`).
    pub memsz: u64,
    pub read: bool,
    pub write: bool,
    pub exec: bool,
}

impl Segment {
    const EMPTY: Segment = Segment {
        vaddr: 0,
        offset: 0,
        filesz: 0,
        memsz: 0,
        read: false,
        write: false,
        exec: false,
    };

    /// First page (address rounded down) of the segment.
    pub fn first_page(&self) -> u64 {
        self.vaddr & !(PAGE_SIZE - 1)
    }

    /// One past the last page: the segment's end rounded up. The parser guarantees this does
    /// not overflow.
    pub fn end_page(&self) -> u64 {
        (self.vaddr + self.memsz).div_ceil(PAGE_SIZE) * PAGE_SIZE
    }

    pub fn pages(&self) -> u64 {
        (self.end_page() - self.first_page()) / PAGE_SIZE
    }
}

/// A validated program.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Image {
    pub entry: u64,
    segments: [Segment; MAX_SEGMENTS],
    count: usize,
}

impl Image {
    pub fn segments(&self) -> &[Segment] {
        &self.segments[..self.count]
    }

    /// Whether `addr` is a valid place to start executing: 2-byte aligned and inside an
    /// executable segment.
    pub fn is_code(&self, addr: u64) -> bool {
        addr & 1 == 0
            && self
                .segments()
                .iter()
                .any(|s| s.exec && addr >= s.vaddr && addr < s.vaddr + s.memsz)
    }

    /// Highest address plus one of any segment, rounded up to a page.
    pub fn end(&self) -> u64 {
        self.segments()
            .iter()
            .map(Segment::end_page)
            .max()
            .unwrap_or(0)
    }

    pub fn total_pages(&self) -> u64 {
        self.segments().iter().map(Segment::pages).sum()
    }
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        b.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}
fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        b.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}
fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        b.get(at..at.checked_add(8)?)?.try_into().ok()?,
    ))
}

/// Parse and check `bytes`. Loadable pages must lie in `window_start..window_end` (both page
/// aligned).
pub fn parse(bytes: &[u8], window_start: u64, window_end: u64) -> Result<Image, ElfError> {
    if bytes.len() < EHDR_SIZE {
        return Err(ElfError::Truncated);
    }
    if bytes[0..4] != [0x7f, b'E', b'L', b'F'] {
        return Err(ElfError::BadMagic);
    }
    // EI_CLASS = 2 (64-bit), EI_DATA = 1 (little-endian), EI_VERSION = 1.
    if bytes[4] != 2 || bytes[5] != 1 || bytes[6] != 1 {
        return Err(ElfError::BadIdent);
    }
    // The checks above guarantee the fixed-size header is in the slice, so these reads succeed.
    let e_type = u16_at(bytes, 16).ok_or(ElfError::Truncated)?;
    let e_machine = u16_at(bytes, 18).ok_or(ElfError::Truncated)?;
    let e_version = u32_at(bytes, 20).ok_or(ElfError::Truncated)?;
    let e_entry = u64_at(bytes, 24).ok_or(ElfError::Truncated)?;
    let e_phoff = u64_at(bytes, 32).ok_or(ElfError::Truncated)?;
    let e_ehsize = u16_at(bytes, 52).ok_or(ElfError::Truncated)?;
    let e_phentsize = u16_at(bytes, 54).ok_or(ElfError::Truncated)?;
    let e_phnum = u16_at(bytes, 56).ok_or(ElfError::Truncated)?;
    if e_type != ET_EXEC {
        return Err(ElfError::NotExecutable);
    }
    if e_machine != EM_RISCV {
        return Err(ElfError::WrongMachine);
    }
    if e_version != 1 || usize::from(e_ehsize) != EHDR_SIZE {
        return Err(ElfError::BadIdent);
    }
    if usize::from(e_phentsize) != PHDR_SIZE || e_phnum == 0 || usize::from(e_phnum) > MAX_PHDRS {
        return Err(ElfError::BadHeaderTable);
    }
    let phoff = usize::try_from(e_phoff).map_err(|_| ElfError::Truncated)?;
    let table_len = usize::from(e_phnum) * PHDR_SIZE;
    let table_end = phoff.checked_add(table_len).ok_or(ElfError::Truncated)?;
    if table_end > bytes.len() {
        return Err(ElfError::Truncated);
    }

    let mut segments = [Segment::EMPTY; MAX_SEGMENTS];
    let mut count = 0usize;
    for i in 0..usize::from(e_phnum) {
        let at = phoff + i * PHDR_SIZE;
        let p_type = u32_at(bytes, at).ok_or(ElfError::Truncated)?;
        match p_type {
            PT_DYNAMIC | PT_INTERP => return Err(ElfError::Dynamic),
            PT_LOAD => {}
            _ => continue,
        }
        let p_flags = u32_at(bytes, at + 4).ok_or(ElfError::Truncated)?;
        let p_offset = u64_at(bytes, at + 8).ok_or(ElfError::Truncated)?;
        let p_vaddr = u64_at(bytes, at + 16).ok_or(ElfError::Truncated)?;
        let p_filesz = u64_at(bytes, at + 32).ok_or(ElfError::Truncated)?;
        let p_memsz = u64_at(bytes, at + 40).ok_or(ElfError::Truncated)?;

        if p_memsz == 0 {
            // An empty segment loads nothing; it must not claim file bytes either.
            if p_filesz != 0 {
                return Err(ElfError::BadSegmentSize);
            }
            continue;
        }
        if p_filesz > p_memsz {
            return Err(ElfError::BadSegmentSize);
        }
        let read = p_flags & PF_R != 0;
        let write = p_flags & PF_W != 0;
        let exec = p_flags & PF_X != 0;
        if (write && exec) || (write && !read) || !(read || write || exec) {
            return Err(ElfError::BadPermissions);
        }
        if p_offset & (PAGE_SIZE - 1) != p_vaddr & (PAGE_SIZE - 1) {
            return Err(ElfError::Misaligned);
        }
        let file_end = p_offset.checked_add(p_filesz).ok_or(ElfError::Truncated)?;
        if file_end > bytes.len() as u64 {
            return Err(ElfError::Truncated);
        }
        let mem_end = p_vaddr.checked_add(p_memsz).ok_or(ElfError::OutOfWindow)?;
        let end_page = mem_end
            .checked_add(PAGE_SIZE - 1)
            .ok_or(ElfError::OutOfWindow)?
            & !(PAGE_SIZE - 1);
        let first_page = p_vaddr & !(PAGE_SIZE - 1);
        if first_page < window_start || end_page > window_end {
            return Err(ElfError::OutOfWindow);
        }
        if count == MAX_SEGMENTS {
            return Err(ElfError::TooManySegments);
        }
        segments[count] = Segment {
            vaddr: p_vaddr,
            // Both fit: `file_end` is at most the slice length.
            offset: p_offset as usize,
            filesz: p_filesz as usize,
            memsz: p_memsz,
            read,
            write,
            exec,
        };
        count += 1;
    }
    if count == 0 {
        return Err(ElfError::NoSegments);
    }

    // No two segments may share a page, because a page has one set of permissions.
    for a in 0..count {
        for b in a + 1..count {
            let (x, y) = (&segments[a], &segments[b]);
            if x.first_page() < y.end_page() && y.first_page() < x.end_page() {
                return Err(ElfError::Overlap);
            }
        }
    }
    let mut pages = 0u64;
    for s in &segments[..count] {
        pages += s.pages();
        if pages > MAX_PAGES {
            return Err(ElfError::TooLarge);
        }
    }

    let image = Image {
        entry: e_entry,
        segments,
        count,
    };
    if !image.is_code(e_entry) {
        return Err(ElfError::BadEntry);
    }
    Ok(image)
}

#[cfg(test)]
pub(crate) mod build {
    //! A tiny ELF writer for tests: it can also write images that are wrong in one chosen way.
    use super::*;

    #[derive(Clone)]
    pub struct Seg {
        pub p_type: u32,
        pub flags: u32,
        pub vaddr: u64,
        /// File bytes; the file offset is chosen to be congruent to `vaddr` modulo the page size.
        pub data: Vec<u8>,
        pub memsz: u64,
    }

    impl Seg {
        pub fn load(flags: u32, vaddr: u64, data: &[u8], memsz: u64) -> Seg {
            Seg {
                p_type: PT_LOAD,
                flags,
                vaddr,
                data: data.to_vec(),
                memsz,
            }
        }
    }

    pub const RX: u32 = PF_R | PF_X;
    pub const RW: u32 = PF_R | PF_W;
    pub const RO: u32 = PF_R;

    pub struct Spec {
        pub segs: Vec<Seg>,
        pub entry: u64,
        pub e_type: u16,
        pub machine: u16,
        pub class: u8,
        pub data_enc: u8,
    }

    impl Spec {
        pub fn new(segs: Vec<Seg>, entry: u64) -> Spec {
            Spec {
                segs,
                entry,
                e_type: ET_EXEC,
                machine: EM_RISCV,
                class: 2,
                data_enc: 1,
            }
        }
    }

    fn put<const N: usize>(v: &mut [u8], at: usize, x: [u8; N]) {
        v[at..at + N].copy_from_slice(&x);
    }

    pub fn write(spec: &Spec) -> Vec<u8> {
        let phnum = spec.segs.len();
        let mut file = vec![0u8; EHDR_SIZE + phnum * PHDR_SIZE];
        file[0..4].copy_from_slice(&[0x7f, b'E', b'L', b'F']);
        file[4] = spec.class;
        file[5] = spec.data_enc;
        file[6] = 1;
        put(&mut file, 16, spec.e_type.to_le_bytes());
        put(&mut file, 18, spec.machine.to_le_bytes());
        put(&mut file, 20, 1u32.to_le_bytes());
        put(&mut file, 24, spec.entry.to_le_bytes());
        put(&mut file, 32, (EHDR_SIZE as u64).to_le_bytes());
        put(&mut file, 52, (EHDR_SIZE as u16).to_le_bytes());
        put(&mut file, 54, (PHDR_SIZE as u16).to_le_bytes());
        put(&mut file, 56, (phnum as u16).to_le_bytes());
        for (i, s) in spec.segs.iter().enumerate() {
            // Place the data at the next offset congruent to vaddr modulo the page size.
            let want = (s.vaddr & (PAGE_SIZE - 1)) as usize;
            let mut off = file.len().div_ceil(PAGE_SIZE as usize) * PAGE_SIZE as usize + want;
            if s.data.is_empty() {
                off = 0;
            }
            if !s.data.is_empty() {
                file.resize(off, 0);
                file.extend_from_slice(&s.data);
            }
            let at = EHDR_SIZE + i * PHDR_SIZE;
            put(&mut file, at, s.p_type.to_le_bytes());
            put(&mut file, at + 4, s.flags.to_le_bytes());
            put(&mut file, at + 8, (off as u64).to_le_bytes());
            put(&mut file, at + 16, s.vaddr.to_le_bytes());
            put(&mut file, at + 24, s.vaddr.to_le_bytes());
            put(&mut file, at + 32, (s.data.len() as u64).to_le_bytes());
            put(&mut file, at + 40, s.memsz.to_le_bytes());
            put(&mut file, at + 48, PAGE_SIZE.to_le_bytes());
        }
        file
    }

    /// Overwrite a field of an existing image (for corrupting one value at a time).
    pub fn poke(file: &mut [u8], at: usize, bytes: &[u8]) {
        file[at..at + bytes.len()].copy_from_slice(bytes);
    }

    /// Offset of program header `i`'s field at `field` (0 = type, 4 = flags, 8 = offset,
    /// 16 = vaddr, 32 = filesz, 40 = memsz).
    pub fn ph(i: usize, field: usize) -> usize {
        EHDR_SIZE + i * PHDR_SIZE + field
    }
}

#[cfg(test)]
mod tests {
    use super::build::*;
    use super::*;

    const LO: u64 = 0x4000_0000;
    const HI: u64 = 0x8000_0000;

    fn good() -> Vec<u8> {
        write(&Spec::new(
            vec![
                Seg::load(RX, LO, &[0x13, 0, 0, 0], 4),
                Seg::load(RO, LO + 0x1000, b"hello", 5),
                Seg::load(RW, LO + 0x2000 + 0x10, &[7; 8], 0x3000),
            ],
            LO,
        ))
    }

    #[test]
    fn a_good_image_is_accepted_and_described() {
        let img = parse(&good(), LO, HI).unwrap();
        assert_eq!(img.entry, LO);
        let s = img.segments();
        assert_eq!(s.len(), 3);
        assert_eq!((s[0].vaddr, s[0].filesz, s[0].memsz), (LO, 4, 4));
        assert!(s[0].read && !s[0].write && s[0].exec);
        assert!(s[1].read && !s[1].write && !s[1].exec);
        assert!(s[2].read && s[2].write && !s[2].exec);
        // The third segment starts 0x10 into its page and spans 0x3000 bytes: 4 pages.
        assert_eq!(s[2].first_page(), LO + 0x2000);
        assert_eq!(s[2].end_page(), LO + 0x6000);
        assert_eq!(s[2].pages(), 4);
        assert_eq!(img.total_pages(), 1 + 1 + 4);
        assert_eq!(img.end(), LO + 0x6000);
    }

    #[test]
    fn data_offsets_point_at_the_bytes() {
        let f = good();
        let img = parse(&f, LO, HI).unwrap();
        let s = img.segments()[1];
        assert_eq!(&f[s.offset..s.offset + s.filesz], b"hello");
    }

    #[test]
    fn too_short_for_a_header() {
        for n in [0, 1, 4, 63] {
            assert_eq!(parse(&good()[..n], LO, HI), Err(ElfError::Truncated));
        }
    }

    #[test]
    fn every_prefix_of_a_good_image_is_refused_cleanly() {
        let f = good();
        // The full image has data after the headers; every strictly shorter prefix cuts either
        // the header table or a segment, and none may panic or be accepted.
        let last_byte = f.len();
        for n in 0..last_byte {
            assert!(parse(&f[..n], LO, HI).is_err(), "prefix {n} accepted");
        }
        assert!(parse(&f, LO, HI).is_ok());
    }

    #[test]
    fn bad_magic_and_ident() {
        let mut f = good();
        f[1] = b'X';
        assert_eq!(parse(&f, LO, HI), Err(ElfError::BadMagic));
        let mut f = good();
        f[4] = 1; // 32-bit
        assert_eq!(parse(&f, LO, HI), Err(ElfError::BadIdent));
        let mut f = good();
        f[5] = 2; // big-endian
        assert_eq!(parse(&f, LO, HI), Err(ElfError::BadIdent));
        let mut f = good();
        f[6] = 2; // version
        assert_eq!(parse(&f, LO, HI), Err(ElfError::BadIdent));
    }

    #[test]
    fn type_machine_and_version() {
        let mut s = Spec::new(vec![Seg::load(RX, LO, &[0; 4], 4)], LO);
        s.e_type = 3; // ET_DYN
        assert_eq!(parse(&write(&s), LO, HI), Err(ElfError::NotExecutable));
        s.e_type = 1; // ET_REL
        assert_eq!(parse(&write(&s), LO, HI), Err(ElfError::NotExecutable));
        s.e_type = ET_EXEC;
        s.machine = 62; // x86-64
        assert_eq!(parse(&write(&s), LO, HI), Err(ElfError::WrongMachine));
        let mut f = good();
        poke(&mut f, 20, &2u32.to_le_bytes());
        assert_eq!(parse(&f, LO, HI), Err(ElfError::BadIdent));
        let mut f = good();
        poke(&mut f, 52, &65u16.to_le_bytes());
        assert_eq!(parse(&f, LO, HI), Err(ElfError::BadIdent));
    }

    #[test]
    fn program_header_table_is_checked() {
        let mut f = good();
        poke(&mut f, 54, &57u16.to_le_bytes());
        assert_eq!(parse(&f, LO, HI), Err(ElfError::BadHeaderTable));
        let mut f = good();
        poke(&mut f, 56, &0u16.to_le_bytes());
        assert_eq!(parse(&f, LO, HI), Err(ElfError::BadHeaderTable));
        let mut f = good();
        poke(&mut f, 56, &33u16.to_le_bytes());
        assert_eq!(parse(&f, LO, HI), Err(ElfError::BadHeaderTable));
        // The table starts beyond the file, or so close to u64::MAX that the end wraps.
        for off in [
            1u64 << 40,
            u64::MAX,
            u64::MAX - 100,
            good().len() as u64 - 10,
        ] {
            let mut f = good();
            poke(&mut f, 32, &off.to_le_bytes());
            assert_eq!(parse(&f, LO, HI), Err(ElfError::Truncated), "{off:#x}");
        }
    }

    #[test]
    fn dynamic_programs_are_refused() {
        for t in [PT_INTERP, PT_DYNAMIC] {
            let mut s = Spec::new(vec![Seg::load(RX, LO, &[0; 4], 4)], LO);
            s.segs.push(Seg {
                p_type: t,
                flags: PF_R,
                vaddr: 0,
                data: vec![],
                memsz: 0,
            });
            assert_eq!(parse(&write(&s), LO, HI), Err(ElfError::Dynamic));
        }
    }

    #[test]
    fn harmless_header_types_are_skipped() {
        for t in [0u32, 4, 6, 7, 0x6474_e551, 0x7000_0003] {
            let mut s = Spec::new(vec![Seg::load(RX, LO, &[0; 4], 4)], LO);
            s.segs.push(Seg {
                p_type: t,
                flags: PF_R,
                vaddr: 0xdead_0000,
                data: vec![],
                memsz: 0x1000,
            });
            let img = parse(&write(&s), LO, HI).unwrap();
            assert_eq!(img.segments().len(), 1, "type {t:#x}");
        }
    }

    #[test]
    fn no_loadable_segment() {
        let s = Spec::new(vec![], LO);
        // phnum == 0 is a header-table error; one skipped header leaves nothing to load.
        assert_eq!(parse(&write(&s), LO, HI), Err(ElfError::BadHeaderTable));
        let s = Spec::new(vec![Seg::load(RX, LO, &[], 0)], LO);
        assert_eq!(parse(&write(&s), LO, HI), Err(ElfError::NoSegments));
    }

    #[test]
    fn segment_sizes() {
        let mut f = good();
        // filesz > memsz
        poke(&mut f, ph(0, 32), &8u64.to_le_bytes());
        assert_eq!(parse(&f, LO, HI), Err(ElfError::BadSegmentSize));
        // memsz zero but filesz not
        let mut f = good();
        poke(&mut f, ph(0, 40), &0u64.to_le_bytes());
        assert_eq!(parse(&f, LO, HI), Err(ElfError::BadSegmentSize));
    }

    #[test]
    fn file_bytes_must_exist() {
        let f = good();
        let len = f.len() as u64;
        // A segment that starts inside the file and ends past it; one whose offset + filesz wraps.
        let mut g = f.clone();
        poke(&mut g, ph(1, 32), &(len).to_le_bytes());
        poke(&mut g, ph(1, 40), &(len).to_le_bytes());
        assert_eq!(parse(&g, LO, HI), Err(ElfError::Truncated));
        let mut g = f.clone();
        poke(&mut g, ph(1, 8), &(u64::MAX - 1).to_le_bytes());
        // Keep vaddr congruent so the alignment check does not fire first.
        let off_low = (u64::MAX - 1) & 0xfff;
        poke(&mut g, ph(1, 16), &(LO + 0x1000 + off_low).to_le_bytes());
        assert_eq!(parse(&g, LO, HI), Err(ElfError::Truncated));
    }

    #[test]
    fn offset_and_address_must_agree_modulo_the_page_size() {
        let mut f = good();
        let v = (LO + 0x1000 + 1).to_le_bytes();
        poke(&mut f, ph(1, 16), &v);
        assert_eq!(parse(&f, LO, HI), Err(ElfError::Misaligned));
    }

    #[test]
    fn window_edges() {
        let ok = |v: u64, m: u64| {
            let s = Spec::new(vec![Seg::load(RX, v, &[0; 4], m)], v);
            parse(&write(&s), LO, HI)
        };
        assert!(ok(LO, 4).is_ok());
        assert!(ok(HI - 0x1000, 0x1000).is_ok());
        assert!(ok(HI - 0x1000, 0x1001).is_err());
        assert_eq!(ok(LO - 0x1000, 4), Err(ElfError::OutOfWindow));
        assert_eq!(ok(0, 4), Err(ElfError::OutOfWindow));
        assert_eq!(ok(HI, 4), Err(ElfError::OutOfWindow));
        assert_eq!(ok(LO, HI - LO + 1), Err(ElfError::OutOfWindow));
        // vaddr + memsz wraps around 2^64.
        assert_eq!(ok(LO, u64::MAX), Err(ElfError::OutOfWindow));
        assert_eq!(ok(u64::MAX - 0xfff, 0x2000), Err(ElfError::OutOfWindow));
        // Rounding the end up to a page wraps.
        assert_eq!(ok(u64::MAX - 7, 4), Err(ElfError::OutOfWindow));
    }

    #[test]
    fn permissions() {
        let with = |flags: u32| {
            let s = Spec::new(vec![Seg::load(flags, LO, &[0; 4], 4)], LO);
            parse(&write(&s), LO, HI)
        };
        assert_eq!(with(PF_W | PF_X | PF_R), Err(ElfError::BadPermissions));
        assert_eq!(with(PF_W | PF_X), Err(ElfError::BadPermissions));
        assert_eq!(with(PF_W), Err(ElfError::BadPermissions));
        assert_eq!(with(0), Err(ElfError::BadPermissions));
        // Read-only and execute-only data are fine to load; execute-only is not a code segment
        // for the entry check below, so give it an entry that lies in it.
        assert!(with(PF_R).is_err()); // entry not in an executable segment
        assert!(with(PF_X).is_ok());
        assert!(with(PF_R | PF_X).is_ok());
    }

    #[test]
    fn overlap_is_decided_by_pages_not_bytes() {
        // Two segments in the same page, even with disjoint bytes.
        let s = Spec::new(
            vec![
                Seg::load(RX, LO, &[0; 4], 4),
                Seg::load(RW, LO + 0x800, &[1; 4], 4),
            ],
            LO,
        );
        assert_eq!(parse(&write(&s), LO, HI), Err(ElfError::Overlap));
        // Adjacent pages are fine.
        let s = Spec::new(
            vec![
                Seg::load(RX, LO, &[0; 4], 0x1000),
                Seg::load(RW, LO + 0x1000, &[1; 4], 4),
            ],
            LO,
        );
        assert!(parse(&write(&s), LO, HI).is_ok());
        // A segment inside another one's bss.
        let s = Spec::new(
            vec![
                Seg::load(RX, LO, &[0; 4], 0x3000),
                Seg::load(RW, LO + 0x2000, &[1; 4], 4),
            ],
            LO,
        );
        assert_eq!(parse(&write(&s), LO, HI), Err(ElfError::Overlap));
        // The order in the header table does not matter.
        let s = Spec::new(
            vec![
                Seg::load(RW, LO + 0x2000, &[1; 4], 4),
                Seg::load(RX, LO, &[0; 4], 0x3000),
            ],
            LO,
        );
        assert_eq!(parse(&write(&s), LO, HI), Err(ElfError::Overlap));
    }

    #[test]
    fn segment_count_and_size_limits() {
        let many = |n: usize| {
            let segs = (0..n)
                .map(|i| Seg::load(RX, LO + i as u64 * 0x1000, &[0; 4], 4))
                .collect();
            parse(&write(&Spec::new(segs, LO)), LO, HI)
        };
        assert!(many(MAX_SEGMENTS).is_ok());
        assert_eq!(many(MAX_SEGMENTS + 1), Err(ElfError::TooManySegments));
        let big = |pages: u64| {
            let s = Spec::new(vec![Seg::load(RX, LO, &[0; 4], pages * 0x1000)], LO);
            parse(&write(&s), LO, HI)
        };
        assert!(big(MAX_PAGES).is_ok());
        assert_eq!(big(MAX_PAGES + 1), Err(ElfError::TooLarge));
        // The sum over segments counts, not each segment alone.
        let s = Spec::new(
            vec![
                Seg::load(RX, LO, &[0; 4], 600 * 0x1000),
                Seg::load(RW, LO + 0x100_0000, &[1; 4], 600 * 0x1000),
            ],
            LO,
        );
        assert_eq!(parse(&write(&s), LO, HI), Err(ElfError::TooLarge));
    }

    #[test]
    fn entry_point() {
        let at = |entry: u64| {
            let s = Spec::new(
                vec![
                    Seg::load(RX, LO, &[0; 16], 16),
                    Seg::load(RW, LO + 0x1000, &[0; 16], 16),
                ],
                entry,
            );
            parse(&write(&s), LO, HI)
        };
        assert!(at(LO).is_ok());
        assert!(at(LO + 14).is_ok());
        assert_eq!(at(LO + 1), Err(ElfError::BadEntry), "odd address");
        assert_eq!(at(LO + 16), Err(ElfError::BadEntry), "one past the code");
        assert_eq!(at(LO + 0x1000), Err(ElfError::BadEntry), "inside data");
        assert_eq!(at(0), Err(ElfError::BadEntry));
        assert_eq!(at(u64::MAX), Err(ElfError::BadEntry));
    }

    #[test]
    fn is_code_accepts_only_aligned_addresses_inside_executable_segments() {
        let s = Spec::new(
            vec![
                Seg::load(RX, LO, &[0; 16], 16),
                Seg::load(RW, LO + 0x1000, &[0; 16], 16),
            ],
            LO,
        );
        let img = parse(&write(&s), LO, HI).unwrap();
        assert!(img.is_code(LO) && img.is_code(LO + 14));
        assert!(!img.is_code(LO + 1) && !img.is_code(LO + 16) && !img.is_code(LO + 0x1000));
        assert!(!img.is_code(0) && !img.is_code(u64::MAX));
    }

    #[test]
    fn random_corruption_never_panics() {
        // A small deterministic generator: flip bytes anywhere in a good image and parse.
        let base = good();
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        for _ in 0..20_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let mut f = base.clone();
            let flips = 1 + (x % 4) as usize;
            for k in 0..flips {
                let y = x.rotate_left(17 * (k as u32 + 1));
                let at = (y as usize) % f.len().min(0x100);
                f[at] ^= (y >> 40) as u8 | 1;
            }
            let _ = parse(&f, LO, HI);
        }
    }

    #[test]
    fn accepted_images_always_satisfy_the_loader_assumptions() {
        // Whatever the parser accepts after corruption must be loadable: pages inside the
        // window, file ranges inside the slice, no overlap, no W+X.
        let base = good();
        let mut x = 0xdead_beef_cafe_f00du64;
        let mut accepted = 0;
        for _ in 0..50_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let mut f = base.clone();
            let at = (x as usize) % f.len().min(0x100);
            f[at] = (x >> 32) as u8;
            if let Ok(img) = parse(&f, LO, HI) {
                accepted += 1;
                let segs = img.segments();
                for s in segs {
                    assert!(s.first_page() >= LO && s.end_page() <= HI);
                    assert!(s.offset + s.filesz <= f.len());
                    assert!(s.filesz as u64 <= s.memsz);
                    assert!(!(s.write && s.exec));
                }
                for (i, a) in segs.iter().enumerate() {
                    for b in &segs[i + 1..] {
                        assert!(a.end_page() <= b.first_page() || b.end_page() <= a.first_page());
                    }
                }
                assert!(segs
                    .iter()
                    .any(|s| s.exec && img.entry >= s.vaddr && img.entry < s.vaddr + s.memsz));
            }
        }
        assert!(
            accepted > 0,
            "the generator never produced an accepted image"
        );
    }
}
