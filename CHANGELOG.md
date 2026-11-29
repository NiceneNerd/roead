# Changelog

All notable changes to roead will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [2.0.0] - Unreleased

This release is a big one: roead's internals have been rewritten from the ground up
in pure Rust, with native `ryml` YAML support and zero-copy readers for AAMP, BYML,
and SARC that work without the standard library.

**Added**

- Zero-copy, `no_std`-compatible borrowed readers for AAMP, BYML, and SARC, which
  borrow all payloads from the input buffer and work with zero features
- SARC now accepts owned `Vec<u8>` and `Cow<[u8]>` input with `alloc`, including
  automatic Yaz0 decompression with `alloc + yaz0` — no `std` required
- AAMP name algorithm rewritten to be much, much faster
- `NameTable::get_name` and `iter_by_name` now return `NameRef`

**Changed**

- Updated to edition 2024 and MSRV 1.88
- Ported `yaz0` from C++ to Rust
- Migrated YAML parsing and emission to the native Rust `ryml` 0.4 crate, eliminating
  the C++/`cxx` build requirement. Emission now omits unnecessary scalar quotes, and
  parsing rejects some malformed YAML that was previously tolerated. Quoted mapping
  keys no longer cause unquoted numeric values to be parsed as strings
- Split core, `alloc`, and `std` feature levels. Owned BYML construction macros and
  string indexing are available in `no_std + alloc` configurations
- Owned BYML maps now use `hashbrown::HashMap` with `FxBuildHasher`
- The SARC writer now compiles resource factory and AGL tables into binary instead of
  parsing them at runtime

**Removed**

- Removed the `serde_json`, `num-integer`, and `parking_lot` dependencies

**Fixed**

- Fixed the BYML `array!(value; count)` macro to repeat `value` `count` times
- Fixed AAMP `BufferF32` element counts to read from `data_offset - 4`, matching the
  writer and other numeric buffer types
- Improved validation of binary bounds, offsets, UTF-8, recursion depth, and truncated
  data
- Made `FixedSafeString` operations preserve UTF-8 safely
- Fixed SARC alignment requirements being overwritten by the default requirements every
  time an archive is written
- Prevented AAMP parameter-data deduplication from mixing buffers and inline values
  with incompatible on-disk shapes
- Guaranteed the 128-byte C layout of `Curve` values
- SARC file equality now compares only the file entry, not its entire backing archive

## [1.0.0] - 2024-08-17

** Changed

- Drastically improved multithreaded AAMP->YAML performance
- Updated a number of deps
- Bumped MSRV to 1.80 for stable `LazyLock`

** Fixed

- Fixed issues parsing `Null` strings and quoted numeric keys in YAML for AAMP files
- Fixed missing negative sign when emitting `-0.0` in YAML

## [0.25.3]

## Changed

- Now treating of all null values in AAMP YAML as empty strings

## [0.25.2]

## Fixed

- Fixed handling null/empty tagged strings in AAMP YAML

## [0.25.1]

## Added

- Added docs for new macros

### Fixed

- Fixed broken BYML `array!` macro

## [0.25.0]

### Added

- Added `map` and `array` BYML macros, plus `params`, `objs`, `lists` AAMP
  macros.

## [0.24.0]

### Changed

- Update dependencies, including breaking `indexmap` changes

## [0.23.1]

### Changed

- Updated ryml to 0.3.2, which *may* fix YAML issues with some TOTK BYML files.

## [0.23.0]

### Added

- Added support for BYML versions 5-7. This introduces 3 new nodes types, which
  means a *breaking change* to the BYML enum. Besides the difference it makes
  for exhaustive pattern matching, the introduction of two new kinds of hash
  nodes has triggered a renaming, so all references to `Byml::Hash` or the
  `byml::Hash` type alias are now `Map`, and the new hash types are `HashMap`
  and `ValueHashMap`.

### Changed 

- `Byml::to_text()` no longer returns a `Result`. Instead it panics if called on
  an invalid node type. This is more convenient in 90% of use cases, and the
  user can still explicitly check the node type first if they want to.

## [0.22.1]

### Fixed

- Fixed parsing long values (u64, i64, f64)

## [0.22.0]

### Added

- Added support for stable Rust toolchain (MSRV 1.69)
