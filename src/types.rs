#![allow(clippy::derived_hash_with_manual_eq)]
//! Miscellaneous needful oead types.
//! use decorum::f32;

#[cfg(feature = "alloc")]
use alloc::string::String;

#[cfg(feature = "with-serde")]
use serde::{Deserialize, Serialize};

/// A string class with its own inline, fixed-size storage.
///
/// In sead, this is actually a derived class of `sead::BufferedSafeString`
/// which is in turn derived from `sead::SafeString`. Since the latter is
/// essentially a `{vptr, const char* cstr}` pair and the former is a
/// `std::string_view`, we will not bother implementing those base classes.
///
/// **Note:** Any string that is too long to be stored in a `FixedSafeString`
/// is truncated. Truncation always happens on a UTF-8 character boundary, and
/// the buffer always holds valid UTF-8, so [`as_str`](FixedSafeString::as_str)
/// can never return invalid UTF-8.
///
/// `data` and `len` are `pub(crate)` so that in-crate consumers can fill the
/// buffer directly; those writers must preserve the valid-UTF-8 invariant.
#[cfg_attr(
    feature = "with-serde",
    derive(Serialize, Deserialize),
    serde(from = "alloc::string::String", into = "alloc::string::String")
)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd)]
pub struct FixedSafeString<const N: usize> {
    pub(crate) data: [u8; N],
    pub(crate) len:  usize,
}

impl<const N: usize> Default for FixedSafeString<N> {
    fn default() -> Self {
        Self {
            data: [0; N],
            len:  0,
        }
    }
}

impl<const N: usize> core::fmt::Debug for FixedSafeString<N> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.as_ref().fmt(f)
    }
}

impl<const N: usize> FixedSafeString<N> {
    /// Extracts a string slice from the owned string.
    ///
    /// The buffer always holds valid UTF-8 (see the type-level docs), so this
    /// never returns an invalid `&str`.
    pub fn as_str(&self) -> &str {
        self.as_ref()
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    pub fn push_str(&mut self, s: &str) {
        let available = N.saturating_sub(self.len);
        let copy_len = utf8_boundary_len(s, available);
        if copy_len > 0 {
            self.data[self.len..self.len + copy_len].copy_from_slice(&s.as_bytes()[..copy_len]);
            self.len += copy_len;
        }
    }

    pub fn insert_str(&mut self, index: usize, s: &str) {
        let cur = self.as_str();
        // Out-of-range insert positions are a no-op, matching the previous
        // behavior. An in-range position that is not a UTF-8 character
        // boundary is shifted back to the nearest boundary so the
        // valid-UTF-8 invariant holds.
        if index > cur.len() {
            return;
        }
        let index = (0..=index)
            .rev()
            .find(|&i| cur.is_char_boundary(i))
            .unwrap_or(0);

        let available = N.saturating_sub(cur.len());
        let insert_len = utf8_boundary_len(s, available);
        if insert_len == 0 {
            return;
        }

        // Rebuild the buffer as head + inserted bytes + tail, truncated to N.
        // The tail is cut at a UTF-8 character boundary so truncation can
        // never split a multibyte code point.
        let mut data = [0; N];
        let head = &cur.as_bytes()[..index];
        let insert_bytes = &s.as_bytes()[..insert_len];
        let mut pos = 0;
        data[pos..pos + head.len()].copy_from_slice(head);
        pos += head.len();
        data[pos..pos + insert_bytes.len()].copy_from_slice(insert_bytes);
        pos += insert_bytes.len();
        let tail = &cur[index..];
        let tail_len = utf8_boundary_len(tail, N - pos);
        data[pos..pos + tail_len].copy_from_slice(tail.as_bytes());
        pos += tail_len;

        self.data = data;
        self.len = pos;
    }
}

impl<const N: usize> core::ops::Deref for FixedSafeString<N> {
    type Target = str;

    fn deref(&self) -> &str {
        self.as_ref()
    }
}

impl<const N: usize> core::ops::DerefMut for FixedSafeString<N> {
    fn deref_mut(&mut self) -> &mut str {
        self.as_mut()
    }
}

impl<const N: usize> AsRef<str> for FixedSafeString<N> {
    fn as_ref(&self) -> &str {
        // Invariant: `data[..len]` is always valid UTF-8 (see the type-level
        // docs), so this never yields an invalid `&str`.
        core::str::from_utf8(&self.data[..self.len])
            .expect("FixedSafeString invariant violated: data is not valid UTF-8")
    }
}

impl<const N: usize> AsMut<str> for FixedSafeString<N> {
    fn as_mut(&mut self) -> &mut str {
        // Callers must preserve the valid-UTF-8 invariant; writing invalid
        // UTF-8 through this slice breaks `as_ref`.
        unsafe { core::str::from_utf8_unchecked_mut(&mut self.data[..self.len]) }
    }
}

impl<const N: usize> From<&str> for FixedSafeString<N> {
    fn from(s: &str) -> Self {
        let len = utf8_boundary_len(s, N);
        let mut data = [0; N];
        data[..len].copy_from_slice(&s.as_bytes()[..len]);
        Self { data, len }
    }
}

#[cfg(feature = "alloc")]
impl<const N: usize> From<String> for FixedSafeString<N> {
    fn from(s: String) -> Self {
        s.as_str().into()
    }
}

#[cfg(feature = "alloc")]
impl<const N: usize> From<FixedSafeString<N>> for String {
    fn from(s: FixedSafeString<N>) -> Self {
        String::from(s.as_ref())
    }
}

impl<const N: usize> core::borrow::Borrow<str> for FixedSafeString<N> {
    fn borrow(&self) -> &str {
        self.as_ref()
    }
}

#[cfg(all(feature = "alloc", feature = "smartstring"))]
impl<const N: usize> From<smartstring::alias::String> for FixedSafeString<N> {
    fn from(s: smartstring::alias::String) -> Self {
        s.as_str().into()
    }
}

#[cfg(all(feature = "alloc", feature = "smartstring"))]
impl<const N: usize> From<FixedSafeString<N>> for smartstring::alias::String {
    fn from(s: FixedSafeString<N>) -> Self {
        s.as_ref().into()
    }
}

impl<const N: usize> core::fmt::Display for FixedSafeString<N> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.as_ref().fmt(f)
    }
}

#[cfg(feature = "binrw")]
impl<const N: usize> binrw::BinRead for FixedSafeString<N> {
    type Args<'a> = ();

    fn read_options<R: binrw::io::Read + binrw::io::Seek>(
        reader: &mut R,
        _: binrw::Endian,
        _: Self::Args<'_>,
    ) -> binrw::BinResult<Self> {
        let mut data = [0; N];
        let mut c = u8::read(reader)?;
        let mut len = 0;
        while c != 0 && len < N {
            data[len] = c;
            len += 1;
            c = u8::read(reader)?;
        }
        let bytes = &data[..len];
        // Preserve the valid-UTF-8 invariant: keep only a whole-code-point
        // prefix, and drop the value entirely on non-UTF-8 input.
        let text_len = core::str::from_utf8(bytes)
            .map(|s| utf8_boundary_len(s, N))
            .unwrap_or(0);
        let mut out = [0; N];
        out[..text_len].copy_from_slice(&bytes[..text_len]);
        Ok(Self {
            data: out,
            len:  text_len,
        })
    }
}

/// Get the number of leading bytes of `s` (at most `max`) that end on a
/// UTF-8 character boundary, so truncation never splits a multi-byte code
/// point. Always returns at least `0` and at most `s.len()`.
fn utf8_boundary_len(s: &str, max: usize) -> usize {
    let mut len = max.min(s.len());
    while len > 0 && !s.is_char_boundary(len) {
        len -= 1;
    }
    len
}

/// 2D vector.
#[cfg_attr(feature = "with-serde", derive(Serialize, Deserialize))]
#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "binrw", binrw::binrw)]
pub struct Vector2f {
    pub x: f32,
    pub y: f32,
}

#[cfg(feature = "almost")]
impl PartialEq for Vector2f {
    fn eq(&self, other: &Self) -> bool {
        almost::equal(self.x, other.x) && almost::equal(self.y, other.y)
    }
}

impl core::hash::Hash for Vector2f {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        (self.x.to_bits()).hash(state);
        (self.y.to_bits()).hash(state);
    }
}

/// 3D vector.
#[cfg_attr(feature = "with-serde", derive(Serialize, Deserialize))]
#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "binrw", binrw::binrw)]
pub struct Vector3f {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

#[cfg(feature = "almost")]
impl PartialEq for Vector3f {
    fn eq(&self, other: &Self) -> bool {
        almost::equal(self.x, other.x)
            && almost::equal(self.y, other.y)
            && almost::equal(self.z, other.z)
    }
}

impl core::hash::Hash for Vector3f {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        b"f".hash(state);
        (self.x.to_bits()).hash(state);
        b"f".hash(state);
        (self.y.to_bits()).hash(state);
        b"f".hash(state);
        (self.z.to_bits()).hash(state);
    }
}

/// 4D vector.
#[cfg_attr(feature = "with-serde", derive(Serialize, Deserialize))]
#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "binrw", binrw::binrw)]
pub struct Vector4f {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub t: f32,
}

#[cfg(feature = "almost")]
impl PartialEq for Vector4f {
    fn eq(&self, other: &Self) -> bool {
        almost::equal(self.x, other.x)
            && almost::equal(self.y, other.y)
            && almost::equal(self.z, other.z)
            && almost::equal(self.t, other.t)
    }
}

impl core::hash::Hash for Vector4f {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        b"f".hash(state);
        (self.x.to_bits()).hash(state);
        b"f".hash(state);
        (self.y.to_bits()).hash(state);
        b"f".hash(state);
        (self.z.to_bits()).hash(state);
        b"f".hash(state);
        (self.t.to_bits()).hash(state);
    }
}

/// Quaternion.
#[cfg_attr(feature = "with-serde", derive(Serialize, Deserialize))]
#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "binrw", binrw::binrw)]
pub struct Quat {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
}

#[cfg(feature = "almost")]
impl PartialEq for Quat {
    fn eq(&self, other: &Self) -> bool {
        almost::equal(self.a, other.a)
            && almost::equal(self.b, other.b)
            && almost::equal(self.c, other.c)
            && almost::equal(self.d, other.d)
    }
}

impl core::hash::Hash for Quat {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        b"f".hash(state);
        (self.a.to_bits()).hash(state);
        b"f".hash(state);
        (self.b.to_bits()).hash(state);
        b"f".hash(state);
        (self.c.to_bits()).hash(state);
        b"f".hash(state);
        (self.d.to_bits()).hash(state);
    }
}

/// RGBA color (Red/Green/Blue/Alpha).
#[cfg_attr(feature = "with-serde", derive(Serialize, Deserialize))]
#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "binrw", binrw::binrw)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

#[cfg(feature = "almost")]
impl PartialEq for Color {
    fn eq(&self, other: &Self) -> bool {
        almost::equal(self.r, other.r)
            && almost::equal(self.g, other.g)
            && almost::equal(self.b, other.b)
            && almost::equal(self.a, other.a)
    }
}

impl core::hash::Hash for Color {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        b"f".hash(state);
        (self.r.to_bits()).hash(state);
        b"f".hash(state);
        (self.g.to_bits()).hash(state);
        b"f".hash(state);
        (self.b.to_bits()).hash(state);
        b"f".hash(state);
        (self.a.to_bits()).hash(state);
    }
}

/// Curve (`sead::hostio::curve*`)
#[cfg_attr(feature = "with-serde", derive(Serialize, Deserialize))]
#[derive(Debug, Default, Clone, Copy)]
#[repr(C)]
#[cfg_attr(feature = "binrw", binrw::binrw)]
pub struct Curve {
    pub a: u32,
    pub b: u32,
    pub floats: [f32; 30],
}

#[cfg(feature = "almost")]
impl PartialEq for Curve {
    fn eq(&self, other: &Self) -> bool {
        self.a == other.a
            && self.b == other.b
            && self
                .floats
                .iter()
                .zip(other.floats.iter())
                .all(|(a, b)| almost::equal(*a, *b))
    }
}

impl core::hash::Hash for Curve {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.a.hash(state);
        self.b.hash(state);
        for f in &self.floats {
            b"f".hash(state);
            (f.to_bits()).hash(state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curve_has_c_layout() {
        assert_eq!(core::mem::size_of::<Curve>(), 128);
        assert_eq!(core::mem::align_of::<Curve>(), 4);
        assert_eq!(core::mem::offset_of!(Curve, a), 0);
        assert_eq!(core::mem::offset_of!(Curve, b), 4);
        assert_eq!(core::mem::offset_of!(Curve, floats), 8);
    }

    #[test]
    fn fixed_safe_string_from_full_str() {
        let s: FixedSafeString<5> = "hello".into();
        assert_eq!(s.as_str(), "hello");
        assert_eq!(s.len, 5);
    }

    #[test]
    fn fixed_safe_string_truncates_at_char_boundary() {
        // "héllo" is 6 bytes; N=4 must truncate on a UTF-8 character boundary.
        let s: FixedSafeString<4> = "héllo".into();
        assert_eq!(s.as_str(), "hél");
        assert_eq!(s.len, 4);
        // The result is always valid UTF-8.
        assert!(s.as_str().chars().all(|c| c.len_utf8() > 0));
    }

    #[test]
    fn fixed_safe_string_push_str_respects_char_boundary() {
        // Only one byte left: a multi-byte code point must not be split.
        let mut s = FixedSafeString::<2>::from("h");
        s.push_str("éllo");
        assert_eq!(s.as_str(), "h");
        assert_eq!(s.len, 1);

        // Three bytes left: "é" (2 bytes) fits, the rest does not.
        let mut s = FixedSafeString::<4>::from("h");
        s.push_str("éllo");
        assert_eq!(s.as_str(), "hél");
        assert_eq!(s.len, 4);
    }

    #[test]
    fn fixed_safe_string_never_holds_invalid_utf8() {
        check_utf8_invariant::<1>();
        check_utf8_invariant::<2>();
        check_utf8_invariant::<3>();
        check_utf8_invariant::<4>();
        check_utf8_invariant::<5>();
        check_utf8_invariant::<6>();
        check_utf8_invariant::<7>();
        check_utf8_invariant::<8>();
        check_utf8_invariant::<9>();
        check_utf8_invariant::<10>();
        check_utf8_invariant::<11>();
    }

    fn check_utf8_invariant<const N: usize>() {
        let s: FixedSafeString<N> = "héllo wörld".into();
        // as_str must always yield valid UTF-8 (no invalid &str states).
        let _ =
            core::str::from_utf8(&s.data[..s.len]).expect("FixedSafeString holds invalid UTF-8");
    }

    #[test]
    fn fixed_safe_string_insert_str_respects_char_boundary() {
        let mut s = FixedSafeString::<10>::from("hillo");
        s.insert_str(1, "é"); // index 1 is a char boundary
        assert_eq!(s.as_str(), "héillo");
    }

    #[test]
    fn fixed_safe_string_insert_str_tail_respects_char_boundary() {
        // cur = "aé" (3 bytes). Insert "x" at index 1 (after 'a'): head "a"(1)
        // + insert "x"(1) uses 2 bytes, leaving room for the 2-byte tail "é".
        // The multibyte tail must be kept whole, never split.
        let mut s = FixedSafeString::<4>::from("aé");
        s.insert_str(1, "x");
        assert_eq!(s.as_str(), "axé");
        let _ =
            core::str::from_utf8(&s.data[..s.len]).expect("FixedSafeString holds invalid UTF-8");
    }

    #[test]
    fn fixed_safe_string_insert_str_out_of_range_is_noop() {
        let mut s = FixedSafeString::<8>::from("héllo");
        let before = s;
        s.insert_str(100, "x"); // index > len: must not modify
        assert_eq!(s.as_str(), before.as_str());
        assert_eq!(s.len, before.len);
        // In-range but not a char boundary: shift back to the nearest boundary.
        // "héllo": é spans bytes 1-2, so byte 2 is inside é and shifts to 1.
        let mut s = FixedSafeString::<10>::from("héllo");
        s.insert_str(2, "x");
        assert_eq!(s.as_str(), "hxéllo");
        let _ =
            core::str::from_utf8(&s.data[..s.len]).expect("FixedSafeString holds invalid UTF-8");
    }
}
