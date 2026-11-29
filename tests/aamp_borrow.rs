//! Borrowed AAMP reader tests.
//!
//! Covers: synthetic fixtures for every parameter variant, differential
//! comparison against the owned parser over the committed corpus, root/list
//! object access, duplicate hashes, malformed-input rejection, Yaz0 rejection
//! by the borrowed reader (decompress first; the owned reader still
//! auto-decompresses), child-view lifetimes, and an allocation-count test.
//! The core-only tests (malformed input) need neither `std` nor `alloc`.

#![cfg(feature = "aamp")]

#[cfg(feature = "std")]
use roead::aamp::{Parameter as OwnedParameter, ParameterIO as OwnedParameterIO};
use roead::{
    aamp,
    aamp::borrow::{ParameterListing, *},
};

// Miri interprets every operation instead of executing native code, which is
// orders of magnitude slower than the compiled test. The corpus sweeps
// therefore only cover a couple of the small fixtures under Miri; the full
// corpus keeps running natively.
#[cfg(all(miri, feature = "std"))]
fn fixture_within_limit(path: &std::path::Path) -> bool {
    path.metadata()
        .map(|meta| meta.len() <= 8 * 1024)
        .unwrap_or(false)
}

#[cfg(all(not(miri), feature = "std"))]
fn fixture_within_limit(_path: &std::path::Path) -> bool {
    true
}

#[cfg(miri)]
fn fixture_budget_exhausted(visited: usize) -> bool {
    visited >= 2
}

#[cfg(not(miri))]
fn fixture_budget_exhausted(_visited: usize) -> bool {
    false
}

// ---------------------------------------------------------------------------
// Synthetic archive builder (std; owned model for the expected values)
// ---------------------------------------------------------------------------

/// Little-endian u32 bytes.
fn le4(v: u32) -> [u8; 4] {
    v.to_le_bytes()
}

/// The on-disk flags: little endian + UTF-8.
const FLAGS: u32 = 0x03;

/// Builds a minimal archive whose root list contains one object holding
/// `params`. Payloads follow the records and are 4-byte aligned, exactly as
/// the owned writer lays them out. Buffer element counts are stored at
/// `payload_offset - 4` for every buffer type.
#[cfg(feature = "std")]
fn build_archive(data_type: &str, object_name: &str, params: &[(&str, OwnedParameter)]) -> Vec<u8> {
    let mut out = vec![0; 0x30];

    // data_type string at 0x30, NUL-terminated, aligned to 4.
    out.extend_from_slice(data_type.as_bytes());
    out.push(0);
    while out.len() % 4 != 0 {
        out.push(0);
    }

    // Root list record: one child object, no child lists.
    let root_offset = out.len() as u32;
    out.extend_from_slice(&le4(aamp::hash_name("param_root")));
    out.extend_from_slice(&le4(0)); // lists: offset 0, count 0
    out.extend_from_slice(&le4(3 | (1 << 16))); // objects: offset 3 words, count 1

    // Object record: its parameters follow immediately (2 words later).
    out.extend_from_slice(&le4(aamp::hash_name(object_name)));
    out.extend_from_slice(&le4(2 | ((params.len() as u32) << 16)));

    // Parameter records (placeholders, patched after payload sizes are known).
    let params_start = out.len();
    for _ in params {
        out.extend_from_slice(&[0u8; 8]);
    }

    // Payloads, 4-byte aligned. Buffer element counts are stored at
    // `payload_offset - 4` for every buffer type, so the block starts four
    // bytes before the advertised payload.
    let mut data_offsets: Vec<usize> = Vec::with_capacity(params.len());
    let mut type_ids: Vec<u8> = Vec::with_capacity(params.len());
    for (_, param) in params {
        let (type_id, bytes) = payload_bytes(param);
        let block_start = out.len();
        let is_buffer = matches!(type_id, 13 | 14 | 18 | 19);
        out.extend_from_slice(&bytes);
        while out.len() % 4 != 0 {
            out.push(0);
        }
        type_ids.push(type_id);
        data_offsets.push(if is_buffer {
            block_start + 4
        } else {
            block_start
        });
    }

    // Patch param records.
    let mut pos = params_start;
    for (i, (name, _param)) in params.iter().enumerate() {
        let record = pos;
        let word_offset = (data_offsets[i] - record) / 4;
        out[record..record + 4].copy_from_slice(&le4(aamp::hash_name(name)));
        out[record + 4..record + 8]
            .copy_from_slice(&le4((type_ids[i] as u32) << 24 | word_offset as u32));
        pos += 8;
    }

    // Header.
    out[0..4].copy_from_slice(b"AAMP");
    out[4..8].copy_from_slice(&le4(2));
    out[8..12].copy_from_slice(&le4(FLAGS));
    let file_size = out.len() as u32;
    out[0x0c..0x10].copy_from_slice(&le4(file_size));
    out[0x10..0x14].copy_from_slice(&le4(0)); // pio_version
    out[0x14..0x18].copy_from_slice(&le4(root_offset - 0x30));
    out[0x18..0x1c].copy_from_slice(&le4(1)); // num_lists (root)
    out[0x1c..0x20].copy_from_slice(&le4(1)); // num_objects
    out[0x20..0x24].copy_from_slice(&le4(params.len() as u32));
    out[0x24..0x28].copy_from_slice(&le4(0)); // data_section_size
    out[0x28..0x2c].copy_from_slice(&le4(0)); // string_section_size
    out[0x2c..0x30].copy_from_slice(&le4(0)); // unknown_section_size
    out
}

#[cfg(feature = "std")]
fn payload_bytes(param: &OwnedParameter) -> (u8, Vec<u8>) {
    match param {
        OwnedParameter::Bool(b) => (0, (*b as u32).to_le_bytes().to_vec()),
        OwnedParameter::F32(f) => (1, f.to_bits().to_le_bytes().to_vec()),
        OwnedParameter::I32(i) => (2, i.to_le_bytes().to_vec()),
        OwnedParameter::U32(u) => (17, u.to_le_bytes().to_vec()),
        OwnedParameter::Vec2(v) => {
            let mut bytes = Vec::with_capacity(8);
            bytes.extend_from_slice(&v.x.to_bits().to_le_bytes());
            bytes.extend_from_slice(&v.y.to_bits().to_le_bytes());
            (3, bytes)
        }
        OwnedParameter::Vec3(v) => {
            let mut bytes = Vec::with_capacity(12);
            bytes.extend_from_slice(&v.x.to_bits().to_le_bytes());
            bytes.extend_from_slice(&v.y.to_bits().to_le_bytes());
            bytes.extend_from_slice(&v.z.to_bits().to_le_bytes());
            (4, bytes)
        }
        OwnedParameter::Vec4(v) => {
            let mut bytes = Vec::with_capacity(16);
            bytes.extend_from_slice(&v.x.to_bits().to_le_bytes());
            bytes.extend_from_slice(&v.y.to_bits().to_le_bytes());
            bytes.extend_from_slice(&v.z.to_bits().to_le_bytes());
            bytes.extend_from_slice(&v.t.to_bits().to_le_bytes());
            (5, bytes)
        }
        OwnedParameter::Color(c) => {
            let mut bytes = Vec::with_capacity(16);
            bytes.extend_from_slice(&c.r.to_bits().to_le_bytes());
            bytes.extend_from_slice(&c.g.to_bits().to_le_bytes());
            bytes.extend_from_slice(&c.b.to_bits().to_le_bytes());
            bytes.extend_from_slice(&c.a.to_bits().to_le_bytes());
            (6, bytes)
        }
        OwnedParameter::Quat(q) => {
            let mut bytes = Vec::with_capacity(16);
            bytes.extend_from_slice(&q.a.to_bits().to_le_bytes());
            bytes.extend_from_slice(&q.b.to_bits().to_le_bytes());
            bytes.extend_from_slice(&q.c.to_bits().to_le_bytes());
            bytes.extend_from_slice(&q.d.to_bits().to_le_bytes());
            (16, bytes)
        }
        OwnedParameter::String32(s) => (7, string_bytes(s.as_str())),
        OwnedParameter::String64(s) => (8, string_bytes(s.as_str())),
        OwnedParameter::String256(s) => (15, string_bytes(s.as_str())),
        OwnedParameter::StringRef(s) => (20, string_bytes(s.as_str())),
        OwnedParameter::Curve1(curves) => curve_payload(9, curves.as_ref()),
        OwnedParameter::Curve2(curves) => curve_payload(10, curves.as_ref()),
        OwnedParameter::Curve3(curves) => curve_payload(11, curves.as_ref()),
        OwnedParameter::Curve4(curves) => curve_payload(12, curves.as_ref()),
        OwnedParameter::BufferInt(v) => {
            let mut chunks: Vec<Vec<u8>> = Vec::with_capacity(v.len());
            for &i in v {
                chunks.push(i.to_le_bytes().to_vec());
            }
            buffer_payload(13, chunks)
        }
        OwnedParameter::BufferF32(v) => {
            let mut chunks: Vec<Vec<u8>> = Vec::with_capacity(v.len());
            for &f in v {
                chunks.push(f.to_bits().to_le_bytes().to_vec());
            }
            buffer_payload(14, chunks)
        }
        OwnedParameter::BufferU32(v) => {
            let mut chunks: Vec<Vec<u8>> = Vec::with_capacity(v.len());
            for &u in v {
                chunks.push(u.to_le_bytes().to_vec());
            }
            buffer_payload(18, chunks)
        }
        OwnedParameter::BufferBinary(v) => {
            let mut bytes = (v.len() as u32).to_le_bytes().to_vec();
            bytes.extend_from_slice(v);
            (19, bytes)
        }
    }
}

#[cfg(feature = "std")]
fn curve_payload(type_id: u8, curves: &[roead::types::Curve]) -> (u8, Vec<u8>) {
    let mut bytes = Vec::with_capacity(curves.len() * 0x80);
    for curve in curves {
        bytes.extend_from_slice(&curve.a.to_le_bytes());
        bytes.extend_from_slice(&curve.b.to_le_bytes());
        for f in &curve.floats {
            bytes.extend_from_slice(&f.to_bits().to_le_bytes());
        }
    }
    (type_id, bytes)
}

#[cfg(feature = "std")]
fn buffer_payload(type_id: u8, chunks: Vec<Vec<u8>>) -> (u8, Vec<u8>) {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&(chunks.len() as u32).to_le_bytes());
    for chunk in chunks {
        bytes.extend_from_slice(&chunk);
    }
    (type_id, bytes)
}

#[cfg(feature = "std")]
fn string_bytes(s: &str) -> Vec<u8> {
    let mut bytes = s.as_bytes().to_vec();
    bytes.push(0);
    bytes
}

// ---------------------------------------------------------------------------
// Comparison helpers: borrowed vs owned
// ---------------------------------------------------------------------------

#[cfg(feature = "std")]
fn compare_curve(borrowed: &roead::types::Curve, owned: &roead::types::Curve) {
    assert_eq!(borrowed.a, owned.a);
    assert_eq!(borrowed.b, owned.b);
    for (x, y) in borrowed.floats.iter().zip(owned.floats.iter()) {
        assert_eq!(x.to_bits(), y.to_bits());
    }
}

#[cfg(feature = "std")]
fn compare_buffer<'a, T>(borrowed: &Buffer<'a, T>, owned: impl ExactSizeIterator<Item = T> + Clone)
where
    T: BufferElem + Copy + PartialEq + core::fmt::Debug + 'a,
{
    assert_eq!(borrowed.len(), owned.clone().len());
    for (x, y) in borrowed.iter().zip(owned) {
        assert_eq!(x, y);
    }
}

#[cfg(feature = "std")]
fn compare_param(borrowed: &Parameter<'_>, owned: &OwnedParameter) {
    match (borrowed, owned) {
        (Parameter::Bool(b), OwnedParameter::Bool(o)) => assert_eq!(b, o),
        (Parameter::F32(b), OwnedParameter::F32(o)) => assert_eq!(b.to_bits(), o.to_bits()),
        (Parameter::I32(b), OwnedParameter::I32(o)) => assert_eq!(b, o),
        (Parameter::U32(b), OwnedParameter::U32(o)) => assert_eq!(b, o),
        (Parameter::Vec2(b), OwnedParameter::Vec2(o)) => {
            assert_eq!(b.x.to_bits(), o.x.to_bits());
            assert_eq!(b.y.to_bits(), o.y.to_bits());
        }
        (Parameter::Vec3(b), OwnedParameter::Vec3(o)) => {
            assert_eq!(b.x.to_bits(), o.x.to_bits());
            assert_eq!(b.y.to_bits(), o.y.to_bits());
            assert_eq!(b.z.to_bits(), o.z.to_bits());
        }
        (Parameter::Vec4(b), OwnedParameter::Vec4(o)) => {
            assert_eq!(b.x.to_bits(), o.x.to_bits());
            assert_eq!(b.y.to_bits(), o.y.to_bits());
            assert_eq!(b.z.to_bits(), o.z.to_bits());
            assert_eq!(b.t.to_bits(), o.t.to_bits());
        }
        (Parameter::Color(b), OwnedParameter::Color(o)) => {
            assert_eq!(b.r.to_bits(), o.r.to_bits());
            assert_eq!(b.g.to_bits(), o.g.to_bits());
            assert_eq!(b.b.to_bits(), o.b.to_bits());
            assert_eq!(b.a.to_bits(), o.a.to_bits());
        }
        (Parameter::Quat(b), OwnedParameter::Quat(o)) => {
            assert_eq!(b.a.to_bits(), o.a.to_bits());
            assert_eq!(b.b.to_bits(), o.b.to_bits());
            assert_eq!(b.c.to_bits(), o.c.to_bits());
            assert_eq!(b.d.to_bits(), o.d.to_bits());
        }
        (Parameter::String32(_), OwnedParameter::String32(_))
        | (Parameter::String64(_), OwnedParameter::String64(_))
        | (Parameter::String256(_), OwnedParameter::String256(_))
        | (Parameter::StringRef(_), OwnedParameter::StringRef(_)) => {
            assert_eq!(borrowed.as_str().unwrap(), owned.as_str().unwrap());
        }
        (Parameter::Curve1(b), OwnedParameter::Curve1(o)) => {
            assert_eq!(b.len(), o.len());
            compare_curve(&b.get(0).unwrap(), &o[0]);
        }
        (Parameter::Curve2(_), OwnedParameter::Curve2(_))
        | (Parameter::Curve3(_), OwnedParameter::Curve3(_))
        | (Parameter::Curve4(_), OwnedParameter::Curve4(_)) => {
            let borrowed_curves: Vec<roead::types::Curve> = match borrowed {
                Parameter::Curve2(c) => c.iter().collect(),
                Parameter::Curve3(c) => c.iter().collect(),
                Parameter::Curve4(c) => c.iter().collect(),
                _ => unreachable!(),
            };
            let owned_curves: Vec<roead::types::Curve> = match owned {
                OwnedParameter::Curve2(c) => c.to_vec(),
                OwnedParameter::Curve3(c) => c.to_vec(),
                OwnedParameter::Curve4(c) => c.to_vec(),
                _ => unreachable!(),
            };
            let n = borrowed_curves.len();
            assert_eq!(n, owned_curves.len());
            assert_eq!(borrowed_curves.len(), owned_curves.len());
            for (x, y) in borrowed_curves.iter().zip(owned_curves.iter()) {
                compare_curve(x, y);
            }
        }
        (Parameter::BufferInt(b), OwnedParameter::BufferInt(o)) => {
            compare_buffer(b, o.iter().copied());
        }
        (Parameter::BufferF32(b), OwnedParameter::BufferF32(o)) => {
            assert_eq!(b.len(), o.len());
            for (x, y) in b.iter().zip(o.iter()) {
                assert_eq!(x.to_bits(), y.to_bits());
            }
        }
        (Parameter::BufferU32(b), OwnedParameter::BufferU32(o)) => {
            compare_buffer(b, o.iter().copied());
        }
        (Parameter::BufferBinary(b), OwnedParameter::BufferBinary(o)) => {
            assert_eq!(b.as_bytes().unwrap(), o.as_slice());
        }
        _ => panic!("type mismatch: {borrowed:?} vs {owned:?}"),
    }
}

#[cfg(feature = "std")]
fn compare_object(borrowed: &ParameterObject<'_>, owned: &aamp::ParameterObject) {
    assert_eq!(borrowed.len(), owned.len());
    let mut borrowed_iter = borrowed.iter();
    let mut owned_iter = owned.iter();
    loop {
        match (borrowed_iter.next(), owned_iter.next()) {
            (None, None) => break,
            (Some((bh, bp)), Some((oh, op))) => {
                assert_eq!(bh, *oh);
                compare_param(&bp, op);
            }
            _ => panic!("object iteration length mismatch"),
        }
    }
    // Duplicate hashes: last wins in both.
    for (name, _) in borrowed.iter() {
        compare_param(&borrowed.get(name).unwrap(), owned.get(name).unwrap());
    }
}

#[cfg(feature = "std")]
fn compare_list(borrowed: &ParameterList<'_>, owned: &aamp::ParameterList) {
    assert_eq!(borrowed.lists_len(), owned.lists.len());
    assert_eq!(borrowed.objects_len(), owned.objects.len());
    let mut bl = borrowed.lists().iter();
    let mut ol = owned.lists.iter();
    loop {
        match (bl.next(), ol.next()) {
            (None, None) => break,
            (Some((bh, bl)), Some((oh, ol))) => {
                assert_eq!(bh, *oh);
                compare_list(&bl, ol);
            }
            _ => panic!("list iteration length mismatch"),
        }
    }
    let mut bo = borrowed.objects().iter();
    let mut oo = owned.objects.iter();
    loop {
        match (bo.next(), oo.next()) {
            (None, None) => break,
            (Some((bh, bo)), Some((oh, op))) => {
                assert_eq!(bh, *oh);
                compare_object(&bo, op);
            }
            _ => panic!("object iteration length mismatch"),
        }
    }
}

#[cfg(feature = "std")]
fn compare_pio(borrowed: &ParameterIO<'_>, owned: &OwnedParameterIO) {
    assert_eq!(borrowed.version, owned.version);
    assert_eq!(
        borrowed.data_type.as_str().unwrap(),
        owned.data_type.as_str()
    );
    compare_list(&borrowed.param_root, &owned.param_root);
}

// ---------------------------------------------------------------------------
// Synthetic fixtures: every parameter variant
// ---------------------------------------------------------------------------

#[test]
#[cfg(feature = "std")]
fn synthetic_every_variant() {
    use roead::types::{Color, Quat, Vector2f, Vector3f, Vector4f};

    let params: Vec<(&str, OwnedParameter)> = vec![
        ("Flag", OwnedParameter::Bool(true)),
        ("Pi", OwnedParameter::F32(core::f32::consts::PI)),
        ("Count", OwnedParameter::I32(-17)),
        ("Unsigned", OwnedParameter::U32(0xDEADBEEF)),
        ("Vec2", OwnedParameter::Vec2(Vector2f { x: 1.0, y: 2.0 })),
        (
            "Vec3",
            OwnedParameter::Vec3(Vector3f {
                x: 1.0,
                y: 2.0,
                z: 3.0,
            }),
        ),
        (
            "Vec4",
            OwnedParameter::Vec4(Vector4f {
                x: 1.0,
                y: 2.0,
                z: 3.0,
                t: 4.0,
            }),
        ),
        (
            "Color",
            OwnedParameter::Color(Color {
                r: 0.1,
                g: 0.2,
                b: 0.3,
                a: 0.4,
            }),
        ),
        (
            "Quat",
            OwnedParameter::Quat(Quat {
                a: 1.0,
                b: 0.0,
                c: 0.0,
                d: 0.0,
            }),
        ),
        ("Str32", OwnedParameter::String32("hello32".into())),
        (
            "Str64",
            OwnedParameter::String64(Box::new("hello64".into())),
        ),
        (
            "Str256",
            OwnedParameter::String256(Box::new("hello256".into())),
        ),
        ("StrRef", OwnedParameter::StringRef("hello ref".into())),
        (
            "Curve1",
            OwnedParameter::Curve1(Box::new([roead::types::Curve {
                a: 1,
                b: 2,
                floats: [1.5; 30],
            }])),
        ),
        (
            "Curve4",
            OwnedParameter::Curve4(Box::new([
                roead::types::Curve {
                    a: 3,
                    b: 4,
                    floats: [1.5; 30],
                },
                roead::types::Curve {
                    a: 5,
                    b: 6,
                    floats: [1.5; 30],
                },
                roead::types::Curve {
                    a: 7,
                    b: 8,
                    floats: [1.5; 30],
                },
                roead::types::Curve {
                    a: 9,
                    b: 10,
                    floats: [1.5; 30],
                },
            ])),
        ),
        ("BufferInt", OwnedParameter::BufferInt(vec![-1, 0, 1])),
        ("BufferF32", OwnedParameter::BufferF32(vec![0.5, 1.5, 2.5])),
        ("BufferU32", OwnedParameter::BufferU32(vec![1, 2, 3])),
        (
            "BufferBinary",
            OwnedParameter::BufferBinary(vec![0x00, 0x01, 0x02, 0xFF]),
        ),
    ];

    let bytes = build_archive("xml", "TestObj", &params);
    let pio = ParameterIO::from_binary(&bytes).unwrap();
    assert_eq!(pio.version, 0);
    assert_eq!(pio.data_type.as_str().unwrap(), "xml");

    let obj = pio.param_root.object("TestObj").unwrap();
    assert_eq!(obj.len(), params.len());
    for (i, (name, expected)) in params.iter().enumerate() {
        let bh = obj.get(*name).unwrap();
        compare_param(&bh, expected);
        let (ih, bp) = obj.iter().nth(i).unwrap();
        assert_eq!(ih, aamp::hash_name(name).into());
        compare_param(&bp, expected);
    }

    // Wrong-type accessors fail.
    let first = obj.get(params[0].0).unwrap();
    assert!(first.as_f32().is_err());

    // ParameterListing through the root IO matches the owned model.
    let owned = OwnedParameterIO::from_binary(&bytes).unwrap();
    compare_list(&pio.param_root, &owned.param_root);
}

// ---------------------------------------------------------------------------
// Differential test over the committed corpus
// ---------------------------------------------------------------------------

#[test]
#[cfg(feature = "std")]
fn corpus_differential() {
    let dir = std::fs::read_dir("test/aamp").unwrap();
    let mut visited = 0usize;
    for entry in dir {
        let entry = entry.unwrap();
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if path.extension().and_then(|s| s.to_str()) == Some("yml") {
            continue;
        }
        if !fixture_within_limit(&path) {
            continue;
        }
        if fixture_budget_exhausted(visited) {
            break;
        }
        visited += 1;
        let data = std::fs::read(&path).unwrap();
        let borrowed = ParameterIO::from_binary(&data)
            .unwrap_or_else(|e| panic!("borrowed parse of {} failed: {e}", path.display()));
        let owned = OwnedParameterIO::from_binary(&data)
            .unwrap_or_else(|e| panic!("owned parse of {} failed: {e}", path.display()));
        compare_pio(&borrowed, &owned);
    }
}

// ---------------------------------------------------------------------------
// Borrowed -> owned `to_owned` materialization: differential coverage
// ---------------------------------------------------------------------------

#[test]
#[cfg(feature = "std")]
fn to_owned_every_variant() {
    use roead::types::{Color, Quat, Vector2f, Vector3f, Vector4f};

    let params: Vec<(&str, OwnedParameter)> = vec![
        ("Flag", OwnedParameter::Bool(true)),
        ("Pi", OwnedParameter::F32(core::f32::consts::PI)),
        ("Count", OwnedParameter::I32(-17)),
        ("Unsigned", OwnedParameter::U32(0xDEADBEEF)),
        ("Vec2", OwnedParameter::Vec2(Vector2f { x: 1.0, y: 2.0 })),
        (
            "Vec3",
            OwnedParameter::Vec3(Vector3f {
                x: 1.0,
                y: 2.0,
                z: 3.0,
            }),
        ),
        (
            "Vec4",
            OwnedParameter::Vec4(Vector4f {
                x: 1.0,
                y: 2.0,
                z: 3.0,
                t: 4.0,
            }),
        ),
        (
            "Color",
            OwnedParameter::Color(Color {
                r: 0.1,
                g: 0.2,
                b: 0.3,
                a: 0.4,
            }),
        ),
        (
            "Quat",
            OwnedParameter::Quat(Quat {
                a: 1.0,
                b: 0.0,
                c: 0.0,
                d: 0.0,
            }),
        ),
        ("Str32", OwnedParameter::String32("hello32".into())),
        (
            "Str64",
            OwnedParameter::String64(Box::new("hello64".into())),
        ),
        (
            "Str256",
            OwnedParameter::String256(Box::new("hello256".into())),
        ),
        ("StrRef", OwnedParameter::StringRef("hello ref".into())),
        (
            "Curve1",
            OwnedParameter::Curve1(Box::new([roead::types::Curve {
                a: 1,
                b: 2,
                floats: [1.5; 30],
            }])),
        ),
        (
            "Curve4",
            OwnedParameter::Curve4(Box::new([
                roead::types::Curve {
                    a: 3,
                    b: 4,
                    floats: [1.5; 30],
                },
                roead::types::Curve {
                    a: 5,
                    b: 6,
                    floats: [1.5; 30],
                },
                roead::types::Curve {
                    a: 7,
                    b: 8,
                    floats: [1.5; 30],
                },
                roead::types::Curve {
                    a: 9,
                    b: 10,
                    floats: [1.5; 30],
                },
            ])),
        ),
        ("BufferInt", OwnedParameter::BufferInt(vec![-1, 0, 1])),
        ("BufferF32", OwnedParameter::BufferF32(vec![0.5, 1.5, 2.5])),
        ("BufferU32", OwnedParameter::BufferU32(vec![1, 2, 3])),
        (
            "BufferBinary",
            OwnedParameter::BufferBinary(vec![0x00, 0x01, 0x02, 0xFF]),
        ),
    ];

    let bytes = build_archive("xml", "TestObj", &params);
    let borrowed = ParameterIO::from_binary(&bytes).unwrap();
    let materialized = borrowed.to_owned();
    let owned = OwnedParameterIO::from_binary(&bytes).unwrap();
    assert_eq!(materialized, owned);

    // Dropping the borrowed input after materialization must not affect the
    // owned value (it is fully copied, not referencing the source buffer).
    drop(bytes);
    assert_eq!(materialized, owned);
    assert_eq!(
        aamp::ParameterListing::object(&materialized.param_root, "TestObj")
            .unwrap()
            .len(),
        params.len()
    );
}

#[test]
#[cfg(feature = "std")]
fn to_owned_corpus_differential() {
    let dir = std::fs::read_dir("test/aamp").unwrap();
    let mut visited = 0usize;
    for entry in dir {
        let entry = entry.unwrap();
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if path.extension().and_then(|s| s.to_str()) == Some("yml") {
            continue;
        }
        if !fixture_within_limit(&path) {
            continue;
        }
        if fixture_budget_exhausted(visited) {
            break;
        }
        visited += 1;
        let data = std::fs::read(&path).unwrap();
        let borrowed = ParameterIO::from_binary(&data)
            .unwrap_or_else(|e| panic!("borrowed parse of {} failed: {e}", path.display()));
        let materialized = borrowed.to_owned();
        let owned = OwnedParameterIO::from_binary(&data)
            .unwrap_or_else(|e| panic!("owned parse of {} failed: {e}", path.display()));
        assert_eq!(
            materialized,
            owned,
            "to_owned mismatch for {}",
            path.display()
        );
    }
}

#[test]
#[cfg(feature = "std")]
fn to_owned_duplicate_hashes() {
    let params: Vec<(&str, OwnedParameter)> = vec![
        ("Dup", OwnedParameter::U32(1)),
        ("Dup", OwnedParameter::U32(2)),
        ("Dup", OwnedParameter::U32(3)),
        ("Other", OwnedParameter::Bool(true)),
    ];
    let bytes = build_archive("xml", "DupObj", &params);
    let borrowed = ParameterIO::from_binary(&bytes).unwrap();
    let materialized = borrowed.param_root.to_owned();
    let owned = OwnedParameterIO::from_binary(&bytes).unwrap();
    assert_eq!(materialized, owned.param_root);

    // Last value wins at the original insertion position: IndexMap keeps the
    // first key's position but updates the value, so iteration yields Dup once
    // (at position 0) with value 3, then Other at position 1.
    let entries: Vec<_> = materialized.objects.iter().collect();
    assert_eq!(entries.len(), 1);
    let (_name, obj) = &entries[0];
    let obj_entries: Vec<_> = obj.iter().collect();
    assert_eq!(obj_entries.len(), 2);
    assert_eq!(obj_entries[0].0.hash(), aamp::hash_name("Dup"));
    assert_eq!(obj_entries[0].1.as_u32().unwrap(), 3);
    assert_eq!(obj_entries[1].0.hash(), aamp::hash_name("Other"));
    assert!(obj_entries[1].1.as_bool().unwrap());
}

// ---------------------------------------------------------------------------
// Duplicate hashes: last wins in `get`, iteration exposes every entry
// ---------------------------------------------------------------------------

#[test]
#[cfg(feature = "std")]
fn duplicate_hashes_last_wins() {
    let params: Vec<(&str, OwnedParameter)> = vec![
        ("Dup", OwnedParameter::U32(1)),
        ("Dup", OwnedParameter::U32(2)),
        ("Dup", OwnedParameter::U32(3)),
        ("Other", OwnedParameter::Bool(true)),
    ];
    let bytes = build_archive("xml", "DupObj", &params);
    let pio = ParameterIO::from_binary(&bytes).unwrap();
    let obj = pio.param_root.object("DupObj").unwrap();
    assert_eq!(obj.len(), 4);
    compare_param(&obj.get("Dup").unwrap(), &OwnedParameter::U32(3));
    let entries: Vec<_> = obj.iter().collect();
    assert_eq!(entries.len(), 4);
    assert_eq!(entries[2].1.as_u32().unwrap(), 3);
}

// ---------------------------------------------------------------------------
// SmartString name conversions
// ---------------------------------------------------------------------------

#[test]
#[cfg(all(feature = "std", feature = "smartstring"))]
fn smartstring_names_work_for_owned_and_borrowed_lookup() {
    use smartstring::alias::String as SmartString;

    let bytes = build_archive("xml", "SmartObj", &[("Param", OwnedParameter::U32(7))]);
    let object_name: SmartString = "SmartObj".into();
    let param_name: SmartString = "Param".into();

    let owned = OwnedParameterIO::from_binary(&bytes).unwrap();
    let owned_obj = aamp::ParameterListing::object(&owned.param_root, object_name.clone()).unwrap();
    assert_eq!(owned_obj.get(&param_name).unwrap().as_u32().unwrap(), 7);
    assert_eq!(
        owned_obj.get(param_name.clone()).unwrap().as_u32().unwrap(),
        7
    );

    let borrowed = ParameterIO::from_binary(&bytes).unwrap();
    let borrowed_obj = borrowed.param_root.object(&object_name).unwrap();
    assert_eq!(
        borrowed_obj
            .get(param_name.clone())
            .unwrap()
            .as_u32()
            .unwrap(),
        7
    );
    assert_eq!(borrowed_obj.get(&param_name).unwrap().as_u32().unwrap(), 7);
}

// ---------------------------------------------------------------------------
// Malformed input: no panics, always an error (core, no alloc)
// ---------------------------------------------------------------------------

fn expect_err(data: &[u8]) {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ParameterIO::from_binary(data)
    }));
    assert!(result.is_ok(), "panicked on malformed input");
    assert!(result.unwrap().is_err(), "expected error, got Ok");
}

#[test]
fn malformed_truncation() {
    expect_err(&[]);
    expect_err(&b"AAMP"[..]);
    expect_err(&b"AAMP\x02\x00\x00\x00"[..]); // version only
    expect_err(&b"AAMP\x02\x00\x00\x00\x03\x00\x00\x00"[..]); // version + flags
}

#[test]
fn malformed_bad_magic() {
    let mut doc = [0u8; 0x30];
    doc[0..4].copy_from_slice(b"XXXX");
    expect_err(&doc);
}

#[test]
fn malformed_bad_version() {
    let mut doc = valid_header();
    doc[4..8].copy_from_slice(&le4(3));
    expect_err(&doc);
}

#[test]
fn malformed_flags() {
    let mut doc = valid_header();
    doc[8..12].copy_from_slice(&le4(0x02)); // no little-endian bit
    expect_err(&doc);
    let mut doc = valid_header();
    doc[8..12].copy_from_slice(&le4(0x01)); // no UTF-8 bit
    expect_err(&doc);
}

#[test]
fn malformed_file_size() {
    let mut doc = valid_header();
    let oversize = (doc.len() + 64) as u32;
    doc[0x0c..0x10].copy_from_slice(&le4(oversize)); // claims more than we have
    expect_err(&doc);
}

#[test]
fn malformed_root_offset() {
    let mut doc = valid_header();
    doc[0x14..0x18].copy_from_slice(&le4(0x1000)); // pio offset past the end
    expect_err(&doc);
}

#[test]
fn malformed_root_name() {
    let mut doc = valid_header();
    doc[0x34..0x38].copy_from_slice(&le4(aamp::hash_name("not_root")));
    expect_err(&doc);
}

#[test]
#[cfg(feature = "std")]
fn malformed_bad_type_id() {
    let params = vec![("X", OwnedParameter::U32(7))];
    let mut doc = build_archive("xml", "Obj", &params);
    // Locate the parameter record through the on-disk offsets rather than
    // hardcoding a layout-dependent address.
    let root = 0x30 + u32::from_le_bytes(doc[0x14..0x18].try_into().unwrap()) as usize;
    let object_rel =
        u32::from_le_bytes(doc[root + 8..root + 12].try_into().unwrap()) as usize & 0xFFFF;
    let object = root + 4 * object_rel;
    let params_rel =
        u32::from_le_bytes(doc[object + 4..object + 8].try_into().unwrap()) as usize & 0xFFFF;
    let param = object + 4 * params_rel;
    // Type id is the high byte of offset_and_type, at record + 7.
    doc[param + 7] = 0xFF;
    expect_err(&doc);
}

#[test]
fn malformed_string_no_nul() {
    // data_type with no NUL terminator before the file_size boundary.
    let mut doc = valid_header();
    for b in &mut doc[0x30..0x40] {
        *b = b'A';
    }
    expect_err(&doc);
}

#[test]
#[cfg(feature = "std")]
fn malformed_buffer_payload_short() {
    // Truncate the last float element of the last (buffer) payload, keeping
    // file_size consistent so the reader must reject the payload itself.
    let params = vec![("Buf", OwnedParameter::BufferF32(vec![1.0]))];
    let mut doc = build_archive("xml", "Obj", &params);
    let len = doc.len();
    doc.truncate(len - 4);
    let new_len = doc.len() as u32;
    doc[0x0c..0x10].copy_from_slice(&le4(new_len));
    expect_err(&doc);
}

#[test]
fn malformed_cycle() {
    // Root list's single child list is itself: infinite recursion, caught by
    // the depth budget.
    let mut doc = valid_header();
    doc[0x38..0x3c].copy_from_slice(&le4(1 << 16)); // lists: offset 0 words, count 1
    expect_err(&doc);
}

#[test]
fn malformed_depth() {
    // 65 nested lists, the last referring back to itself.
    let mut doc = valid_header();
    let mut offset: u32 = 0x34;
    for level in 0u32..65 {
        let next = offset + 0x0c;
        doc.resize((next + 0x0c) as usize, 0);
        doc[offset as usize..offset as usize + 4]
            .copy_from_slice(&le4(aamp::hash_name(&format!("L{level}"))));
        if level == 64 {
            doc[offset as usize + 4..offset as usize + 8].copy_from_slice(&le4(1 << 16)); // child at offset 0: itself
        } else {
            doc[offset as usize + 4..offset as usize + 8].copy_from_slice(&le4(3 | (1 << 16))); // child at +3 words
        }
        doc[offset as usize + 8..offset as usize + 12].copy_from_slice(&le4(0));
        offset = next;
    }
    let doc_len = doc.len() as u32;
    doc[0x0c..0x10].copy_from_slice(&le4(doc_len));
    expect_err(&doc);
}

#[test]
fn malformed_trailing_bytes_are_ok() {
    let mut doc = valid_header();
    doc.extend_from_slice(&[0xAA, 0xBB, 0xCC, 0xDD]);
    let original_len = (doc.len() - 4) as u32;
    doc[0x0c..0x10].copy_from_slice(&le4(original_len));
    let pio = ParameterIO::from_binary(&doc).unwrap();
    assert_eq!(pio.param_root.lists_len(), 0);
}

#[test]
fn malformed_declared_bounds_reject_present_bytes() {
    // The root record extends past file_size even though the backing slice
    // still contains those bytes: declared bounds are authoritative.
    let mut doc = valid_header();
    doc[0x0c..0x10].copy_from_slice(&le4(0x3c));
    expect_err(&doc);
}

// ---------------------------------------------------------------------------
// Legacy final-alignment file_size tolerance
// ---------------------------------------------------------------------------

/// Aligns `len` up to a 4-byte boundary (mirrors `crate::util::align`).
fn align4(len: usize) -> usize {
    len + (4 - len % 4) % 4
}

#[test]
fn file_size_aligned_oversize_accepted() {
    // Build a valid archive, then append one byte so its physical length is
    // not 4-aligned.
    let params = vec![("X", OwnedParameter::U32(7))];
    let mut doc = build_archive("xml", "Obj", &params);
    doc.push(0);
    let true_len = doc.len();
    doc[0x0c..0x10].copy_from_slice(&le4(true_len as u32)); // declare true size

    let physical = doc.len();
    let aligned = align4(physical);
    assert!(
        aligned > physical,
        "physical length should not be 4-aligned"
    );
    assert!(aligned - physical <= 3, "alignment gap should be 1..=3");

    // Declaring file_size = align(len, 4) with no trailing pad bytes is
    // accepted; the physical length is the effective limit.
    doc[0x0c..0x10].copy_from_slice(&le4(aligned as u32));
    let pio = ParameterIO::from_binary(&doc).unwrap();
    assert_eq!(pio.param_root.object("Obj").unwrap().len(), 1);
}

#[test]
fn file_size_non_aligned_oversize_rejected() {
    let params = vec![("X", OwnedParameter::U32(7))];
    let mut doc = build_archive("xml", "Obj", &params);
    doc.push(0);
    let true_len = doc.len();
    doc[0x0c..0x10].copy_from_slice(&le4(true_len as u32)); // declare true size

    let physical = doc.len();

    // file_size = physical + 4 is not align(len, 4): rejected.
    doc[0x0c..0x10].copy_from_slice(&le4((physical + 4) as u32));
    expect_err(&doc);

    // Large oversize is still rejected (covers malformed_file_size-style case).
    doc[0x0c..0x10].copy_from_slice(&le4((physical + 100) as u32));
    expect_err(&doc);
}

// ---------------------------------------------------------------------------
// Yaz0 handling: the borrowed reader rejects it; decompressing first works
// ---------------------------------------------------------------------------

#[test]
#[cfg(all(feature = "std", feature = "yaz0"))]
fn yaz0_borrowed_rejects_explicit_decompress_works() {
    let params: Vec<(&str, OwnedParameter)> = vec![
        ("Kept", OwnedParameter::U32(42)),
        ("Gone", OwnedParameter::Bool(false)),
    ];
    let plain = build_archive("xml", "YazObj", &params);
    assert!(plain.starts_with(b"AAMP"));
    let compressed = roead::yaz0::compress(&plain);
    assert!(compressed.starts_with(b"Yaz0"));

    // The borrowed reader never allocates, so it rejects Yaz0 input.
    assert!(matches!(
        ParameterIO::from_binary(&compressed),
        Err(roead::Error::InvalidData(_))
    ));

    // Decompressing first and borrowing the result works.
    let decompressed = roead::yaz0::decompress(&compressed).unwrap();
    let kept = {
        let pio = ParameterIO::from_binary(&decompressed).unwrap();
        assert_eq!(pio.version, 0);
        assert_eq!(pio.data_type.as_str().unwrap(), "xml");
        let obj = pio.object("YazObj").unwrap();
        assert_eq!(obj.get("Kept").unwrap().as_u32().unwrap(), 42);
        // Child views borrow the input buffer, so they stay valid after the
        // parsed handle itself is gone.
        obj.get("Kept").unwrap()
    };
    assert_eq!(kept.as_u32().unwrap(), 42);

    // The owned reader still auto-decompresses Yaz0 input.
    use roead::aamp::ParameterListing as _;
    let owned = OwnedParameterIO::from_binary(&compressed).unwrap();
    assert_eq!(
        owned
            .object("YazObj")
            .unwrap()
            .get("Kept")
            .unwrap()
            .as_u32()
            .unwrap(),
        42
    );
}

#[test]
#[cfg(all(feature = "std", feature = "yaz0"))]
fn owned_yaz0_decompression_errors_are_preserved() {
    let plain = build_archive("xml", "YazObj", &[("Kept", OwnedParameter::U32(42))]);
    let mut malformed = roead::yaz0::compress(&plain);
    // Retain the Yaz0 magic but truncate the header, so decompression fails
    // before the owned reader sees any archive bytes.
    malformed.truncate(8);
    let expected = roead::yaz0::decompress(&malformed).err().unwrap();
    let actual = OwnedParameterIO::from_binary(&malformed).err().unwrap();
    assert_eq!(actual.to_string(), expected.to_string());
}

// ---------------------------------------------------------------------------
// Allocation count: uncompressed parse + traversal allocates nothing
// ---------------------------------------------------------------------------

#[cfg(feature = "std")]
mod alloc_count {
    use core::{
        alloc::{GlobalAlloc, Layout},
        cell::Cell,
    };
    use std::alloc::System;

    use super::*;

    struct CountingAllocator;

    thread_local! {
        static COUNT: Cell<usize> = const { Cell::new(0) };
    }

    fn bump() {
        let _ = COUNT.try_with(|count| count.set(count.get() + 1));
    }

    unsafe impl GlobalAlloc for CountingAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            bump();
            unsafe { System.alloc(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            unsafe { System.dealloc(ptr, layout) }
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            bump();
            unsafe { System.alloc_zeroed(layout) }
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            bump();
            unsafe { System.realloc(ptr, layout, new_size) }
        }
    }

    #[global_allocator]
    static ALLOC: CountingAllocator = CountingAllocator;

    #[test]
    fn uncompressed_parse_and_traverse_allocates_nothing() {
        use roead::types::Vector3f;

        let params: Vec<(&str, OwnedParameter)> = vec![
            ("Flag", OwnedParameter::Bool(true)),
            (
                "Vec3",
                OwnedParameter::Vec3(Vector3f {
                    x: 1.0,
                    y: 2.0,
                    z: 3.0,
                }),
            ),
            ("StrRef", OwnedParameter::StringRef("no-alloc".into())),
            ("BufferF32", OwnedParameter::BufferF32(vec![0.5, 1.5])),
            (
                "Curve2",
                OwnedParameter::Curve2(Box::new([
                    roead::types::Curve {
                        a: 1,
                        b: 2,
                        floats: [0.0; 30],
                    },
                    roead::types::Curve {
                        a: 3,
                        b: 4,
                        floats: [0.0; 30],
                    },
                ])),
            ),
        ];
        let bytes = build_archive("xml", "AllocObj", &params);

        COUNT.with(|count| count.set(0));
        let pio = ParameterIO::from_binary(&bytes).unwrap();
        let obj = pio.object("AllocObj").unwrap();
        for (_name, param) in obj.iter() {
            match param {
                Parameter::BufferF32(b) => {
                    assert_eq!(b.len(), 2);
                    assert_eq!(b.get(0).unwrap().to_bits(), 0x3F000000);
                    assert_eq!(b.get(1).unwrap().to_bits(), 0x3FC00000);
                }
                Parameter::Curve2(c) => {
                    assert_eq!(c.len(), 2);
                    let _ = c.iter().count();
                }
                Parameter::StringRef(s) => {
                    assert_eq!(s.as_str().unwrap(), "no-alloc");
                }
                _ => {}
            }
        }
        let _ = obj.len();
        let _ = obj.get("Flag").unwrap().as_bool().unwrap();
        let _ = pio.param_root.objects_len();
        let _ = pio.param_root.lists_len();
        assert_eq!(COUNT.with(|count| count.get()), 0);
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Smallest valid archive: header + "xml" data type + empty root list.
fn valid_header() -> Vec<u8> {
    let mut doc = vec![0u8; 0x40];
    doc[0..4].copy_from_slice(b"AAMP");
    doc[4..8].copy_from_slice(&le4(2));
    doc[8..12].copy_from_slice(&le4(FLAGS));
    doc[0x0c..0x10].copy_from_slice(&le4(0x40));
    doc[0x10..0x14].copy_from_slice(&le4(0));
    doc[0x14..0x18].copy_from_slice(&le4(4)); // pio_offset: root at 0x34
    doc[0x18..0x1c].copy_from_slice(&le4(1));
    doc[0x1c..0x20].copy_from_slice(&le4(0));
    doc[0x20..0x24].copy_from_slice(&le4(0));
    doc[0x30..0x33].copy_from_slice(b"xml");
    doc[0x34..0x38].copy_from_slice(&le4(aamp::hash_name("param_root")));
    doc
}
