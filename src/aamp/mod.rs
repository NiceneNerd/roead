//! Port of the `oead::aamp` module.
//!
//! Only version 2, little endian and UTF-8 binary parameter archives are
//! supported. All parameter types including buffers are supported.
//! The YAML output is compatible with the pure Python aamp library.
//!
//! The main type is the owned [`ParameterIO`], which will usually be
//! constructed from binary data of a YAML document. Some sample usage:
//! ```no_run
//! # use roead::aamp::*;
//! # fn doctest() -> std::result::Result<(), Box<dyn std::error::Error>> {
//! let data = std::fs::read("test/aamp/Lizalfos.bphysics")?;
//! let pio = ParameterIO::from_binary(&data)?; // Parse AAMP from binary data
//! // A parameter IO is to an extent interchangeable with its root list.
//! for (hash, list) in pio.lists().iter() {
//!     // Do stuff with lists
//! }
//! if let Some(demo_obj) = pio.object("DemoAIActionIdx") {
//!     // Access a parameter object
//!     for (hash, parameter) in demo_obj.iter() {
//!         // Do stuff with parameters
//!     }
//! }
//! // Dumps YAML representation to a String
//! // let yaml_dump: String = pio.to_text();
//! # Ok(())
//! # }
//! ```
//!
//! A zero-copy borrowed reader is available as [`borrow`] and works in
//! `no_std` without `alloc`:
//! ```no_run
//! # use roead::aamp::borrow::*;
//! # fn doctest(data: &[u8]) -> roead::Result<()> {
//! let pio = ParameterIO::from_binary(data)?; // zero-copy borrow of `data`
//! let root = pio.param_root;
//! for (hash, object) in root.objects().iter() {
//!     // ...
//! }
//! # Ok(())
//! # }
//! ```
//!
//! All parameter map structures ([`ParameterObject`], [`ParameterObjectMap`],
//! [`ParameterListMap`]) can take either a name or a hash for key-based
//! operations, and likewise can be indexed by the same. As usual, indexing into
//! a non-existent key will panic.
//!
//! The `aamp` feature provides the borrowed zero-copy reader, which works in
//! `no_std` without `alloc`. The owned [`ParameterIO`] model, parser and
//! in-memory writer require `alloc`; streaming input and YAML output require
//! `std`, and YAML output additionally requires the `yaml` feature. The
//! borrowed and owned models share the [`Name`] hash type and the [`Type`]
//! discriminants.

#[cfg(feature = "aamp-names")]
mod names;
#[cfg(feature = "aamp-names")]
pub use names::{NameRef, NameTable, get_default_name_table};

#[cfg(feature = "aamp")]
pub mod borrow;

/// Owned AAMP model, parser record types and binary writer. `alloc` + `aamp`.
#[cfg(all(feature = "alloc", feature = "aamp"))]
mod owned;
/// YAML input/output for the owned model. `std` + `aamp` + `yaml` only.
#[cfg(all(feature = "std", feature = "aamp", feature = "yaml"))]
mod text;
/// Owned binary writer. `alloc` + `aamp`.
#[cfg(all(feature = "alloc", feature = "aamp"))]
mod writer;

/// Re-export the owned model so it is reachable as `roead::aamp::*` (the
/// `owned` module itself is private).
#[cfg(all(feature = "alloc", feature = "aamp"))]
pub use owned::{
    Parameter, ParameterIO, ParameterList, ParameterListMap, ParameterListing, ParameterObject,
    ParameterObjectMap,
};
#[cfg(feature = "with-serde")]
use serde::{Deserialize, Serialize};

use crate::{Error, Result, types::FixedSafeString};

// ---------------------------------------------------------------------------
// Core: name hashing and the `Name` type (`no_std` capable)
// ---------------------------------------------------------------------------

/// CRC hash function matching that used in BOTW.
#[inline]
pub const fn hash_name(name: &str) -> u32 {
    let mut crc = 0xFFFFFFFF;
    let mut i = 0;
    while i < name.len() {
        crc ^= name.as_bytes()[i] as u32;
        let mut j = 0;
        while j < 8 {
            if crc & 1 == 1 {
                crc = (crc >> 1) ^ 0xEDB88320;
            } else {
                crc >>= 1;
            }
            j += 1;
        }
        i += 1;
    }
    !crc
}

/// A convenient macro for hashing AAMP names. This can help ensure they are
/// hashed at compile time in contexts where the compiler may not otherwise
/// realize it is an option.
///
/// # Example
/// ```rust
/// # use roead::{h, aamp::{Name}};
/// # struct Pio;
/// # impl Pio {
/// #    fn list<I: Into<Name>>(&self, name: I) {}
/// # }
/// # let pio = Pio;
/// pio.list(h!("LinkTargets"));
#[macro_export]
macro_rules! h {
    ($name:expr) => {
        $crate::aamp::hash_name($name)
    };
}

#[cfg(test)]
#[test]
fn check_hasher() {
    const HASHED: u32 = hash_name("The Abolition of Man");
    const HASH: u32 = 0x41afa934;
    assert_eq!(HASHED, HASH);
}

/// AAMP parameter type ID, matching the on-disk discriminant (0-20) and the
/// owned [`crate::aamp::Parameter`] variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Type {
    Bool = 0,
    F32,
    Int,
    Vec2,
    Vec3,
    Vec4,
    Color,
    String32,
    String64,
    Curve1,
    Curve2,
    Curve3,
    Curve4,
    BufferInt,
    BufferF32,
    String256,
    Quat,
    U32,
    BufferU32,
    BufferBinary,
    StringRef,
}

impl TryFrom<u8> for Type {
    type Error = Error;

    fn try_from(id: u8) -> Result<Self> {
        match id {
            0 => Ok(Type::Bool),
            1 => Ok(Type::F32),
            2 => Ok(Type::Int),
            3 => Ok(Type::Vec2),
            4 => Ok(Type::Vec3),
            5 => Ok(Type::Vec4),
            6 => Ok(Type::Color),
            7 => Ok(Type::String32),
            8 => Ok(Type::String64),
            9 => Ok(Type::Curve1),
            10 => Ok(Type::Curve2),
            11 => Ok(Type::Curve3),
            12 => Ok(Type::Curve4),
            13 => Ok(Type::BufferInt),
            14 => Ok(Type::BufferF32),
            15 => Ok(Type::String256),
            16 => Ok(Type::Quat),
            17 => Ok(Type::U32),
            18 => Ok(Type::BufferU32),
            19 => Ok(Type::BufferBinary),
            20 => Ok(Type::StringRef),
            _ => Err(Error::InvalidData("invalid AAMP parameter type id")),
        }
    }
}

/// Parameter structure name. This is a wrapper around a CRC32 hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "with-serde", derive(Serialize, Deserialize))]
pub struct Name(u32);

impl From<&str> for Name {
    fn from(s: &str) -> Self {
        Name(hash_name(s))
    }
}

#[cfg(feature = "alloc")]
impl From<alloc::string::String> for Name {
    fn from(s: alloc::string::String) -> Self {
        Name(hash_name(&s))
    }
}

#[cfg(feature = "alloc")]
impl From<&alloc::string::String> for Name {
    fn from(s: &alloc::string::String) -> Self {
        Name(hash_name(s))
    }
}

#[cfg(feature = "smartstring")]
impl From<smartstring::alias::String> for Name {
    fn from(s: smartstring::alias::String) -> Self {
        Name(hash_name(&s))
    }
}

#[cfg(feature = "smartstring")]
impl From<&smartstring::alias::String> for Name {
    fn from(s: &smartstring::alias::String) -> Self {
        Name(hash_name(s))
    }
}

impl From<u32> for Name {
    fn from(u: u32) -> Self {
        Name(u)
    }
}

impl<const N: usize> From<FixedSafeString<N>> for Name {
    fn from(f: FixedSafeString<N>) -> Self {
        Name(hash_name(f.as_str()))
    }
}

impl core::borrow::Borrow<u32> for Name {
    fn borrow(&self) -> &u32 {
        &self.0
    }
}

impl AsRef<u32> for Name {
    fn as_ref(&self) -> &u32 {
        &self.0
    }
}

impl Name {
    /// The CRC32 hash of the name.
    pub fn hash(&self) -> u32 {
        self.0
    }

    /// Const function to construct from a string.
    pub const fn from_str(s: &str) -> Self {
        Name(hash_name(s))
    }
}

/// The root list's name hash: `"param_root"`.
pub const ROOT_KEY: Name = Name::from_str("param_root");

/// Convenience macro to construct a [`ParameterObject`] with map literal syntax.
/// Example:
///
/// ```
/// # use roead::aamp::*;
/// let pobj = params!(
///     "somekey" => Parameter::Bool(true)
/// );
/// ```
///
/// Adapted from <https://github.com/bluss/maplit/blob/master/src/lib.rs>
#[cfg(all(feature = "alloc", feature = "aamp"))]
#[macro_export]
macro_rules! params {
    (@single $($x:tt)*) => (());
    (@count $($rest:expr),*) => (<[()]>::len(&[$(params!(@single $rest)),*]));
    ($($key:expr => $value:expr,)+) => { params!($($key => $value),+) };
    ($($key:expr => $value:expr),*) => {
        {
            let _cap = params!(@count $($key),*);
            let mut _map = ::indexmap::IndexMap::<$crate::aamp::Name, $crate::aamp::Parameter, ::core::hash::BuildHasherDefault<::rustc_hash::FxHasher>>::default();
            _map.reserve(_cap);
            $(
                let _ = _map.insert($key.into(), $value);
            )*
            $crate::aamp::ParameterObject(_map)
        }
    };
}
#[cfg(all(feature = "alloc", feature = "aamp"))]
pub use params;

/// Convenience macro to construct a [`ParameterObjectMap`] with map literal
/// syntax. Example:
///
/// ```
/// # use roead::aamp::*;
/// let pobj = objs!(
///     "somekey" => params!(
///         "someparam" => Parameter::Bool(true)
///     )
/// );
/// ```
///
/// Adapted from <https://github.com/bluss/maplit/blob/master/src/lib.rs>
#[cfg(all(feature = "alloc", feature = "aamp"))]
#[macro_export]
macro_rules! objs {
    (@single $($x:tt)*) => (());
    (@count $($rest:expr),*) => (<[()]>::len(&[$(objs!(@single $rest)),*]));

    ($($key:expr => $value:expr,)+) => { objs!($($key => $value),+) };
    ($($key:expr => $value:expr),*) => {
        {
            let _cap = objs!(@count $($key),*);
            let mut _map = ::indexmap::IndexMap::<$crate::aamp::Name, $crate::aamp::ParameterObject, ::core::hash::BuildHasherDefault<::rustc_hash::FxHasher>>::default();
            _map.reserve(_cap);
            $(
                let _ = _map.insert($key.into(), $value);
            )*
            $crate::aamp::ParameterObjectMap(_map)
        }
    };
}
#[cfg(all(feature = "alloc", feature = "aamp"))]
pub use objs;

/// Convenience macro to construct a [`ParameterListMap`] with map literal
/// syntax. Example:
///
/// ```
/// # use roead::aamp::*;
/// let plist = ParameterList {
///     objects: Default::default(),
///     lists: lists!(
///         "somelist" => ParameterList::new()
///     )
/// };
/// ```
///
/// Adapted from <https://github.com/bluss/maplit/blob/master/src/lib.rs>
#[cfg(all(feature = "alloc", feature = "aamp"))]
#[macro_export]
macro_rules! lists {
    (@single $($x:tt)*) => (());
    (@count $($rest:expr),*) => (<[()]>::len(&[$(lists!(@single $rest)),*]));

    ($($key:expr => $value:expr,)+) => { lists!($($key => $value),+) };
    ($($key:expr => $value:expr),*) => {
        {
            let _cap = lists!(@count $($key),*);
            let mut _map = ::indexmap::IndexMap::<$crate::aamp::Name, $crate::aamp::ParameterList, ::core::hash::BuildHasherDefault<::rustc_hash::FxHasher>>::default();
            _map.reserve(_cap);
            $(
                let _ = _map.insert($key.into(), $value);
            )*
            $crate::aamp::ParameterListMap(_map)
        }
    };
}
#[cfg(all(feature = "alloc", feature = "aamp"))]
pub use lists;

// ---------------------------------------------------------------------------
// Display for `Name` (name recovery is `std` only)
// ---------------------------------------------------------------------------

impl core::fmt::Display for Name {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        #[cfg(feature = "aamp-names")]
        if let Some(name) = names::get_default_name_table().get_name(self.0, 0, 0) {
            return name.fmt(f);
        }
        self.0.fmt(f)
    }
}
