//! Borrowed BYML reader.
//!
//! This module provides a `no_std`- and `no_alloc`-compatible, zero-copy
//! reader for BYML documents. [`Byml::from_binary`] borrows the input buffer,
//! and strings, binary data, arrays, and maps are exposed as views into those
//! bytes.
//!
//! Construction validates the complete reachable graph, including offsets,
//! string tables, containers, and recursion depth. After parsing, accessors
//! fail only on type mismatches, not on malformed input.
//!
//! ## Reading a Document
//!
//! ```no_run
//! # use roead::byml::borrow::Byml;
//! # #[cfg(feature = "std")]
//! # fn doctest() -> roead::Result<()> {
//! let data = std::fs::read("test/byml/ActorInfo.product.byml")?;
//! let doc = Byml::from_binary(&data)?;
//!
//! if let Some(actors) = doc.get("Actors") {
//!     if let Ok(actors) = actors.as_array() {
//!         println!("{} actors", actors.len());
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! Under `std` and `yaz0`, compressed input is decompressed automatically and
//! the decompressed buffer is kept alive by the document. Without `std`,
//! decompress into your own buffer first and pass a slice.
//!
//! ## Traversing Values
//!
//! [`Byml::get`] accepts array indices, string map keys, and u32 hash keys.
//! Accessors such as [`Byml::as_map`], [`Byml::as_array`], and
//! [`Byml::as_string`] return borrowed views and slices.
//!
//! ```no_run
//! # use roead::byml::borrow::Byml;
//! # #[cfg(feature = "std")]
//! # fn doctest() -> roead::Result<()> {
//! # let data = std::fs::read("test/byml/ActorInfo.product.byml")?;
//! let doc = Byml::from_binary(&data)?;
//!
//! if let Some(actors) = doc.get("Actors") {
//!     if let Ok(actors) = actors.as_array() {
//!         for actor in actors.iter() {
//!             if let Some(name) = actor.get("name") {
//!                 if let Ok(name) = name.as_string() {
//!                     println!("{name}");
//!                 }
//!             }
//!         }
//!     }
//! }
//!
//! if let Ok(root) = doc.as_map() {
//!     for (key, value) in root.iter() {
//!         println!("{}: {:?}", key.as_str()?, value);
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! ## Converting to the Owned Model
//!
//! Enable `alloc` to materialize a mutable owned `Byml` with `Byml::to_owned`.
//!
//! ```
//! # use roead::byml::borrow::Byml;
//! # #[cfg(feature = "alloc")]
//! # fn doctest(data: &[u8]) -> roead::Result<()> {
//! let borrowed = Byml::from_binary(data)?;
//! let mut owned = borrowed.to_owned();
//! if let roead::byml::Byml::Map(map) = &mut owned {
//!     map.insert("Added".into(), roead::byml::Byml::Bool(true));
//! }
//! # Ok(())
//! # }
//! ```
//!
//! ## Feature Notes
//!
//! The reader is available with the `byml` feature. `std` and `yaz0` add
//! automatic decompression, and `alloc` adds `to_owned`. YAML output from
//! borrowed views requires `std` and `yaml`.

#[cfg(all(feature = "std", feature = "yaz0"))]
use std::rc::Rc;

use num_traits::AsPrimitive;

#[cfg(feature = "alloc")]
use crate::byml::String;
use crate::{Endian, Error, Result, util::read_u24};

/// Tag for a u32-keyed hash map node.
pub const TAG_HASH_MAP: u8 = 0x20;
/// Tag for a u32-keyed hash map node with an auxiliary value.
pub const TAG_VALUE_HASH_MAP: u8 = 0x21;
/// Tag for a string node.
pub const TAG_STRING: u8 = 0xA0;
/// Tag for a binary data node.
pub const TAG_BINARY: u8 = 0xA1;
/// Tag for a file data node.
pub const TAG_FILE: u8 = 0xA2;
/// Tag for an array node.
pub const TAG_ARRAY: u8 = 0xC0;
/// Tag for a string-keyed map node.
pub const TAG_MAP: u8 = 0xC1;
/// Tag for a string table node.
pub const TAG_STRING_TABLE: u8 = 0xC2;
/// Tag for a boolean node.
pub const TAG_BOOL: u8 = 0xD0;
/// Tag for a 32-bit signed integer node.
pub const TAG_I32: u8 = 0xD1;
/// Tag for a 32-bit float node.
pub const TAG_FLOAT: u8 = 0xD2;
/// Tag for a 32-bit unsigned integer node.
pub const TAG_U32: u8 = 0xD3;
/// Tag for a 64-bit signed integer node.
pub const TAG_I64: u8 = 0xD4;
/// Tag for a 64-bit unsigned integer node.
pub const TAG_U64: u8 = 0xD5;
/// Tag for a 64-bit float node.
pub const TAG_DOUBLE: u8 = 0xD6;
/// Tag for a null node.
pub const TAG_NULL: u8 = 0xFF;

const HEADER_LEN: usize = 0x10;

// ---------------------------------------------------------------------------
// Source abstraction
// ---------------------------------------------------------------------------

/// The backing storage for a borrowed document.
#[derive(Debug, Clone)]
enum Source<'a> {
    Borrowed(&'a [u8]),
    /// Owned buffer held inside the document; used only for auto-decompressed
    /// Yaz0 input under `std + yaz0`.
    #[cfg(all(feature = "std", feature = "yaz0"))]
    Owned(Rc<[u8]>),
}

impl<'a> Source<'a> {
    fn bytes(&self) -> &[u8] {
        match self {
            Source::Borrowed(b) => b,
            #[cfg(all(feature = "std", feature = "yaz0"))]
            Source::Owned(b) => b.as_ref(),
        }
    }
}

// ---------------------------------------------------------------------------
// Checked reader (holds Source by value)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Reader<'a> {
    source: Source<'a>,
    endian: Endian,
}

impl<'a> Reader<'a> {
    fn new(source: Source<'a>, endian: Endian) -> Self {
        Self { source, endian }
    }

    fn bytes(&self) -> &[u8] {
        self.source.bytes()
    }

    fn read_u16(&self, offset: usize) -> Result<u16> {
        crate::util::read_u16(self.bytes(), offset, self.endian)
            .ok_or_else(|| Error::InsufficientData(offset, self.bytes().len()))
    }

    fn read_u8(&self, offset: usize) -> Result<u8> {
        self.bytes()
            .get(offset)
            .copied()
            .ok_or_else(|| Error::InsufficientData(offset, self.bytes().len()))
    }

    fn read_u32(&self, offset: usize) -> Result<u32> {
        crate::util::read_u32(self.bytes(), offset, self.endian)
            .ok_or_else(|| Error::InsufficientData(offset, self.bytes().len()))
    }

    fn read_u64(&self, offset: usize) -> Result<u64> {
        crate::util::read_u64(self.bytes(), offset, self.endian)
            .ok_or_else(|| Error::InsufficientData(offset, self.bytes().len()))
    }

    fn read_u24(&self, offset: usize) -> Result<u32> {
        read_u24(self.bytes(), offset, self.endian)
            .ok_or_else(|| Error::InsufficientData(offset, self.bytes().len()))
    }

    fn slice(&self, offset: usize, len: usize) -> Result<&[u8]> {
        crate::util::slice(self.bytes(), offset, len)
            .ok_or_else(|| Error::InsufficientData(offset, self.bytes().len()))
    }
}

// ---------------------------------------------------------------------------
// Str / Bytes wrappers (&self-tied)
// ---------------------------------------------------------------------------

/// A borrowed UTF-8 string view.
#[derive(Debug, Clone)]
pub struct Str<'a> {
    source: Source<'a>,
    offset: usize,
    len: usize,
}

impl<'a> Str<'a> {
    fn new(source: Source<'a>, offset: usize, len: usize) -> Self {
        Self {
            source,
            offset,
            len,
        }
    }

    /// Get the string as a `&str`.
    pub fn as_str(&self) -> Result<&str> {
        let bytes = self.source.bytes();
        let bytes = crate::util::slice(bytes, self.offset, self.len)
            .ok_or_else(|| Error::InsufficientData(self.offset, bytes.len()))?;
        core::str::from_utf8(bytes).map_err(Error::InvalidUtf8)
    }

    /// Get the string as raw bytes.
    pub fn as_bytes(&self) -> Result<&[u8]> {
        let bytes = self.source.bytes();
        crate::util::slice(bytes, self.offset, self.len)
            .ok_or_else(|| Error::InsufficientData(self.offset, bytes.len()))
    }
}

/// A borrowed byte slice view.
#[derive(Debug, Clone)]
pub struct Bytes<'a> {
    source: Source<'a>,
    offset: usize,
    len: usize,
}

impl<'a> Bytes<'a> {
    fn new(source: Source<'a>, offset: usize, len: usize) -> Self {
        Self {
            source,
            offset,
            len,
        }
    }

    /// Get the bytes.
    pub fn as_bytes(&self) -> Result<&[u8]> {
        let bytes = self.source.bytes();
        crate::util::slice(bytes, self.offset, self.len)
            .ok_or_else(|| Error::InsufficientData(self.offset, bytes.len()))
    }
}

// ---------------------------------------------------------------------------
// BymlIndex
// ---------------------------------------------------------------------------

/// Convenience type used for indexing into borrowed `Byml`s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BymlIndex<'a> {
    /// Index into a hash node. The key is a string.
    StringIdx(&'a str),
    /// Index into a hash node. The key is a u32 hash.
    HashIdx(u32),
    /// Index into an array node. The index is an integer.
    ArrayIdx(usize),
}

impl<'a> From<&'a str> for BymlIndex<'a> {
    fn from(s: &'a str) -> Self {
        Self::StringIdx(s)
    }
}

impl<'a> From<usize> for BymlIndex<'a> {
    fn from(idx: usize) -> Self {
        Self::ArrayIdx(idx)
    }
}

impl<'a> From<u32> for BymlIndex<'a> {
    fn from(value: u32) -> Self {
        Self::HashIdx(value)
    }
}

#[cfg(feature = "std")]
impl<'a> From<&'a String> for BymlIndex<'a> {
    fn from(s: &'a String) -> Self {
        Self::StringIdx(s)
    }
}

// ---------------------------------------------------------------------------
// Byml enum
// ---------------------------------------------------------------------------

/// Represents a borrowed Nintendo binary YAML (BYML) document or node.
#[derive(Debug, Clone)]
pub enum Byml<'a> {
    /// String value.
    String(Str<'a>),
    /// Binary data (not used in BOTW).
    BinaryData(Bytes<'a>),
    /// File data
    FileData(Bytes<'a>),
    /// Array of BYML nodes.
    Array(Array<'a>),
    /// Hash map of BYML nodes with string keys.
    Map(Map<'a>),
    /// Hash map of BYML nodes with u32 keys.
    HashMap(HashMap<'a>),
    /// Hash map of BYML nodes with u32 keys and additional value.
    ValueHashMap(ValueHashMap<'a>),
    /// Boolean value.
    Bool(bool),
    /// 32-bit signed integer.
    I32(i32),
    /// 32-bit float.
    Float(f32),
    /// 32-bit unsigned integer.
    U32(u32),
    /// 64-bit signed integer.
    I64(i64),
    /// 64-bit unsigned integer.
    U64(u64),
    /// 64-bit float.
    Double(f64),
    /// Null value.
    Null,
}

impl<'a> Byml<'a> {
    fn type_name(&self) -> &'static str {
        match self {
            Byml::String(_) => "String",
            Byml::BinaryData(_) => "BinaryData",
            Byml::FileData(_) => "FileData",
            Byml::Array(_) => "Array",
            Byml::Map(_) => "Map",
            Byml::HashMap(_) => "HashMap",
            Byml::ValueHashMap(_) => "ValueHashMap",
            Byml::Bool(_) => "Bool",
            Byml::I32(_) => "I32",
            Byml::Float(_) => "Float",
            Byml::U32(_) => "U32",
            Byml::I64(_) => "I64",
            Byml::U64(_) => "U64",
            Byml::Double(_) => "Double",
            Byml::Null => "Null",
        }
    }

    /// Checks if the BYML node is a null node
    pub fn is_null(&self) -> bool {
        matches!(self, Byml::Null)
    }

    /// Get the inner bool value.
    pub fn as_bool(&self) -> Result<bool> {
        match self {
            Byml::Bool(v) => Ok(*v),
            _ => Err(Error::TypeError(self.type_name(), "Bool")),
        }
    }

    /// Get the inner i32 value.
    pub fn as_i32(&self) -> Result<i32> {
        match self {
            Byml::I32(v) => Ok(*v),
            _ => Err(Error::TypeError(self.type_name(), "I32")),
        }
    }

    /// Get the inner u32 value.
    pub fn as_u32(&self) -> Result<u32> {
        match self {
            Byml::U32(v) => Ok(*v),
            _ => Err(Error::TypeError(self.type_name(), "U32")),
        }
    }

    /// Get the inner i64 value.
    pub fn as_i64(&self) -> Result<i64> {
        match self {
            Byml::I64(v) => Ok(*v),
            _ => Err(Error::TypeError(self.type_name(), "I64")),
        }
    }

    /// Get the inner u64 value.
    pub fn as_u64(&self) -> Result<u64> {
        match self {
            Byml::U64(v) => Ok(*v),
            _ => Err(Error::TypeError(self.type_name(), "U64")),
        }
    }

    /// Get the inner f32 value.
    pub fn as_float(&self) -> Result<f32> {
        match self {
            Byml::Float(v) => Ok(*v),
            _ => Err(Error::TypeError(self.type_name(), "Float")),
        }
    }

    /// Get the inner f64 value.
    pub fn as_double(&self) -> Result<f64> {
        match self {
            Byml::Double(v) => Ok(*v),
            _ => Err(Error::TypeError(self.type_name(), "Double")),
        }
    }

    /// Get the inner value as an integer of any type. Casts the value using
    /// [`as`](https://doc.rust-lang.org/std/keyword.as.html) where necessary.
    /// Note that this is subject to all the normal risks of casting with `as`.
    pub fn as_int<T>(&self) -> Result<T>
    where
        T: Copy + 'static,
        i32: AsPrimitive<T>,
        u32: AsPrimitive<T>,
        i64: AsPrimitive<T>,
        u64: AsPrimitive<T>,
    {
        match self {
            Byml::I32(i) => Ok(i.as_()),
            Byml::I64(i) => Ok(i.as_()),
            Byml::U32(i) => Ok(i.as_()),
            Byml::U64(i) => Ok(i.as_()),
            _ => Err(Error::TypeError(self.type_name(), "an integer")),
        }
    }

    /// Get the inner value as a number of any type. Casts the value using
    /// [`as`](https://doc.rust-lang.org/std/keyword.as.html) where necessary.
    /// Note that this is subject to all the normal risks of casting with `as`.
    pub fn as_num<T>(&self) -> Result<T>
    where
        T: Copy + 'static,
        i32: AsPrimitive<T>,
        u32: AsPrimitive<T>,
        i64: AsPrimitive<T>,
        u64: AsPrimitive<T>,
        f32: AsPrimitive<T>,
        f64: AsPrimitive<T>,
    {
        match self {
            Byml::I32(i) => Ok(i.as_()),
            Byml::I64(i) => Ok(i.as_()),
            Byml::U32(i) => Ok(i.as_()),
            Byml::U64(i) => Ok(i.as_()),
            Byml::Float(i) => Ok(i.as_()),
            Byml::Double(i) => Ok(i.as_()),
            _ => Err(Error::TypeError(self.type_name(), "a number")),
        }
    }

    /// Get the inner string value.
    pub fn as_string(&self) -> Result<&str> {
        match self {
            Byml::String(s) => s.as_str(),
            _ => Err(Error::TypeError(self.type_name(), "String")),
        }
    }

    /// Get the inner byte slice.
    pub fn as_binary_data(&self) -> Result<&[u8]> {
        match self {
            Byml::BinaryData(b) => b.as_bytes(),
            _ => Err(Error::TypeError(self.type_name(), "BinaryData")),
        }
    }

    /// Get the inner file data.
    pub fn as_file_data(&self) -> Result<&[u8]> {
        match self {
            Byml::FileData(b) => b.as_bytes(),
            _ => Err(Error::TypeError(self.type_name(), "FileData")),
        }
    }

    /// Get a reference to the inner array of BYML nodes.
    pub fn as_array(&self) -> Result<&Array<'a>> {
        match self {
            Byml::Array(a) => Ok(a),
            _ => Err(Error::TypeError(self.type_name(), "Array")),
        }
    }

    /// Get a reference to the inner string-keyed map of BYML nodes.
    pub fn as_map(&self) -> Result<&Map<'a>> {
        match self {
            Byml::Map(m) => Ok(m),
            _ => Err(Error::TypeError(self.type_name(), "Map")),
        }
    }

    /// Get a reference to the inner u32-keyed hash map of BYML nodes.
    pub fn as_hash_map(&self) -> Result<&HashMap<'a>> {
        match self {
            Byml::HashMap(m) => Ok(m),
            _ => Err(Error::TypeError(self.type_name(), "HashMap")),
        }
    }

    /// Get a reference to the inner u32-keyed value hash map of BYML nodes.
    pub fn as_value_hash_map(&self) -> Result<&ValueHashMap<'a>> {
        match self {
            Byml::ValueHashMap(m) => Ok(m),
            _ => Err(Error::TypeError(self.type_name(), "ValueHashMap")),
        }
    }

    /// Get a child value by array index, map key, or u32 hash.
    pub fn get<'b>(&self, index: impl Into<BymlIndex<'b>>) -> Option<Byml<'a>> {
        match index.into() {
            BymlIndex::ArrayIdx(i) => {
                match self {
                    Byml::Array(a) => a.get(i),
                    _ => None,
                }
            }
            BymlIndex::StringIdx(k) => {
                match self {
                    Byml::Map(m) => m.get(k),
                    _ => None,
                }
            }
            BymlIndex::HashIdx(k) => {
                match self {
                    Byml::HashMap(m) => m.get(k),
                    Byml::ValueHashMap(m) => m.get(k).map(|(v, _)| v),
                    _ => None,
                }
            }
        }
    }

    #[cfg(feature = "alloc")]
    /// Materialize the value as an owned model (`alloc` only).
    pub fn to_owned(&self) -> crate::byml::Byml {
        match self {
            Byml::String(s) => {
                crate::byml::Byml::String(
                    s.as_str()
                        .expect("eager validation guarantees valid UTF-8")
                        .into(),
                )
            }
            Byml::BinaryData(b) => {
                crate::byml::Byml::BinaryData(
                    b.as_bytes()
                        .expect("eager validation guarantees readable bytes")
                        .to_vec(),
                )
            }
            Byml::FileData(b) => {
                crate::byml::Byml::FileData(
                    b.as_bytes()
                        .expect("eager validation guarantees readable bytes")
                        .to_vec(),
                )
            }
            Byml::Array(a) => crate::byml::Byml::Array(a.iter().map(|v| v.to_owned()).collect()),
            Byml::Map(m) => {
                crate::byml::Byml::Map(
                    m.iter()
                        .map(|(k, v)| {
                            let key: String = String::from(
                                k.as_str().expect("eager validation guarantees valid UTF-8"),
                            );
                            (key, v.to_owned())
                        })
                        .collect(),
                )
            }
            Byml::HashMap(m) => {
                crate::byml::Byml::HashMap(m.iter().map(|(k, v)| (k, v.to_owned())).collect())
            }
            Byml::ValueHashMap(m) => {
                crate::byml::Byml::ValueHashMap(
                    m.iter().map(|(k, (v, u))| (k, (v.to_owned(), u))).collect(),
                )
            }
            Byml::Bool(b) => crate::byml::Byml::Bool(*b),
            Byml::I32(i) => crate::byml::Byml::I32(*i),
            Byml::Float(f) => crate::byml::Byml::Float(*f),
            Byml::U32(u) => crate::byml::Byml::U32(*u),
            Byml::I64(i) => crate::byml::Byml::I64(*i),
            Byml::U64(u) => crate::byml::Byml::U64(*u),
            Byml::Double(d) => crate::byml::Byml::Double(*d),
            Byml::Null => crate::byml::Byml::Null,
        }
    }
}

// ---------------------------------------------------------------------------
// Array
// ---------------------------------------------------------------------------

/// A borrowed BYML array.
#[derive(Debug, Clone)]
pub struct Array<'a> {
    source: Source<'a>,
    reader: Reader<'a>,
    string_table_offset: usize,
    hash_key_table_offset: usize,
    type_bytes_offset: usize,
    values_offset: usize,
    count: usize,
}

impl<'a> Array<'a> {
    fn new(
        source: Source<'a>,
        reader: Reader<'a>,
        string_table_offset: usize,
        hash_key_table_offset: usize,
        type_bytes_offset: usize,
        values_offset: usize,
        count: usize,
    ) -> Self {
        Self {
            source,
            reader,
            string_table_offset,
            hash_key_table_offset,
            type_bytes_offset,
            values_offset,
            count,
        }
    }

    /// Get the number of elements.
    pub fn len(&self) -> usize {
        self.count
    }

    /// Check if the array is empty.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Get the `index`-th element.
    pub fn get(&self, index: usize) -> Option<Byml<'a>> {
        if index >= self.count {
            return None;
        }
        let raw = self
            .reader
            .read_u32(
                self.values_offset
                    .checked_add(4usize.checked_mul(index).unwrap_or(usize::MAX))?,
            )
            .ok()?;
        let tag = self
            .reader
            .read_u8(self.type_bytes_offset.checked_add(index)?)
            .ok()?;
        NodeReader::new(
            self.source.clone(),
            self.reader.endian,
            self.string_table_offset,
            self.hash_key_table_offset,
            MAX_DEPTH,
            MAX_WORK,
        )
        .read_value_from_raw(tag, raw)
        .ok()
    }

    /// Returns an iterator over the elements in binary order.
    pub fn iter(&self) -> ArrayIter<'a> {
        ArrayIter::new(
            self.source.clone(),
            self.reader.endian,
            self.string_table_offset,
            self.hash_key_table_offset,
            self.type_bytes_offset,
            self.values_offset,
            self.count,
        )
    }
}

// ---------------------------------------------------------------------------
// Map
// ---------------------------------------------------------------------------

/// A borrowed BYML string-keyed map.
#[derive(Debug, Clone)]
pub struct Map<'a> {
    source: Source<'a>,
    reader: Reader<'a>,
    entries_offset: usize,
    count: usize,
    sorted: bool,
    string_table_offset: usize,
    hash_key_table_offset: usize,
}

impl<'a> Map<'a> {
    fn new(
        source: Source<'a>,
        reader: Reader<'a>,
        entries_offset: usize,
        count: usize,
        sorted: bool,
        string_table_offset: usize,
        hash_key_table_offset: usize,
    ) -> Self {
        Self {
            source,
            reader,
            entries_offset,
            count,
            sorted,
            string_table_offset,
            hash_key_table_offset,
        }
    }

    /// Get the number of entries.
    pub fn len(&self) -> usize {
        self.count
    }

    /// Check if the map is empty.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Get the value for `key`. If the key appears more than once, the last
    /// entry wins.
    pub fn get(&self, key: &str) -> Option<Byml<'a>> {
        let key_bytes = key.as_bytes();
        if self.sorted {
            let mut lo = 0usize;
            let mut hi = self.count;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let entry = self.entry_offset(mid);
                let entry_key = self.key_at(entry).ok()?;
                let entry_bytes = entry_key.as_bytes().ok()?;
                match entry_bytes.cmp(key_bytes) {
                    core::cmp::Ordering::Less => lo = mid + 1,
                    core::cmp::Ordering::Greater => hi = mid,
                    core::cmp::Ordering::Equal => {
                        let mut last = mid;
                        while last + 1 < self.count {
                            let nk = self.key_at(self.entry_offset(last + 1)).ok()?;
                            let nk_bytes = nk.as_bytes().ok()?;
                            if nk_bytes == key_bytes {
                                last += 1;
                            } else {
                                break;
                            }
                        }
                        return self.value_at(self.entry_offset(last));
                    }
                }
            }
            None
        } else {
            let mut last: Option<Byml<'a>> = None;
            for i in 0..self.count {
                let entry = self.entry_offset(i);
                let entry_key = self.key_at(entry).ok()?;
                if entry_key.as_str().ok()? == key {
                    last = self.value_at(entry);
                }
            }
            last
        }
    }

    /// Get the `index`-th `(key, value)` pair in binary order.
    pub fn get_by_index(&self, index: usize) -> Option<(&str, Byml<'a>)> {
        if index >= self.count {
            return None;
        }
        let entry = self.entry_offset(index);
        let key_str = self.key_str(entry)?;
        let value = self.value_at(entry)?;
        Some((key_str, value))
    }

    /// Returns an iterator over the `(key, value)` pairs in binary order.
    pub fn iter(&self) -> MapIter<'a> {
        MapIter::new(
            self.source.clone(),
            self.reader.endian,
            self.string_table_offset,
            self.hash_key_table_offset,
            self.entries_offset,
            self.count,
        )
    }

    /// Returns an iterator over the keys in binary order.
    pub fn keys(&self) -> MapKeys<'a> {
        MapKeys::new(
            self.source.clone(),
            self.reader.endian,
            self.hash_key_table_offset,
            self.entries_offset,
            self.count,
        )
    }

    /// Returns an iterator over the values in binary order.
    pub fn values(&self) -> MapValues<'a> {
        MapValues::new(
            self.source.clone(),
            self.reader.endian,
            self.string_table_offset,
            self.hash_key_table_offset,
            self.entries_offset,
            self.count,
        )
    }

    fn entry_offset(&self, i: usize) -> usize {
        let step = 8usize.checked_mul(i).unwrap_or(usize::MAX);
        self.entries_offset.checked_add(step).unwrap_or(usize::MAX)
    }

    fn key_index_at_entry(&self, entry: usize) -> Result<u32> {
        self.reader.read_u24(entry)
    }

    fn key_at(&self, entry: usize) -> Result<Str<'a>> {
        let key_index = self.key_index_at_entry(entry)?;
        let reader = Reader::new(self.source.clone(), self.reader.endian);
        let string_table = StringTable::new(reader);
        let s = string_table
            .get(self.hash_key_table_offset, key_index as usize)
            .ok_or_else(|| Error::InvalidData("String offset not monotonic"))?;
        Ok(Str::new(self.source.clone(), s.offset, s.len))
    }

    /// Get the key string for `entry`, tied to `&self`.
    fn key_str(&self, entry: usize) -> Option<&str> {
        let key_index = self.key_index_at_entry(entry).ok()? as usize;
        let reader = Reader::new(self.source.clone(), self.reader.endian);
        let string_table = StringTable::new(reader);
        let s = string_table.get(self.hash_key_table_offset, key_index)?;
        let bytes = self.source.bytes();
        let bs = bytes.get(s.offset..s.offset + s.len)?;
        core::str::from_utf8(bs).ok()
    }

    /// Get the (type byte, raw u32) for the value of `entry`.
    fn value_type_and_raw(&self, entry: usize) -> Option<(u8, u32)> {
        let tag = self.reader.read_u8(entry + 3).ok()?;
        let raw = self.reader.read_u32(entry + 4).ok()?;
        Some((tag, raw))
    }

    fn value_at(&self, entry: usize) -> Option<Byml<'a>> {
        let (tag, raw) = self.value_type_and_raw(entry)?;
        NodeReader::new(
            self.source.clone(),
            self.reader.endian,
            self.string_table_offset,
            self.hash_key_table_offset,
            MAX_DEPTH,
            MAX_WORK,
        )
        .read_value_from_raw(tag, raw)
        .ok()
    }
}

// ---------------------------------------------------------------------------
// HashMap
// ---------------------------------------------------------------------------

/// A borrowed BYML u32-keyed hash map.
#[derive(Debug, Clone)]
pub struct HashMap<'a> {
    source: Source<'a>,
    reader: Reader<'a>,
    string_table_offset: usize,
    hash_key_table_offset: usize,
    entries_offset: usize,
    types_offset: usize,
    count: usize,
}

impl<'a> HashMap<'a> {
    fn new(
        source: Source<'a>,
        reader: Reader<'a>,
        entries_offset: usize,
        types_offset: usize,
        string_table_offset: usize,
        hash_key_table_offset: usize,
        count: usize,
    ) -> Self {
        Self {
            source,
            reader,
            string_table_offset,
            hash_key_table_offset,
            entries_offset,
            types_offset,
            count,
        }
    }

    /// Get the number of entries.
    pub fn len(&self) -> usize {
        self.count
    }

    /// Check if the map is empty.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Get the value for `key`. If the key appears more than once, the last
    /// entry wins.
    pub fn get(&self, key: u32) -> Option<Byml<'a>> {
        let mut last: Option<Byml<'a>> = None;
        for i in 0..self.count {
            let entry = self.entry_offset(i);
            let hash = self.reader.read_u32(entry).ok()?;
            if hash == key {
                let tag = self.reader.read_u8(self.types_offset + i).ok()?;
                let raw = self.reader.read_u32(entry + 4).ok()?;
                last = NodeReader::new(
                    self.source.clone(),
                    self.reader.endian,
                    self.string_table_offset,
                    self.hash_key_table_offset,
                    MAX_DEPTH,
                    MAX_WORK,
                )
                .read_value_from_raw(tag, raw)
                .ok();
            }
        }
        last
    }

    /// Returns an iterator over the `(hash, value)` pairs in binary order.
    pub fn iter(&self) -> HashMapIter<'a> {
        HashMapIter::new(
            self.source.clone(),
            self.reader.endian,
            self.string_table_offset,
            self.hash_key_table_offset,
            self.entries_offset,
            self.types_offset,
            self.count,
        )
    }

    fn entry_offset(&self, i: usize) -> usize {
        let step = 8usize.checked_mul(i).unwrap_or(usize::MAX);
        self.entries_offset.checked_add(step).unwrap_or(usize::MAX)
    }
}

// ---------------------------------------------------------------------------
// ValueHashMap
// ---------------------------------------------------------------------------

/// A borrowed BYML u32-keyed hash map with an auxiliary value.
#[derive(Debug, Clone)]
pub struct ValueHashMap<'a> {
    source: Source<'a>,
    reader: Reader<'a>,
    string_table_offset: usize,
    hash_key_table_offset: usize,
    entries_offset: usize,
    types_offset: usize,
    count: usize,
}

impl<'a> ValueHashMap<'a> {
    fn new(
        source: Source<'a>,
        reader: Reader<'a>,
        entries_offset: usize,
        types_offset: usize,
        string_table_offset: usize,
        hash_key_table_offset: usize,
        count: usize,
    ) -> Self {
        Self {
            source,
            reader,
            string_table_offset,
            hash_key_table_offset,
            entries_offset,
            types_offset,
            count,
        }
    }

    /// Get the number of entries.
    pub fn len(&self) -> usize {
        self.count
    }

    /// Check if the map is empty.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Get the `(value, unknown)` pair for `key`. If the key appears more than
    /// once, the last entry wins.
    pub fn get(&self, key: u32) -> Option<(Byml<'a>, u32)> {
        let mut last: Option<(Byml<'a>, u32)> = None;
        for i in 0..self.count {
            let entry = self.entry_offset(i);
            let hash = self.reader.read_u32(entry + 4).ok()?;
            if hash == key {
                let unknown = self.reader.read_u32(entry + 8).ok()?;
                let tag = self.reader.read_u8(self.types_offset + i).ok()?;
                let raw = self.reader.read_u32(entry).ok()?;
                let value = NodeReader::new(
                    self.source.clone(),
                    self.reader.endian,
                    self.string_table_offset,
                    self.hash_key_table_offset,
                    MAX_DEPTH,
                    MAX_WORK,
                )
                .read_value_from_raw(tag, raw)
                .ok()?;
                last = Some((value, unknown));
            }
        }
        last
    }

    /// Returns an iterator over the `(hash, (value, unknown))` entries in
    /// binary order.
    pub fn iter(&self) -> ValueHashMapIter<'a> {
        ValueHashMapIter::new(
            self.source.clone(),
            self.reader.endian,
            self.string_table_offset,
            self.hash_key_table_offset,
            self.entries_offset,
            self.types_offset,
            self.count,
        )
    }

    fn entry_offset(&self, i: usize) -> usize {
        let step = 12usize.checked_mul(i).unwrap_or(usize::MAX);
        self.entries_offset.checked_add(step).unwrap_or(usize::MAX)
    }
}

// ---------------------------------------------------------------------------
// Iterators (binary order, ExactSize + DoubleEnded)
// ---------------------------------------------------------------------------

/// Iterator over the elements of a borrowed BYML array.
#[derive(Debug, Clone)]
pub struct ArrayIter<'a> {
    source: Source<'a>,
    endian: Endian,
    string_table_offset: usize,
    hash_key_table_offset: usize,
    type_bytes_offset: usize,
    values_offset: usize,
    index: usize,
    count: usize,
}

impl<'a> ArrayIter<'a> {
    fn new(
        source: Source<'a>,
        endian: Endian,
        string_table_offset: usize,
        hash_key_table_offset: usize,
        type_bytes_offset: usize,
        values_offset: usize,
        count: usize,
    ) -> Self {
        Self {
            source,
            endian,
            string_table_offset,
            hash_key_table_offset,
            type_bytes_offset,
            values_offset,
            index: 0,
            count,
        }
    }
}

impl<'a> Iterator for ArrayIter<'a> {
    type Item = Byml<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.count {
            return None;
        }
        let reader = Reader::new(self.source.clone(), self.endian);
        let raw = reader
            .read_u32(
                self.values_offset
                    .checked_add(4usize.checked_mul(self.index).unwrap_or(usize::MAX))
                    .unwrap_or(usize::MAX),
            )
            .ok()?;
        let tag = reader
            .read_u8(
                self.type_bytes_offset
                    .checked_add(self.index)
                    .unwrap_or(usize::MAX),
            )
            .ok()?;
        let item = NodeReader::new(
            self.source.clone(),
            self.endian,
            self.string_table_offset,
            self.hash_key_table_offset,
            MAX_DEPTH,
            MAX_WORK,
        )
        .read_value_from_raw(tag, raw)
        .ok()?;
        self.index += 1;
        Some(item)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.count - self.index;
        (remaining, Some(remaining))
    }

    fn last(self) -> Option<Self::Item> {
        if self.count == 0 {
            return None;
        }
        let index = self.count - 1;
        let reader = Reader::new(self.source.clone(), self.endian);
        let raw = reader
            .read_u32(
                self.values_offset
                    .checked_add(4usize.checked_mul(index).unwrap_or(usize::MAX))
                    .unwrap_or(usize::MAX),
            )
            .ok()?;
        let tag = reader
            .read_u8(
                self.type_bytes_offset
                    .checked_add(index)
                    .unwrap_or(usize::MAX),
            )
            .ok()?;
        NodeReader::new(
            self.source,
            self.endian,
            self.string_table_offset,
            self.hash_key_table_offset,
            MAX_DEPTH,
            MAX_WORK,
        )
        .read_value_from_raw(tag, raw)
        .ok()
    }
}

impl<'a> DoubleEndedIterator for ArrayIter<'a> {
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.index >= self.count {
            return None;
        }
        self.count -= 1;
        let reader = Reader::new(self.source.clone(), self.endian);
        let raw = reader
            .read_u32(
                self.values_offset
                    .checked_add(4usize.checked_mul(self.count).unwrap_or(usize::MAX))
                    .unwrap_or(usize::MAX),
            )
            .ok()?;
        let tag = reader
            .read_u8(
                self.type_bytes_offset
                    .checked_add(self.count)
                    .unwrap_or(usize::MAX),
            )
            .ok()?;
        NodeReader::new(
            self.source.clone(),
            self.endian,
            self.string_table_offset,
            self.hash_key_table_offset,
            MAX_DEPTH,
            MAX_WORK,
        )
        .read_value_from_raw(tag, raw)
        .ok()
    }
}

impl<'a> ExactSizeIterator for ArrayIter<'a> {}

// ---------------------------------------------------------------------------
// MapIter
// ---------------------------------------------------------------------------

/// Iterator over the entries of a borrowed BYML map.
#[derive(Debug, Clone)]
pub struct MapIter<'a> {
    source: Source<'a>,
    endian: Endian,
    string_table_offset: usize,
    hash_key_table_offset: usize,
    entries_offset: usize,
    index: usize,
    count: usize,
}

impl<'a> MapIter<'a> {
    fn new(
        source: Source<'a>,
        endian: Endian,
        string_table_offset: usize,
        hash_key_table_offset: usize,
        entries_offset: usize,
        count: usize,
    ) -> Self {
        Self {
            source,
            endian,
            string_table_offset,
            hash_key_table_offset,
            entries_offset,
            index: 0,
            count,
        }
    }
}

impl<'a> Iterator for MapIter<'a> {
    type Item = (Str<'a>, Byml<'a>);

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.count {
            return None;
        }
        let reader = Reader::new(self.source.clone(), self.endian);
        let entry = self
            .entries_offset
            .checked_add(8usize.checked_mul(self.index).unwrap_or(usize::MAX))
            .unwrap_or(usize::MAX);
        let key_index = reader.read_u24(entry).ok()? as usize;
        let string_table = StringTable::new(Reader::new(self.source.clone(), self.endian));
        let s = string_table.get(self.hash_key_table_offset, key_index)?;
        let key = Str::new(self.source.clone(), s.offset, s.len);
        let t3 = entry.checked_add(3)?;
        let t4 = entry.checked_add(4)?;
        let (tag, raw) = (reader.read_u8(t3).ok()?, reader.read_u32(t4).ok()?);
        let value = NodeReader::new(
            self.source.clone(),
            self.endian,
            self.string_table_offset,
            self.hash_key_table_offset,
            MAX_DEPTH,
            MAX_WORK,
        )
        .read_value_from_raw(tag, raw)
        .ok()?;
        self.index += 1;
        Some((key, value))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.count - self.index;
        (remaining, Some(remaining))
    }

    fn last(mut self) -> Option<Self::Item> {
        if self.count == 0 {
            return None;
        }
        self.index = self.count - 1;
        self.next()
    }
}

impl<'a> DoubleEndedIterator for MapIter<'a> {
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.index >= self.count {
            return None;
        }
        self.count -= 1;
        let reader = Reader::new(self.source.clone(), self.endian);
        let entry = self
            .entries_offset
            .checked_add(8usize.checked_mul(self.count).unwrap_or(usize::MAX))
            .unwrap_or(usize::MAX);
        let key_index = reader.read_u24(entry).ok()? as usize;
        let string_table = StringTable::new(Reader::new(self.source.clone(), self.endian));
        let s = string_table.get(self.hash_key_table_offset, key_index)?;
        let key = Str::new(self.source.clone(), s.offset, s.len);
        let t3 = entry.checked_add(3)?;
        let t4 = entry.checked_add(4)?;
        let (tag, raw) = (reader.read_u8(t3).ok()?, reader.read_u32(t4).ok()?);
        let value = NodeReader::new(
            self.source.clone(),
            self.endian,
            self.string_table_offset,
            self.hash_key_table_offset,
            MAX_DEPTH,
            MAX_WORK,
        )
        .read_value_from_raw(tag, raw)
        .ok()?;
        Some((key, value))
    }
}

impl<'a> ExactSizeIterator for MapIter<'a> {}

// ---------------------------------------------------------------------------
// MapKeys
// ---------------------------------------------------------------------------

/// Iterator over the keys of a borrowed BYML map.
#[derive(Debug, Clone)]
pub struct MapKeys<'a> {
    source: Source<'a>,
    endian: Endian,
    hash_key_table_offset: usize,
    entries_offset: usize,
    index: usize,
    count: usize,
}

impl<'a> MapKeys<'a> {
    fn new(
        source: Source<'a>,
        endian: Endian,
        hash_key_table_offset: usize,
        entries_offset: usize,
        count: usize,
    ) -> Self {
        Self {
            source,
            endian,
            hash_key_table_offset,
            entries_offset,
            index: 0,
            count,
        }
    }
}

impl<'a> Iterator for MapKeys<'a> {
    type Item = Str<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.count {
            return None;
        }
        let reader = Reader::new(self.source.clone(), self.endian);
        let entry = self
            .entries_offset
            .checked_add(8usize.checked_mul(self.index).unwrap_or(usize::MAX))
            .unwrap_or(usize::MAX);
        let key_index = reader.read_u24(entry).ok()? as usize;
        let string_table = StringTable::new(Reader::new(self.source.clone(), self.endian));
        let s = string_table.get(self.hash_key_table_offset, key_index)?;
        let key = Str::new(self.source.clone(), s.offset, s.len);
        self.index += 1;
        Some(key)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.count - self.index;
        (remaining, Some(remaining))
    }
}

impl<'a> ExactSizeIterator for MapKeys<'a> {}

// ---------------------------------------------------------------------------
// MapValues
// ---------------------------------------------------------------------------

/// Iterator over the values of a borrowed BYML map.
#[derive(Debug, Clone)]
pub struct MapValues<'a> {
    source: Source<'a>,
    endian: Endian,
    string_table_offset: usize,
    hash_key_table_offset: usize,
    entries_offset: usize,
    index: usize,
    count: usize,
}

impl<'a> MapValues<'a> {
    fn new(
        source: Source<'a>,
        endian: Endian,
        string_table_offset: usize,
        hash_key_table_offset: usize,
        entries_offset: usize,
        count: usize,
    ) -> Self {
        Self {
            source,
            endian,
            string_table_offset,
            hash_key_table_offset,
            entries_offset,
            index: 0,
            count,
        }
    }
}

impl<'a> Iterator for MapValues<'a> {
    type Item = Byml<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.count {
            return None;
        }
        let reader = Reader::new(self.source.clone(), self.endian);
        let entry = self
            .entries_offset
            .checked_add(8usize.checked_mul(self.index).unwrap_or(usize::MAX))
            .unwrap_or(usize::MAX);
        let t3 = entry.checked_add(3)?;
        let t4 = entry.checked_add(4)?;
        let (tag, raw) = (reader.read_u8(t3).ok()?, reader.read_u32(t4).ok()?);
        let value = NodeReader::new(
            self.source.clone(),
            self.endian,
            self.string_table_offset,
            self.hash_key_table_offset,
            MAX_DEPTH,
            MAX_WORK,
        )
        .read_value_from_raw(tag, raw)
        .ok()?;
        self.index += 1;
        Some(value)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.count - self.index;
        (remaining, Some(remaining))
    }
}

impl<'a> ExactSizeIterator for MapValues<'a> {}

// ---------------------------------------------------------------------------
// HashMapIter
// ---------------------------------------------------------------------------

/// Iterator over the entries of a borrowed BYML u32-keyed hash map.
#[derive(Debug, Clone)]
pub struct HashMapIter<'a> {
    source: Source<'a>,
    endian: Endian,
    string_table_offset: usize,
    hash_key_table_offset: usize,
    entries_offset: usize,
    types_offset: usize,
    index: usize,
    count: usize,
}

impl<'a> HashMapIter<'a> {
    fn new(
        source: Source<'a>,
        endian: Endian,
        string_table_offset: usize,
        hash_key_table_offset: usize,
        entries_offset: usize,
        types_offset: usize,
        count: usize,
    ) -> Self {
        Self {
            source,
            endian,
            string_table_offset,
            hash_key_table_offset,
            entries_offset,
            types_offset,
            index: 0,
            count,
        }
    }
}

impl<'a> Iterator for HashMapIter<'a> {
    type Item = (u32, Byml<'a>);

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.count {
            return None;
        }
        let reader = Reader::new(self.source.clone(), self.endian);
        let entry = self
            .entries_offset
            .checked_add(8usize.checked_mul(self.index).unwrap_or(usize::MAX))
            .unwrap_or(usize::MAX);
        let hash = reader.read_u32(entry).ok()?;
        let tag = reader
            .read_u8(
                self.types_offset
                    .checked_add(self.index)
                    .unwrap_or(usize::MAX),
            )
            .ok()?;
        let raw = reader.read_u32(entry.checked_add(4)?).ok()?;
        let value = NodeReader::new(
            self.source.clone(),
            self.endian,
            self.string_table_offset,
            self.hash_key_table_offset,
            MAX_DEPTH,
            MAX_WORK,
        )
        .read_value_from_raw(tag, raw)
        .ok()?;
        self.index += 1;
        Some((hash, value))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.count - self.index;
        (remaining, Some(remaining))
    }
}

impl<'a> ExactSizeIterator for HashMapIter<'a> {}

impl<'a> DoubleEndedIterator for HashMapIter<'a> {
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.index >= self.count {
            return None;
        }
        self.count -= 1;
        let reader = Reader::new(self.source.clone(), self.endian);
        let entry = self
            .entries_offset
            .checked_add(8usize.checked_mul(self.count).unwrap_or(usize::MAX))
            .unwrap_or(usize::MAX);
        let hash = reader.read_u32(entry).ok()?;
        let tag = reader
            .read_u8(
                self.types_offset
                    .checked_add(self.count)
                    .unwrap_or(usize::MAX),
            )
            .ok()?;
        let raw = reader.read_u32(entry.checked_add(4)?).ok()?;
        let value = NodeReader::new(
            self.source.clone(),
            self.endian,
            self.string_table_offset,
            self.hash_key_table_offset,
            MAX_DEPTH,
            MAX_WORK,
        )
        .read_value_from_raw(tag, raw)
        .ok()?;
        Some((hash, value))
    }
}

// ---------------------------------------------------------------------------
// ValueHashMapIter
// ---------------------------------------------------------------------------

/// Iterator over the entries of a borrowed BYML value hash map.
#[derive(Debug, Clone)]
pub struct ValueHashMapIter<'a> {
    source: Source<'a>,
    endian: Endian,
    string_table_offset: usize,
    hash_key_table_offset: usize,
    entries_offset: usize,
    types_offset: usize,
    index: usize,
    count: usize,
}

impl<'a> ValueHashMapIter<'a> {
    fn new(
        source: Source<'a>,
        endian: Endian,
        string_table_offset: usize,
        hash_key_table_offset: usize,
        entries_offset: usize,
        types_offset: usize,
        count: usize,
    ) -> Self {
        Self {
            source,
            endian,
            string_table_offset,
            hash_key_table_offset,
            entries_offset,
            types_offset,
            index: 0,
            count,
        }
    }
}

impl<'a> Iterator for ValueHashMapIter<'a> {
    type Item = (u32, (Byml<'a>, u32));

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.count {
            return None;
        }
        let reader = Reader::new(self.source.clone(), self.endian);
        let entry = self
            .entries_offset
            .checked_add(12usize.checked_mul(self.index).unwrap_or(usize::MAX))
            .unwrap_or(usize::MAX);
        let hash = reader.read_u32(entry.checked_add(4)?).ok()?;
        let unknown = reader.read_u32(entry.checked_add(8)?).ok()?;
        let tag = reader
            .read_u8(
                self.types_offset
                    .checked_add(self.index)
                    .unwrap_or(usize::MAX),
            )
            .ok()?;
        let raw = reader.read_u32(entry).ok()?;
        let value = NodeReader::new(
            self.source.clone(),
            self.endian,
            self.string_table_offset,
            self.hash_key_table_offset,
            MAX_DEPTH,
            MAX_WORK,
        )
        .read_value_from_raw(tag, raw)
        .ok()?;
        self.index += 1;
        Some((hash, (value, unknown)))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.count - self.index;
        (remaining, Some(remaining))
    }
}

impl<'a> ExactSizeIterator for ValueHashMapIter<'a> {}

impl<'a> DoubleEndedIterator for ValueHashMapIter<'a> {
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.index >= self.count {
            return None;
        }
        self.count -= 1;
        let reader = Reader::new(self.source.clone(), self.endian);
        let entry = self
            .entries_offset
            .checked_add(12usize.checked_mul(self.count).unwrap_or(usize::MAX))
            .unwrap_or(usize::MAX);
        let hash = reader.read_u32(entry.checked_add(4)?).ok()?;
        let unknown = reader.read_u32(entry.checked_add(8)?).ok()?;
        let tag = reader
            .read_u8(
                self.types_offset
                    .checked_add(self.count)
                    .unwrap_or(usize::MAX),
            )
            .ok()?;
        let raw = reader.read_u32(entry).ok()?;
        let value = NodeReader::new(
            self.source.clone(),
            self.endian,
            self.string_table_offset,
            self.hash_key_table_offset,
            MAX_DEPTH,
            MAX_WORK,
        )
        .read_value_from_raw(tag, raw)
        .ok()?;
        Some((hash, (value, unknown)))
    }
}

// ---------------------------------------------------------------------------
// String table (tag 0xc2)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct StringEntry {
    offset: usize,
    len: usize,
}

#[derive(Debug, Clone)]
struct StringTable<'a> {
    reader: Reader<'a>,
}

impl<'a> StringTable<'a> {
    fn new(reader: Reader<'a>) -> Self {
        Self { reader }
    }

    fn get(&self, table_start: usize, index: usize) -> Option<StringEntry> {
        let off_offset = table_start
            .checked_add(4)
            .and_then(|v| v.checked_add(4usize.checked_mul(index).unwrap_or(usize::MAX)))?;
        let next_offset = off_offset.checked_add(4)?;
        let bytes = self.reader.bytes();
        let offset = self.reader.read_u32(off_offset).ok()? as usize;
        let next = self.reader.read_u32(next_offset).ok()? as usize;
        let len = next.checked_sub(offset)?;
        let abs_offset = table_start.checked_add(offset)?;
        if abs_offset
            .checked_add(len)
            .map(|e| e > bytes.len())
            .unwrap_or(true)
        {
            return None;
        }
        // Strings are NUL-terminated: require a NUL byte within [offset, next).
        // The range is known to be in bounds, so scan it as one slice.
        let content_len = bytes[abs_offset..abs_offset + len]
            .iter()
            .position(|&byte| byte == 0)?;
        Some(StringEntry {
            offset: abs_offset,
            len: content_len,
        })
    }
}

// ---------------------------------------------------------------------------
// NodeReader: eager validation + value construction
// ---------------------------------------------------------------------------

const MAX_DEPTH: usize = 64;
const MAX_WORK: usize = 2_000_000;

struct NodeReader<'a> {
    source: Source<'a>,
    endian: Endian,
    string_table_offset: usize,
    hash_key_table_offset: usize,
    depth: usize,
    work: usize,
}

impl<'a> NodeReader<'a> {
    fn new(
        source: Source<'a>,
        endian: Endian,
        string_table_offset: usize,
        hash_key_table_offset: usize,
        depth: usize,
        work: usize,
    ) -> Self {
        Self {
            source,
            endian,
            string_table_offset,
            hash_key_table_offset,
            depth,
            work,
        }
    }

    fn consume_work(&mut self) -> Result<()> {
        if self.work == 0 {
            return Err(Error::InvalidData("BYML work budget exceeded"));
        }
        self.work -= 1;
        Ok(())
    }

    /// Check a child without building temporary views for inline scalars.
    fn validate_child_from_raw(&mut self, tag: u8, raw: u32, depth: usize) -> Result<()> {
        if matches!(tag, TAG_BOOL | TAG_I32 | TAG_FLOAT | TAG_U32 | TAG_NULL) {
            return self.consume_work();
        }
        let mut child = Self {
            source: self.source.clone(),
            endian: self.endian,
            string_table_offset: self.string_table_offset,
            hash_key_table_offset: self.hash_key_table_offset,
            depth,
            work: self.work,
        };
        child.read_value_from_raw(tag, raw)?;
        // Propagate remaining work budget so siblings share a total budget.
        self.work = child.work;
        Ok(())
    }

    /// Reads a value node given its type byte and raw u32. Scalar inline
    /// nodes (Bool/I32/U32/Float/Null) interpret `raw` directly; indirect
    /// nodes (String/Binary/File/I64/U64/Double) use `raw` as an offset;
    /// containers use `raw` as an offset to a nested node header.
    fn read_value_from_raw(&mut self, tag: u8, raw: u32) -> Result<Byml<'a>> {
        self.consume_work()?;
        match tag {
            TAG_STRING => self.read_string(raw),
            TAG_BINARY => self.read_binary(raw as usize),
            TAG_FILE => self.read_file(raw as usize),
            TAG_ARRAY => self.read_array(raw as usize),
            TAG_MAP => self.read_map(raw as usize),
            TAG_HASH_MAP => self.read_hash_map(raw as usize),
            TAG_VALUE_HASH_MAP => self.read_value_hash_map(raw as usize),
            TAG_BOOL => Ok(Byml::Bool(raw != 0)),
            TAG_I32 => Ok(Byml::I32(raw as i32)),
            TAG_FLOAT => Ok(Byml::Float(f32::from_bits(raw))),
            TAG_U32 => Ok(Byml::U32(raw)),
            TAG_I64 => {
                let v = self.reader().read_u64(raw as usize)?;
                Ok(Byml::I64(v as i64))
            }
            TAG_U64 => Ok(Byml::U64(self.reader().read_u64(raw as usize)?)),
            TAG_DOUBLE => {
                Ok(Byml::Double(f64::from_bits(
                    self.reader().read_u64(raw as usize)?,
                )))
            }
            TAG_NULL => Ok(Byml::Null),
            _ => Err(Error::InvalidData("Invalid BYML node type")),
        }
    }

    fn reader(&self) -> Reader<'a> {
        Reader::new(self.source.clone(), self.endian)
    }

    /// Get a `Str<'a>` for a hash-key-table index, tied to `&self`.
    /// Check the index bounds, table tag, offset order, NUL termination, and
    /// UTF-8 up front.
    fn resolve_hash_key(&self, index: u32) -> Result<Str<'a>> {
        if self.hash_key_table_offset == 0 {
            return Err(Error::InvalidData(
                "Hash key table index with no hash key table",
            ));
        }
        let reader = self.reader();
        let tag = reader.read_u8(self.hash_key_table_offset)?;
        if tag != TAG_STRING_TABLE {
            return Err(Error::InvalidData("Expected a hash key string table node"));
        }
        let count = reader.read_u24(self.hash_key_table_offset.checked_add(1).ok_or(
            Error::InsufficientData(self.hash_key_table_offset, self.source.bytes().len()),
        )?)? as usize;
        if index as usize >= count {
            return Err(Error::InvalidData("Hash key table index out of range"));
        }
        let string_table = StringTable::new(reader);
        let entry = string_table
            .get(self.hash_key_table_offset, index as usize)
            .ok_or_else(|| Error::InvalidData("Hash key offset not monotonic"))?;
        let bytes = self.source.bytes();
        let _ = core::str::from_utf8(
            bytes
                .get(entry.offset..entry.offset + entry.len)
                .ok_or_else(|| Error::InsufficientData(entry.offset, bytes.len()))?,
        )
        .map_err(Error::InvalidUtf8)?;
        Ok(Str::new(self.source.clone(), entry.offset, entry.len))
    }

    /// Get a `Str<'a>` for a value string-table index, tied to `&self`.
    /// Check the index bounds, table tag, offset order, NUL termination, and
    /// UTF-8 up front.
    fn resolve_string(&self, index: u32) -> Result<Str<'a>> {
        if self.string_table_offset == 0 {
            return Err(Error::InvalidData(
                "String table index with no string table",
            ));
        }
        let reader = self.reader();
        let tag = reader.read_u8(self.string_table_offset)?;
        if tag != TAG_STRING_TABLE {
            return Err(Error::InvalidData("Expected a string table node"));
        }
        let count = reader.read_u24(self.string_table_offset + 1)? as usize;
        if index as usize >= count {
            return Err(Error::InvalidData("String table index out of range"));
        }
        let string_table = StringTable::new(reader);
        let entry = string_table
            .get(self.string_table_offset, index as usize)
            .ok_or_else(|| Error::InvalidData("String offset not monotonic"))?;
        let bytes = self.source.bytes();
        let _ = core::str::from_utf8(
            bytes
                .get(entry.offset..entry.offset + entry.len)
                .ok_or_else(|| Error::InsufficientData(entry.offset, bytes.len()))?,
        )
        .map_err(Error::InvalidUtf8)?;
        Ok(Str::new(self.source.clone(), entry.offset, entry.len))
    }

    fn read_string(&mut self, index: u32) -> Result<Byml<'a>> {
        let s = self.resolve_string(index)?;
        Ok(Byml::String(s))
    }

    fn read_binary(&mut self, offset: usize) -> Result<Byml<'a>> {
        let reader = self.reader();
        let data_len = reader.read_u32(offset)? as usize;
        let end = offset
            .checked_add(4)
            .ok_or_else(|| Error::InsufficientData(offset, data_len))?;
        reader.slice(end, data_len)?;
        Ok(Byml::BinaryData(Bytes::new(
            self.source.clone(),
            end,
            data_len,
        )))
    }

    fn read_file(&mut self, offset: usize) -> Result<Byml<'a>> {
        let reader = self.reader();
        let data_len = reader.read_u32(offset)? as usize;
        let off4 = offset
            .checked_add(4)
            .ok_or_else(|| Error::InsufficientData(offset, data_len))?;
        let _unknown = reader.read_u32(off4)?;
        let end = offset
            .checked_add(8)
            .ok_or_else(|| Error::InsufficientData(offset, data_len))?;
        reader.slice(end, data_len)?;
        Ok(Byml::FileData(Bytes::new(
            self.source.clone(),
            end,
            data_len,
        )))
    }

    fn read_array(&mut self, offset: usize) -> Result<Byml<'a>> {
        let reader = self.reader();
        let data_len = self.source.bytes().len();
        let tag = reader.read_u8(offset)?;
        if tag != TAG_ARRAY {
            return Err(Error::InvalidData("Expected an array node"));
        }
        let size = reader.read_u24(
            offset
                .checked_add(1)
                .ok_or_else(|| Error::InsufficientData(offset, data_len))?,
        )? as usize;
        let types_offset = offset
            .checked_add(4)
            .ok_or_else(|| Error::InsufficientData(offset, data_len))?;
        let types = reader.slice(types_offset, size)?;

        let padded = align_count(size);
        let values_offset = types_offset
            .checked_add(padded)
            .ok_or_else(|| Error::InsufficientData(offset, data_len))?;
        let values = reader.slice(values_offset, 4 * size)?;

        let child_depth = self
            .depth
            .checked_sub(1)
            .ok_or_else(|| Error::InvalidData("BYML nesting too deep"))?;
        for (&tag, raw_bytes) in types.iter().zip(values.chunks_exact(4)) {
            let raw_bytes: [u8; 4] = raw_bytes
                .try_into()
                .map_err(|_| Error::InsufficientData(values_offset, data_len))?;
            let raw = match self.endian {
                Endian::Little => u32::from_le_bytes(raw_bytes),
                Endian::Big => u32::from_be_bytes(raw_bytes),
            };
            self.validate_child_from_raw(tag, raw, child_depth)?;
        }

        Ok(Byml::Array(Array::new(
            self.source.clone(),
            reader,
            self.string_table_offset,
            self.hash_key_table_offset,
            types_offset,
            values_offset,
            size,
        )))
    }

    fn read_map(&mut self, offset: usize) -> Result<Byml<'a>> {
        let reader = self.reader();
        let data_len = self.source.bytes().len();
        let tag = reader.read_u8(offset)?;
        if tag != TAG_MAP {
            return Err(Error::InvalidData("Expected a map node"));
        }
        let size = reader.read_u24(offset + 1)? as usize;
        let entries_offset = offset
            .checked_add(4)
            .ok_or_else(|| Error::InsufficientData(offset, data_len))?;
        reader.slice(entries_offset, 8 * size)?;

        let mut sorted = true;
        let mut prev_key: Option<Str<'a>> = None;
        let child_depth = self
            .depth
            .checked_sub(1)
            .ok_or_else(|| Error::InvalidData("BYML nesting too deep"))?;
        for i in 0..size {
            let entry = entries_offset + 8 * i;
            let key_index = reader.read_u24(entry)?;
            let value_tag = reader.read_u8(entry + 3)?;
            let raw = reader.read_u32(entry + 4)?;
            let mut child = Self {
                source: self.source.clone(),
                endian: self.endian,
                string_table_offset: self.string_table_offset,
                hash_key_table_offset: self.hash_key_table_offset,
                depth: child_depth,
                work: self.work,
            };
            // Eagerly validate the value (no view retained).
            child.read_value_from_raw(value_tag, raw)?;
            self.work = child.work;

            // Eagerly validate every map key through the hash key table:
            // index bounds, tag, monotonic offsets, NUL termination, UTF-8.
            let key_str = self.resolve_hash_key(key_index)?;
            let key_bytes = key_str.as_bytes()?;

            // Detect lexical sort order by comparing adjacent actual key bytes.
            if let Some(ref pb) = prev_key {
                let pb_bytes = pb.as_bytes()?;
                if key_bytes < pb_bytes {
                    sorted = false;
                }
            }
            prev_key = Some(key_str);
        }

        Ok(Byml::Map(Map::new(
            self.source.clone(),
            reader,
            entries_offset,
            size,
            sorted,
            self.string_table_offset,
            self.hash_key_table_offset,
        )))
    }

    fn read_hash_map(&mut self, offset: usize) -> Result<Byml<'a>> {
        let reader = self.reader();
        let data_len = self.source.bytes().len();
        let tag = reader.read_u8(offset)?;
        if tag != TAG_HASH_MAP {
            return Err(Error::InvalidData("Expected a hash map node"));
        }
        let size = reader.read_u24(offset + 1)? as usize;
        let entries_offset = offset
            .checked_add(4)
            .ok_or_else(|| Error::InsufficientData(offset, data_len))?;
        let types_offset = entries_offset
            .checked_add(8 * size)
            .ok_or_else(|| Error::InsufficientData(offset, data_len))?;
        reader.slice(entries_offset, 8 * size)?;
        reader.slice(types_offset, size)?;

        let child_depth = self
            .depth
            .checked_sub(1)
            .ok_or_else(|| Error::InvalidData("BYML nesting too deep"))?;
        for i in 0..size {
            let entry = entries_offset + 8 * i;
            let hash = reader.read_u32(entry)?;
            let raw = reader.read_u32(entry + 4)?;
            let value_tag = reader.read_u8(types_offset + i)?;
            let mut child = Self {
                source: self.source.clone(),
                endian: self.endian,
                string_table_offset: self.string_table_offset,
                hash_key_table_offset: self.hash_key_table_offset,
                depth: child_depth,
                work: self.work,
            };
            // Validate the value node at `raw`; `hash` is this entry's key.
            child.read_value_from_raw(value_tag, raw)?;
            self.work = child.work;
            let _ = hash;
        }

        Ok(Byml::HashMap(HashMap::new(
            self.source.clone(),
            reader,
            entries_offset,
            types_offset,
            self.string_table_offset,
            self.hash_key_table_offset,
            size,
        )))
    }

    fn read_value_hash_map(&mut self, offset: usize) -> Result<Byml<'a>> {
        let reader = self.reader();
        let data_len = self.source.bytes().len();
        let tag = reader.read_u8(offset)?;
        if tag != TAG_VALUE_HASH_MAP {
            return Err(Error::InvalidData("Expected a value hash map node"));
        }
        let size = reader.read_u24(offset + 1)? as usize;
        let entries_offset = offset
            .checked_add(4)
            .ok_or_else(|| Error::InsufficientData(offset, data_len))?;
        let types_offset = entries_offset
            .checked_add(12 * size)
            .ok_or_else(|| Error::InsufficientData(offset, data_len))?;
        reader.slice(entries_offset, 12 * size)?;
        reader.slice(types_offset, size)?;

        let child_depth = self
            .depth
            .checked_sub(1)
            .ok_or_else(|| Error::InvalidData("BYML nesting too deep"))?;
        for i in 0..size {
            let entry = entries_offset + 12 * i;
            let raw = reader.read_u32(entry)?;
            let _key = reader.read_u32(entry + 4)?;
            let _unknown = reader.read_u32(entry + 8)?;
            let value_tag = reader.read_u8(types_offset + i)?;
            let mut child = Self {
                source: self.source.clone(),
                endian: self.endian,
                string_table_offset: self.string_table_offset,
                hash_key_table_offset: self.hash_key_table_offset,
                depth: child_depth,
                work: self.work,
            };
            child.read_value_from_raw(value_tag, raw)?;
            self.work = child.work;
        }

        Ok(Byml::ValueHashMap(ValueHashMap::new(
            self.source.clone(),
            reader,
            entries_offset,
            types_offset,
            self.string_table_offset,
            self.hash_key_table_offset,
            size,
        )))
    }
}

fn align_count(count: usize) -> usize {
    (count + 3) & !3
}

// ---------------------------------------------------------------------------
// Document entry point
// ---------------------------------------------------------------------------

impl<'a> Byml<'a> {
    /// Parses and eagerly validates a BYML document.
    ///
    /// The input is borrowed directly, and uncompressed input is parsed without
    /// allocating. Under `std` + `yaz0`, Yaz0-compressed input is decompressed
    /// into a buffer owned by the returned value, so all child views stay valid
    /// for `'a`.
    pub fn from_binary(data: &'a [u8]) -> Result<Byml<'a>> {
        let source = Self::make_source(data)?;
        Self::from_source(source)
    }

    fn make_source(data: &'a [u8]) -> Result<Source<'a>> {
        #[cfg(all(feature = "std", feature = "yaz0"))]
        {
            if data.starts_with(b"Yaz0") {
                let decompressed = crate::yaz0::decompress(data)?;
                return Ok(Source::Owned(Rc::from(decompressed.into_boxed_slice())));
            }
        }
        Ok(Source::Borrowed(data))
    }

    fn from_source(source: Source<'a>) -> Result<Byml<'a>> {
        let bytes = source.bytes();
        if bytes.len() < HEADER_LEN {
            return Err(Error::InsufficientData(0, bytes.len()));
        }
        let magic = &bytes[..2];
        let endian = if magic == b"BY" {
            Endian::Big
        } else if magic == b"YB" {
            Endian::Little
        } else {
            return Err(Error::BadMagic([magic[0], magic[1], 0, 0], "BY or YB"));
        };

        let reader = Reader::new(source.clone(), endian);
        let version = reader.read_u16(2)?;
        if !(1..=7).contains(&version) {
            return Err(Error::InvalidData("Unsupported BYML version (1-7 only)"));
        }
        let hash_key_table_offset = reader.read_u32(4)? as usize;
        let string_table_offset = reader.read_u32(8)? as usize;
        let root_node_offset = reader.read_u32(12)? as usize;

        let data_len = bytes.len();
        if hash_key_table_offset != 0 && hash_key_table_offset >= data_len {
            return Err(Error::InvalidOffset {
                offset: hash_key_table_offset,
                len: data_len,
            });
        }
        if string_table_offset != 0 && string_table_offset >= data_len {
            return Err(Error::InvalidOffset {
                offset: string_table_offset,
                len: data_len,
            });
        }
        if root_node_offset != 0 && root_node_offset >= data_len {
            return Err(Error::InvalidOffset {
                offset: root_node_offset,
                len: data_len,
            });
        }

        // Eagerly validate every nonzero string table (value and hash-key):
        // tag 0xc2, count, monotonic offset array, NUL termination, UTF-8.
        // This rejects malformed tables even if no node ever references them.
        let table_reader = Reader::new(source.clone(), endian);
        if hash_key_table_offset != 0 {
            Self::validate_string_table(&table_reader, hash_key_table_offset)?;
        }
        if string_table_offset != 0 {
            Self::validate_string_table(&table_reader, string_table_offset)?;
        }

        let mut node_reader = NodeReader::new(
            source,
            endian,
            string_table_offset,
            hash_key_table_offset,
            MAX_DEPTH,
            MAX_WORK,
        );

        if root_node_offset == 0 {
            return Ok(Byml::Null);
        }

        let tag = reader.read_u8(root_node_offset)?;
        let _size = reader.read_u24(root_node_offset + 1)?;
        // Reject non-container scalar roots rather than panicking.
        match tag {
            TAG_ARRAY | TAG_MAP | TAG_HASH_MAP | TAG_VALUE_HASH_MAP => {}
            _ => {
                return Err(Error::InvalidData("Unsupported scalar root node"));
            }
        }

        node_reader.read_value_from_raw(tag, root_node_offset as u32)
    }

    /// Check a complete string table node at `table_start`: tag 0xc2, count
    /// u24, (count+1) monotonic u32 offsets relative to the table start, each
    /// range NUL-terminated and valid UTF-8. All arithmetic is checked; any
    /// malformed table is rejected.
    fn validate_string_table(reader: &Reader<'_>, table_start: usize) -> Result<()> {
        let bytes = reader.bytes();
        let data_len = bytes.len();
        let tag = reader.read_u8(table_start)?;
        if tag != TAG_STRING_TABLE {
            return Err(Error::InvalidData("Expected a string table node"));
        }
        let count = reader.read_u24(
            table_start
                .checked_add(1)
                .ok_or_else(|| Error::InsufficientData(table_start, data_len))?,
        )? as usize;
        // Offsets array: count+1 u32 entries at table_start + 4 .. table_start + 4 + 4*(count+1)
        let offsets_end = table_start
            .checked_add(4)
            .and_then(|v| v.checked_add(4usize.checked_mul(count + 1).unwrap_or(usize::MAX)))
            .ok_or_else(|| Error::InsufficientData(table_start, data_len))?;
        let slice_len = offsets_end.saturating_sub(table_start);
        reader.slice(
            table_start
                .checked_add(4)
                .ok_or_else(|| Error::InsufficientData(table_start, data_len))?,
            slice_len,
        )?;

        let mut prev_offset: Option<u32> = None;
        for i in 0..count {
            let off_offset = table_start
                .checked_add(4)
                .and_then(|v| v.checked_add(4usize.checked_mul(i).unwrap_or(usize::MAX)))
                .ok_or_else(|| Error::InsufficientData(table_start, data_len))?;
            let next_off_offset = off_offset
                .checked_add(4)
                .ok_or_else(|| Error::InsufficientData(table_start, data_len))?;
            let offset = reader.read_u32(off_offset)? as usize;
            let next = reader.read_u32(next_off_offset)? as usize;
            // Monotonic non-decreasing offsets.
            if let Some(prev) = prev_offset {
                if (offset as u32) < prev {
                    return Err(Error::InvalidData("String table offsets not monotonic"));
                }
            }
            prev_offset = Some(offset as u32);
            let len = next
                .checked_sub(offset)
                .ok_or_else(|| Error::InvalidData("String table offset range underflows"))?;
            let abs_offset = table_start
                .checked_add(offset)
                .ok_or_else(|| Error::InsufficientData(table_start, data_len))?;
            if abs_offset
                .checked_add(len)
                .map(|e| e > data_len)
                .unwrap_or(true)
            {
                return Err(Error::InsufficientData(abs_offset, data_len));
            }
            // Require a NUL terminator within [abs_offset, abs_offset + len).
            let mut found_nul = false;
            for j in 0..len {
                let joff = abs_offset.checked_add(j).unwrap_or(usize::MAX);
                if bytes.get(joff) == Some(&0) {
                    found_nul = true;
                    // Content before NUL must be valid UTF-8.
                    let end = abs_offset.checked_add(j).unwrap_or(usize::MAX);
                    core::str::from_utf8(
                        bytes
                            .get(abs_offset..end)
                            .ok_or_else(|| Error::InsufficientData(abs_offset, data_len))?,
                    )
                    .map_err(Error::InvalidUtf8)?;
                    break;
                }
            }
            if !found_nul {
                return Err(Error::InvalidData("String table entry not NUL-terminated"));
            }
        }
        // Ensure offsets array does not overrun the document.
        if offsets_end > data_len {
            return Err(Error::InsufficientData(offsets_end, data_len));
        }
        Ok(())
    }
}
