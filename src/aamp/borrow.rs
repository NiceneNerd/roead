//! Borrowed AAMP reader.
//!
//! This module provides a `no_std`- and `no_alloc`-compatible, zero-copy
//! reader for AAMP binary parameter archives. [`ParameterIO::from_binary`]
//! borrows the input buffer, and lists, objects, parameters, strings, and
//! buffers are exposed as views into those bytes.
//!
//! Construction validates the complete reachable graph, including offsets,
//! counts, strings, buffers, curves, and recursion depth. After parsing,
//! accessors fail only on type mismatches, not on malformed input.
//!
//! ## Reading a Parameter Archive
//!
//! ```no_run
//! # use roead::aamp::borrow::*;
//! # #[cfg(feature = "std")]
//! # fn doctest() -> roead::Result<()> {
//! let data = std::fs::read("test/aamp/Lizalfos.bphysics")?;
//! let pio = ParameterIO::from_binary(&data)?;
//!
//! println!("version: {}", pio.version);
//! println!("root objects: {}", pio.param_root.objects_len());
//! # Ok(())
//! # }
//! ```
//!
//! Under `std` and `yaz0`, compressed input is decompressed automatically and
//! the decompressed buffer is kept alive by the returned value. Without
//! `std`, decompress into your own buffer first and pass a slice.
//!
//! ## Accessing Lists and Objects
//!
//! Names may be given as strings or as precomputed [`Name`] hashes. The
//! [`ParameterListing`] trait supplies `lists`, `objects`, `list`, and
//! `object` for both parameter IOs and child lists.
//!
//! ```no_run
//! # use roead::aamp::borrow::*;
//! # #[cfg(feature = "std")]
//! # fn doctest() -> roead::Result<()> {
//! # let data = std::fs::read("test/aamp/Lizalfos.bphysics")?;
//! let pio = ParameterIO::from_binary(&data)?;
//!
//! for (name, list) in pio.lists().iter() {
//!     println!("{:08x}: {} objects", name.hash(), list.objects_len());
//! }
//!
//! if let Some(object) = pio.object("DemoAIActionIdx") {
//!     for (name, parameter) in object.iter() {
//!         if let Ok(value) = parameter.as_str() {
//!             println!("{:08x}: {value}", name.hash());
//!         }
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! ## Converting to the Owned Model
//!
//! Enable `alloc` to materialize a mutable owned `ParameterIO` with
//! `ParameterIO::to_owned`.
//!
//! ```
//! # use roead::aamp::borrow::ParameterIO;
//! # #[cfg(feature = "alloc")]
//! # fn doctest(data: &[u8]) -> roead::Result<()> {
//! let borrowed = ParameterIO::from_binary(data)?;
//! let mut owned = borrowed.to_owned();
//! owned.version = borrowed.version;
//! # Ok(())
//! # }
//! ```
//!
//! ## Feature Notes
//!
//! The reader is available with the `aamp` feature. `std` and `yaz0` add
//! automatic decompression, and `alloc` adds `to_owned`. YAML output from
//! borrowed views requires `std` and `yaml`.

#[cfg(feature = "alloc")]
use alloc::{borrow::ToOwned, boxed::Box, vec::Vec};
use core::marker::PhantomData;
#[cfg(all(feature = "std", feature = "yaz0"))]
use std::rc::Rc;

use num_traits::AsPrimitive;

/// Owned AAMP model types, used only for `to_owned` materialization (`alloc` only).
#[cfg(feature = "alloc")]
use super::owned::{
    Parameter as OwnedParameter, ParameterIO as OwnedParameterIO,
    ParameterList as OwnedParameterList, ParameterListMap as OwnedParameterListMap,
    ParameterObject as OwnedParameterObject, ParameterObjectMap as OwnedParameterObjectMap,
};
use super::{Name, ROOT_KEY, Type};
use crate::{Error, Result, types::*, util::slice};

/// Header length in bytes.
const HEADER_LEN: usize = 0x30;

/// Maximum nesting depth of parameter lists. Cycles and excessively deep
/// archives are rejected instead of overflowing the stack.
const MAX_DEPTH: usize = 64;

/// Maximum total amount of work (lists, objects and parameters validated)
/// before construction is rejected. This bounds the cost of pathologically
/// shared archives.
const MAX_WORK: usize = 2_000_000;

// ---------------------------------------------------------------------------
// Source abstraction
// ---------------------------------------------------------------------------

/// The backing storage for a borrowed parameter IO, together with the
/// authoritative `file_size` boundary.
#[derive(Debug, Clone)]
enum Source<'a> {
    Borrowed {
        data:  &'a [u8],
        limit: usize,
    },
    #[cfg(all(feature = "std", feature = "yaz0"))]
    Owned {
        data:  Rc<[u8]>,
        limit: usize,
    },
}

impl<'a> Source<'a> {
    fn bytes(&self) -> &[u8] {
        match self {
            Source::Borrowed { data, .. } => data,
            #[cfg(all(feature = "std", feature = "yaz0"))]
            Source::Owned { data, .. } => data.as_ref(),
        }
    }

    fn limit(&self) -> usize {
        match self {
            Source::Borrowed { limit, .. } => *limit,
            #[cfg(all(feature = "std", feature = "yaz0"))]
            Source::Owned { limit, .. } => *limit,
        }
    }

    fn with_limit(self, limit: usize) -> Self {
        match self {
            Source::Borrowed { data, .. } => Source::Borrowed { data, limit },
            #[cfg(all(feature = "std", feature = "yaz0"))]
            Source::Owned { data, .. } => Source::Owned { data, limit },
        }
    }

    fn slice(&self, offset: usize, len: usize) -> Result<&[u8]> {
        let end = offset
            .checked_add(len)
            .ok_or_else(|| Error::InvalidData("slice offset overflow"))?;
        if end > self.limit() {
            return Err(Error::InvalidOffset {
                offset: end,
                len: self.limit(),
            });
        }
        slice(self.bytes(), offset, len)
            .ok_or_else(|| Error::InsufficientData(offset, self.limit()))
    }
}

// ---------------------------------------------------------------------------
// Checked reader (holds `Source` by value)
// ---------------------------------------------------------------------------

/// Bounds-checked little-endian reader over the source bytes.
///
/// All reads are bounded by the source's `limit` (the `file_size` from the
/// header), so harmless trailing bytes beyond the declared size are never read.
#[derive(Debug, Clone)]
struct Reader<'a> {
    source: Source<'a>,
}

impl<'a> Reader<'a> {
    fn new(source: Source<'a>) -> Self {
        Self { source }
    }

    fn bytes(&self) -> &[u8] {
        self.source.bytes()
    }

    fn limit(&self) -> usize {
        self.source.limit()
    }

    fn slice(&self, offset: usize, len: usize) -> Result<&[u8]> {
        self.source.slice(offset, len)
    }

    fn read_u32(&self, offset: usize) -> Result<u32> {
        let bytes = self.source.slice(offset, 4)?;
        // `slice` guarantees exactly four bytes.
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    /// Fallible read that returns `None` instead of a structural error: used
    /// for post-validation reads that cannot fail but still return `Option`
    /// views.
    fn read_u32_opt(&self, offset: usize) -> Option<u32> {
        self.read_u32(offset).ok()
    }

    /// Reads the length (in bytes, excluding the NUL) of the NUL-terminated
    /// UTF-8 string starting at `offset`, bounded by `limit`.
    fn read_cstr_len(&self, offset: usize) -> Result<usize> {
        let bytes = self.bytes();
        let limit = self.limit();
        if offset >= limit {
            return Err(Error::InsufficientData(offset, limit));
        }
        let mut end = offset;
        while end < limit {
            if bytes[end] == 0 {
                let len = end
                    .checked_sub(offset)
                    .ok_or_else(|| Error::InvalidData("string length overflow"))?;
                core::str::from_utf8(&bytes[offset..end]).map_err(Error::InvalidUtf8)?;
                return Ok(len);
            }
            end += 1;
        }
        Err(Error::InsufficientData(offset, limit))
    }
}

/// Reads an owned `Curve` from the curve record at `base_offset + 0x80 * index`.
fn read_curve_at<'a>(source: &Source<'a>, base_offset: usize, index: usize) -> Option<Curve> {
    let base = base_offset.checked_add(index.checked_mul(0x80)?)?;
    let bytes = source.slice(base, 0x80).ok()?;
    let arr: [u8; 0x80] = bytes.try_into().ok()?;
    let a = u32::from_le_bytes(arr[0..4].try_into().ok()?);
    let b = u32::from_le_bytes(arr[4..8].try_into().ok()?);
    let mut floats = [0.0f32; 30];
    let mut i = 0;
    while i < 30 {
        let off = 8 + 4 * i;
        floats[i] = f32::from_bits(u32::from_le_bytes(arr[off..off + 4].try_into().ok()?));
        i += 1;
    }
    Some(Curve { a, b, floats })
}

/// Builds a [`ParameterList`] view for the child list record at `record`.
fn list_view_at<'a>(
    reader: &Reader<'a>,
    source: Source<'a>,
    record: usize,
) -> Option<ParameterList<'a>> {
    let lists_combined = reader.read_u32_opt(record.checked_add(4)?)? as usize;
    let objects_combined = reader.read_u32_opt(record.checked_add(8)?)? as usize;
    let lists_table = record.checked_add(4usize.checked_mul(lists_combined & 0xFFFF)?)?;
    let list_count = lists_combined >> 16;
    let objects_table = record.checked_add(4usize.checked_mul(objects_combined & 0xFFFF)?)?;
    let object_count = objects_combined >> 16;
    Some(ParameterList::new(
        source,
        reader.clone(),
        lists_table,
        list_count,
        objects_table,
        object_count,
    ))
}

/// Builds a [`ParameterObject`] view for the child object record at `record`.
fn object_view_at<'a>(
    reader: &Reader<'a>,
    source: Source<'a>,
    record: usize,
) -> Option<ParameterObject<'a>> {
    let combined = reader.read_u32_opt(record.checked_add(4)?)? as usize;
    let params_word_offset = combined & 0xFFFF;
    let param_count = combined >> 16;
    let params_table = record.checked_add(4usize.checked_mul(params_word_offset)?)?;
    Some(ParameterObject::new(
        source,
        reader.clone(),
        params_table,
        param_count,
    ))
}

// ---------------------------------------------------------------------------
// Str / Bytes wrappers (references tied to `&self`)
// ---------------------------------------------------------------------------

/// A borrowed AAMP string (`String32`, `String64`, `String256` or
/// `StringRef`). All four are variable-length, NUL-terminated on disk; only
/// their YAML tags and fixed-size truncation semantics differ, which is
/// handled by the owned model.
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

    /// Get the string contents, re-checking bounds and UTF-8 on demand.
    pub fn as_str(&self) -> Result<&str> {
        let bytes = self.source.slice(self.offset, self.len)?;
        core::str::from_utf8(bytes).map_err(Error::InvalidUtf8)
    }

    /// Get the raw string bytes.
    pub fn as_bytes(&self) -> Result<&[u8]> {
        self.source.slice(self.offset, self.len)
    }
}

/// A borrowed binary blob, e.g. the payload of a `BufferBinary` parameter.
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

    /// Get the raw bytes.
    pub fn as_bytes(&self) -> Result<&[u8]> {
        self.source.slice(self.offset, self.len)
    }
}

// ---------------------------------------------------------------------------
// Endian-decoding numeric buffer view
// ---------------------------------------------------------------------------

/// Types that can be decoded from the 4 little-endian bytes of a numeric
/// buffer element. Sealed: only `i32`, `u32` and `f32` are supported.
pub trait BufferElem: private::Sealed + Copy {
    /// Decodes four little-endian bytes (floats are bit-pattern decoded).
    fn decode_le(bytes: [u8; 4]) -> Self;
}

mod private {
    pub trait Sealed {}
}

impl private::Sealed for i32 {}
impl private::Sealed for u32 {}
impl private::Sealed for f32 {}

impl BufferElem for i32 {
    fn decode_le(bytes: [u8; 4]) -> Self {
        i32::from_le_bytes(bytes)
    }
}

impl BufferElem for u32 {
    fn decode_le(bytes: [u8; 4]) -> Self {
        u32::from_le_bytes(bytes)
    }
}

impl BufferElem for f32 {
    fn decode_le(bytes: [u8; 4]) -> Self {
        f32::from_bits(u32::from_le_bytes(bytes))
    }
}

/// An endian-decoding view over a numeric buffer's elements (`BufferInt`,
/// `BufferF32`, `BufferU32`). Elements are never exposed as native slices so
/// that the view works identically on any host endianness.
#[derive(Debug, Clone)]
pub struct Buffer<'a, T> {
    source:  Source<'a>,
    offset:  usize,
    count:   usize,
    _marker: PhantomData<T>,
}

impl<'a, T: BufferElem> Buffer<'a, T> {
    fn new(source: Source<'a>, offset: usize, count: usize) -> Self {
        Self {
            source,
            offset,
            count,
            _marker: PhantomData,
        }
    }

    /// Get the number of elements.
    pub fn len(&self) -> usize {
        self.count
    }

    /// Returns true if the buffer is empty.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Get the `index`-th element, endian-decoded.
    pub fn get(&self, index: usize) -> Option<T> {
        if index >= self.count {
            return None;
        }
        // Bounds were validated when the owning object was constructed, so
        // this read cannot fail; checked arithmetic keeps it sound anyway.
        let offset = self.offset.checked_add(index.checked_mul(4)?)?;
        let bytes = self.source.slice(offset, 4).ok()?;
        Some(T::decode_le(bytes.try_into().ok()?))
    }

    /// Returns an iterator over the elements in binary order.
    pub fn iter(&self) -> BufferIter<'a, T> {
        BufferIter::new(self.source.clone(), self.offset, self.count)
    }
}

/// Iterator over the elements of a borrowed numeric buffer.
#[derive(Debug, Clone)]
pub struct BufferIter<'a, T> {
    source:  Source<'a>,
    offset:  usize,
    index:   usize,
    count:   usize,
    _marker: PhantomData<T>,
}

impl<'a, T> BufferIter<'a, T> {
    fn new(source: Source<'a>, offset: usize, count: usize) -> Self {
        Self {
            source,
            offset,
            index: 0,
            count,
            _marker: PhantomData,
        }
    }
}

impl<'a, T: BufferElem> Iterator for BufferIter<'a, T> {
    type Item = T;

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.count {
            return None;
        }
        let offset = self.offset.checked_add(self.index.checked_mul(4)?)?;
        let bytes = self.source.slice(offset, 4).ok()?;
        let value = T::decode_le(bytes.try_into().ok()?);
        self.index += 1;
        Some(value)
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

impl<'a, T: BufferElem> DoubleEndedIterator for BufferIter<'a, T> {
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.index >= self.count {
            return None;
        }
        self.count -= 1;
        let offset = self.offset.checked_add(self.count.checked_mul(4)?)?;
        let bytes = self.source.slice(offset, 4).ok()?;
        Some(T::decode_le(bytes.try_into().ok()?))
    }
}

impl<'a, T: BufferElem> ExactSizeIterator for BufferIter<'a, T> {}

// ---------------------------------------------------------------------------
// Curves view
// ---------------------------------------------------------------------------

/// A borrowed curve array view (`Curve1`…`Curve4`). Each curve record is 0x80
/// bytes: `a: u32`, `b: u32`, then 30 little-endian `f32`s.
#[derive(Debug, Clone)]
pub struct Curves<'a, const N: usize> {
    source: Source<'a>,
    offset: usize,
}

impl<'a, const N: usize> Curves<'a, N> {
    fn new(source: Source<'a>, offset: usize) -> Self {
        Self { source, offset }
    }

    /// Get the number of curves (`N`).
    pub fn len(&self) -> usize {
        N
    }

    /// Returns true if the curve array is empty (never, `N >= 1`).
    pub fn is_empty(&self) -> bool {
        N == 0
    }

    /// Get the `index`-th curve as an owned [`Curve`].
    pub fn get(&self, index: usize) -> Option<Curve> {
        if index >= N {
            return None;
        }
        read_curve_at(&self.source, self.offset, index)
    }

    /// Returns an iterator over the curves as owned [`Curve`] values.
    pub fn iter(&self) -> CurvesIter<'a, N> {
        CurvesIter::new(self.source.clone(), self.offset, N)
    }
}

/// Iterator over the curves of a borrowed curve array.
#[derive(Debug, Clone)]
pub struct CurvesIter<'a, const N: usize> {
    source:  Source<'a>,
    offset:  usize,
    index:   usize,
    count:   usize,
    _marker: PhantomData<fn() -> &'a ()>,
}

impl<'a, const N: usize> CurvesIter<'a, N> {
    fn new(source: Source<'a>, offset: usize, count: usize) -> Self {
        Self {
            source,
            offset,
            index: 0,
            count,
            _marker: PhantomData,
        }
    }
}

impl<'a, const N: usize> Iterator for CurvesIter<'a, N> {
    type Item = Curve;

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.count {
            return None;
        }
        let value = read_curve_at(&self.source, self.offset, self.index)?;
        self.index += 1;
        Some(value)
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

impl<'a, const N: usize> DoubleEndedIterator for CurvesIter<'a, N> {
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.index >= self.count {
            return None;
        }
        self.count -= 1;
        read_curve_at(&self.source, self.offset, self.count)
    }
}

impl<'a, const N: usize> ExactSizeIterator for CurvesIter<'a, N> {}

// ---------------------------------------------------------------------------
// Parameter
// ---------------------------------------------------------------------------

/// A borrowed AAMP parameter. All variants closely mirror the owned
/// [`crate::aamp::Parameter`]; strings, buffers and curves borrow the source
/// buffer instead of owning it.
#[derive(Debug, Clone)]
pub enum Parameter<'a> {
    /// Boolean.
    Bool(bool),
    /// Float.
    F32(f32),
    /// Int.
    I32(i32),
    /// Unsigned int.
    U32(u32),
    /// 2D vector.
    Vec2(Vector2f),
    /// 3D vector.
    Vec3(Vector3f),
    /// 4D vector.
    Vec4(Vector4f),
    /// Color.
    Color(Color),
    /// Quaternion.
    Quat(Quat),
    /// String (max length 32 bytes in the owned model).
    String32(Str<'a>),
    /// String (max length 64 bytes in the owned model).
    String64(Str<'a>),
    /// String (max length 256 bytes in the owned model).
    String256(Str<'a>),
    /// String (no length limit in the owned model).
    StringRef(Str<'a>),
    /// A single curve.
    Curve1(Curves<'a, 1>),
    /// Two curves.
    Curve2(Curves<'a, 2>),
    /// Three curves.
    Curve3(Curves<'a, 3>),
    /// Four curves.
    Curve4(Curves<'a, 4>),
    /// Buffer of signed ints.
    BufferInt(Buffer<'a, i32>),
    /// Buffer of floats.
    BufferF32(Buffer<'a, f32>),
    /// Buffer of unsigned ints.
    BufferU32(Buffer<'a, u32>),
    /// Buffer of binary data.
    BufferBinary(Bytes<'a>),
}

impl<'a> Parameter<'a> {
    fn type_name(&self) -> &'static str {
        match self {
            Parameter::Bool(_) => "Bool",
            Parameter::F32(_) => "F32",
            Parameter::I32(_) => "I32",
            Parameter::U32(_) => "U32",
            Parameter::Vec2(_) => "Vec2",
            Parameter::Vec3(_) => "Vec3",
            Parameter::Vec4(_) => "Vec4",
            Parameter::Color(_) => "Color",
            Parameter::Quat(_) => "Quat",
            Parameter::String32(_) => "String32",
            Parameter::String64(_) => "String64",
            Parameter::String256(_) => "String256",
            Parameter::StringRef(_) => "StringRef",
            Parameter::Curve1(_) => "Curve1",
            Parameter::Curve2(_) => "Curve2",
            Parameter::Curve3(_) => "Curve3",
            Parameter::Curve4(_) => "Curve4",
            Parameter::BufferInt(_) => "BufferInt",
            Parameter::BufferF32(_) => "BufferF32",
            Parameter::BufferU32(_) => "BufferU32",
            Parameter::BufferBinary(_) => "BufferBinary",
        }
    }

    /// Get the inner bool value.
    pub fn as_bool(&self) -> Result<bool> {
        match self {
            Parameter::Bool(b) => Ok(*b),
            _ => Err(Error::TypeError(self.type_name(), "Bool")),
        }
    }

    /// Get the inner f32 value.
    pub fn as_f32(&self) -> Result<f32> {
        match self {
            Parameter::F32(f) => Ok(*f),
            _ => Err(Error::TypeError(self.type_name(), "F32")),
        }
    }

    /// Get the inner i32 value.
    pub fn as_i32(&self) -> Result<i32> {
        match self {
            Parameter::I32(i) => Ok(*i),
            _ => Err(Error::TypeError(self.type_name(), "I32")),
        }
    }

    /// Get the inner u32 value.
    pub fn as_u32(&self) -> Result<u32> {
        match self {
            Parameter::U32(u) => Ok(*u),
            _ => Err(Error::TypeError(self.type_name(), "U32")),
        }
    }

    /// Get the inner value as an integer of any type. Casts the value using
    /// [`as`](https://doc.rust-lang.org/std/keyword.as.html) where necessary.
    pub fn as_int<T>(&self) -> Result<T>
    where
        T: Copy + 'static,
        i32: AsPrimitive<T>,
        u32: AsPrimitive<T>,
    {
        match self {
            Parameter::I32(i) => Ok(i.as_()),
            Parameter::U32(i) => Ok(i.as_()),
            _ => Err(Error::TypeError(self.type_name(), "an integer")),
        }
    }

    /// Get the inner value as a number of any type.
    pub fn as_num<T>(&self) -> Result<T>
    where
        T: Copy + 'static,
        i32: AsPrimitive<T>,
        u32: AsPrimitive<T>,
        f32: AsPrimitive<T>,
    {
        match self {
            Parameter::I32(i) => Ok(i.as_()),
            Parameter::U32(i) => Ok(i.as_()),
            Parameter::F32(f) => Ok(f.as_()),
            _ => Err(Error::TypeError(self.type_name(), "a number")),
        }
    }

    /// Get the inner Vector2f value.
    pub fn as_vec2(&self) -> Result<Vector2f> {
        match self {
            Parameter::Vec2(v) => Ok(*v),
            _ => Err(Error::TypeError(self.type_name(), "Vec2")),
        }
    }

    /// Get the inner Vector3f value.
    pub fn as_vec3(&self) -> Result<Vector3f> {
        match self {
            Parameter::Vec3(v) => Ok(*v),
            _ => Err(Error::TypeError(self.type_name(), "Vec3")),
        }
    }

    /// Get the inner Vector4f value.
    pub fn as_vec4(&self) -> Result<Vector4f> {
        match self {
            Parameter::Vec4(v) => Ok(*v),
            _ => Err(Error::TypeError(self.type_name(), "Vec4")),
        }
    }

    /// Get the inner Color value.
    pub fn as_color(&self) -> Result<Color> {
        match self {
            Parameter::Color(v) => Ok(*v),
            _ => Err(Error::TypeError(self.type_name(), "Color")),
        }
    }

    /// Get the inner Quat value.
    pub fn as_quat(&self) -> Result<Quat> {
        match self {
            Parameter::Quat(v) => Ok(*v),
            _ => Err(Error::TypeError(self.type_name(), "Quat")),
        }
    }

    /// Get the inner string value, regardless of which string variant it is.
    pub fn as_str(&self) -> Result<&str> {
        match self {
            Parameter::String32(s)
            | Parameter::String64(s)
            | Parameter::String256(s)
            | Parameter::StringRef(s) => s.as_str(),
            _ => Err(Error::TypeError(self.type_name(), "a string type")),
        }
    }

    /// Get the value from any string type, truncated to `N` bytes at a UTF-8
    /// character boundary.
    pub fn as_safe_string<const N: usize>(&self) -> Result<FixedSafeString<N>> {
        match self {
            Parameter::String32(s)
            | Parameter::String64(s)
            | Parameter::String256(s)
            | Parameter::StringRef(s) => Ok(s.as_str()?.into()),
            _ => Err(Error::TypeError(self.type_name(), "any string type")),
        }
    }

    /// Get the inner `String32` value.
    pub fn as_string32(&self) -> Result<&str> {
        match self {
            Parameter::String32(s) => s.as_str(),
            _ => Err(Error::TypeError(self.type_name(), "String32")),
        }
    }

    /// Get the inner `String64` value.
    pub fn as_string64(&self) -> Result<&str> {
        match self {
            Parameter::String64(s) => s.as_str(),
            _ => Err(Error::TypeError(self.type_name(), "String64")),
        }
    }

    /// Get the inner `String256` value.
    pub fn as_string256(&self) -> Result<&str> {
        match self {
            Parameter::String256(s) => s.as_str(),
            _ => Err(Error::TypeError(self.type_name(), "String256")),
        }
    }

    /// Get the inner `StringRef` value.
    pub fn as_string_ref(&self) -> Result<&str> {
        match self {
            Parameter::StringRef(s) => s.as_str(),
            _ => Err(Error::TypeError(self.type_name(), "StringRef")),
        }
    }

    /// Get the inner `Curve1` view.
    pub fn as_curve1(&self) -> Result<Curves<'a, 1>> {
        match self {
            Parameter::Curve1(v) => Ok(v.clone()),
            _ => Err(Error::TypeError(self.type_name(), "Curve1")),
        }
    }

    /// Get the inner `Curve2` view.
    pub fn as_curve2(&self) -> Result<Curves<'a, 2>> {
        match self {
            Parameter::Curve2(v) => Ok(v.clone()),
            _ => Err(Error::TypeError(self.type_name(), "Curve2")),
        }
    }

    /// Get the inner `Curve3` view.
    pub fn as_curve3(&self) -> Result<Curves<'a, 3>> {
        match self {
            Parameter::Curve3(v) => Ok(v.clone()),
            _ => Err(Error::TypeError(self.type_name(), "Curve3")),
        }
    }

    /// Get the inner `Curve4` view.
    pub fn as_curve4(&self) -> Result<Curves<'a, 4>> {
        match self {
            Parameter::Curve4(v) => Ok(v.clone()),
            _ => Err(Error::TypeError(self.type_name(), "Curve4")),
        }
    }

    /// Get the inner `BufferInt` view.
    pub fn as_buffer_int(&self) -> Result<Buffer<'a, i32>> {
        match self {
            Parameter::BufferInt(v) => Ok(v.clone()),
            _ => Err(Error::TypeError(self.type_name(), "BufferInt")),
        }
    }

    /// Get the inner `BufferF32` view.
    pub fn as_buffer_f32(&self) -> Result<Buffer<'a, f32>> {
        match self {
            Parameter::BufferF32(v) => Ok(v.clone()),
            _ => Err(Error::TypeError(self.type_name(), "BufferF32")),
        }
    }

    /// Get the inner `BufferU32` view.
    pub fn as_buffer_u32(&self) -> Result<Buffer<'a, u32>> {
        match self {
            Parameter::BufferU32(v) => Ok(v.clone()),
            _ => Err(Error::TypeError(self.type_name(), "BufferU32")),
        }
    }

    /// Get the inner `BufferBinary` view as a byte slice.
    pub fn as_buffer_binary(&self) -> Result<&[u8]> {
        match self {
            Parameter::BufferBinary(b) => b.as_bytes(),
            _ => Err(Error::TypeError(self.type_name(), "BufferBinary")),
        }
    }

    /// Read and check the parameter record at `offset`, returning its name
    /// hash and decoded value.
    fn read_parameter(
        reader: &Reader<'a>,
        source: Source<'a>,
        offset: usize,
    ) -> Result<(Name, Parameter<'a>)> {
        let name = Name(reader.read_u32(offset)?);
        let type_offset = offset
            .checked_add(4)
            .ok_or_else(|| Error::InvalidData("parameter record offset overflow"))?;
        let offset_and_type = reader.read_u32(type_offset)?;
        let type_id = (offset_and_type >> 24) as u8;
        let type_ = Type::try_from(type_id)?;
        let word_payload_offset = (offset_and_type & 0x00FF_FFFF) as usize;
        let payload_offset = offset
            .checked_add(
                word_payload_offset
                    .checked_mul(4)
                    .ok_or_else(|| Error::InvalidData("parameter payload offset overflow"))?,
            )
            .ok_or_else(|| Error::InvalidData("parameter payload offset overflow"))?;
        let at = |n: usize| {
            payload_offset
                .checked_add(n)
                .ok_or_else(|| Error::InvalidData("parameter payload offset overflow"))
        };
        let value = match type_ {
            Type::Bool => Parameter::Bool(reader.read_u32(payload_offset)? != 0),
            Type::F32 => Parameter::F32(f32::from_bits(reader.read_u32(payload_offset)?)),
            Type::Int => Parameter::I32(reader.read_u32(payload_offset)? as i32),
            Type::U32 => Parameter::U32(reader.read_u32(payload_offset)?),
            Type::Vec2 => {
                Parameter::Vec2(Vector2f {
                    x: f32::from_bits(reader.read_u32(payload_offset)?),
                    y: f32::from_bits(reader.read_u32(at(4)?)?),
                })
            }
            Type::Vec3 => {
                Parameter::Vec3(Vector3f {
                    x: f32::from_bits(reader.read_u32(payload_offset)?),
                    y: f32::from_bits(reader.read_u32(at(4)?)?),
                    z: f32::from_bits(reader.read_u32(at(8)?)?),
                })
            }
            Type::Vec4 => {
                Parameter::Vec4(Vector4f {
                    x: f32::from_bits(reader.read_u32(payload_offset)?),
                    y: f32::from_bits(reader.read_u32(at(4)?)?),
                    z: f32::from_bits(reader.read_u32(at(8)?)?),
                    t: f32::from_bits(reader.read_u32(at(12)?)?),
                })
            }
            Type::Color => {
                Parameter::Color(Color {
                    r: f32::from_bits(reader.read_u32(payload_offset)?),
                    g: f32::from_bits(reader.read_u32(at(4)?)?),
                    b: f32::from_bits(reader.read_u32(at(8)?)?),
                    a: f32::from_bits(reader.read_u32(at(12)?)?),
                })
            }
            Type::Quat => {
                Parameter::Quat(Quat {
                    a: f32::from_bits(reader.read_u32(payload_offset)?),
                    b: f32::from_bits(reader.read_u32(at(4)?)?),
                    c: f32::from_bits(reader.read_u32(at(8)?)?),
                    d: f32::from_bits(reader.read_u32(at(12)?)?),
                })
            }
            Type::String32 => {
                let len = reader.read_cstr_len(payload_offset)?;
                Parameter::String32(Str::new(source.clone(), payload_offset, len))
            }
            Type::String64 => {
                let len = reader.read_cstr_len(payload_offset)?;
                Parameter::String64(Str::new(source.clone(), payload_offset, len))
            }
            Type::String256 => {
                let len = reader.read_cstr_len(payload_offset)?;
                Parameter::String256(Str::new(source.clone(), payload_offset, len))
            }
            Type::StringRef => {
                let len = reader.read_cstr_len(payload_offset)?;
                Parameter::StringRef(Str::new(source.clone(), payload_offset, len))
            }
            Type::Curve1 => {
                reader.slice(payload_offset, 0x80)?;
                Parameter::Curve1(Curves::new(source.clone(), payload_offset))
            }
            Type::Curve2 => {
                reader.slice(payload_offset, 2 * 0x80)?;
                Parameter::Curve2(Curves::new(source.clone(), payload_offset))
            }
            Type::Curve3 => {
                reader.slice(payload_offset, 3 * 0x80)?;
                Parameter::Curve3(Curves::new(source.clone(), payload_offset))
            }
            Type::Curve4 => {
                reader.slice(payload_offset, 4 * 0x80)?;
                Parameter::Curve4(Curves::new(source.clone(), payload_offset))
            }
            Type::BufferInt | Type::BufferF32 | Type::BufferU32 => {
                let count_offset = payload_offset
                    .checked_sub(4)
                    .ok_or_else(|| Error::InvalidData("buffer count prefix out of range"))?;
                let count = reader.read_u32(count_offset)? as usize;
                let byte_len = count
                    .checked_mul(4)
                    .ok_or_else(|| Error::InvalidData("buffer byte length overflow"))?;
                reader.slice(payload_offset, byte_len)?;
                match type_ {
                    Type::BufferInt => {
                        Parameter::BufferInt(Buffer::new(source.clone(), payload_offset, count))
                    }
                    Type::BufferF32 => {
                        Parameter::BufferF32(Buffer::new(source.clone(), payload_offset, count))
                    }
                    Type::BufferU32 => {
                        Parameter::BufferU32(Buffer::new(source.clone(), payload_offset, count))
                    }
                    _ => unreachable!(),
                }
            }
            Type::BufferBinary => {
                let count_offset = payload_offset
                    .checked_sub(4)
                    .ok_or_else(|| Error::InvalidData("buffer count prefix out of range"))?;
                let count = reader.read_u32(count_offset)? as usize;
                reader.slice(payload_offset, count)?;
                Parameter::BufferBinary(Bytes::new(source.clone(), payload_offset, count))
            }
        };
        Ok((name, value))
    }
}

// ---------------------------------------------------------------------------
// Context: eager validation state threaded through construction
// ---------------------------------------------------------------------------

/// Eager validation state: remaining nesting depth and total work budget.
struct Context<'a> {
    reader: Reader<'a>,
    depth:  usize,
    work:   usize,
}

// ---------------------------------------------------------------------------
// Parameter object
// ---------------------------------------------------------------------------

/// A borrowed parameter object: a dictionary of parameters, validated eagerly.
#[derive(Debug, Clone)]
pub struct ParameterObject<'a> {
    source: Source<'a>,
    reader: Reader<'a>,
    params_offset: usize,
    param_count: usize,
}

impl<'a> ParameterObject<'a> {
    fn new(
        source: Source<'a>,
        reader: Reader<'a>,
        params_offset: usize,
        param_count: usize,
    ) -> Self {
        Self {
            source,
            reader,
            params_offset,
            param_count,
        }
    }

    /// Get the number of parameters.
    pub fn len(&self) -> usize {
        self.param_count
    }

    /// Returns true if the object has no parameters.
    pub fn is_empty(&self) -> bool {
        self.param_count == 0
    }

    /// Get a parameter by name or hash. On duplicate hashes the last entry
    /// in binary order wins, matching the owned `IndexMap`-based model.
    pub fn get<N: Into<Name>>(&self, name: N) -> Option<Parameter<'a>> {
        let query: Name = name.into();
        let mut last: Option<Parameter<'a>> = None;
        for i in 0..self.param_count {
            let prec = self.params_offset.checked_add(i.checked_mul(8)?)?;
            if let Ok((pname, param)) =
                Parameter::read_parameter(&self.reader, self.source.clone(), prec)
            {
                if pname == query {
                    last = Some(param);
                }
            }
        }
        last
    }

    /// Returns an iterator over the `(name, parameter)` pairs in binary order,
    /// exposing every entry including duplicates.
    pub fn iter(&self) -> ParameterIter<'a> {
        ParameterIter::new(
            self.source.clone(),
            self.reader.clone(),
            self.params_offset,
            self.param_count,
        )
    }

    /// Check the object record at `offset` and all of its parameters.
    fn from_record(ctx: &mut Context<'a>, offset: usize) -> Result<ParameterObject<'a>> {
        if ctx.work == 0 {
            return Err(Error::InvalidData("AAMP work budget exceeded"));
        }
        ctx.work -= 1;
        let _ = ctx.reader.read_u32(offset)?;
        let combined_offset = offset
            .checked_add(4)
            .ok_or_else(|| Error::InvalidData("object record offset overflow"))?;
        let combined = ctx.reader.read_u32(combined_offset)? as usize;
        let params_word_offset = combined & 0xFFFF;
        let param_count = combined >> 16;
        let params_offset = offset
            .checked_add(
                params_word_offset
                    .checked_mul(4)
                    .ok_or_else(|| Error::InvalidData("object params offset overflow"))?,
            )
            .ok_or_else(|| Error::InvalidData("object params offset overflow"))?;
        let params_end = params_offset
            .checked_add(
                param_count
                    .checked_mul(8)
                    .ok_or_else(|| Error::InvalidData("object params range overflow"))?,
            )
            .ok_or_else(|| Error::InvalidData("object params range overflow"))?;
        if params_end > ctx.reader.limit() {
            return Err(Error::InvalidOffset {
                offset: params_end,
                len: ctx.reader.limit(),
            });
        }
        let source = ctx.reader.source.clone();
        for i in 0..param_count {
            let prec = params_offset + 8 * i;
            Parameter::read_parameter(&ctx.reader, source.clone(), prec)?;
        }
        Ok(ParameterObject::new(
            source,
            ctx.reader.clone(),
            params_offset,
            param_count,
        ))
    }
}

/// Iterator over the parameters of a borrowed parameter object.
#[derive(Debug, Clone)]
pub struct ParameterIter<'a> {
    source: Source<'a>,
    reader: Reader<'a>,
    params_offset: usize,
    index: usize,
    count: usize,
}

impl<'a> ParameterIter<'a> {
    fn new(source: Source<'a>, reader: Reader<'a>, params_offset: usize, count: usize) -> Self {
        Self {
            source,
            reader,
            params_offset,
            index: 0,
            count,
        }
    }
}

impl<'a> Iterator for ParameterIter<'a> {
    type Item = (Name, Parameter<'a>);

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.count {
            return None;
        }
        let prec = self.params_offset.checked_add(self.index.checked_mul(8)?)?;
        let (name, param) =
            Parameter::read_parameter(&self.reader, self.source.clone(), prec).ok()?;
        self.index += 1;
        Some((name, param))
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

impl<'a> DoubleEndedIterator for ParameterIter<'a> {
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.index >= self.count {
            return None;
        }
        self.count -= 1;
        let prec = self.params_offset.checked_add(self.count.checked_mul(8)?)?;
        Parameter::read_parameter(&self.reader, self.source.clone(), prec).ok()
    }
}

impl<'a> ExactSizeIterator for ParameterIter<'a> {}

// ---------------------------------------------------------------------------
// Parameter list maps
// ---------------------------------------------------------------------------

/// Borrowed map of child parameter lists, in binary order.
#[derive(Debug, Clone)]
pub struct ParameterListMap<'a> {
    source: Source<'a>,
    reader: Reader<'a>,
    offset: usize,
    count:  usize,
}

impl<'a> ParameterListMap<'a> {
    fn new(source: Source<'a>, reader: Reader<'a>, offset: usize, count: usize) -> Self {
        Self {
            source,
            reader,
            offset,
            count,
        }
    }

    /// Get the number of lists.
    pub fn len(&self) -> usize {
        self.count
    }

    /// Returns true if there are no lists.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Get a child list by name or hash. On duplicate hashes the last entry
    /// in binary order wins.
    pub fn get<N: Into<Name>>(&self, name: N) -> Option<ParameterList<'a>> {
        let query: Name = name.into();
        let mut last: Option<ParameterList<'a>> = None;
        for i in 0..self.count {
            let record = self.offset.checked_add(i.checked_mul(12)?)?;
            let lname = Name(self.reader.read_u32(record).ok()?);
            if lname == query {
                last = Some(list_view_at(&self.reader, self.source.clone(), record)?);
            }
        }
        last
    }

    /// Returns an iterator over the `(name, list)` pairs in binary order,
    /// exposing every entry including duplicates.
    pub fn iter(&self) -> ListMapIter<'a> {
        ListMapIter::new(
            self.source.clone(),
            self.reader.clone(),
            self.offset,
            self.count,
        )
    }
}

/// Iterator over the entries of a borrowed child-list map.
#[derive(Debug, Clone)]
pub struct ListMapIter<'a> {
    source: Source<'a>,
    reader: Reader<'a>,
    offset: usize,
    index:  usize,
    count:  usize,
}

impl<'a> ListMapIter<'a> {
    fn new(source: Source<'a>, reader: Reader<'a>, offset: usize, count: usize) -> Self {
        Self {
            source,
            reader,
            offset,
            index: 0,
            count,
        }
    }
}

impl<'a> Iterator for ListMapIter<'a> {
    type Item = (Name, ParameterList<'a>);

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.count {
            return None;
        }
        let record = self.offset.checked_add(self.index.checked_mul(12)?)?;
        let name = Name(self.reader.read_u32(record).ok()?);
        let list = list_view_at(&self.reader, self.source.clone(), record)?;
        self.index += 1;
        Some((name, list))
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

impl<'a> DoubleEndedIterator for ListMapIter<'a> {
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.index >= self.count {
            return None;
        }
        self.count -= 1;
        let record = self.offset.checked_add(self.count.checked_mul(12)?)?;
        let name = Name(self.reader.read_u32(record).ok()?);
        let list = list_view_at(&self.reader, self.source.clone(), record)?;
        Some((name, list))
    }
}

impl<'a> ExactSizeIterator for ListMapIter<'a> {}

/// Borrowed map of child parameter objects, in binary order.
#[derive(Debug, Clone)]
pub struct ParameterObjectMap<'a> {
    source: Source<'a>,
    reader: Reader<'a>,
    offset: usize,
    count:  usize,
}

impl<'a> ParameterObjectMap<'a> {
    fn new(source: Source<'a>, reader: Reader<'a>, offset: usize, count: usize) -> Self {
        Self {
            source,
            reader,
            offset,
            count,
        }
    }

    /// Get the number of objects.
    pub fn len(&self) -> usize {
        self.count
    }

    /// Returns true if there are no objects.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Get a child object by name or hash. On duplicate hashes the last
    /// entry in binary order wins.
    pub fn get<N: Into<Name>>(&self, name: N) -> Option<ParameterObject<'a>> {
        let query: Name = name.into();
        let mut last: Option<ParameterObject<'a>> = None;
        for i in 0..self.count {
            let record = self.offset.checked_add(i.checked_mul(8)?)?;
            let oname = Name(self.reader.read_u32(record).ok()?);
            if oname == query {
                last = Some(object_view_at(&self.reader, self.source.clone(), record)?);
            }
        }
        last
    }

    /// Returns an iterator over the `(name, object)` pairs in binary order,
    /// exposing every entry including duplicates.
    pub fn iter(&self) -> ObjectMapIter<'a> {
        ObjectMapIter::new(
            self.source.clone(),
            self.reader.clone(),
            self.offset,
            self.count,
        )
    }
}

/// Iterator over the entries of a borrowed child-object map.
#[derive(Debug, Clone)]
pub struct ObjectMapIter<'a> {
    source: Source<'a>,
    reader: Reader<'a>,
    offset: usize,
    index:  usize,
    count:  usize,
}

impl<'a> ObjectMapIter<'a> {
    fn new(source: Source<'a>, reader: Reader<'a>, offset: usize, count: usize) -> Self {
        Self {
            source,
            reader,
            offset,
            index: 0,
            count,
        }
    }
}

impl<'a> Iterator for ObjectMapIter<'a> {
    type Item = (Name, ParameterObject<'a>);

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.count {
            return None;
        }
        let record = self.offset.checked_add(self.index.checked_mul(8)?)?;
        let name = Name(self.reader.read_u32(record).ok()?);
        let object = object_view_at(&self.reader, self.source.clone(), record)?;
        self.index += 1;
        Some((name, object))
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

impl<'a> DoubleEndedIterator for ObjectMapIter<'a> {
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.index >= self.count {
            return None;
        }
        self.count -= 1;
        let record = self.offset.checked_add(self.count.checked_mul(8)?)?;
        let name = Name(self.reader.read_u32(record).ok()?);
        let object = object_view_at(&self.reader, self.source.clone(), record)?;
        Some((name, object))
    }
}

impl<'a> ExactSizeIterator for ObjectMapIter<'a> {}

// ---------------------------------------------------------------------------
// Parameter list
// ---------------------------------------------------------------------------

/// A borrowed parameter list: a dictionary of child objects and child lists,
/// validated eagerly.
#[derive(Debug, Clone)]
pub struct ParameterList<'a> {
    source: Source<'a>,
    reader: Reader<'a>,
    lists_offset: usize,
    list_count: usize,
    objects_offset: usize,
    object_count: usize,
}

impl<'a> ParameterList<'a> {
    fn new(
        source: Source<'a>,
        reader: Reader<'a>,
        lists_offset: usize,
        list_count: usize,
        objects_offset: usize,
        object_count: usize,
    ) -> Self {
        Self {
            source,
            reader,
            lists_offset,
            list_count,
            objects_offset,
            object_count,
        }
    }

    /// Get the number of child lists.
    pub fn lists_len(&self) -> usize {
        self.list_count
    }

    /// Returns true if there are no child lists.
    pub fn lists_is_empty(&self) -> bool {
        self.list_count == 0
    }

    /// Get the number of child objects.
    pub fn objects_len(&self) -> usize {
        self.object_count
    }

    /// Returns true if there are no child objects.
    pub fn objects_is_empty(&self) -> bool {
        self.object_count == 0
    }

    /// Get a child list by name or hash. On duplicate hashes the last entry
    /// in binary order wins.
    pub fn get_list<N: Into<Name>>(&self, name: N) -> Option<ParameterList<'a>> {
        let query: Name = name.into();
        let mut last: Option<ParameterList<'a>> = None;
        for i in 0..self.list_count {
            let record = self.lists_offset.checked_add(i.checked_mul(12)?)?;
            let lname = Name(self.reader.read_u32(record).ok()?);
            if lname == query {
                last = Some(list_view_at(&self.reader, self.source.clone(), record)?);
            }
        }
        last
    }

    /// Get a child object by name or hash. On duplicate hashes the last
    /// entry in binary order wins.
    pub fn get_object<N: Into<Name>>(&self, name: N) -> Option<ParameterObject<'a>> {
        let query: Name = name.into();
        let mut last: Option<ParameterObject<'a>> = None;
        for i in 0..self.object_count {
            let record = self.objects_offset.checked_add(i.checked_mul(8)?)?;
            let oname = Name(self.reader.read_u32(record).ok()?);
            if oname == query {
                last = Some(object_view_at(&self.reader, self.source.clone(), record)?);
            }
        }
        last
    }

    /// Get the map of child parameter lists.
    pub fn lists(&self) -> ParameterListMap<'a> {
        ParameterListMap::new(
            self.source.clone(),
            self.reader.clone(),
            self.lists_offset,
            self.list_count,
        )
    }

    /// Get the map of child parameter objects.
    pub fn objects(&self) -> ParameterObjectMap<'a> {
        ParameterObjectMap::new(
            self.source.clone(),
            self.reader.clone(),
            self.objects_offset,
            self.object_count,
        )
    }

    /// Check the list record at `offset` and its complete reachable graph of
    /// child lists, objects and parameters.
    fn from_record(ctx: &mut Context<'a>, offset: usize) -> Result<ParameterList<'a>> {
        if ctx.depth == 0 {
            return Err(Error::InvalidData("AAMP parameter list nesting too deep"));
        }
        if ctx.work == 0 {
            return Err(Error::InvalidData("AAMP work budget exceeded"));
        }
        ctx.work -= 1;
        let _name = Name(ctx.reader.read_u32(offset)?);
        let _ = _name;
        let lists_offset = offset
            .checked_add(4)
            .ok_or_else(|| Error::InvalidData("list record offset overflow"))?;
        let objects_offset = offset
            .checked_add(8)
            .ok_or_else(|| Error::InvalidData("list record offset overflow"))?;
        let lists_combined = ctx.reader.read_u32(lists_offset)? as usize;
        let objects_combined = ctx.reader.read_u32(objects_offset)? as usize;
        let lists_word_offset = lists_combined & 0xFFFF;
        let list_count = lists_combined >> 16;
        let objects_word_offset = objects_combined & 0xFFFF;
        let object_count = objects_combined >> 16;
        let lists_table = offset
            .checked_add(
                lists_word_offset
                    .checked_mul(4)
                    .ok_or_else(|| Error::InvalidData("list lists offset overflow"))?,
            )
            .ok_or_else(|| Error::InvalidData("list lists offset overflow"))?;
        let lists_end = lists_table
            .checked_add(
                list_count
                    .checked_mul(12)
                    .ok_or_else(|| Error::InvalidData("list lists range overflow"))?,
            )
            .ok_or_else(|| Error::InvalidData("list lists range overflow"))?;
        if lists_end > ctx.reader.limit() {
            return Err(Error::InvalidOffset {
                offset: lists_end,
                len: ctx.reader.limit(),
            });
        }
        let objects_table = offset
            .checked_add(
                objects_word_offset
                    .checked_mul(4)
                    .ok_or_else(|| Error::InvalidData("list objects offset overflow"))?,
            )
            .ok_or_else(|| Error::InvalidData("list objects offset overflow"))?;
        let objects_end = objects_table
            .checked_add(
                object_count
                    .checked_mul(8)
                    .ok_or_else(|| Error::InvalidData("list objects range overflow"))?,
            )
            .ok_or_else(|| Error::InvalidData("list objects range overflow"))?;
        if objects_end > ctx.reader.limit() {
            return Err(Error::InvalidOffset {
                offset: objects_end,
                len: ctx.reader.limit(),
            });
        }
        let source = ctx.reader.source.clone();
        let child_depth = ctx.depth - 1;
        for i in 0..list_count {
            let record = lists_table
                .checked_add(
                    i.checked_mul(12)
                        .ok_or_else(|| Error::InvalidData("list lists range overflow"))?,
                )
                .ok_or_else(|| Error::InvalidData("list lists range overflow"))?;
            let saved_depth = ctx.depth;
            ctx.depth = child_depth;
            ParameterList::from_record(ctx, record)?;
            ctx.depth = saved_depth;
        }
        for i in 0..object_count {
            let record = objects_table
                .checked_add(
                    i.checked_mul(8)
                        .ok_or_else(|| Error::InvalidData("list objects range overflow"))?,
                )
                .ok_or_else(|| Error::InvalidData("list objects range overflow"))?;
            ParameterObject::from_record(ctx, record)?;
        }
        Ok(ParameterList::new(
            source,
            ctx.reader.clone(),
            lists_table,
            list_count,
            objects_table,
            object_count,
        ))
    }
}

// ---------------------------------------------------------------------------
// Parameter listing trait
// ---------------------------------------------------------------------------

/// Trait abstracting over [`ParameterIO`] and [`ParameterList`]: both expose
/// child lists and objects.
pub trait ParameterListing<'a> {
    /// Returns a map of child parameter lists.
    fn lists(&self) -> ParameterListMap<'a>;
    /// Returns a map of child parameter objects.
    fn objects(&self) -> ParameterObjectMap<'a>;
    /// Get a child list by name or hash.
    fn list<N: Into<Name>>(&self, name: N) -> Option<ParameterList<'a>> {
        self.lists().get(name)
    }
    /// Get a child object by name or hash.
    fn object<N: Into<Name>>(&self, name: N) -> Option<ParameterObject<'a>> {
        self.objects().get(name)
    }
}

impl<'a> ParameterListing<'a> for ParameterList<'a> {
    fn lists(&self) -> ParameterListMap<'a> {
        self.lists()
    }

    fn objects(&self) -> ParameterObjectMap<'a> {
        self.objects()
    }
}

impl<'a> ParameterListing<'a> for ParameterIO<'a> {
    fn lists(&self) -> ParameterListMap<'a> {
        self.param_root.lists()
    }

    fn objects(&self) -> ParameterObjectMap<'a> {
        self.param_root.objects()
    }
}

// ---------------------------------------------------------------------------
// Parameter IO (root)
// ---------------------------------------------------------------------------

/// The root of a borrowed AAMP parameter archive.
///
/// `version` is the `pio_version` from the header and `data_type` is the
/// NUL-terminated type string stored at offset 0x30. `param_root` is the root
/// list, whose name hash must be `"param_root"`.
#[derive(Debug, Clone)]
pub struct ParameterIO<'a> {
    /// Data version (not the AAMP format version). Typically 0.
    pub version: u32,
    /// Data type identifier, e.g. "xml".
    pub data_type: Str<'a>,
    /// Root parameter list.
    pub param_root: ParameterList<'a>,
}

impl<'a> ParameterIO<'a> {
    /// Makes the [`Source`] for `data`, auto-decompressing Yaz0 input under
    /// `std` + `yaz0`.
    fn make_source(data: &'a [u8]) -> Result<Source<'a>> {
        #[cfg(all(feature = "std", feature = "yaz0"))]
        {
            if data.starts_with(b"Yaz0") {
                let decompressed = crate::yaz0::decompress(data)?;
                let len = decompressed.len();
                return Ok(Source::Owned {
                    data:  Rc::from(decompressed.into_boxed_slice()),
                    limit: len,
                });
            }
        }
        Ok(Source::Borrowed {
            data,
            limit: data.len(),
        })
    }

    /// Parses and eagerly validates an AAMP parameter archive.
    ///
    /// The input is borrowed directly. Uncompressed input is parsed without
    /// allocating. Under `std` + `yaz0`, Yaz0-compressed input is decompressed
    /// into a buffer owned by the returned value.
    pub fn from_binary(data: &'a [u8]) -> Result<ParameterIO<'a>> {
        let source = Self::make_source(data)?;
        let bytes = source.bytes();
        if bytes.len() < HEADER_LEN {
            return Err(Error::InsufficientData(0, bytes.len()));
        }
        if &bytes[0..4] != b"AAMP" {
            return Err(Error::BadMagic(
                [bytes[0], bytes[1], bytes[2], bytes[3]],
                "AAMP",
            ));
        }
        let reader = Reader::new(source.clone());
        let version = reader.read_u32(4)?;
        if version != 2 {
            return Err(Error::InvalidData(
                "Only version 2 parameter archives are supported",
            ));
        }
        let flags = reader.read_u32(8)?;
        if flags & 0x01 == 0 {
            return Err(Error::InvalidData(
                "Only little-endian parameter archives are supported",
            ));
        }
        if flags & 0x02 == 0 {
            return Err(Error::InvalidData(
                "Only UTF-8 parameter archives are supported",
            ));
        }
        let file_size = reader.read_u32(0x0c)? as usize;
        let limit = if file_size > bytes.len() {
            // Legacy final-alignment tolerance: some committed archives declare
            // a file_size that is the physical length rounded up to a 4-byte
            // boundary, with no trailing pad bytes actually written. Accept
            // only when the declared size exceeds the physical length by
            // 1..=3 (i.e. it is exactly align(len, 4)) and treat the physical
            // data as authoritative so no virtual bytes become readable.
            let aligned = bytes
                .len()
                .checked_add(3)
                .map(|n| n & !3)
                .unwrap_or(bytes.len());
            if file_size == aligned && (1..=3).contains(&(file_size - bytes.len())) {
                bytes.len()
            } else {
                return Err(Error::InsufficientData(file_size, bytes.len()));
            }
        } else {
            if file_size < HEADER_LEN {
                return Err(Error::InvalidData(
                    "file_size is smaller than the 0x30-byte header",
                ));
            }
            file_size
        };
        let pio_version = reader.read_u32(0x10)?;
        let pio_offset = reader.read_u32(0x14)? as usize;
        let source = source.with_limit(limit);
        let reader = Reader::new(source);
        let root_abs = 0x30_usize
            .checked_add(pio_offset)
            .ok_or_else(|| Error::InvalidData("pio offset overflow"))?;
        if root_abs >= limit {
            return Err(Error::InvalidOffset {
                offset: root_abs,
                len: limit,
            });
        }
        let data_type_len = reader.read_cstr_len(0x30)?;
        let data_type = Str::new(reader.source.clone(), 0x30, data_type_len);
        let root_name = Name(reader.read_u32(root_abs)?);
        if root_name != ROOT_KEY {
            return Err(Error::InvalidData(
                "No param root found in parameter archive",
            ));
        }
        let mut ctx = Context {
            reader,
            depth: MAX_DEPTH,
            work: MAX_WORK,
        };
        let param_root = ParameterList::from_record(&mut ctx, root_abs)?;
        Ok(ParameterIO {
            version: pio_version,
            data_type,
            param_root,
        })
    }
}

// ---------------------------------------------------------------------------
// Owned conversion (`to_owned`), `alloc` only
// ---------------------------------------------------------------------------

#[cfg(feature = "alloc")]
impl<'a> Parameter<'a> {
    /// Materialize this borrowed parameter into an owned [`crate::aamp::Parameter`].
    ///
    /// Every variant is materialized faithfully: scalars and vectors are
    /// copied, strings are decoded with their existing fixed-string truncation
    /// semantics, curves are boxed arrays in binary order, and numeric buffers
    /// are collected into `Vec`s via endian-decoding views.
    pub fn to_owned(&self) -> OwnedParameter {
        match self {
            Parameter::Bool(b) => OwnedParameter::Bool(*b),
            Parameter::F32(f) => OwnedParameter::F32(*f),
            Parameter::I32(i) => OwnedParameter::I32(*i),
            Parameter::U32(u) => OwnedParameter::U32(*u),
            Parameter::Vec2(v) => OwnedParameter::Vec2(*v),
            Parameter::Vec3(v) => OwnedParameter::Vec3(*v),
            Parameter::Vec4(v) => OwnedParameter::Vec4(*v),
            Parameter::Color(c) => OwnedParameter::Color(*c),
            Parameter::Quat(q) => OwnedParameter::Quat(*q),
            Parameter::String32(s) => {
                OwnedParameter::String32(
                    s.as_str()
                        .expect("eager validation guarantees valid UTF-8")
                        .into(),
                )
            }
            Parameter::String64(s) => {
                OwnedParameter::String64(Box::new(
                    s.as_str()
                        .expect("eager validation guarantees valid UTF-8")
                        .into(),
                ))
            }
            Parameter::String256(s) => {
                OwnedParameter::String256(Box::new(
                    s.as_str()
                        .expect("eager validation guarantees valid UTF-8")
                        .into(),
                ))
            }
            Parameter::StringRef(s) => {
                OwnedParameter::StringRef(
                    s.as_str()
                        .expect("eager validation guarantees valid UTF-8")
                        .to_owned()
                        .into(),
                )
            }
            Parameter::Curve1(c) => {
                OwnedParameter::Curve1(Box::new([c
                    .get(0)
                    .expect("eager validation guarantees readable curves")]))
            }
            Parameter::Curve2(c) => {
                OwnedParameter::Curve2(Box::new([
                    c.get(0)
                        .expect("eager validation guarantees readable curves"),
                    c.get(1)
                        .expect("eager validation guarantees readable curves"),
                ]))
            }
            Parameter::Curve3(c) => {
                OwnedParameter::Curve3(Box::new([
                    c.get(0)
                        .expect("eager validation guarantees readable curves"),
                    c.get(1)
                        .expect("eager validation guarantees readable curves"),
                    c.get(2)
                        .expect("eager validation guarantees readable curves"),
                ]))
            }
            Parameter::Curve4(c) => {
                OwnedParameter::Curve4(Box::new([
                    c.get(0)
                        .expect("eager validation guarantees readable curves"),
                    c.get(1)
                        .expect("eager validation guarantees readable curves"),
                    c.get(2)
                        .expect("eager validation guarantees readable curves"),
                    c.get(3)
                        .expect("eager validation guarantees readable curves"),
                ]))
            }
            Parameter::BufferInt(b) => OwnedParameter::BufferInt(b.to_owned()),
            Parameter::BufferF32(b) => OwnedParameter::BufferF32(b.to_owned()),
            Parameter::BufferU32(b) => OwnedParameter::BufferU32(b.to_owned()),
            Parameter::BufferBinary(b) => OwnedParameter::BufferBinary(b.to_owned()),
        }
    }
}

#[cfg(feature = "alloc")]
impl<'a, T: BufferElem> Buffer<'a, T> {
    /// Materialize this borrowed numeric buffer into an owned `Vec<T>`.
    pub fn to_owned(&self) -> Vec<T> {
        self.iter().collect()
    }
}

#[cfg(feature = "alloc")]
impl<'a> Bytes<'a> {
    /// Materialize this borrowed binary blob into an owned `Vec<u8>`.
    pub fn to_owned(&self) -> Vec<u8> {
        self.as_bytes()
            .expect("eager validation guarantees readable bytes")
            .to_vec()
    }
}

#[cfg(feature = "alloc")]
impl<'a, const N: usize> Curves<'a, N> {
    /// Materialize this borrowed curve array into an owned boxed array.
    pub fn to_owned(&self) -> Box<[Curve; N]> {
        Box::new(core::array::from_fn(|i| {
            self.get(i)
                .expect("eager validation guarantees readable curves")
        }))
    }
}

#[cfg(feature = "alloc")]
impl<'a> ParameterObject<'a> {
    /// Materialize this borrowed object into an owned [`crate::aamp::ParameterObject`],
    /// inserting entries in binary traversal order (last value wins on duplicate
    /// hashes, matching `IndexMap` semantics).
    pub fn to_owned(&self) -> OwnedParameterObject {
        let mut map = OwnedParameterObject::with_capacity(self.param_count);
        for (name, param) in self.iter() {
            map.insert(name, param.to_owned());
        }
        map
    }
}

#[cfg(feature = "alloc")]
impl<'a> ParameterList<'a> {
    /// Materialize this borrowed list into an owned [`crate::aamp::ParameterList`],
    /// preserving child list/object order and duplicate-insertion semantics.
    pub fn to_owned(&self) -> OwnedParameterList {
        let mut list = OwnedParameterList::with_capacities(self.object_count, self.list_count);
        for (name, child_list) in self.lists().iter() {
            list = list.with_list(name, child_list.to_owned());
        }
        for (name, object) in self.objects().iter() {
            list = list.with_object(name, object.to_owned());
        }
        list
    }
}

#[cfg(feature = "alloc")]
impl<'a> ParameterListMap<'a> {
    /// Materialize this borrowed list map into an owned [`crate::aamp::ParameterListMap`].
    pub fn to_owned(&self) -> OwnedParameterListMap {
        let mut map = OwnedParameterListMap::default();
        for (name, list) in self.iter() {
            map.insert(name, list.to_owned());
        }
        map
    }
}

#[cfg(feature = "alloc")]
impl<'a> ParameterObjectMap<'a> {
    /// Materialize this borrowed object map into an owned [`crate::aamp::ParameterObjectMap`].
    pub fn to_owned(&self) -> OwnedParameterObjectMap {
        let mut map = OwnedParameterObjectMap::default();
        for (name, object) in self.iter() {
            map.insert(name, object.to_owned());
        }
        map
    }
}

#[cfg(feature = "alloc")]
impl<'a> ParameterIO<'a> {
    /// Materialize this borrowed parameter IO into an owned [`crate::aamp::ParameterIO`].
    pub fn to_owned(&self) -> OwnedParameterIO {
        let mut owned = OwnedParameterIO::new();
        owned.version = self.version;
        owned.data_type = self
            .data_type
            .as_str()
            .expect("eager validation guarantees valid UTF-8")
            .to_owned()
            .into();
        owned.param_root = self.param_root.to_owned();
        owned
    }
}
