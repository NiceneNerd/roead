# Changelog

All notable changes to roead will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [2.1.1] - 2026-11-29

**Fixed**

- Fixed owned AAMP/BYML readers hiding malformed Yaz0 errors behind the borrowed
  reader's "decompress first" message. Automatic decompression now propagates
  the actual Yaz0 error
- Corrected the Yaz0 feature requirements in the docs: `decompress` needs
  `alloc`, while `decompress_into` works without it

## [2.1.0] - 2026-11-29

Mostly a fix for something 2.0.0 got wrong: the borrowed AAMP/BYML readers kept an
`Rc` buffer inside the document for automatic Yaz0 decompression, which made every
borrowed view not `Send`/`Sync` — so you couldn't use them with Rayon at all, a
regression from the v1 owned API. The borrowed readers are now strictly zero-copy
again.

**Fixed**

- Fixed borrowed AAMP/BYML views not being `Send` and `Sync` (with or without
  `yaz0`), so `par_bridge`, `into_par_iter`, and plain threads now work with them.
  Borrowed readers only ever borrow your buffer now — no hidden allocation, no
  reference-counted copy
- Borrowed `Byml::from_binary` and `ParameterIO::from_binary` now reject Yaz0 input
  with a clear error instead of silently decompressing. Decompress first with
  `yaz0::decompress` (alloc) or `yaz0::decompress_into` (no alloc), then borrow the result

**Changed**

- The owned AAMP/BYML `from_binary` still auto-decompresses Yaz0 input, and now does
  so with `alloc + yaz0` (matching SARC) instead of requiring `std`
- SARC is unchanged: `alloc + yaz0` still auto-decompresses, since its owned buffer
  is a `Vec` and does not affect thread safety
- Added tests asserting the borrowed views are `Send + Sync` and driving them with
  Rayon over real fixtures

## [2.0.1] - 2026-11-28

A quick follow-up to 2.0.0, mostly about dependencies and a few lint fixes.

**Fixed**

- Fixed the `aamp-names` feature, which did nothing on its own because the name
  table lives inside the `aamp` module. It now enables `aamp` as well, so
  `--features aamp-names` actually gets you a `NameTable`
- Fixed a batch of Clippy lints that only showed up in `no_std` configurations
  without an allocator

**Changed**

- Removed the redundant `lexical-core` dependency. `lexical` already provides the
  same traits, so there was no reason to depend on both
- The `serde` dependency is no longer pulled in by the `std` feature. It is only
  needed for `with-serde`, so it is now only compiled when you actually ask for it
- Moved `join_str` from `std` to `yaml`, where it is actually used
- `rustc-hash` is now an optional dependency, so `no_std` builds without an
  allocator no longer compile it

## [2.0.0] - 2026-11-28

This release catches up on things I've wanted to do for a long time: port the Yaz0
features to pure Rust, add zero copy parsers for AAMP and BYML, and properly support
`no_std` (specifically working on target `aarch64-nintendo-switch-freestanding` for
Switch support). Along the way, several other things have been improved.

**This update was largely constructed with AI agents.** Since I built roead
originally by hand and had a strong notion of exactly what I wanted to do with this
release and how it should work, plus I already had pretty good tests in place, I
think it can be trusted. If you disagree, feel free to stick with v1.0, which was
still perfectly good. But you'll be missing out on some massive performance benefits.
The new zero copy readers and the new Yaz0 implementation are both quite speedy.

**Added**

- Zero-copy, `no_std`-compatible borrowed readers for AAMP and BYML
- SARC now accepts owned `Vec<u8>` and `Cow<[u8]>` input with `alloc`, including
  automatic Yaz0 decompression with `alloc + yaz0`, even in `no_std`
- AAMP name algorithm rewritten to be much, much faster
- `NameTable::get_name` and `iter_by_name` now return `NameRef`

**Changed**

- Updated to edition 2024 and MSRV 1.88
- Ported `yaz0` from C++ to Rust
- Migrated YAML parsing and emission to the native Rust `ryml` 0.4 crate, eliminating
  the C++/`cxx` build requirement. Some tiny changes come with this to string quoting.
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
