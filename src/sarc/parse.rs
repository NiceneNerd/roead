//! SARC archive parsing: a borrowed, zero-copy core reader.
//!
//! The reader works in `no_std` with no `alloc`: it parses borrowed bytes in
//! place and validates the complete archive structure eagerly at
//! construction, so iteration and indexed access cannot fail on malformed
//! input afterwards. Under `std` + `yaz0`, [`Sarc::new`] additionally
//! auto-decompresses Yaz0-compressed input into an owned buffer.

#[cfg(feature = "std")]
use alloc::borrow::Cow;
#[cfg(feature = "alloc")]
use alloc::vec::Vec;
use core::{
    hash::{Hash, Hasher},
    iter::{ExactSizeIterator, FusedIterator},
};

use super::hash_name;
use crate::{
    Endian, Error, Result,
    util::{read_u16, read_u32},
};

/// Greatest common divisor, matching `num_integer::Integer::gcd`.
fn gcd_u32(a: u32, b: u32) -> u32 {
    let mut x = a;
    let mut y = b;
    while y != 0 {
        let t = y;
        y = x % y;
        x = t;
    }
    x
}

const HEADER_LEN: usize = 0x14;
/// Offset of the SFAT (file allocation table) header, right after the SARC
/// header.
const SFAT_OFFSET: usize = 0x14;
/// Size of the SFAT header, including its "SFAT" magic.
const SFAT_HEADER_LEN: usize = 0x0C;
/// Size of one SFAT entry.
const FAT_ENTRY_LEN: usize = 0x10;
/// Offset of the first SFAT entry.
const ENTRIES_OFFSET: usize = SFAT_OFFSET + SFAT_HEADER_LEN; // 0x20
/// Size of the SFNT (file name table) header, including its "SFNT" magic.
const SFNT_HEADER_LEN: usize = 0x08;

/// Expected SARC format version.
const SARC_VERSION: u16 = 0x0100;

/// The source of the bytes a [`Sarc`] parses.
///
/// [`Source::Borrowed`] is used in every configuration. [`Source::Owned`] is
/// only produced by the `std` + `yaz0` automatic-decompression path in
/// [`Sarc::new`]; it is `std`-only. In `no_std` (with or without `alloc`),
/// callers decompress with [`crate::yaz0::decompress_into`] themselves and
/// hand in a borrowed slice. This avoids self-referential storage: the slice
/// either borrows the caller's buffer or owns its buffer, never both.
#[derive(Clone)]
#[allow(dead_code)] // `Owned` is unused in `no_std` configurations
pub(crate) enum Source<'a> {
    Borrowed(&'a [u8]),
    #[cfg(feature = "std")]
    Owned(Vec<u8>),
}

impl<'a> Source<'a> {
    /// The archive bytes as a slice, regardless of ownership.
    pub(crate) fn as_slice(&self) -> &[u8] {
        match self {
            Source::Borrowed(bytes) => bytes,
            #[cfg(feature = "std")]
            Source::Owned(vec) => vec.as_slice(),
        }
    }
}

impl<'a> From<&'a [u8]> for Source<'a> {
    fn from(value: &'a [u8]) -> Self {
        Source::Borrowed(value)
    }
}

#[cfg(feature = "alloc")]
impl<'a> From<&'a Vec<u8>> for Source<'a> {
    fn from(value: &'a Vec<u8>) -> Self {
        Source::Borrowed(value.as_slice())
    }
}

#[cfg(feature = "std")]
impl<'a> From<Vec<u8>> for Source<'a> {
    fn from(value: Vec<u8>) -> Self {
        Source::Owned(value)
    }
}

#[cfg(feature = "std")]
impl<'a> From<Cow<'a, [u8]>> for Source<'a> {
    fn from(value: Cow<'a, [u8]>) -> Self {
        match value {
            Cow::Borrowed(bytes) => Source::Borrowed(bytes),
            Cow::Owned(vec) => Source::Owned(vec),
        }
    }
}

/// Reads a `u32` at `offset`. Every call site has had its bounds validated
/// during [`Sarc::new`], so a `None` result indicates a logic error rather
/// than malformed input.
#[inline]
fn read_u32_at(data: &[u8], offset: usize, endian: Endian) -> u32 {
    read_u32(data, offset, endian).expect("SARC bounds were validated at construction")
}

/// Under `std` + `yaz0`, auto-decompresses Yaz0 input into an owned buffer.
#[cfg(all(feature = "std", feature = "yaz0"))]
fn maybe_decompress_yaz0<'a>(source: Source<'a>) -> Result<Source<'a>> {
    let bytes = source.as_slice();
    if !bytes.starts_with(b"Yaz0") {
        return Ok(source);
    }
    let size = crate::yaz0::decompressed_size(bytes)?;
    let mut buffer = vec![0u8; size];
    crate::yaz0::decompress_into(bytes, &mut buffer)?;
    Ok(Source::Owned(buffer))
}

/// Under configurations without `std` + `yaz0` (i.e. `no_std` or `std`
/// without `yaz0`), callers decompress Yaz0 input themselves before parsing.
#[cfg(not(all(feature = "std", feature = "yaz0")))]
fn maybe_decompress_yaz0<'a>(source: Source<'a>) -> Result<Source<'a>> {
    if source.as_slice().starts_with(b"Yaz0") {
        return Err(Error::InvalidData(
            "SARC input is Yaz0-compressed: decompress it with `yaz0::decompress_into` before \
             parsing",
        ));
    }
    Ok(source)
}

/// Iterator over [`File`] entries in a [`Sarc`], in binary order.
///
/// Construction validates every entry, so iteration cannot fail on structural
/// errors.
#[derive(Debug)]
pub struct FileIterator<'a> {
    sarc:  &'a Sarc<'a>,
    index: usize,
}

impl<'a> Iterator for FileIterator<'a> {
    type Item = File<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let index = self.index;
        if index >= self.sarc.len() {
            return None;
        }
        // Every entry was validated during construction, so `file_at` cannot
        // fail here.
        let file = self
            .sarc
            .file_at(index)
            .expect("SARC entry table was validated at construction");
        self.index += 1;
        Some(file)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.sarc.len() - self.index;
        (remaining, Some(remaining))
    }
}

impl<'a> ExactSizeIterator for FileIterator<'a> {}
impl<'a> FusedIterator for FileIterator<'a> {}

/// Provides read-only access to a file that is stored in a SARC archive.
#[derive(Debug, PartialEq, Eq)]
pub struct File<'a> {
    /// File name. May be empty for file entries that do not use the file name
    /// table.
    pub name: Option<&'a str>,
    /// File data (as a slice).
    pub data: &'a [u8],
    index: usize,
    sarc: &'a Sarc<'a>,
}

impl<'a> File<'a> {
    /// File name. May be empty for file entries that do not use the file name
    /// table.
    #[inline(always)]
    pub fn name(&self) -> Option<&str> {
        self.name
    }

    /// File name. May be empty for file entries that do not use the file name
    /// table. Panics if the file has no name.
    #[inline(always)]
    pub fn unwrap_name(&self) -> &str {
        self.name.expect("File should have name")
    }

    /// File name. May be empty for file entries that do not use the file name
    /// table. Panics if the file has no name.
    ///
    /// # Safety
    /// This legacy function has no additional safety requirements. It delegates
    /// to [`File::unwrap_name`] and therefore panics when the name is absent.
    #[inline(always)]
    pub unsafe fn unwrap_name_unchecked(&self) -> &str {
        self.unwrap_name()
    }

    /// File data (as a slice).
    #[inline(always)]
    pub fn data(&self) -> &'a [u8] {
        self.data
    }

    /// File index in the SARC archive.
    #[inline(always)]
    pub fn index(&self) -> usize {
        self.index
    }

    /// Returns a decompressed copy of the file data.
    ///
    /// Requires `alloc` and `yaz0`. Returns an error when the file data is not
    /// valid Yaz0 data.
    #[cfg(all(feature = "alloc", feature = "yaz0"))]
    #[inline(always)]
    pub fn decompressed_data(&self) -> crate::Result<Vec<u8>> {
        crate::yaz0::decompress(self.data)
    }

    /// Decompresses the file data into `buffer`, returning the number of bytes
    /// written.
    ///
    /// Requires `yaz0`. Returns an error when the file data is not valid Yaz0
    /// data or when `buffer` is smaller than the decompressed size. An
    /// oversized buffer is tolerated.
    #[cfg(feature = "yaz0")]
    #[inline(always)]
    pub fn decompressed_data_into(&self, buffer: &mut [u8]) -> crate::Result<usize> {
        crate::yaz0::decompress_into(self.data, buffer)
    }

    /// Check if the file is a SARC.
    #[inline(always)]
    pub fn is_sarc(&self) -> bool {
        (self.data.len() > 4 && &self.data[0..4] == b"SARC")
            || (self.data.len() > 0x15 && &self.data[0x11..0x15] == b"SARC")
    }

    /// Attempt to parse file as SARC.
    pub fn parse_sarc(&self) -> crate::Result<Sarc<'_>> {
        Sarc::new(self.data)
    }

    /// Check if the file is yaz0 compressed.
    #[inline(always)]
    pub fn is_compressed(&self) -> bool {
        self.data.len() > 4 && &self.data[0..4] == b"Yaz0"
    }

    /// Check if the file is an AAMP.
    #[inline(always)]
    pub fn is_aamp(&self) -> bool {
        self.data.len() > 4 && &self.data[0..4] == b"AAMP"
    }

    /// Check if the file is a BYML document.
    #[inline(always)]
    pub fn is_byml(&self) -> bool {
        self.data.len() > 0x13
            && (&self.data[0..2] == b"BY"
                || &self.data[0..2] == b"YB"
                || &self.data[0x11..0x13] == b"BY"
                || &self.data[0x11..0x13] == b"YB")
    }
}

/// A simple SARC archive reader
#[derive(Clone)]
pub struct Sarc<'a> {
    source: Source<'a>,
    num_files: u16,
    entries_offset: u16,
    hash_multiplier: u32,
    data_offset: usize,
    names_offset: u32,
    endian: Endian,
    /// Whether the SFAT name hashes were validated as sorted in ascending
    /// order. Name lookup uses binary search when this is set and a safe
    /// linear scan otherwise.
    hashes_sorted: bool,
}

impl core::fmt::Debug for Sarc<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Sarc")
            .field("num_files", &self.num_files)
            .field("entries_offset", &self.entries_offset)
            .field("hash_multiplier", &self.hash_multiplier)
            .field("data_offset", &self.data_offset)
            .field("names_offset", &self.names_offset)
            .field("endian", &self.endian)
            .field("hashes_sorted", &self.hashes_sorted)
            .field("source_len", &self.source.as_slice().len())
            .finish()
    }
}

impl PartialEq for Sarc<'_> {
    /// Returns true if and only if the raw archive data is identical
    fn eq(&self, other: &Self) -> bool {
        self.source.as_slice() == other.source.as_slice()
    }
}

impl Eq for Sarc<'_> {}

impl Hash for Sarc<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.source.as_slice().hash(state)
    }
}

impl<'a, S: core::borrow::Borrow<str>> core::ops::Index<S> for Sarc<'a> {
    type Output = [u8];

    fn index(&self, index: S) -> &Self::Output {
        self.get_data(index.borrow())
            .expect("File not found in SARC")
    }
}

impl<'a> Sarc<'a> {
    /// Parses a SARC archive from binary data.
    ///
    /// **Note**: If and only if the `std` and `yaz0` features are enabled,
    /// this function automatically decompresses the SARC when the input begins
    /// with the Yaz0 magic, retaining the decompressed bytes in an owned
    /// buffer. Under configurations without `std` + `yaz0` (i.e. `no_std` or
    /// `std` without `yaz0`), Yaz0 input is rejected: callers decompress with
    /// [`crate::yaz0::decompress_into`] first and parse the resulting buffer.
    #[allow(private_bounds)] // `Source` is an internal abstraction; `Into<Source>` preserves constructor ergonomics
    pub fn new<T: Into<Source<'a>>>(data: T) -> crate::Result<Sarc<'a>> {
        let source = maybe_decompress_yaz0(data.into())?;
        let data = source.as_slice();

        if data.len() < HEADER_LEN {
            return Err(Error::InsufficientData(data.len(), HEADER_LEN));
        }
        if &data[0..4] != b"SARC" {
            return Err(Error::BadMagic(
                [data[0], data[1], data[2], data[3]],
                "SARC",
            ));
        }
        let endian = match u16::from_be_bytes([data[6], data[7]]) {
            0xFEFF => Endian::Big,
            0xFFFE => Endian::Little,
            _ => {
                return Err(Error::BadMagic(
                    [data[6], data[7], 0, 0],
                    "SARC byte-order mark",
                ));
            }
        };

        let header_size = read_u16(data, 0x04, endian)
            .ok_or_else(|| Error::InsufficientData(data.len(), 0x06))?;
        if header_size != 0x14 {
            return Err(Error::InvalidData("SARC header wrong size (expected 0x14)"));
        }
        let file_size = read_u32(data, 0x08, endian)
            .ok_or_else(|| Error::InsufficientData(data.len(), 0x0C))?
            as usize;
        let data_offset = read_u32(data, 0x0C, endian)
            .ok_or_else(|| Error::InsufficientData(data.len(), 0x10))?
            as usize;
        let version = read_u16(data, 0x10, endian)
            .ok_or_else(|| Error::InsufficientData(data.len(), 0x12))?;
        if version != SARC_VERSION {
            return Err(Error::InvalidData("Invalid SARC version (expected 0x0100)"));
        }
        if file_size > data.len() {
            return Err(Error::InvalidData("SARC file size exceeds the data length"));
        }
        // file_size must be large enough to contain the fixed headers read
        // before the entry count is known.
        if file_size < SFAT_OFFSET + SFAT_HEADER_LEN {
            return Err(Error::InvalidData(
                "SARC file size is too small for the fixed headers",
            ));
        }
        // The declared archive size is the authoritative boundary for all
        // internal structure; harmless trailing bytes after file_size are
        // accepted.
        let archive_len = file_size;

        // SFAT header.
        if archive_len < SFAT_OFFSET + SFAT_HEADER_LEN {
            return Err(Error::InsufficientData(
                archive_len,
                SFAT_OFFSET + SFAT_HEADER_LEN,
            ));
        }
        if &data[SFAT_OFFSET..SFAT_OFFSET + 4] != b"SFAT" {
            return Err(Error::BadMagic(
                [data[0x14], data[0x15], data[0x16], data[0x17]],
                "SFAT",
            ));
        }
        let fat_header_size = read_u16(data, 0x18, endian)
            .ok_or_else(|| Error::InsufficientData(data.len(), 0x1A))?;
        if fat_header_size != 0x0C {
            return Err(Error::InvalidData("SFAT header wrong size (expected 0x0C)"));
        }
        let num_files = read_u16(data, 0x1A, endian)
            .ok_or_else(|| Error::InsufficientData(data.len(), 0x1C))?;
        if num_files >> 0xE != 0 {
            return Err(Error::InvalidData("Too many files in SARC"));
        }
        let hash_multiplier = read_u32(data, 0x1C, endian)
            .ok_or_else(|| Error::InsufficientData(data.len(), 0x20))?;

        let entries_offset = ENTRIES_OFFSET as u16;
        let entries_end = (entries_offset as usize)
            .checked_add(num_files as usize * FAT_ENTRY_LEN)
            .ok_or_else(|| Error::InvalidData("SARC file count makes the entry table overflow"))?;
        if entries_end > archive_len {
            return Err(Error::InvalidOffset {
                offset: entries_end,
                len: archive_len,
            });
        }

        // SFNT header.
        if entries_end + SFNT_HEADER_LEN > archive_len {
            return Err(Error::InsufficientData(
                archive_len,
                entries_end + SFNT_HEADER_LEN,
            ));
        }
        if &data[entries_end..entries_end + 4] != b"SFNT" {
            return Err(Error::BadMagic(
                [
                    data[entries_end],
                    data[entries_end + 1],
                    data[entries_end + 2],
                    data[entries_end + 3],
                ],
                "SFNT",
            ));
        }
        let fnt_header_size = read_u16(data, entries_end + 4, endian)
            .ok_or_else(|| Error::InsufficientData(archive_len, entries_end + 6))?;
        if fnt_header_size != 0x08 {
            return Err(Error::InvalidData("SFNT header wrong size (expected 0x08)"));
        }
        let names_offset = (entries_end + SFNT_HEADER_LEN) as u32;

        if names_offset as usize > data_offset {
            return Err(Error::InvalidData("Invalid name table offset in SARC"));
        }
        if data_offset > archive_len {
            return Err(Error::InvalidOffset {
                offset: data_offset,
                len: archive_len,
            });
        }

        // Validate every entry: name offsets, NUL termination, UTF-8, and the
        // data range of each file. Also record whether the name hashes are
        // sorted in ascending order, which name lookup depends on.
        let mut hashes_sorted = true;
        let mut previous_hash: Option<u32> = None;
        for index in 0..num_files as usize {
            let base = ENTRIES_OFFSET + index * FAT_ENTRY_LEN;
            let name_hash = read_u32_at(data, base, endian);
            let rel_name_opt_offset = read_u32_at(data, base + 4, endian);
            let data_begin = read_u32_at(data, base + 8, endian);
            let data_end = read_u32_at(data, base + 12, endian);

            match previous_hash {
                Some(previous) if name_hash < previous => hashes_sorted = false,
                _ => {}
            }
            previous_hash = Some(name_hash);

            if rel_name_opt_offset != 0 {
                let name_slot = (rel_name_opt_offset & 0xFFFFFF) as usize * 4;
                let name_offset = name_table_offset(names_offset as usize, name_slot, data_offset)?;
                let name_bytes = &data[name_offset..data_offset];
                let Some(terminator) = name_bytes.iter().position(|byte| *byte == 0) else {
                    return Err(Error::InvalidData("SARC file name is not NUL-terminated"));
                };
                core::str::from_utf8(&data[name_offset..name_offset + terminator])
                    .map_err(Error::InvalidUtf8)?;
            }

            if data_begin > data_end {
                return Err(Error::InvalidData(
                    "SARC file data_begin is greater than data_end",
                ));
            }
            let file_end = data_offset.checked_add(data_end as usize).ok_or_else(|| {
                Error::InvalidOffset {
                    offset: data_offset,
                    len: archive_len,
                }
            })?;
            if file_end > archive_len {
                return Err(Error::InvalidOffset {
                    offset: file_end,
                    len: archive_len,
                });
            }
        }

        Ok(Sarc {
            source,
            num_files,
            entries_offset,
            hash_multiplier,
            data_offset,
            names_offset,
            endian,
            hashes_sorted,
        })
    }

    /// Get the number of files that are stored in the archive
    pub fn len(&self) -> usize {
        self.num_files as usize
    }

    /// Check if the SARC contains no files.
    pub fn is_empty(&self) -> bool {
        self.num_files == 0
    }

    /// Get the offset to the beginning of file data
    pub fn data_offset(&self) -> usize {
        self.data_offset
    }

    /// Get the archive endianness
    pub fn endian(&self) -> Endian {
        self.endian
    }

    /// Returns the byte offset of `file` within the archive's data section,
    /// or `None` when the file is absent.
    ///
    /// Name lookup uses binary search when the SFAT hash table was validated
    /// as sorted, and a safe linear scan otherwise.
    fn find_file(&self, file: &str) -> Result<Option<usize>> {
        if self.num_files == 0 {
            return Ok(None);
        }
        let needle_hash = hash_name(self.hash_multiplier, file);
        let data = self.source.as_slice();

        if self.hashes_sorted {
            // Binary search requires the name hashes to be sorted in ascending
            // order, which construction validated. Duplicates may match any
            // entry, matching the historic behaviour.
            let mut a: u32 = 0;
            let mut b: u32 = self.num_files as u32 - 1;
            while a <= b {
                let m = (a + b) / 2;
                let hash = read_u32_at(
                    data,
                    ENTRIES_OFFSET + m as usize * FAT_ENTRY_LEN,
                    self.endian,
                );
                match needle_hash.cmp(&hash) {
                    core::cmp::Ordering::Less => {
                        match m.checked_sub(1) {
                            Some(v) => b = v,
                            None => return Ok(None),
                        }
                    }
                    core::cmp::Ordering::Greater => a = m + 1,
                    core::cmp::Ordering::Equal => return Ok(Some(m as usize)),
                }
            }
            Ok(None)
        } else {
            // SARC does not promise that SFAT hashes are sorted, so an
            // unsorted table is not an error: fall back to a linear scan so
            // lookup stays correct for any archive.
            for index in 0..self.num_files as usize {
                let hash = read_u32_at(data, ENTRIES_OFFSET + index * FAT_ENTRY_LEN, self.endian);
                if hash == needle_hash {
                    return Ok(Some(index));
                }
            }
            Ok(None)
        }
    }

    /// Get a file by name, returning `None` on its absence or any error.
    /// If you need to know the error, use [`Sarc::try_get`].
    pub fn get(&self, file: &str) -> Option<File<'_>> {
        let file_index = self.find_file(file).ok()?;
        file_index.and_then(|i| self.file_at(i).ok())
    }

    /// Get a file by name, returning a [`Result`] of an [`Option`]. This
    /// distinguishes between failed parsing (e.g. due to a corrupted SARC)
    /// and the absence of the file. If you don't care about any potential
    /// errors, just whether you can get the file data, use [`Sarc::get`].
    pub fn try_get(&self, file: &str) -> Result<Option<File<'_>>> {
        let file_index = self.find_file(file)?;
        file_index.map(|i| self.file_at(i)).transpose()
    }

    /// Get file data by name, returning a [`Result`] of an [`Option`]. This
    /// distinguishes between failed parsing (e.g. due to a corrupted SARC)
    /// and the absence of the file. If you don't care about any potential
    /// errors, just whether you can get the file data, use [`Sarc::get_data`].
    pub fn try_get_data(&self, file: &str) -> Result<Option<&[u8]>> {
        let file_index = self.find_file(file)?;
        file_index
            .map(|i| -> Result<&[u8]> { self.file_data_at(i) })
            .transpose()
    }

    /// Get file data by name, returning `None` on its absence or any error.
    /// If you need to know the error, use [`Sarc::try_get_data`].
    pub fn get_data(&self, file: &str) -> Option<&[u8]> {
        self.try_get_data(file).ok().flatten()
    }

    /// Get a file by index. Returns error if index >= file count.
    pub fn file_at(&self, index: usize) -> Result<File<'_>> {
        if index >= self.num_files as usize {
            return Err(Error::InvalidOffset {
                offset: index,
                len: self.num_files as usize,
            });
        }

        let data = self.source.as_slice();
        let base = ENTRIES_OFFSET + index * FAT_ENTRY_LEN;
        let rel_name_opt_offset = read_u32_at(data, base + 4, self.endian);
        let data_begin = read_u32_at(data, base + 8, self.endian);
        let data_end = read_u32_at(data, base + 12, self.endian);

        let name = if rel_name_opt_offset != 0 {
            // Bounds and NUL termination were validated at construction.
            let name_offset =
                self.names_offset as usize + (rel_name_opt_offset & 0xFFFFFF) as usize * 4;
            let terminator = data[name_offset..self.data_offset]
                .iter()
                .position(|byte| *byte == 0)
                .expect("SARC name NUL termination validated at construction");
            Some(
                core::str::from_utf8(&data[name_offset..name_offset + terminator])
                    .expect("SARC name UTF-8 validated at construction"),
            )
        } else {
            None
        };

        let begin = self.data_offset + data_begin as usize;
        let end = self.data_offset + data_end as usize;
        let file_data = data
            .get(begin..end)
            .expect("SARC file range validated at construction");

        Ok(File {
            name,
            data: file_data,
            index,
            sarc: self,
        })
    }

    /// File data at `index`, as validated during construction.
    fn file_data_at(&self, index: usize) -> Result<&[u8]> {
        let base = ENTRIES_OFFSET + index * FAT_ENTRY_LEN;
        let data = self.source.as_slice();
        let data_begin = read_u32_at(data, base + 8, self.endian);
        let data_end = read_u32_at(data, base + 12, self.endian);
        let begin = self.data_offset + data_begin as usize;
        let end = self.data_offset + data_end as usize;
        data.get(begin..end).ok_or_else(|| {
            Error::InvalidOffset {
                offset: end,
                len: data.len(),
            }
        })
    }

    /// Returns an iterator over the contained files
    pub fn files(&self) -> FileIterator<'_> {
        FileIterator {
            index: 0,
            sarc:  self,
        }
    }

    /// Guess the minimum data alignment for files that are stored in the
    /// archive
    pub fn guess_min_alignment(&self) -> usize {
        const MIN_ALIGNMENT: u32 = 4;
        let mut gcd = MIN_ALIGNMENT;
        let data = self.source.as_slice();
        for index in 0..self.num_files as usize {
            let base = ENTRIES_OFFSET + index * FAT_ENTRY_LEN;
            let data_begin = read_u32_at(data, base + 8, self.endian);
            gcd = gcd_u32(gcd, self.data_offset as u32 + data_begin);
        }

        if !crate::sarc::is_valid_alignment(gcd as usize) {
            return MIN_ALIGNMENT as usize;
        }
        gcd as usize
    }

    /// Returns true if each archive contains the same files
    pub fn are_files_equal(sarc1: &Sarc, sarc2: &Sarc) -> bool {
        if sarc1.len() != sarc2.len() {
            return false;
        }

        for (file1, file2) in sarc1.files().zip(sarc2.files()) {
            if file1 != file2 {
                return false;
            }
        }
        true
    }
}

/// Bounds-checked offset of a name in the name table `[names_offset,
/// data_offset)`, given its slot (4-byte units from the table start).
fn name_table_offset(names_offset: usize, name_slot: usize, data_offset: usize) -> Result<usize> {
    let name_offset = names_offset.checked_add(name_slot).ok_or_else(|| {
        Error::InvalidOffset {
            offset: names_offset.saturating_add(name_slot),
            len: data_offset,
        }
    })?;
    if name_offset >= data_offset {
        return Err(Error::InvalidOffset {
            offset: name_offset,
            len: data_offset,
        });
    }
    Ok(name_offset)
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use std::fs::read;

    use super::*;

    #[test]
    fn parse_sarc() {
        let data = read("test/sarc/Dungeon119.pack").unwrap();
        let sarc = Sarc::new(&data).unwrap();
        assert_eq!(sarc.endian(), Endian::Big);
        assert_eq!(sarc.len(), 10);
        assert_eq!(sarc.guess_min_alignment(), 4);
        for file in &[
            "NavMesh/CDungeon/Dungeon119/Dungeon119.shknm2",
            "Map/CDungeon/Dungeon119/Dungeon119_Static.smubin",
            "Map/CDungeon/Dungeon119/Dungeon119_Dynamic.smubin",
            "Actor/Pack/DgnMrgPrt_Dungeon119.sbactorpack",
            "Physics/StaticCompound/CDungeon/Dungeon119.shksc",
            "Map/CDungeon/Dungeon119/Dungeon119_TeraTree.sblwp",
            "Map/CDungeon/Dungeon119/Dungeon119_Clustering.sblwp",
            "Map/DungeonData/CDungeon/Dungeon119.bdgnenv",
            "Model/DgnMrgPrt_Dungeon119.sbfres",
            "Model/DgnMrgPrt_Dungeon119.Tex2.sbfres",
        ] {
            sarc.get(file)
                .unwrap_or_else(|| panic!("Could not find file {file}"));
        }
    }
}
