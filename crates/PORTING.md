# Porting the Python backend to Rust

The port is finished, and the Python was removed. `zzzzdat/`, `run.py`,
`build.py`, `pyproject.toml`, `installer/`, `native/`, `tools/` and the pytest
suite are gone. The vector tests under `crates/*/tests/vec_*.rs` still work
against the vectors recorded from the Python before it was removed. They read
the folder named by `MSSB_VECTORS` and skip when it is unset. The text below
keeps how the port was done.

The Python package `zzzzdat/` is being replaced module by module by
`crates/mssb-core`. Each Python module has a stub `.rs` file already declared
in `crates/mssb-core/src/lib.rs`; its first line names the Python source.
When every module is ported and the reference check passes, `zzzzdat/` is
deleted.

## The rules

- **Same behaviour.** Port what the Python does, including its edge cases,
  limits and the order it produces things in. Do not fix, extend or
  "improve" behaviour; note anything that looks wrong in your report instead.
  Keep the doc comments: they hold what was learned about the formats.
- **Numbers.** A Python `float` is an `f64`: keep floats as `f64` in structs
  and do the arithmetic in the same order, so results match bit for bit.
  `struct.unpack(">...")` is big-endian. Python ints don't overflow: pick a
  type that can't either, or use checked/wrapping arithmetic where the Python
  masks (`& 0xFFFF`).
- **Bad data.** Python slicing past the end returns short data, and indexing
  past it raises. Mirror that: return `None` / an `Err`, never panic, never
  `unwrap()` on anything read from a file.
- **Errors.** `anyhow::Result` where the Python raises; `Option` where it
  returns `None`.
- **Tests.** Port the module's tests from `tests/test_<module>.py` (and any
  test elsewhere that exercises it) to `#[cfg(test)]` tests in the module.
- **Style.** `cargo fmt --all` and
  `cargo clippy --workspace --all-targets -- -D warnings` must be clean (an
  "unused dependency" warning from a crate nobody uses yet is fine).
- **Scope.** Only edit your own module files (and a new file under
  `crates/mssb-core/tests/` for vector tests). Don't edit `lib.rs`,
  `Cargo.toml` or other modules. If you need a dependency that isn't in
  `crates/mssb-core/Cargo.toml`, or something from a module that isn't ported
  yet, say so in your report: a stub with the signature you need is fine,
  kept in your own file and marked `// TODO(port): needs <module>`.
- **No game data in git.** Never commit anything read from the disc.

## Checking a port against the Python

The retail US disc, as a plain ISO, is at
`C:\Users\15165\AppData\Local\Temp\claude\s\896975069855\scratchpad\retail\GYQE01.iso`.
`MSSB_GAME=<that path>` makes the Python backend read it:

```python
import os; os.environ["MSSB_GAME"] = r"...\GYQE01.iso"
from zzzzdat.store import Store
s = Store()
e = s.get(19)            # an entry by id
data = s.data(e)         # its decompressed bytes
fi = s.info(e)           # formats.FileInfo: sections, textures, audio, ...
```

For a module that works on bytes (most of them), write a Python script
outside the repo that saves **vectors** for many real inputs: the input bytes
and the Python output (or its SHA-1). Then add
`crates/mssb-core/tests/vec_<module>.rs`, which reads the folder named by the
`MSSB_VECTORS` environment variable (returning early when it is unset, so CI
skips it) and checks that the Rust output is identical for every vector.
Cover every kind of input the module handles. Report how many vectors you
checked and that they all match.

The whole-backend check is `tests/reference/GYQE01.json`
(`tools/reference.py`): hashes of what the Python produces for every entry.
`crates/mssb-core/tests/reference.rs` checks the Rust against it once the
store is ported.

## Notes for later ports

Found while porting; whoever ports the named module must handle them.

- **store** (`Store.data`): use `lzss::decompress_ex(raw, lb, rb, Some(size), ..)`
  to decompress, not `lzss::decompress`: the latter errors on stored data
  shorter than the size, where Python returns the short data.
- **store** (`Store.font`): `textrender::Metrics::find(main.dol)` and
  `textrender::Font::from_bank0(pages, icons, metrics, bank0_codes)`.
- **edit** (LZSS encode): use `lzss::compress_lazy` (byte-identical to
  Python's `lzss.compress`); `lzss::compress` is a different encoder.
- **layout**: `chars` keeps the US table addresses as constants, and
  `music::dolinfo::TABLE_VA` is an `AtomicU64`. Python's layout.py rewrites
  module globals per build; the Rust layout has to make those addresses
  settable per build (a struct passed in, or atomics like dolinfo).
- **index**: `build_index` takes a `ScanLayout` standing in for
  `layout::Layout`; fill it from the ported layout.
- **movie** (hvqm.py): the ffmpeg command line for MP4 export lives there;
  `mp4.rs` has the built-in muxer only. The old C helper had a bug
  (negative sums in `sat_mean8` wrapped to 255); `hvqm4.rs` follows the
  game's decoder, so one movie's frames differ from the old helper's.
- **anim/c3**: Python 3.12+ `sum()` over floats is compensated; use
  `anim::py_sum` wherever the Python sums floats.
- **app router** (`/api/music`): the UI still reads `can_install_decoder`;
  return `false` (symphonia is always there) until the Music page's
  install-a-decoder prompt is removed.
