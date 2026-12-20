//! Minimal DOL access: map virtual addresses to file offsets.

use anyhow::{bail, Result};

pub const SECTIONS: usize = 18;
pub const HEADER_SIZE: usize = 0x100;

fn be32(d: &[u8], off: usize) -> u32 {
    u32::from_be_bytes(d[off..off + 4].try_into().unwrap())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Section {
    pub file_offset: u32,
    pub address: u32,
    pub size: u32,
}

/// Parse the section table (empty sections, size 0, are dropped).
pub fn sections(dol: &[u8]) -> Result<Vec<Section>> {
    if dol.len() < HEADER_SIZE {
        bail!("DOL is too small ({} bytes)", dol.len());
    }
    let mut v = Vec::new();
    for i in 0..SECTIONS {
        let s = Section {
            file_offset: be32(dol, i * 4),
            address: be32(dol, 0x48 + i * 4),
            size: be32(dol, 0x90 + i * 4),
        };
        if s.size != 0 {
            v.push(s);
        }
    }
    Ok(v)
}

/// Total file size implied by the header (end of the last section).
pub fn file_size(dol: &[u8]) -> Result<u64> {
    let mut end = HEADER_SIZE as u64;
    for s in sections(dol)? {
        end = end.max(s.file_offset as u64 + s.size as u64);
    }
    Ok(end)
}

/// Map `len` bytes at virtual address `va` to a file offset. The whole range
/// must lie in one section.
pub fn va_to_offset(dol: &[u8], va: u32, len: u32) -> Result<usize> {
    for s in sections(dol)? {
        let start = s.address as u64;
        let end = start + s.size as u64;
        if va as u64 >= start && va as u64 + len as u64 <= end {
            let off = s.file_offset as u64 + (va as u64 - start);
            if off + len as u64 > dol.len() as u64 {
                bail!("DOL section for {va:#x} extends past the end of the file");
            }
            return Ok(off as usize);
        }
    }
    bail!("address {va:#x} (+{len:#x}) is not inside a DOL section")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Build a tiny DOL: text at 0x80003100 (0x40 bytes), data at 0x80010000 (0x60 bytes).
    pub fn tiny_dol() -> Vec<u8> {
        let mut d = vec![0u8; 0x100 + 0x40 + 0x60];
        let put =
            |d: &mut Vec<u8>, off: usize, v: u32| d[off..off + 4].copy_from_slice(&v.to_be_bytes());
        put(&mut d, 0, 0x100);
        put(&mut d, 0x48, 0x8000_3100);
        put(&mut d, 0x90, 0x40);
        put(&mut d, 4 * 7, 0x140);
        put(&mut d, 0x48 + 4 * 7, 0x8001_0000);
        put(&mut d, 0x90 + 4 * 7, 0x60);
        for (i, b) in d[0x100..].iter_mut().enumerate() {
            *b = i as u8;
        }
        d
    }

    #[test]
    fn mapping() {
        let d = tiny_dol();
        assert_eq!(va_to_offset(&d, 0x8000_3100, 4).unwrap(), 0x100);
        assert_eq!(va_to_offset(&d, 0x8000_3110, 0x30).unwrap(), 0x110);
        assert_eq!(va_to_offset(&d, 0x8001_0008, 8).unwrap(), 0x148);
        assert!(va_to_offset(&d, 0x8000_3130, 0x20).is_err()); // runs past section
        assert!(va_to_offset(&d, 0x8000_0000, 4).is_err());
        assert_eq!(file_size(&d).unwrap(), 0x1a0);
    }
}
