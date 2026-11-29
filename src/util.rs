//! Shared, dependency-free checked slice decoding layer.
//!
//! All core readers use these helpers instead of raw slicing: every read is
//! bounds-checked.

use crate::Endian;

#[inline(always)]
#[allow(dead_code)]
pub(crate) fn align(value: u32, size: u32) -> u32 {
    value + (size - value % size) % size
}

#[cfg(feature = "std")]
#[allow(dead_code)]
pub(crate) trait SeekShim {
    fn stream_len(&mut self) -> std::io::Result<u64>
    where
        Self: std::io::Read + std::io::Seek,
    {
        let old_pos = self.stream_position()?;
        let len = self.seek(std::io::SeekFrom::End(0))?;

        // Avoid seeking a third time when we were already at the end of the
        // stream. The branch is usually way cheaper than a seek operation.
        if old_pos != len {
            self.seek(std::io::SeekFrom::Start(old_pos))?;
        }

        Ok(len)
    }
}

#[cfg(feature = "std")]
impl<T> SeekShim for T where T: std::io::Read + std::io::Seek {}

#[allow(non_camel_case_types, dead_code)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub(crate) struct u24(pub u32);

impl u24 {
    #[allow(dead_code)]
    pub fn as_u32(&self) -> u32 {
        self.0
    }
}

/// Returns `data[offset..offset + len]` if it fits within `data`, else `None`.
///
/// Arithmetic is checked, so an `offset` or `len` that would overflow a
/// `usize` yields `None` rather than wrapping.
#[allow(dead_code)]
#[inline]
pub(crate) fn slice(data: &[u8], offset: usize, len: usize) -> Option<&[u8]> {
    let end = offset.checked_add(len)?;
    data.get(offset..end)
}

/// Returns `data[range]` if `range` lies within `data`, else `None`.
#[allow(dead_code)]
#[inline]
pub(crate) fn range(data: &[u8], range: core::ops::Range<usize>) -> Option<&[u8]> {
    data.get(range)
}

macro_rules! read_uint {
    ($name:ident, $len:literal, $type:ty, $from_le:ident, $from_be:ident) => {
        /// Reads a `$len`-byte unsigned integer from `data[offset..]`,
        /// interpreted according to `endian`. Returns `None` if the bytes do
        /// not fit.
        #[allow(dead_code)]
        #[inline]
        pub(crate) fn $name(data: &[u8], offset: usize, endian: Endian) -> Option<$type> {
            let bytes = slice(data, offset, $len)?;
            let arr: [u8; $len] = bytes.try_into().ok()?;
            Some(match endian {
                Endian::Little => <$type>::$from_le(arr),
                Endian::Big => <$type>::$from_be(arr),
            })
        }
    };
}

read_uint!(read_u16, 2, u16, from_le_bytes, from_be_bytes);
read_uint!(read_u32, 4, u32, from_le_bytes, from_be_bytes);
read_uint!(read_u64, 8, u64, from_le_bytes, from_be_bytes);

/// Reads a 24-bit unsigned integer from `data[offset..]`, interpreted
/// according to `endian`. Returns `None` if the bytes do not fit.
#[allow(dead_code)]
#[inline]
pub(crate) fn read_u24(data: &[u8], offset: usize, endian: Endian) -> Option<u32> {
    let bytes = slice(data, offset, 3)?;
    Some(match endian {
        Endian::Little => {
            u32::from(bytes[0]) | u32::from(bytes[1]) << 8 | u32::from(bytes[2]) << 16
        }
        Endian::Big => u32::from(bytes[2]) | u32::from(bytes[1]) << 8 | u32::from(bytes[0]) << 16,
    })
}

/// Reads an `f32` from `data[offset..]` by decoding the endian-aware bits and
/// converting them with [`f32::from_bits`]. Returns `None` if the bytes do not
/// fit.
#[allow(dead_code)]
#[inline]
pub(crate) fn read_f32(data: &[u8], offset: usize, endian: Endian) -> Option<f32> {
    read_u32(data, offset, endian).map(f32::from_bits)
}

/// Reads an `f64` from `data[offset..]` by decoding the endian-aware bits and
/// converting them with [`f64::from_bits`]. Returns `None` if the bytes do not
/// fit.
#[allow(dead_code)]
#[inline]
pub(crate) fn read_f64(data: &[u8], offset: usize, endian: Endian) -> Option<f64> {
    read_u64(data, offset, endian).map(f64::from_bits)
}

#[cfg(feature = "binrw")]
const _: () = {
    impl binrw::BinRead for u24 {
        type Args<'b> = ();

        fn read_options<R: binrw::io::Read + binrw::io::Seek>(
            reader: &mut R,
            endian: binrw::Endian,
            _: (),
        ) -> binrw::BinResult<Self> {
            let buf: [u8; 3] = binrw::BinRead::read(reader)?;
            match endian {
                binrw::Endian::Little => {
                    Ok(u24(u32::from(buf[0])
                        | u32::from(buf[1]) << 8
                        | u32::from(buf[2]) << 16))
                }
                binrw::Endian::Big => {
                    Ok(u24(u32::from(buf[2])
                        | u32::from(buf[1]) << 8
                        | u32::from(buf[0]) << 16))
                }
            }
        }
    }

    impl binrw::BinWrite for u24 {
        type Args<'a> = ();

        fn write_options<W: binrw::io::Write + binrw::io::Seek>(
            &self,
            writer: &mut W,
            endian: binrw::Endian,
            args: Self::Args<'_>,
        ) -> binrw::BinResult<()> {
            let mut buf = [0; 3];
            match endian {
                binrw::Endian::Little => {
                    buf[0] = self.0 as u8;
                    buf[1] = (self.0 >> 8) as u8;
                    buf[2] = (self.0 >> 16) as u8;
                }
                binrw::Endian::Big => {
                    buf[0] = (self.0 >> 16) as u8;
                    buf[1] = (self.0 >> 8) as u8;
                    buf[2] = self.0 as u8;
                }
            }
            buf.write_options(writer, endian, args)
        }
    }
};

#[cfg(test)]
mod tests {
    use super::*;

    const LE_U32: [u8; 4] = [0x01, 0x02, 0x03, 0x04];
    const BE_U32: [u8; 4] = [0x04, 0x03, 0x02, 0x01];

    #[test]
    fn read_u16_endian_and_bounds() {
        let data = [0x01, 0x02];
        assert_eq!(read_u16(&data, 0, Endian::Little), Some(0x0201));
        assert_eq!(read_u16(&data, 0, Endian::Big), Some(0x0102));
        assert_eq!(read_u16(&data, 1, Endian::Little), None); // past the end
        assert_eq!(read_u16(&data, 0, Endian::Little).unwrap(), 0x0201);
    }

    #[test]
    fn read_u24_endian_and_bounds() {
        let data = [0x01, 0x02, 0x03];
        assert_eq!(
            read_u24(&data, 0, Endian::Little),
            Some(u32::from_le_bytes([0x01, 0x02, 0x03, 0]))
        );
        assert_eq!(
            read_u24(&data, 0, Endian::Big),
            Some(u32::from_be_bytes([0, 0x01, 0x02, 0x03]))
        );
        assert_eq!(read_u24(&data, 1, Endian::Little), None);
    }

    #[test]
    fn read_u32_u64_and_floats() {
        assert_eq!(
            read_u32(&LE_U32, 0, Endian::Little),
            Some(u32::from_le_bytes([0x01, 0x02, 0x03, 0x04]))
        );
        assert_eq!(
            read_u32(&BE_U32, 0, Endian::Big),
            Some(u32::from_be_bytes([0x04, 0x03, 0x02, 0x01]))
        );
        assert_eq!(read_u32(&LE_U32, 1, Endian::Little), None);

        let bits = 1.0f32.to_bits();
        assert_eq!(
            read_f32(&bits.to_le_bytes(), 0, Endian::Little),
            Some(1.0f32)
        );
        let bits = 1.0f64.to_bits();
        assert_eq!(
            read_f64(&bits.to_le_bytes(), 0, Endian::Little),
            Some(1.0f64)
        );
    }

    #[test]
    fn slice_and_range_are_checked() {
        let data = [0u8; 8];
        assert_eq!(slice(&data, 0, 8).map(|s| s.len()), Some(8));
        assert_eq!(slice(&data, 0, 9), None);
        assert_eq!(slice(&data, 8, 0), Some(&[] as &[u8]));
        assert_eq!(slice(&data, 9, 0), None);
        assert_eq!(range(&data, 2..5).map(|s| s.len()), Some(3));
        let (start, end) = (5, 2);
        assert_eq!(range(&data, start..end), None);
    }

    #[test]
    fn checked_arithmetic_does_not_overflow() {
        let data = [0u8; 16];
        assert_eq!(slice(&data, usize::MAX, 1), None);
        assert_eq!(slice(&data, usize::MAX - 1, 2), None);
    }
}
