//! A freestanding `no_std` consumer of `roead`.
//!
//! Proves that roead's `aamp byml sarc yaz0` feature set compiles and works
//! without the standard library, without `alloc`, and without any global
//! allocator: a SARC archive is parsed in place, a Yaz0-compressed member is
//! decompressed into a caller-provided buffer, and the decompressed bytes are
//! parsed as a borrowed BYML document. Borrowed AAMP parsing and the
//! caller-scratch compression API are exercised on the same data so coupling
//! between the four core features is caught at compile time.

#![no_std]

use roead::{
    Error, Result,
    aamp::{self, Name, borrow as aamp_borrow},
    byml::borrow as byml_borrow,
    sarc, yaz0,
};

/// Panic handler for the freestanding crate: no standard library, no allocator.
#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

/// SARC archive (little endian) with one Yaz0-compressed member,
/// `answer.sbyml`, whose decompressed bytes are a BYML map containing
/// `"answer" => 42`. Embedded so the consumer is fully freestanding.
pub const SARC_BYTES: &[u8] = &[
    0x53, 0x41, 0x52, 0x43, 0x00, 0x14, 0xfe, 0xff, 0x00, 0x00, 0x00, 0x81, 0x00, 0x00, 0x00, 0x48,
    0x01, 0x00, 0x00, 0x00, 0x53, 0x46, 0x41, 0x54, 0x00, 0x0c, 0x00, 0x01, 0x00, 0x00, 0x00, 0x65,
    0xb8, 0x5a, 0x14, 0xf5, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x39,
    0x53, 0x46, 0x4e, 0x54, 0x00, 0x08, 0x00, 0x00, 0x61, 0x6e, 0x73, 0x77, 0x65, 0x72, 0x2e, 0x73,
    0x62, 0x79, 0x6d, 0x6c, 0x00, 0x00, 0x00, 0x00, 0x59, 0x61, 0x7a, 0x30, 0x00, 0x00, 0x00, 0x30,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x42, 0x59, 0x00, 0x02, 0x00, 0x00, 0x00,
    0x10, 0xbe, 0x00, 0x40, 0x00, 0x24, 0xc2, 0x00, 0x00, 0x01, 0x10, 0x07, 0xbf, 0x0c, 0x10, 0x03,
    0x13, 0x61, 0x6e, 0x73, 0x77, 0x65, 0xf5, 0x72, 0x00, 0x00, 0xc1, 0x40, 0x13, 0xd1, 0x10, 0x03,
    0x2a,
];

/// Decompress `answer.sbyml` from `SARC_BYTES` into `out` and return the
/// i32 stored at BYML key `"answer"`.
pub fn answer(out: &mut [u8]) -> Result<i32> {
    let sarc = sarc::Sarc::new(SARC_BYTES)?;
    let file = sarc
        .get("answer.sbyml")
        .ok_or(Error::InvalidData("missing SARC member"))?;
    let size = yaz0::decompressed_size(file.data())?;
    let capacity = out.len();
    let dst = out
        .get_mut(..size)
        .ok_or(Error::InsufficientData(capacity, size))?;
    let written = yaz0::decompress_into(file.data(), dst)?;
    debug_assert_eq!(written, size);
    let _ = written;
    let document = byml_borrow::Byml::from_binary(&out[..size])?;
    let map = document.as_map()?;
    let value = map
        .get("answer")
        .ok_or(Error::InvalidData("missing BYML key"))?;
    value.as_i32()
}

/// Parse `data` as a borrowed AAMP parameter archive. Valid AAMP input is
/// required for success; the function exists to keep `aamp` linked to `sarc`
/// and `yaz0` in this `no_std` configuration, so cross-feature coupling is a
/// compile error here.
pub fn aamp_from_bytes<'a>(data: &'a [u8]) -> Result<aamp_borrow::ParameterIO<'a>> {
    let _ = Name::from_str("param_root");
    let _ = aamp::hash_name("answer");
    aamp_borrow::ParameterIO::from_binary(data)
}

/// Compress `input` into `output` using caller-provided scratch space,
/// demonstrating the no-alloc caller-scratch compression API.
pub fn compress_into(
    input: &[u8],
    output: &mut [u8],
    scratch_storage: &mut [u32],
) -> Result<usize> {
    let scratch = yaz0::CompressScratch::new(scratch_storage)?;
    yaz0::compress_into(input, output, scratch)
}
