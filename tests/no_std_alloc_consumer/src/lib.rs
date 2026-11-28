//! Compile-time consumer of roead's owned BYML and SARC APIs without `std`.

#![no_std]

extern crate alloc;

/// Construct owned BYML values through the exported macros and use
/// smartstring-keyed indexing, without requiring direct dependencies on
/// roead's implementation crates.
pub fn owned_byml_macros() -> roead::byml::Byml {
    use roead::byml::{Byml, array, map};

    let key = Byml::String("answer".into());
    let Byml::String(key) = key else {
        unreachable!()
    };
    let document = map!(
        "answer" => array!(Byml::I32(42); 2),
        "flags" => array!(Byml::Bool(true), Byml::Null),
    );
    let answer_len = document[&key]
        .as_array()
        .map(|values| values.len())
        .unwrap_or(0);
    assert_eq!(answer_len, 2);
    document
}

/// Parse an owned SARC without `std`; `alloc + yaz0` also enables automatic
/// decompression for compressed input.
pub fn owned_sarc(data: alloc::vec::Vec<u8>) -> roead::Result<roead::sarc::Sarc<'static>> {
    roead::sarc::Sarc::new(data)
}

/// Parse either borrowed or owned SARC storage through `Cow`.
pub fn cow_sarc(data: alloc::borrow::Cow<'_, [u8]>) -> roead::Result<roead::sarc::Sarc<'_>> {
    roead::sarc::Sarc::new(data)
}
