//! Find a symbol's address in an ELF with the `object` crate.

use anyhow::{bail, Result};
use object::{Object, ObjectSymbol};

/// Address of the single symbol called `name` (local symbols included).
pub fn symbol_address(elf: &[u8], name: &str) -> Result<u64> {
    let file = object::File::parse(elf).map_err(|e| anyhow::anyhow!("cannot parse ELF: {e}"))?;
    let hits: Vec<u64> = file
        .symbols()
        .filter(|s| s.name() == Ok(name))
        .map(|s| s.address())
        .collect();
    match hits.as_slice() {
        [] => bail!("symbol `{name}` not found in the ELF"),
        [a] => Ok(*a),
        many => bail!(
            "symbol `{name}` is ambiguous: {} matches ({})",
            many.len(),
            many.iter()
                .map(|a| format!("{a:#x}"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use object::write::{Object as WObject, Symbol, SymbolSection};
    use object::{Architecture, BinaryFormat, Endianness, SectionKind, SymbolKind, SymbolScope};

    fn elf_with(names: &[(&str, u64)]) -> Vec<u8> {
        let mut o = WObject::new(BinaryFormat::Elf, Architecture::PowerPc, Endianness::Big);
        let sec = o.add_section(vec![], b".data".to_vec(), SectionKind::Data);
        o.append_section_data(sec, &[0; 0x100], 4);
        for (n, a) in names {
            o.add_symbol(Symbol {
                name: n.as_bytes().to_vec(),
                value: *a,
                size: 48,
                kind: SymbolKind::Data,
                scope: SymbolScope::Compilation,
                weak: false,
                section: SymbolSection::Section(sec),
                flags: object::SymbolFlags::None,
            });
        }
        o.write().unwrap()
    }

    #[test]
    fn finds_local_symbol() {
        let e = elf_with(&[("other", 0x10), ("relFileTable", 0x40)]);
        assert_eq!(symbol_address(&e, "relFileTable").unwrap(), 0x40);
        assert!(symbol_address(&e, "nope").is_err());
    }

    #[test]
    fn ambiguous() {
        let e = elf_with(&[("relFileTable", 0x40), ("relFileTable", 0x50)]);
        assert!(symbol_address(&e, "relFileTable")
            .unwrap_err()
            .to_string()
            .contains("ambiguous"));
    }
}
