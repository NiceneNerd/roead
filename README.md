# roead

[![crates.io](https://img.shields.io/crates/v/roead)](https://crates.io/crates/roead)
[![api](https://img.shields.io/badge/api-rustdoc-558b2f)](https://nicenenerd.github.io/roead/roead/)
[![license](https://img.shields.io/badge/license-GPL-blue)](https://spdx.org/licenses/GPL-3.0-or-later.html)
[![build](https://img.shields.io/github/actions/workflow/status/NiceneNerd/roead/test.yml)](https://github.com/NiceneNerd/roead/actions/workflows/test.yml)

## Rust port and extension of the oead C++ library

**oead** is a C++ library for common file formats that are used in modern
first-party Nintendo EAD (now EPD) titles. Currently, oead only handles very
common formats that are extensively used in recent games such as *Breath of the
Wild* and *Super Mario Odyssey*.

* [AAMP](https://zeldamods.org/wiki/AAMP) (binary parameter archive): Only version 2 is
  supported.
* [BYML](https://zeldamods.org/wiki/BYML) (binary YAML): Versions 1–7 are supported (oead itself
  supports 2–4).
* [SARC](https://zeldamods.org/wiki/SARC) (archive)
* [Yaz0](https://zeldamods.org/wiki/Yaz0) (compression algorithm)

The roead project brings oead's core functionality by directly porting it.
(The Grezzo datasheets are not supported.) For more info on oead itself, visit
[its GitHub repo](https://github.com/zeldamods/oead/). roead also adds zero-copy
binary readers for AAMP, BYML, and SARC, which are not found in oead.

For API documentation, see the docs for each module.

## Features

The default features are `std`, `alloc`, `aamp`, `byml`, `sarc`, and `yaz0`.
Each reader is independent and can be built with `no_std` and even without `alloc`.
AAMP and BYML documents are supported via the same basic owned API as oead, which
requires `alloc`, and a zero-copy API that works without it.

For compatibility with many existing tools for these formats, there is also a `yaml`
feature which enables serializing/deserializing AAMP and BYML files as YAML documents.
The `yaml` feature requires `std`. Serde support is available using the
`with-serde` feature, which only requires `alloc`.

With `alloc` **and** `yaz0`, the owned AAMP/BYML parsers and SARC automatically decompress
Yaz0 data they are given (SARC without `std` too). The borrowed zero-copy readers never
allocate: they reject Yaz0 input, so decompress it first with `yaz0::decompress`
(`alloc`) or `yaz0::decompress_into` (caller-provided storage, no `alloc`) and pass the
decompressed bytes. Because borrowed views only ever
borrow the caller's buffer, they are `Send` and `Sync` in every configuration and can be
shared across threads, e.g. with Rayon.

## Migrating from roead 1.x

- Read-only use cases for AAMP and BYML are encouraged to make use of the borrowed APIs in
  `aamp::borrow` and `byml::borrow`.
- Replace borrowed indexing with `get`; strings and binary data are exposed as `&str` and
  `&[u8]` through checked accessors rather than owned `String` and `Vec<u8>` values.
- Owned BYML maps now use `hashbrown::HashMap` with `FxBuildHasher`; owned AAMP maps retain
  insertion-ordered `IndexMap` storage.
- Edition 2024 and Rust 1.88 or later are required.
- v2 now supports `no_std` and compiles on the `aarch64-nintendo-switch-freestanding` target

## Building from Source

roead builds with stable Rust 1.88 or later (edition 2024). All components,
including YAML support through the native Rust `ryml` crate, build without a
C++ toolchain, CMake, or submodules.

## Contributing

Issue tracker: <https://github.com/NiceneNerd/roead/issues>
Source code: <https://github.com/NiceneNerd/roead>

This project is licensed under GPLv3+. oead is licensed under GPLv2+.
