//! `aaaa.dat` descriptors (`relFileTable` in main.dol), reading and packing.

use anyhow::{bail, Context, Result};

use crate::{dol, lzss};

/// Virtual address of `relFileTable` in the vanilla US main.dol.
pub const REL_TABLE_VA: u32 = 0x800E_8AA8;
pub const DESC_SIZE: usize = 16;
pub const REL_COUNT: usize = 3;
pub const TABLE_SIZE: usize = DESC_SIZE * REL_COUNT;
/// Names of the three RELs, in table order.
pub const REL_NAMES: [&str; REL_COUNT] = ["menus", "game", "debug"];
/// Alignment of entries inside aaaa.dat.
pub const ALIGN: usize = 0x800;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Descriptor {
    pub repeat_bits: u8,
    pub lookback_bits: u8,
    /// Bits 28-31: 4 = compressed, 0 = stored. Bits 0-27: decompressed size.
    pub flags_size: u32,
    pub offset: u32,
    pub disc_size: u32,
}

impl Descriptor {
    pub fn decode(b: &[u8]) -> Result<Self> {
        if b.len() < DESC_SIZE {
            bail!("descriptor needs {DESC_SIZE} bytes");
        }
        if b[0] != 0 || b[1] != 0 {
            bail!("descriptor pad is not zero: {:02x}{:02x}", b[0], b[1]);
        }
        let be = |o: usize| u32::from_be_bytes(b[o..o + 4].try_into().unwrap());
        Ok(Descriptor {
            repeat_bits: b[2],
            lookback_bits: b[3],
            flags_size: be(4),
            offset: be(8),
            disc_size: be(12),
        })
    }

    pub fn encode(&self) -> [u8; DESC_SIZE] {
        let mut o = [0u8; DESC_SIZE];
        o[2] = self.repeat_bits;
        o[3] = self.lookback_bits;
        o[4..8].copy_from_slice(&self.flags_size.to_be_bytes());
        o[8..12].copy_from_slice(&self.offset.to_be_bytes());
        o[12..16].copy_from_slice(&self.disc_size.to_be_bytes());
        o
    }

    /// A stored (uncompressed) descriptor. The game can't load these:
    /// ARAMTransfer only decodes entries flagged compressed (see `pack`).
    pub fn stored(size: u32, offset: u32) -> Self {
        Descriptor {
            repeat_bits: 0,
            lookback_bits: 0,
            flags_size: size,
            offset,
            disc_size: size,
        }
    }

    /// A compressed descriptor with the packer's LZSS bit counts.
    pub fn compressed(size: u32, offset: u32, disc_size: u32) -> Self {
        Descriptor {
            repeat_bits: lzss::REPEAT_BITS as u8,
            lookback_bits: lzss::LOOKBACK_BITS as u8,
            flags_size: 0x4000_0000 | size,
            offset,
            disc_size,
        }
    }

    pub fn flags(&self) -> u32 {
        self.flags_size >> 28
    }
    pub fn size(&self) -> u32 {
        self.flags_size & 0x0FFF_FFFF
    }
    pub fn is_compressed(&self) -> bool {
        self.flags() == 4
    }

    /// Extract and (if needed) decompress this entry from `aaaa`.
    pub fn read(&self, aaaa: &[u8]) -> Result<Vec<u8>> {
        let start = self.offset as usize;
        let end = start
            .checked_add(self.disc_size as usize)
            .filter(|&e| e <= aaaa.len())
            .with_context(|| {
                format!(
                    "entry {:#x}+{:#x} is outside aaaa.dat ({:#x} bytes)",
                    self.offset,
                    self.disc_size,
                    aaaa.len()
                )
            })?;
        let raw = &aaaa[start..end];
        match self.flags() {
            0 => lzss::decompress(raw, 0, 0, self.size() as usize),
            4 => lzss::decompress(
                raw,
                self.lookback_bits as u32,
                self.repeat_bits as u32,
                self.size() as usize,
            ),
            f => bail!("unknown compression flags {f:#x}"),
        }
    }
}

/// Decode the three descriptors from a 48-byte table.
pub fn decode_table(b: &[u8]) -> Result<[Descriptor; REL_COUNT]> {
    if b.len() < TABLE_SIZE {
        bail!("table needs {TABLE_SIZE} bytes");
    }
    let mut v = Vec::new();
    for i in 0..REL_COUNT {
        v.push(
            Descriptor::decode(&b[i * DESC_SIZE..])
                .with_context(|| format!("descriptor {i} ({})", REL_NAMES[i]))?,
        );
    }
    Ok([v[0], v[1], v[2]])
}

/// Read `relFileTable` from `dol_bytes` at `va`.
pub fn read_table_at(dol_bytes: &[u8], va: u32) -> Result<[Descriptor; REL_COUNT]> {
    let off = dol::va_to_offset(dol_bytes, va, TABLE_SIZE as u32)?;
    decode_table(&dol_bytes[off..off + TABLE_SIZE])
}

/// Decompress the three RELs of `aaaa` using the table in `dol_bytes` at `va`.
pub fn read_rels_at(dol_bytes: &[u8], aaaa: &[u8], va: u32) -> Result<[Vec<u8>; REL_COUNT]> {
    let t = read_table_at(dol_bytes, va)?;
    let mut out = Vec::new();
    for (i, d) in t.iter().enumerate() {
        out.push(
            d.read(aaaa)
                .with_context(|| format!("reading {}.rel from aaaa.dat", REL_NAMES[i]))?,
        );
    }
    let mut it = out.into_iter();
    Ok([it.next().unwrap(), it.next().unwrap(), it.next().unwrap()])
}

/// Lay the RELs out as LZSS-compressed entries: first at 0x800, each
/// 0x800-aligned, zero padding between and after the last.
///
/// They must be compressed. ARAMTransfer reads every entry into a scratch
/// buffer, and its read thread (ReadDataFromDisk) copies data out only by
/// decompressing, and only when the descriptor's top flag bits are 0x4.
/// A stored entry leaves the destination unwritten.
pub fn pack(rels: [&[u8]; REL_COUNT]) -> Result<(Vec<u8>, [Descriptor; REL_COUNT])> {
    let mut data: Vec<u8> = vec![0; ALIGN];
    let mut descs = Vec::new();
    for (i, r) in rels.iter().enumerate() {
        if r.len() >= 1 << 28 {
            bail!("{}.rel is too large", REL_NAMES[i]);
        }
        let off = data.len();
        let z = lzss::compress(r);
        descs.push(Descriptor::compressed(
            r.len() as u32,
            u32::try_from(off)?,
            u32::try_from(z.len())?,
        ));
        data.extend_from_slice(&z);
        data.resize(data.len().div_ceil(ALIGN) * ALIGN, 0);
    }
    if data.len() > u32::MAX as usize {
        bail!("aaaa.dat would be larger than 4 GiB");
    }
    Ok((data, [descs[0], descs[1], descs[2]]))
}

/// Overwrite the table at `va` with `descs`, after checking that what is
/// there already looks like three descriptors.
pub fn patch_table_at(
    dol_bytes: &mut [u8],
    va: u32,
    descs: &[Descriptor; REL_COUNT],
) -> Result<()> {
    let off = dol::va_to_offset(dol_bytes, va, TABLE_SIZE as u32)?;
    decode_table(&dol_bytes[off..off + TABLE_SIZE])
        .with_context(|| format!("the 48 bytes at {va:#x} do not look like relFileTable"))?;
    for (i, d) in descs.iter().enumerate() {
        dol_bytes[off + i * DESC_SIZE..off + (i + 1) * DESC_SIZE].copy_from_slice(&d.encode());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_roundtrip() {
        let raw: [u8; 16] = [
            0, 0, 4, 0x0b, 0x40, 0x10, 0x27, 0xe4, 0, 0, 0x08, 0, 0, 5, 0xa8, 0x18,
        ];
        let d = Descriptor::decode(&raw).unwrap();
        assert_eq!(d.repeat_bits, 4);
        assert_eq!(d.lookback_bits, 0x0b);
        assert!(d.is_compressed());
        assert_eq!(d.size(), 0x1027e4);
        assert_eq!(d.offset, 0x800);
        assert_eq!(d.disc_size, 0x5a818);
        assert_eq!(d.encode(), raw);
        let s = Descriptor::stored(0x1234, 0x800);
        assert!(!s.is_compressed());
        assert_eq!(Descriptor::decode(&s.encode()).unwrap(), s);
        assert!(Descriptor::decode(&[1; 16]).is_err());
    }

    #[test]
    fn pack_and_read_back() {
        let a: Vec<u8> = (0..0x3000u32)
            .map(|i| (i.wrapping_mul(2654435761) >> 13) as u8)
            .collect();
        let b = vec![2u8; 0x10];
        let c: Vec<u8> = vec![];
        let (aaaa, d) = pack([&a, &b, &c]).unwrap();
        assert!(d.iter().all(|d| d.is_compressed()));
        assert_eq!(d[0].offset, 0x800);
        for i in 0..REL_COUNT {
            assert_eq!(d[i].offset as usize % ALIGN, 0);
            let end = d[i].offset + d[i].disc_size;
            let next = if i + 1 < REL_COUNT {
                d[i + 1].offset
            } else {
                aaaa.len() as u32
            };
            assert!(end <= next);
        }
        assert_eq!(aaaa.len() % ALIGN, 0);
        assert_eq!(d[0].read(&aaaa).unwrap(), a);
        assert_eq!(d[1].read(&aaaa).unwrap(), b);
        assert_eq!(d[2].read(&aaaa).unwrap(), c);
    }

    #[test]
    fn patch_table() {
        let mut dol = dol::tests::tiny_dol();
        let va = 0x8001_0000;
        dol[0x140..0x140 + 48].fill(0);
        // Not a table yet: second descriptor has a nonzero pad.
        dol[0x140 + 16] = 9;
        let d = [Descriptor::stored(1, 2); 3];
        assert!(patch_table_at(&mut dol, va, &d).is_err());
        dol[0x140 + 16] = 0;
        patch_table_at(&mut dol, va, &d).unwrap();
        assert_eq!(read_table_at(&dol, va).unwrap(), d);
    }
}
