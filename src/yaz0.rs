//! Support for Yaz0 decompression and fast compression, based on the
//! `oead::yaz0` module.
//!
//! Without `alloc`, Yaz0 data is decompressed into caller storage and
//! compressed into a caller-provided output slice using caller-provided
//! [`CompressScratch`] workspace. `alloc` adds the allocating `decompress`,
//! `decompress_if`, `compress`, and `compress_with_options` wrappers. `std`
//! additionally provides the path-based `compress_if`.

#[cfg(feature = "alloc")]
use alloc::{borrow::Cow, vec::Vec};

use crate::{Error, Result};

const HEADER_LEN: usize = 0x10;
const WINDOW: usize = 0x1000;
const MIN_MATCH: usize = 3;
const MAX_MATCH: usize = 0xFF + 0x12;
// A three byte chunk expands to at most MAX_MATCH bytes.
const MAX_EXPANSION: usize = MAX_MATCH / 3;

/// Sizing constants for the caller-provided compression workspace.
///
/// The compressor keeps a hash-head table of [`COMPRESS_HEAD_LEN`] entries
/// and a previous-position ring of [`COMPRESS_PREV_LEN`] entries, for a
/// total of [`COMPRESS_SCRATCH_U32_LEN`] `u32` cells (144 KiB).
pub const COMPRESS_HEAD_LEN: usize = 1 << 15;
pub const COMPRESS_PREV_LEN: usize = 0x1000;
pub const COMPRESS_SCRATCH_U32_LEN: usize = COMPRESS_HEAD_LEN + COMPRESS_PREV_LEN; // 36,864

/// The header of Yaz0 compressed data.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub struct Header {
    /// Should be "Yaz0".
    pub magic: [u8; 4],
    /// The size of the uncompressed data.
    pub uncompressed_size: u32,
    /// [Newer files only] Required buffer alignment
    pub data_alignment: u32,
    #[doc(hidden)]
    reserved: [u8; 4],
}

/// Get the header of Yaz0 compressed data, if it exists.
///
/// Returns `None` if `data` is shorter than the 16-byte header. The magic
/// bytes are not validated here; callers that need validated access should
/// use [`decompressed_size`] or [`decompress_into`].
pub fn get_header(data: impl AsRef<[u8]>) -> Option<Header> {
    let bytes = data.as_ref().get(..HEADER_LEN)?;
    let magic = [bytes[0], bytes[1], bytes[2], bytes[3]];
    let uncompressed_size = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let data_alignment = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let reserved = [bytes[12], bytes[13], bytes[14], bytes[15]];
    Some(Header {
        magic,
        uncompressed_size,
        data_alignment,
        reserved,
    })
}

fn checked_header(data: &[u8]) -> Result<Header> {
    if data.len() < HEADER_LEN {
        return Err(Error::InsufficientData(data.len(), HEADER_LEN));
    }
    let header = get_header(data).ok_or(Error::InvalidData("Missing or corrupt Yaz0 header"))?;
    if &header.magic != b"Yaz0" {
        return Err(Error::BadMagic(header.magic, "Yaz0"));
    }
    if header.uncompressed_size as usize > (data.len() - HEADER_LEN).saturating_mul(MAX_EXPANSION) {
        return Err(Error::InvalidData(
            "Yaz0 size exceeds what the data can hold",
        ));
    }
    Ok(header)
}

/// Get the decompressed size in bytes promised by the Yaz0 header.
///
/// The header is validated first, so this errors on input that is too short,
/// has bad magic, or claims a size the remaining data cannot hold.
pub fn decompressed_size(data: impl AsRef<[u8]>) -> Result<usize> {
    let header = checked_header(data.as_ref())?;
    Ok(header.uncompressed_size as usize)
}

fn decode(src: &[u8], dst: &mut [u8]) -> Result<()> {
    const TRUNCATED: Error = Error::InvalidData("Yaz0 data ended early");
    const OUT_OF_BOUNDS: Error = Error::InvalidData("Copy is out of bounds");

    let data = &src[HEADER_LEN..];
    let end = dst.len();
    let mut input = 0;
    let mut out = 0;
    while out < end {
        let Some(&group) = data.get(input) else {
            return Err(TRUNCATED);
        };
        input += 1;
        // An all-literal group is a single eight byte copy, which is the
        // common case for incompressible data.
        if group == u8::MAX
            && out + 8 <= end
            && let Some(literals) = data.get(input..input + 8)
        {
            dst[out..out + 8].copy_from_slice(literals);
            input += 8;
            out += 8;
            continue;
        }
        let mut mask = 0x80;
        while mask != 0 && out < end {
            if group & mask != 0 {
                let Some(&literal) = data.get(input) else {
                    return Err(TRUNCATED);
                };
                input += 1;
                dst[out] = literal;
                out += 1;
            } else {
                let pair_bytes = data.get(input..input + 2).ok_or(TRUNCATED)?;
                input += 2;
                let pair = u16::from_be_bytes([pair_bytes[0], pair_bytes[1]]) as usize;
                let distance = (pair & 0x0FFF) + 1;
                let length = match pair >> 12 {
                    0 => {
                        let Some(&extra) = data.get(input) else {
                            return Err(TRUNCATED);
                        };
                        input += 1;
                        extra as usize + 0x12
                    }
                    n => n + 2,
                };
                let base = out.checked_sub(distance).ok_or(OUT_OF_BOUNDS)?;
                if out + length > end {
                    return Err(OUT_OF_BOUNDS);
                }
                match distance {
                    d if d >= length => dst.copy_within(base..base + length, out),
                    1 => {
                        let byte = dst[base];
                        dst[out..out + length].fill(byte);
                    }
                    // overlapping copies repeat the source
                    _ => (0..length).for_each(|i| dst[out + i] = dst[base + i]),
                }
                out += length;
            }
            mask >>= 1;
        }
    }
    Ok(())
}

/// Decompress Yaz0 data to vector.
#[cfg(feature = "alloc")]
pub fn decompress(data: impl AsRef<[u8]>) -> Result<Vec<u8>> {
    let data = data.as_ref();
    let header = checked_header(data)?;
    let mut out = alloc::vec![0; header.uncompressed_size as usize];
    decode(data, &mut out)?;
    Ok(out)
}

/// Decompress Yaz0 data into an existing buffer, returning the number of
/// bytes written.
pub fn decompress_into(data: impl AsRef<[u8]>, mut buffer: impl AsMut<[u8]>) -> Result<usize> {
    let data = data.as_ref();
    let header = checked_header(data)?;
    let size = header.uncompressed_size as usize;
    let buffer = buffer.as_mut();
    let capacity = buffer.len();
    let target = buffer
        .get_mut(..size)
        .ok_or(Error::InsufficientData(capacity, size))?;
    decode(data, target)?;
    Ok(size)
}

/// Decompress Yaz0 data into an existing buffer, returning the number of
/// bytes written.
///
/// # Safety
/// The caller must ensure that the provided slice is fully valid and complete
/// Yaz0 data, and that the destination buffer is large enough to hold the
/// decompressed data. **Do not use this function on untrusted data.**
pub unsafe fn decompress_unchecked(data: impl AsRef<[u8]>, mut buffer: impl AsMut<[u8]>) -> usize {
    let data = data.as_ref();
    let size = u32::from_be_bytes(data[0x4..0x8].try_into().expect("four-byte Yaz0 size")) as usize;
    let mut src = unsafe { data.as_ptr().add(HEADER_LEN) };
    let mut out = buffer.as_mut().as_mut_ptr();
    let end = unsafe { out.add(size) };
    let mut group = 0u8;
    let mut remaining = 0;
    while out < end {
        if remaining == 0 {
            group = unsafe { *src };
            src = unsafe { src.add(1) };
            remaining = 8;
        }
        if group & 0x80 != 0 {
            unsafe { *out = *src };
            out = unsafe { out.add(1) };
            src = unsafe { src.add(1) };
        } else {
            let pair = unsafe { u16::from_be_bytes([*src, *src.add(1)]) } as usize;
            src = unsafe { src.add(2) };
            let distance = (pair & 0x0FFF) + 1;
            let length = match pair >> 12 {
                0 => {
                    let extra = unsafe { *src as usize };
                    src = unsafe { src.add(1) };
                    extra + 0x12
                }
                n => n + 2,
            };
            let base = unsafe { out.sub(distance) };
            if distance >= length {
                unsafe { core::ptr::copy_nonoverlapping(base, out, length) };
            } else {
                for i in 0..length {
                    unsafe { *out.add(i) = *base.add(i) };
                }
            }
            out = unsafe { out.add(length) };
        }
        group <<= 1;
        remaining -= 1;
    }
    size
}

/// Conditionally decompress Yaz0 data to a vector. Returns a [`Cow`] which
/// contains the original data if the data is not Yaz0 compressed or
/// decompression fails, or containing the decompressed data otherwise.
#[cfg(feature = "alloc")]
#[inline]
pub fn decompress_if(data: &[u8]) -> Cow<'_, [u8]> {
    if !data.starts_with(b"Yaz0") {
        return Cow::Borrowed(data);
    }
    decompress(data).map_or(Cow::Borrowed(data), Cow::Owned)
}

/// Decompress Yaz0 input when present, borrowing uncompressed input and
/// preserving decompression errors.
///
/// Unlike [`decompress_if`], malformed Yaz0 input is an error rather than
/// borrowed data for the caller to interpret.
#[cfg(all(feature = "alloc", any(feature = "aamp", feature = "byml")))]
pub(crate) fn decompress_cow(data: &[u8]) -> Result<Cow<'_, [u8]>> {
    if data.starts_with(b"Yaz0") {
        decompress(data).map(Cow::Owned)
    } else {
        Ok(Cow::Borrowed(data))
    }
}

/// Yaz0 compression options.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct CompressOptions {
    /// Buffer alignment hint for decompression
    pub alignment: u8,
    /// Compression level (6 to 9; 6 is fastest and 9 is slowest)
    pub compression_level: u8,
}

impl Default for CompressOptions {
    fn default() -> Self {
        Self {
            alignment: 0,
            compression_level: 7,
        }
    }
}

#[derive(Debug, Copy, Clone)]
struct Effort {
    max_chain: u32,
    lazy_below: usize,
    good: usize,
}

impl From<u8> for Effort {
    fn from(level: u8) -> Self {
        let (max_chain, lazy_below, good) = match level.clamp(6, 9) {
            6 => (32, 0, 0),
            7 => (32, 32, 0),
            8 => (128, 32, 8),
            _ => (256, 64, 8),
        };
        Self {
            max_chain,
            lazy_below,
            good,
        }
    }
}

/// Compress data with default compression settings (no alignment, compression
/// level 7).
#[cfg(feature = "alloc")]
pub fn compress(data: impl AsRef<[u8]>) -> Vec<u8> {
    compress_with_options(data, CompressOptions::default())
}

/// Compress data with custom compression settings.
///
/// Automatically clamps the compression level to 6 to 9.
///
/// # Panics
/// If `data` is 4 GiB or larger.
#[cfg(feature = "alloc")]
pub fn compress_with_options(data: impl AsRef<[u8]>, options: CompressOptions) -> Vec<u8> {
    let data = data.as_ref();
    let _ = u32::try_from(data.len()).expect("Yaz0 cannot hold 4 GiB or more");
    let bound = compress_bound(data.len()).expect("Yaz0 output bound overflowed");
    let mut out = alloc::vec![0; bound];
    let mut scratch_storage = alloc::vec![0u32; COMPRESS_SCRATCH_U32_LEN];
    let scratch =
        CompressScratch::new(&mut scratch_storage).expect("scratch storage is sized correctly");
    let len = compress_into_with_options(data, &mut out, scratch, options)
        .expect("bound-sized output always suffices for Yaz0 compression");
    out.truncate(len);
    out
}

#[derive(Debug, Copy, Clone)]
struct Match {
    len:  usize,
    dist: usize,
}

/// The matcher borrows its hash-head table and previous-position ring from a
/// [`CompressScratch`] instead of owning them, so callers control (and reuse)
/// the 144 KiB workspace.
struct Matcher<'data, 'scratch> {
    data:   &'data [u8],
    effort: Effort,
    // positions are stored plus one so that zero means empty
    head:   &'scratch mut [u32],
    prev:   &'scratch mut [u32],
}

impl<'data, 'scratch> Matcher<'data, 'scratch> {
    const HASH_BITS: u32 = 15;

    fn new(data: &'data [u8], effort: Effort, scratch: &'scratch mut CompressScratch<'_>) -> Self {
        let head = &mut *scratch.head;
        let prev = &mut *scratch.prev;
        Self {
            data,
            effort,
            head,
            prev,
        }
    }

    #[inline(always)]
    fn hash(&self, i: usize) -> usize {
        let d = &self.data[i..i + MIN_MATCH];
        let v = u32::from(d[0]) | u32::from(d[1]) << 8 | u32::from(d[2]) << 16;
        (v.wrapping_mul(0x9E37_79B1) >> (32 - Self::HASH_BITS)) as usize
    }

    #[inline(always)]
    fn insert(&mut self, i: usize) {
        if i + MIN_MATCH <= self.data.len() {
            let h = self.hash(i);
            self.insert_hashed(i, h);
        }
    }

    #[inline(always)]
    fn insert_hashed(&mut self, i: usize, h: usize) {
        self.prev[i % WINDOW] = self.head[h];
        self.head[h] = i as u32 + 1;
    }

    #[inline(always)]
    fn common_len(&self, a: usize, b: usize, max: usize) -> usize {
        // The caller guarantees both windows are fully in bounds, so slice
        // each side once and let the loop bound drive the word reads.
        let left = &self.data[a..a + max];
        let right = &self.data[b..b + max];
        let mut l = 0;
        while l + 8 <= max {
            let diff = u64::from_le_bytes(left[l..l + 8].try_into().expect("eight-byte chunk"))
                ^ u64::from_le_bytes(right[l..l + 8].try_into().expect("eight-byte chunk"));
            if diff != 0 {
                return l + (diff.trailing_zeros() / 8) as usize;
            }
            l += 8;
        }
        while l < max && left[l] == right[l] {
            l += 1;
        }
        l
    }

    fn find(&self, i: usize, prev_len: usize, hash: usize) -> Option<Match> {
        if i + MIN_MATCH > self.data.len() {
            return None;
        }
        let max = MAX_MATCH.min(self.data.len() - i);
        let mut chain = self.effort.max_chain;
        if self.effort.good != 0 && prev_len >= self.effort.good {
            chain >>= 2;
        }
        let mut best = Match {
            len:  MIN_MATCH - 1,
            dist: 0,
        };
        let mut candidate = self.head[hash] as usize;
        for _ in 0..chain {
            let Some(c) = candidate.checked_sub(1) else {
                break;
            };
            let dist = i - c;
            if dist > WINDOW {
                break;
            }
            if self.data[c + best.len] == self.data[i + best.len] {
                let len = self.common_len(c, i, max);
                if len > best.len {
                    best = Match { len, dist };
                    if len == max {
                        break;
                    }
                }
            }
            let next = self.prev[c % WINDOW] as usize;
            // stale ring slot
            if next > c {
                break;
            }
            candidate = next;
        }
        (best.dist != 0).then_some(best)
    }
}

/// A checked slice writer: every write is bounds-checked against the
/// caller-provided output, and flag bytes are back-patched in place so an
/// undersized destination is an error rather than a panic.
struct ChunkWriter<'a> {
    buf: &'a mut [u8],
    pos: usize,
    flag_at: usize,
    flags: u8,
    free: u8,
}

impl<'a> ChunkWriter<'a> {
    fn new(buf: &'a mut [u8]) -> Self {
        Self {
            buf,
            pos: 0,
            flag_at: 0,
            flags: 0,
            free: 0,
        }
    }

    fn raw(&mut self, bytes: &[u8]) -> Result<()> {
        let n = bytes.len();
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| Error::InvalidData("Yaz0 output position overflowed"))?;
        let slot = self
            .buf
            .get_mut(self.pos..end)
            .ok_or(Error::InsufficientData(self.pos, end))?;
        slot.copy_from_slice(bytes);
        self.pos = end;
        Ok(())
    }

    /// Emits one chunk: when the current flag group is full, a fresh flag
    /// byte is written at `flag_at`; the payload is then written and the flag
    /// byte is back-patched in place.
    fn chunk(
        &mut self,
        literal: bool,
        write: impl FnOnce(&mut [u8]) -> Result<usize>,
    ) -> Result<()> {
        if self.free == 0 {
            self.flag_at = self.pos;
            let end = self
                .pos
                .checked_add(1)
                .ok_or_else(|| Error::InvalidData("Yaz0 output position overflowed"))?;
            let slot = self
                .buf
                .get_mut(self.flag_at..end)
                .ok_or(Error::InsufficientData(self.pos, end))?;
            slot[0] = 0;
            self.pos = end;
            (self.flags, self.free) = (0, 8);
        }
        self.free -= 1;
        self.flags |= u8::from(literal) << self.free;
        let written = write(&mut self.buf[self.pos..])?;
        let end = self
            .pos
            .checked_add(written)
            .ok_or_else(|| Error::InvalidData("Yaz0 output position overflowed"))?;
        self.pos = end;
        self.buf[self.flag_at] = self.flags;
        Ok(())
    }

    #[inline(always)]
    fn literal(&mut self, byte: u8) -> Result<()> {
        self.chunk(true, |out| {
            match out.get_mut(..1) {
                Some(slot) => {
                    slot[0] = byte;
                    Ok(1)
                }
                None => Err(Error::InsufficientData(0, 1)),
            }
        })
    }

    #[inline(always)]
    fn back_ref(&mut self, len: usize, dist: usize) -> Result<()> {
        let d = dist - 1;
        self.chunk(false, |out| {
            if len < 0x12 {
                match out.get_mut(..2) {
                    Some(slot) => {
                        slot[0] = ((len - 2) << 4 | d >> 8) as u8;
                        slot[1] = d as u8;
                        Ok(2)
                    }
                    None => Err(Error::InsufficientData(0, 2)),
                }
            } else {
                match out.get_mut(..3) {
                    Some(slot) => {
                        slot[0] = (d >> 8) as u8;
                        slot[1] = d as u8;
                        slot[2] = (len - 0x12) as u8;
                        Ok(3)
                    }
                    None => Err(Error::InsufficientData(0, 3)),
                }
            }
        })
    }

    fn finish(&mut self) -> Result<usize> {
        Ok(self.pos)
    }
}

/// Caller-provided compression workspace.
///
/// `CompressScratch::new` splits the storage into the typed head and prev
/// slices, which avoids misalignment, and rejects storage shorter than
/// [`COMPRESS_SCRATCH_U32_LEN`] cells. Each compression call initializes all
/// of the scratch, so reusing one `CompressScratch` is deterministic.
pub struct CompressScratch<'a> {
    head: &'a mut [u32],
    prev: &'a mut [u32],
}

impl<'a> CompressScratch<'a> {
    /// Splits `storage` into the typed head (`[u32; COMPRESS_HEAD_LEN]`) and
    /// prev (`[u32; COMPRESS_PREV_LEN]`) slices.
    ///
    /// Returns [`Error::InsufficientData`] if `storage` is shorter than
    /// [`COMPRESS_SCRATCH_U32_LEN`] cells; any trailing cells beyond the two
    /// slices are unused.
    pub fn new(storage: &'a mut [u32]) -> Result<Self> {
        if storage.len() < COMPRESS_SCRATCH_U32_LEN {
            return Err(Error::InsufficientData(
                storage.len(),
                COMPRESS_SCRATCH_U32_LEN,
            ));
        }
        let (head, prev) = storage.split_at_mut(COMPRESS_HEAD_LEN);
        Ok(Self { head, prev })
    }
}

/// Returns the maximum number of bytes a Yaz0 compression of `input_len`
/// bytes can emit, or `None` when the input is 4 GiB or larger and cannot be
/// represented in the Yaz0 size field.
///
/// The bound is `16 + input_len + ceil(input_len / 8)` (the all-literal
/// encoding) with checked arithmetic, so it also covers empty input (`16`).
pub const fn compress_bound(input_len: usize) -> Option<usize> {
    if input_len > u32::MAX as usize {
        return None;
    }
    let len = input_len as u64;
    let ceil = len.div_ceil(8);
    let Some(bound) = 16u64.checked_add(len) else {
        return None;
    };
    let Some(bound) = bound.checked_add(ceil) else {
        return None;
    };
    if bound > usize::MAX as u64 {
        return None;
    }
    Some(bound as usize)
}

/// Compress `src` into `dst` with default options, returning the number of
/// bytes written.
///
/// Errors when `dst` is shorter than [`compress_bound`] or when `src` is 4 GiB
/// or larger.
pub fn compress_into(src: &[u8], dst: &mut [u8], scratch: CompressScratch<'_>) -> Result<usize> {
    compress_into_with_options(src, dst, scratch, CompressOptions::default())
}

/// Compress `src` into `dst` with `options`, returning the number of bytes
/// written.
///
/// Errors when `dst` is shorter than [`compress_bound`] or when `src` is 4 GiB
/// or larger.
pub fn compress_into_with_options(
    src: &[u8],
    dst: &mut [u8],
    mut scratch: CompressScratch<'_>,
    options: CompressOptions,
) -> Result<usize> {
    let size = u32::try_from(src.len())
        .map_err(|_| Error::InvalidData("Yaz0 cannot hold 4 GiB or more"))?;
    let bound = compress_bound(src.len())
        .ok_or_else(|| Error::InvalidData("Yaz0 output bound overflowed"))?;
    if dst.len() < bound {
        return Err(Error::InsufficientData(dst.len(), bound));
    }
    // Initialise all of the scratch so every call is deterministic, even when
    // the caller reuses one `CompressScratch` across compressions.
    scratch.head.fill(0);
    scratch.prev.fill(0);

    let mut out = ChunkWriter::new(dst);
    out.raw(b"Yaz0")?;
    out.raw(&size.to_be_bytes())?;
    out.raw(&u32::from(options.alignment).to_be_bytes())?;
    out.raw(&[0; 4])?;

    let mut matcher = Matcher::new(src, options.compression_level.into(), &mut scratch);
    let mut i = 0;
    let mut carried = None;
    while i < src.len() {
        let hash = if i + MIN_MATCH <= src.len() {
            matcher.hash(i)
        } else {
            0
        };
        let found = carried.take().unwrap_or_else(|| matcher.find(i, 0, hash));
        let Some(Match { len, dist }) = found else {
            out.literal(src[i])?;
            if i + MIN_MATCH <= src.len() {
                matcher.insert_hashed(i, hash);
            }
            i += 1;
            continue;
        };
        if len < matcher.effort.lazy_below && i + 1 < src.len() {
            matcher.insert_hashed(i, hash);
            let next_hash = if i + 1 + MIN_MATCH <= src.len() {
                matcher.hash(i + 1)
            } else {
                0
            };
            let next = matcher.find(i + 1, len, next_hash);
            // a literal now beats a shorter match if a longer one starts next
            if next.is_some_and(|m| m.len > len) {
                out.literal(src[i])?;
                carried = Some(next);
                i += 1;
                continue;
            }
            out.back_ref(len, dist)?;
            (i + 1..i + len).for_each(|k| matcher.insert(k));
        } else {
            out.back_ref(len, dist)?;
            matcher.insert_hashed(i, hash);
            (i + 1..i + len).for_each(|k| matcher.insert(k));
        }
        i += len;
    }
    out.finish()
}

/// Compress data conditionally, if an associated path has a Yaz0-associated
/// file extension (starts with `s`, but does not equal `sarc`). Returns a
/// [`Cow`] which contains the original data if the data does not need to be
/// compressed, or containing the compressed data otherwise.
#[cfg(feature = "std")]
#[inline]
pub fn compress_if(data: &[u8], path: impl AsRef<std::path::Path>) -> Cow<'_, [u8]> {
    if path
        .as_ref()
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.starts_with('s') && e != "sarc")
        .unwrap_or(false)
    {
        Cow::Owned(compress(data))
    } else {
        Cow::Borrowed(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static FILES: &[(&str, [u8; 4], usize)] = &[
        ("ActorInfo.product.sbyml", [b'Y', b'B', 0x02, 0x0], 1963604),
        ("Demo344_1.sbeventpack", *b"SARC", 2847908),
        ("ResourceSizeTable.product.srsizetable", *b"RSTB", 526804),
        ("0-0.shknm2", [0x57, 0xE0, 0xE0, 0x57], 17584),
    ];

    fn corpus_files() -> &'static [(&'static str, [u8; 4], usize)] {
        if cfg!(miri) {
            &FILES[FILES.len() - 1..]
        } else {
            FILES
        }
    }

    #[test]
    fn test_header() {
        for (file, _, len) in corpus_files() {
            let path = std::path::Path::new("test/yaz0").join(file);
            let data = std::fs::read(path).unwrap();
            let header = super::get_header(data.as_slice()).unwrap();
            assert_eq!(header.uncompressed_size, *len as u32);
        }
    }

    #[test]
    fn test_decompress() {
        for (file, magic, len) in corpus_files() {
            let path = std::path::Path::new("test/yaz0").join(file);
            let data = std::fs::read(path).unwrap();
            let decompressed = super::decompress(data).unwrap();
            assert_eq!(&decompressed[..4], magic.as_slice());
            assert_eq!(decompressed.len(), *len);
            println!("{file} is good");
        }
    }

    #[test]
    fn test_roundtrip() {
        for (file, ..) in corpus_files() {
            let path = std::path::Path::new("test/yaz0").join(file);
            let data = std::fs::read(path).unwrap();
            let decompressed = super::decompress(data).unwrap();
            let compressed = super::compress(decompressed.as_slice());
            let decompressed2 = super::decompress(compressed).unwrap();
            assert_eq!(decompressed, decompressed2);
        }
    }

    #[test]
    fn test_unchecked() {
        let data = b"Nothing you have not given away will ever really be yours.";
        let compressed = super::compress(data);
        let mut buffer = vec![0; data.len()];
        let size = unsafe { super::decompress_unchecked(compressed, &mut buffer) };
        assert_eq!(data.as_slice(), &buffer[..size]);
    }

    #[test]
    fn unchecked_matches_checked() {
        for (file, ..) in corpus_files() {
            let path = std::path::Path::new("test/yaz0").join(file);
            let data = std::fs::read(path).unwrap();
            let expected = decompress(&data).unwrap();
            let mut buffer = vec![0; expected.len()];
            let size = unsafe { decompress_unchecked(&data, &mut buffer) };
            assert_eq!(size, expected.len());
            assert_eq!(buffer, expected);
        }
    }

    fn xorshift(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    #[test]
    fn roundtrip_every_level_and_edge_case() {
        let mut cases: Vec<Vec<u8>> = vec![
            vec![],
            vec![0],
            vec![1, 2],
            vec![7; 3],
            vec![7; MAX_MATCH],
            vec![7; MAX_MATCH + 1],
            vec![7; 100_000],
            (0..=255u8).cycle().take(70_000).collect(),
        ];
        let mut seed = 0x9E37_79B9_7F4A_7C15;
        let random_cases = if cfg!(miri) { 0 } else { 100 };
        for _ in 0..random_cases {
            let alphabet = 1 + xorshift(&mut seed) % 6;
            let len = (xorshift(&mut seed) % 20_000) as usize;
            cases.push(
                (0..len)
                    .map(|_| (xorshift(&mut seed) % alphabet) as u8)
                    .collect(),
            );
        }
        let case_count = if cfg!(miri) { 6 } else { cases.len() };
        for level in 6..=9 {
            for case in &cases[..case_count] {
                let options = CompressOptions {
                    alignment: 0,
                    compression_level: level,
                };
                let packed = compress_with_options(case, options);
                assert_eq!(
                    &decompress(&packed).unwrap(),
                    case,
                    "level {level}, {} bytes",
                    case.len()
                );
                let mut buffer = vec![0; case.len()];
                let size = unsafe { decompress_unchecked(&packed, &mut buffer) };
                assert_eq!(&buffer[..size], case.as_slice());
            }
        }
    }

    #[test]
    fn out_of_range_levels_are_clamped() {
        let data = b"abcabcabcabcabcabcabc".repeat(50);
        for level in [0, 5, 10, 255] {
            let options = CompressOptions {
                alignment: 0,
                compression_level: level,
            };
            assert_eq!(
                decompress(compress_with_options(&data, options)).unwrap(),
                data
            );
        }
    }

    #[test]
    fn alignment_is_written_to_the_header() {
        let packed = compress_with_options(b"hello", CompressOptions {
            alignment: 32,
            compression_level: 7,
        });
        assert_eq!(get_header(&packed).unwrap().data_alignment, 32);
    }

    #[test]
    fn decompress_into_accepts_oversized_buffers() {
        let data = b"Nothing you have not given away will ever really be yours.";
        let mut buffer = vec![0xAA; data.len() + 100];
        let n = decompress_into(compress(data), &mut buffer).unwrap();
        assert_eq!(&buffer[..n], data.as_slice());
        assert!(buffer[n..].iter().all(|&b| b == 0xAA));
        assert!(decompress_into(compress(data), vec![0; data.len() - 1]).is_err());
    }

    #[test]
    fn rejects_corrupt_streams() {
        let header = |size: u32| {
            let mut h = b"Yaz0".to_vec();
            h.extend_from_slice(&size.to_be_bytes());
            h.extend_from_slice(&[0; 8]);
            h
        };
        assert!(matches!(
            decompress(b"Yaz0"),
            Err(Error::InsufficientData(..))
        ));
        assert!(matches!(
            decompress([b"Yaz1".as_slice(), &[0; 12]].concat()),
            Err(Error::BadMagic(..))
        ));
        assert!(decompress([header(4), vec![0x00, 0x10, 0x05]].concat()).is_err());
        assert!(decompress([header(2), vec![0b1000_0000, b'A', 0x30, 0x00]].concat()).is_err());
        assert!(decompress([header(8), vec![0xFF, 1, 2, 3]].concat()).is_err());
        assert!(decompress([header(u32::MAX), vec![0xFF, 1]].concat()).is_err());
        let mut packed = compress(b"the quick brown fox ".repeat(100));
        packed.truncate(packed.len() - 3);
        assert!(decompress(&packed).is_err());
    }

    #[test]
    fn all_literal_flag_groups() {
        let mut packed = b"Yaz0".to_vec();
        packed.extend_from_slice(&20u32.to_be_bytes());
        packed.extend_from_slice(&[0; 8]);
        packed.extend_from_slice(&[0xFF]);
        packed.extend_from_slice(b"abcdefgh");
        packed.extend_from_slice(&[0xFF]);
        packed.extend_from_slice(b"ijklmnop");
        packed.extend_from_slice(&[0xF0]);
        packed.extend_from_slice(b"qrst");
        assert_eq!(decompress(&packed).unwrap(), b"abcdefghijklmnopqrst");
        // A truncated all-literal group still reports truncation.
        let mut truncated = packed.clone();
        truncated.truncate(truncated.len() - 1);
        assert!(decompress(&truncated).is_err());

        // A final full-literal flag group with fewer than eight bytes left to
        // emit takes the per-token path and stops at the promised size.
        let mut packed = b"Yaz0".to_vec();
        packed.extend_from_slice(&12u32.to_be_bytes());
        packed.extend_from_slice(&[0; 8]);
        packed.extend_from_slice(&[0xFF]);
        packed.extend_from_slice(b"abcdefgh");
        packed.extend_from_slice(&[0xFF]);
        packed.extend_from_slice(b"ijkl");
        assert_eq!(decompress(&packed).unwrap(), b"abcdefghijkl");
    }

    #[test]
    fn overlapping_copy_repeats_the_source() {
        let mut v = b"Yaz0".to_vec();
        v.extend_from_slice(&6u32.to_be_bytes());
        v.extend_from_slice(&[0; 8]);
        v.extend_from_slice(&[0b1000_0000, b'A', 0x30, 0x00]);
        assert_eq!(decompress(v).unwrap(), b"AAAAAA");
    }

    #[test]
    fn conditional_helpers() {
        let data = b"some bytes, some bytes, some bytes, some bytes".to_vec();
        assert!(matches!(compress_if(&data, "Foo.sbyml"), Cow::Owned(_)));
        assert!(matches!(compress_if(&data, "Foo.sarc"), Cow::Borrowed(_)));
        assert!(matches!(compress_if(&data, "Foo.byml"), Cow::Borrowed(_)));
        let packed = compress(&data);
        assert_eq!(&*decompress_if(&packed), data.as_slice());
        assert_eq!(&*decompress_if(&data), data.as_slice());
        assert!(matches!(
            decompress_if(b"Yaz0 but not really"),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn decompressed_size_reports_the_header_size() {
        let data = b"Nothing you have not given away will ever really be yours.";
        let packed = compress(data);
        assert_eq!(decompressed_size(&packed).unwrap(), data.len());
        assert!(decompressed_size(b"Yaz0").is_err());
        assert!(matches!(
            decompressed_size([b"Yaz1".as_slice(), &[0; 12]].concat()),
            Err(Error::BadMagic(..))
        ));
    }

    #[test]
    fn compress_bound_limits_and_formula() {
        assert_eq!(compress_bound(0), Some(16));
        assert_eq!(compress_bound(1), Some(18));
        assert_eq!(compress_bound(8), Some(25));
        assert_eq!(compress_bound(9), Some(27));
        for len in [0usize, 1, 7, 8, 9, 64, 1000, 100_000] {
            assert_eq!(compress_bound(len), Some(16 + len + len.div_ceil(8)));
        }
        assert_eq!(compress_bound(u32::MAX as usize + 1), None);
    }

    #[test]
    fn compress_into_matches_compress_at_every_level() {
        let mut cases: Vec<Vec<u8>> = vec![
            vec![],
            vec![0],
            vec![1, 2],
            vec![7; 3],
            vec![7; MAX_MATCH],
            vec![7; MAX_MATCH + 1],
            vec![7; 100_000],
            (0..=255u8).cycle().take(70_000).collect(),
        ];
        let mut seed = 0x9E37_79B9_7F4A_7C15;
        let random_cases = if cfg!(miri) { 0 } else { 100 };
        for _ in 0..random_cases {
            let alphabet = 1 + xorshift(&mut seed) % 6;
            let len = (xorshift(&mut seed) % 20_000) as usize;
            cases.push(
                (0..len)
                    .map(|_| (xorshift(&mut seed) % alphabet) as u8)
                    .collect(),
            );
        }
        let case_count = if cfg!(miri) { 6 } else { cases.len() };
        for level in 6..=9 {
            for case in &cases[..case_count] {
                let options = CompressOptions {
                    alignment: 0,
                    compression_level: level,
                };
                let expected = compress_with_options(case, options);
                let bound = compress_bound(case.len()).unwrap();
                let mut dst = vec![0u8; bound];
                let mut storage = vec![0u32; COMPRESS_SCRATCH_U32_LEN];
                let scratch = CompressScratch::new(&mut storage).unwrap();
                let n = compress_into_with_options(case, &mut dst, scratch, options).unwrap();
                assert_eq!(&dst[..n], expected.as_slice());
                // the core decoder roundtrips the core encoding
                let mut out = vec![0u8; decompressed_size(&dst[..n]).unwrap()];
                decompress_into(&dst[..n], &mut out).unwrap();
                assert_eq!(out, case.as_slice());
            }
        }
    }

    #[test]
    fn compress_into_clamped_levels_and_alignment() {
        let data = b"abcabcabcabcabcabcabc".repeat(50);
        for level in [0, 5, 10, 255] {
            let options = CompressOptions {
                alignment: 0,
                compression_level: level,
            };
            let expected = compress_with_options(&data, options);
            let mut dst = vec![0u8; compress_bound(data.len()).unwrap()];
            let mut storage = vec![0u32; COMPRESS_SCRATCH_U32_LEN];
            let scratch = CompressScratch::new(&mut storage).unwrap();
            let n = compress_into_with_options(&data, &mut dst, scratch, options).unwrap();
            assert_eq!(&dst[..n], expected.as_slice());
        }
        let options = CompressOptions {
            alignment: 32,
            compression_level: 7,
        };
        let mut dst = vec![0u8; compress_bound(b"hello".len()).unwrap()];
        let mut storage = vec![0u32; COMPRESS_SCRATCH_U32_LEN];
        let scratch = CompressScratch::new(&mut storage).unwrap();
        let n = compress_into_with_options(b"hello", &mut dst, scratch, options).unwrap();
        assert_eq!(get_header(&dst[..n]).unwrap().data_alignment, 32);
    }

    #[test]
    fn compress_into_output_buffer_sizing() {
        // Pseudo-random data over a full alphabet is all-literal in practice.
        let mut seed = 0x1234_5678_9ABC_DEF0;
        let data: Vec<u8> = (0..5000)
            .map(|_| (xorshift(&mut seed) % 256) as u8)
            .collect();
        let options = CompressOptions::default();
        let bound = compress_bound(data.len()).unwrap();
        let mut storage = vec![0u32; COMPRESS_SCRATCH_U32_LEN];
        let scratch = CompressScratch::new(&mut storage).unwrap();
        let mut dst = vec![0u8; bound];
        let n = compress_into_with_options(&data, &mut dst, scratch, options).unwrap();
        assert!(n <= bound);
        // an oversized buffer works
        let mut storage = vec![0u32; COMPRESS_SCRATCH_U32_LEN];
        let scratch = CompressScratch::new(&mut storage).unwrap();
        let mut dst = vec![0u8; bound + 100];
        assert_eq!(
            compress_into_with_options(&data, &mut dst, scratch, options).unwrap(),
            n
        );
        // below the bound is an error, even though the stream itself is smaller
        let mut storage = vec![0u32; COMPRESS_SCRATCH_U32_LEN];
        let scratch = CompressScratch::new(&mut storage).unwrap();
        let mut dst = vec![0u8; bound - 1];
        assert!(compress_into_with_options(&data, &mut dst, scratch, options).is_err());
        // below the bound is an error even when the compressible data fits
        let compressible = b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".repeat(100);
        let bound = compress_bound(compressible.len()).unwrap();
        let m = {
            let mut big = vec![0u8; bound];
            let mut storage = vec![0u32; COMPRESS_SCRATCH_U32_LEN];
            let scratch = CompressScratch::new(&mut storage).unwrap();
            compress_into_with_options(&compressible, &mut big, scratch, options).unwrap()
        };
        assert!(m < bound);
        let mut storage = vec![0u32; COMPRESS_SCRATCH_U32_LEN];
        let scratch = CompressScratch::new(&mut storage).unwrap();
        let mut dst = vec![0u8; m];
        assert!(compress_into_with_options(&compressible, &mut dst, scratch, options).is_err());
    }

    #[test]
    fn compress_scratch_rejects_short_storage_and_reuses_deterministically() {
        let mut short = vec![0u32; COMPRESS_SCRATCH_U32_LEN - 1];
        assert!(matches!(
            CompressScratch::new(&mut short),
            Err(Error::InsufficientData(..))
        ));
        let mut empty = vec![0u32; 0];
        assert!(CompressScratch::new(&mut empty).is_err());

        let data = b"the quick brown fox ".repeat(100);
        let options = CompressOptions::default();
        let bound = compress_bound(data.len()).unwrap();
        let mut storage = vec![0u32; COMPRESS_SCRATCH_U32_LEN];
        let mut first = vec![0u8; bound];
        let mut second = vec![0u8; bound];
        let n1 = {
            let scratch = CompressScratch::new(&mut storage).unwrap();
            compress_into_with_options(&data, &mut first, scratch, options).unwrap()
        };
        let n2 = {
            let scratch = CompressScratch::new(&mut storage).unwrap();
            compress_into_with_options(&data, &mut second, scratch, options).unwrap()
        };
        assert_eq!(n1, n2);
        assert_eq!(&first[..n1], &second[..n2]);
    }
}
