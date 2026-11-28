//! Port of the `oead::sarc` module.
//!
//! Unlike the other modules in this crate, this does not provide bindings to
//! `oead` but is a port of its SARC implementation. Why? Because SARC is a
//! simple format, so much so that it is easier to reimplement than to do FFI.
//!
//! The reader is zero-copy and works in `no_std`. It validates the archive at
//! construction, so iteration and indexed access cannot fail on malformed input.
//! Under `alloc` + `yaz0`, [`Sarc::new`] decompresses Yaz0-compressed input
//! automatically; without that, callers decompress with
//! [`crate::yaz0::decompress_into`] first.
//!
//! Sample usage, just reading a SARC:
//! ```
//! # use roead::sarc::*;
//! # fn do_stuff_with_data(data: &[u8]) -> () {}
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let data = std::fs::read("test/sarc/Dungeon119.pack")?;
//! let sarc: Sarc = Sarc::new(&data)?; // In this case we borrow data, but we can also own
//! assert_eq!(sarc.len(), 10); // Get the number of files
//! assert_eq!(sarc.guess_min_alignment(), 4);
//! for file in sarc.files() {
//!     println!("File name: {}", file.name().unwrap());
//!     do_stuff_with_data(file.data());
//! }
//! # Ok(())
//! # }
//! ```
//! And writing a SARC:
//! ```
//! # use roead::sarc::*;
//! # use roead::Endian;
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let mut sarc_writer = SarcWriter::new(Endian::Big); // Create an empty SARC
//! sarc_writer.set_min_alignment(4); // Set the alignment, if needed
//! sarc_writer
//!     .files
//!     .insert("A/Dummy/File.txt".into(), b"This is a test".to_vec()); // Add a couple files
//! sarc_writer
//!     .files
//!     .insert("A/Dummy/File2.txt".into(), b"This is another test".to_vec());
//! sarc_writer.remove_file("A/Dummy/File.txt"); // Never mind!
//! let data = sarc_writer.to_binary(); // Write to an in-memory buffer
//! // We can also take construct a SARC writer from an existing SARC
//! let sarc = Sarc::new(data.as_slice())?;
//! let another_sarc_writer = SarcWriter::from_sarc(&sarc);
//! # Ok(())
//! # }
//! ```

mod parse;
#[cfg(feature = "std")]
mod write;

pub use parse::{File, FileIterator, Sarc};
#[cfg(feature = "std")]
pub use write::SarcWriter;

pub use crate::Endian;

/// Hashes a file name with the given multiplier, as used by the SFAT name
/// hash table.
#[inline]
pub(crate) const fn hash_name(multiplier: u32, name: &str) -> u32 {
    let mut hash = 0u32;
    let bytes = name.as_bytes();
    let mut i = 0;
    while i < name.len() {
        hash = hash.wrapping_mul(multiplier).wrapping_add(bytes[i] as u32);
        i += 1;
    }
    hash
}

/// Check if a potential alignment is valid for building a SARC
#[inline(always)]
pub const fn is_valid_alignment(alignment: usize) -> bool {
    alignment != 0 && (alignment & (alignment - 1)) == 0
}
