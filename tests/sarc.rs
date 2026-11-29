//! Focused tests for the SARC core reader.
//!
//! These tests need the standard library (filesystem access, the test
//! harness). The Yaz0-dependent tests additionally need the `yaz0` feature.

#![cfg(feature = "std")]

#[cfg(feature = "yaz0")]
use roead::yaz0;
use roead::{
    Endian,
    sarc::{Sarc, SarcWriter},
};

const DUNGEON: &str = "test/sarc/Dungeon119.pack";
const SMALL_CORPUS: &[&str] = &[
    "test/sarc/ActorObserverByActorTagTag.sarc", // little-endian
    "test/sarc/A-1.00.sarc",                     // little-endian
    "test/sarc/test.sarc",                       // big-endian
    DUNGEON,                                     // big-endian
];

fn read_corpus(name: &str) -> Vec<u8> {
    std::fs::read(name).unwrap_or_else(|e| panic!("failed to read {name}: {e}"))
}

/// Miri interprets every operation instead of executing native code, which is
/// orders of magnitude slower than the compiled test. Only the small archive
/// is exercised there; the full corpus keeps running natively.
#[cfg(miri)]
fn corpus_available(name: &str) -> bool {
    std::fs::metadata(name)
        .map(|meta| meta.len() <= 8 * 1024)
        .unwrap_or(false)
}

#[cfg(not(miri))]
fn corpus_available(_name: &str) -> bool {
    true
}

/// The SARC name hash, replicated so tests can craft archives with known hashes.
fn test_hash_name(multiplier: u32, name: &str) -> u32 {
    let mut hash = 0u32;
    for byte in name.as_bytes() {
        hash = hash.wrapping_mul(multiplier).wrapping_add(*byte as u32);
    }
    hash
}

/// Builds a minimal, valid SARC archive from `(name, data)` pairs, storing
/// entries in the given order. The caller controls whether the name hashes
/// are sorted by choosing names accordingly.
fn build_sarc(endian: Endian, hash_multiplier: u32, files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = Vec::new();
    let put_u16 = |buf: &mut Vec<u8>, val: u16| {
        match endian {
            Endian::Big => buf.extend_from_slice(&val.to_be_bytes()),
            Endian::Little => buf.extend_from_slice(&val.to_le_bytes()),
        }
    };
    let put_u32 = |buf: &mut Vec<u8>, val: u32| {
        match endian {
            Endian::Big => buf.extend_from_slice(&val.to_be_bytes()),
            Endian::Little => buf.extend_from_slice(&val.to_le_bytes()),
        }
    };

    let mut names = Vec::new();
    let mut name_slots = Vec::new();
    for (name, _) in files {
        name_slots.push(names.len() / 4);
        names.extend_from_slice(name.as_bytes());
        names.push(0);
        while names.len() % 4 != 0 {
            names.push(0);
        }
    }

    let mut payloads = Vec::new();
    let mut data_begin = Vec::new();
    let mut data_end = Vec::new();
    for (_, bytes) in files {
        data_begin.push(payloads.len() as u32);
        payloads.extend_from_slice(bytes);
        data_end.push(payloads.len() as u32);
    }

    let num_files = files.len() as u16;
    let entries_offset = 0x20usize;
    let names_offset = entries_offset + 16 * files.len() + 8;
    let data_offset = (names_offset + names.len()) as u32;
    let file_size = data_offset + payloads.len() as u32;

    // SARC header.
    buf.extend_from_slice(b"SARC");
    put_u16(&mut buf, 0x14);
    match endian {
        Endian::Big => buf.extend_from_slice(&[0xFE, 0xFF]),
        Endian::Little => buf.extend_from_slice(&[0xFF, 0xFE]),
    }
    put_u32(&mut buf, file_size);
    put_u32(&mut buf, data_offset);
    put_u16(&mut buf, 0x0100);
    put_u16(&mut buf, 0);

    // SFAT header.
    buf.extend_from_slice(b"SFAT");
    put_u16(&mut buf, 0x0C);
    put_u16(&mut buf, num_files);
    put_u32(&mut buf, hash_multiplier);

    // SFAT entries.
    for i in 0..files.len() {
        put_u32(&mut buf, test_hash_name(hash_multiplier, files[i].0));
        put_u32(&mut buf, (1u32 << 24) | name_slots[i] as u32);
        put_u32(&mut buf, data_begin[i]);
        put_u32(&mut buf, data_end[i]);
    }

    // SFNT header.
    buf.extend_from_slice(b"SFNT");
    put_u16(&mut buf, 0x08);
    put_u16(&mut buf, 0);

    // Name table.
    buf.extend_from_slice(&names);

    // File data.
    buf.extend_from_slice(&payloads);
    buf
}

fn dungeon_names() -> &'static [&'static str] {
    &[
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
    ]
}

#[test]
fn dungeon119_corpus() {
    if !corpus_available(DUNGEON) {
        return;
    }
    let data = read_corpus(DUNGEON);
    let sarc = Sarc::new(&data).unwrap();
    assert_eq!(sarc.endian(), Endian::Big);
    assert_eq!(sarc.len(), 10);
    assert!(!sarc.is_empty());
    assert_eq!(sarc.guess_min_alignment(), 4);
    assert_eq!(sarc.data_offset(), 672);

    for name in dungeon_names().iter().copied() {
        let file = sarc
            .get(name)
            .unwrap_or_else(|| panic!("Could not find file {name}"));
        assert!(!file.data().is_empty(), "file {name} has no data");
        assert_eq!(&sarc[name], file.data());
        assert_eq!(
            sarc.try_get_data(name).unwrap(),
            Some(file.data()),
            "data lookup for {name}"
        );
        assert_eq!(sarc.get_data(name), Some(file.data()));
        assert_eq!(sarc.try_get(name).unwrap(), Some(file));
    }
    assert_eq!(sarc.get("Does/Not/Exist.sbfres"), None);
    assert_eq!(sarc.try_get("Does/Not/Exist.sbfres").unwrap(), None);
    assert_eq!(sarc.get_data("Does/Not/Exist.sbfres"), None);
    assert_eq!(sarc.try_get_data("Does/Not/Exist.sbfres").unwrap(), None);
}

#[test]
fn owned_borrowed_constructor_equivalence() {
    for path in SMALL_CORPUS {
        if !corpus_available(path) {
            continue;
        }
        let owned = read_corpus(path);
        let borrowed = Sarc::new(&owned).unwrap();
        let owned_arc = Sarc::new(owned.clone()).unwrap();
        assert_eq!(borrowed.endian(), owned_arc.endian());
        assert_eq!(borrowed.len(), owned_arc.len());
        assert_eq!(borrowed, owned_arc);
        for i in 0..borrowed.len() {
            let b = borrowed.file_at(i).unwrap();
            let o = owned_arc.file_at(i).unwrap();
            assert_eq!(b.index(), o.index());
            assert_eq!(b.name(), o.name());
            assert_eq!(b.data(), o.data());
        }
    }
}

#[test]
fn owned_and_cow_inputs_keep_archive_alive() {
    use std::borrow::Cow;

    let archive = build_sarc(Endian::Little, 0x65, &[("file.bin", b"payload")]);
    let owned = Sarc::new(archive.clone()).unwrap();
    let cow_owned = Sarc::new(Cow::Owned(archive.clone())).unwrap();
    {
        let cow_borrowed = Sarc::new(Cow::Borrowed(archive.as_slice())).unwrap();
        assert_eq!(
            cow_borrowed.get_data("file.bin"),
            Some(b"payload".as_slice())
        );
    }
    drop(archive);

    for sarc in [&owned, &cow_owned] {
        assert_eq!(sarc.get_data("file.bin"), Some(b"payload".as_slice()));
    }
}

#[test]
fn file_equality_ignores_backing_archive() {
    let little = Sarc::new(build_sarc(Endian::Little, 0x65, &[(
        "file.bin", b"payload",
    )]))
    .unwrap();
    let big = Sarc::new(build_sarc(Endian::Big, 0x65, &[("file.bin", b"payload")])).unwrap();

    assert_ne!(little, big);
    assert_eq!(little.file_at(0).unwrap(), big.file_at(0).unwrap());
}

#[test]
fn empty_archive() {
    let archive = build_sarc(Endian::Big, 0x65, &[]);
    let sarc = Sarc::new(&archive).unwrap();
    assert!(sarc.is_empty());
    assert_eq!(sarc.len(), 0);
    assert_eq!(sarc.files().len(), 0);
    assert_eq!(sarc.files().next(), None);
    assert!(sarc.file_at(0).is_err());
}

#[test]
fn file_index_matches_iteration() {
    // Regression test: `File::index()` must agree with iteration position and
    // with `file_at` (historically the first iterated file was numbered 1).
    for path in SMALL_CORPUS {
        if !corpus_available(path) {
            continue;
        }
        let data = read_corpus(path);
        let sarc = Sarc::new(&data).unwrap();
        let len = sarc.len();
        for (i, file) in sarc.files().enumerate() {
            assert_eq!(file.index(), i, "iteration index at {path}");
            let again = sarc.file_at(i).unwrap();
            assert_eq!(again.index(), i);
            assert_eq!(again.data(), file.data());
            assert_eq!(again.name(), file.name());
        }
        assert_eq!(sarc.files().len(), len);
        // Indexing past the end errors.
        assert!(sarc.file_at(len).is_err());
    }
}

#[test]
fn name_lookup_modes() {
    if !corpus_available(DUNGEON) {
        return;
    }
    let data = read_corpus(DUNGEON);
    let sarc = Sarc::new(&data).unwrap();
    let first = dungeon_names()[0];

    // `try_get` propagates structural errors (none here) but distinguishes
    // absence from failure.
    assert!(sarc.try_get(first).is_ok());
    assert_eq!(sarc.try_get("missing.name").unwrap(), None);

    // `get` swallows errors and returns `None` on absence.
    assert_eq!(sarc.get("missing.name"), None);

    // Every name resolves, and `file_at` agrees with `get`.
    for name in dungeon_names().iter().copied() {
        let file = sarc.get(name).unwrap();
        assert_eq!(sarc.file_at(file.index()).unwrap().name(), Some(name));
    }

    // Iteration is in binary (SFAT) order: name-hash ascending.
    let mut expected: Vec<&str> = dungeon_names().to_vec();
    expected.sort_by_key(|name| test_hash_name(0x65, name));
    let names: Vec<_> = sarc
        .files()
        .filter_map(|f| f.name().map(|n| n.to_string()))
        .collect();
    assert_eq!(names.len(), 10);
    assert_eq!(names, expected);
}

#[test]
fn writer_roundtrip_is_byte_identical() {
    for path in &SMALL_CORPUS[..3] {
        if !corpus_available(path) {
            continue;
        }
        // Both endiannesses (Big: Dungeon119/test.sarc; Little: ActorObserver/A-1.00).
        let data = read_corpus(path);
        let sarc = Sarc::new(&data).unwrap();
        let mut writer = SarcWriter::from_sarc(&sarc);
        let new_data = writer.to_binary();
        assert_eq!(
            new_data, data,
            "writer roundtrip of {path} must be byte-for-byte identical"
        );
        let new_sarc = Sarc::new(&new_data).unwrap();
        assert!(Sarc::are_files_equal(&sarc, &new_sarc), "{path}");
        assert_eq!(new_sarc.endian(), sarc.endian());
    }
}

#[cfg(feature = "yaz0")]
#[test]
fn auto_decompression_with_alloc_yaz0() {
    if !corpus_available(DUNGEON) {
        return;
    }
    let data = read_corpus(DUNGEON);
    let compressed = yaz0::compress(&data);
    assert!(compressed.starts_with(b"Yaz0"));

    // Auto-decompression: parsing the compressed input works and agrees with
    // parsing the uncompressed bytes.
    let from_compressed = Sarc::new(&compressed).unwrap();
    let from_uncompressed = Sarc::new(&data).unwrap();
    assert_eq!(from_compressed.endian(), from_uncompressed.endian());
    assert_eq!(from_compressed.len(), from_uncompressed.len());
    assert_eq!(from_compressed, from_uncompressed);
    for i in 0..from_compressed.len() {
        assert_eq!(
            from_compressed.file_at(i).unwrap().data(),
            from_uncompressed.file_at(i).unwrap().data()
        );
    }
}

#[cfg(feature = "yaz0")]
#[test]
fn caller_buffer_decompression() {
    let payload = b"This file payload is stored inside the SARC in Yaz0-compressed form.";
    let compressed = yaz0::compress(payload);
    let archive = build_sarc(Endian::Little, 0x65, &[("nested/file.bin", &compressed)]);
    let sarc = Sarc::new(&archive).unwrap();
    let file = sarc.get("nested/file.bin").unwrap();
    assert!(file.is_compressed());

    let mut small_buf = vec![0u8; payload.len() - 1];
    assert!(file.decompressed_data_into(&mut small_buf).is_err());

    let mut exact_buf = vec![0u8; payload.len()];
    assert_eq!(
        file.decompressed_data_into(&mut exact_buf).unwrap(),
        payload.len()
    );
    assert_eq!(&exact_buf, payload);

    let mut big_buf = vec![0u8; payload.len() + 16];
    assert_eq!(
        file.decompressed_data_into(&mut big_buf).unwrap(),
        payload.len()
    );

    // The allocating wrapper agrees with the caller-buffer version.
    let allocated = file.decompressed_data().unwrap();
    assert_eq!(&allocated, payload);
}

#[test]
fn unsorted_hash_table_uses_linear_scan() {
    // "alpha" hashes to 0x60578ae6, "beta" to 0x061492dc with multiplier 0x65:
    // storing them in that order leaves the table unsorted. SARC does not
    // promise sorted hashes, so the archive must still parse and look up by
    // name via a safe linear scan.
    let archive = build_sarc(Endian::Big, 0x65, &[("alpha", b"AAA"), ("beta", b"BBB")]);
    let sarc = Sarc::new(&archive).unwrap();
    assert_eq!(sarc.len(), 2);
    assert_eq!(sarc.file_at(0).unwrap().name(), Some("alpha"));
    assert_eq!(sarc.file_at(1).unwrap().name(), Some("beta"));
    assert_eq!(sarc.get("alpha").unwrap().data(), b"AAA");
    assert_eq!(sarc.get("beta").unwrap().data(), b"BBB");
    assert_eq!(sarc.get("gamma"), None);

    // Iteration stays in binary order regardless of hash order.
    let order: Vec<_> = sarc
        .files()
        .map(|f| f.name().unwrap().to_string())
        .collect();
    assert_eq!(order, vec!["alpha".to_string(), "beta".to_string()]);
}

fn assert_parse_error(bytes: &[u8]) {
    assert!(
        Sarc::new(bytes).is_err(),
        "expected parse failure for {bytes:02x?}"
    );
}

#[test]
fn malformed_headers() {
    // Bad magic.
    assert_parse_error(b"XXXX00000000000000000000000000000000");
    // Bad byte-order mark.
    let mut bom_bad = build_sarc(Endian::Big, 0x65, &[("a", b"x")]);
    bom_bad[6] = 0;
    bom_bad[7] = 0;
    assert_parse_error(&bom_bad);
    // Wrong header size.
    let mut hs_bad = build_sarc(Endian::Big, 0x65, &[("a", b"x")]);
    hs_bad[4] = 0x15;
    assert_parse_error(&hs_bad);
    // Wrong version.
    let mut ver_bad = build_sarc(Endian::Big, 0x65, &[("a", b"x")]);
    ver_bad[0x10] = 0x02;
    assert_parse_error(&ver_bad);
    // Claimed file size exceeds the data length.
    let mut fs_bad = build_sarc(Endian::Big, 0x65, &[("a", b"x")]);
    fs_bad[0x08] = 0xFF;
    assert_parse_error(&fs_bad);
    // Too many files (high bits of the count set).
    let mut nf_bad = build_sarc(Endian::Big, 0x65, &[("a", b"x")]);
    nf_bad[0x1A] = 0x40;
    assert_parse_error(&nf_bad);
}

#[test]
fn malformed_tables() {
    let valid = build_sarc(Endian::Big, 0x65, &[("a", b"x"), ("b", b"yy")]);

    // SFAT magic.
    let mut sfat_bad = valid.clone();
    sfat_bad[0x14..0x18].copy_from_slice(b"XXXX");
    assert_parse_error(&sfat_bad);
    // SFAT header size.
    let mut sfat_hs_bad = valid.clone();
    sfat_hs_bad[0x18] = 0x0D;
    assert_parse_error(&sfat_hs_bad);
    // Truncated entry table.
    assert_parse_error(&valid[..valid.len() - 1]);
    assert_parse_error(&valid[..0x20 + 16 - 1]);
    // SFNT magic.
    let mut sfnt_bad = valid.clone();
    let sfnt_off = 0x20 + 16 * 2;
    sfnt_bad[sfnt_off..sfnt_off + 4].copy_from_slice(b"XXXX");
    assert_parse_error(&sfnt_bad);
    // SFNT header size.
    let mut sfnt_hs_bad = valid.clone();
    sfnt_hs_bad[sfnt_off + 4] = 0x09;
    assert_parse_error(&sfnt_hs_bad);
}

#[test]
fn malformed_name_table_and_ranges() {
    let valid = build_sarc(Endian::Big, 0x65, &[("a", b"x")]);
    let names_offset = 0x28;
    let data_offset = names_offset + 4;

    // Name offset past the name table (big-endian: slot bytes at 0x26-0x27).
    let mut noff_bad = valid.clone();
    noff_bad[0x26] = 0x03;
    noff_bad[0x27] = 0xE8; // slot 1000 -> name offset 4000 past data_offset
    assert_parse_error(&noff_bad);

    // Name not NUL-terminated before the data section.
    let mut term_bad = build_sarc(Endian::Big, 0x65, &[("a", b"x")]);
    // Fill the name slot with non-NUL bytes so nothing terminates before
    // `data_offset`.
    for b in &mut term_bad[names_offset..data_offset] {
        *b = b'X';
    }
    assert_parse_error(&term_bad);

    // Name with invalid UTF-8.
    let mut utf8_bad = build_sarc(Endian::Big, 0x65, &[("a", b"a"), ("b", b"b")]);
    let second_name = names_offset + 4;
    utf8_bad[second_name] = 0xFF;
    assert_parse_error(&utf8_bad);

    // data_begin greater than data_end (big-endian: low bytes at 0x2B/0x2F).
    let mut range_bad = valid.clone();
    range_bad[0x2B] = 0x05;
    range_bad[0x2F] = 0x03; // begin = 5, end = 3
    assert_parse_error(&range_bad);

    // File data range past the end of the archive.
    let mut oob_bad = valid.clone();
    oob_bad[0x2C] = 0xFF;
    assert_parse_error(&oob_bad);
}

#[test]
fn truncation_at_boundaries() {
    let valid = build_sarc(Endian::Big, 0x65, &[("aa", b"AAAA"), ("bbbb", b"BBBBBBBB")]);
    let full = valid.len();

    // Every truncation below the full length must fail.
    let cut_points = [
        0,
        1,
        0x13, // just short of the complete header
        0x14, // header only, no SFAT
        0x1B, // inside the SFAT header
        0x20, // entries start
        full - 1,
        full - 10,
    ];
    for &cut in &cut_points {
        assert_parse_error(&valid[..cut]);
    }

    // The full archive parses.
    assert!(Sarc::new(&valid).is_ok());

    // Truncating inside the first file's data range must fail.
    let data_start = valid.len() - 8;
    assert_parse_error(&valid[..data_start]);
}

#[test]
fn file_size_boundary_trailing_bytes() {
    // Harmless trailing bytes after the declared file_size are accepted.
    let valid = build_sarc(Endian::Big, 0x65, &[("aa", b"AAAA"), ("bbbb", b"BBBBBBBB")]);
    let mut with_trailing = valid.clone();
    with_trailing.extend_from_slice(&[0x00, 0x01, 0x02, 0x03]);
    let sarc = Sarc::new(&with_trailing).unwrap();
    assert_eq!(sarc.len(), 2);
    assert_eq!(sarc.get("aa").unwrap().data(), b"AAAA");
    assert_eq!(sarc.get("bbbb").unwrap().data(), b"BBBBBBBB");

    // A file range that fits the slice but exceeds the declared file_size
    // must be rejected, even though trailing bytes make it physically present.
    let mut beyond_file_size = valid.clone();
    // Shrink the declared file_size to just past the first file's data, so the
    // second file's declared range lies beyond file_size but within the slice.
    let data_offset =
        u32::from_be_bytes([valid[0x0C], valid[0x0D], valid[0x0E], valid[0x0F]]) as usize;
    let first_file_end = data_offset + 4; // "AAAA" is 4 bytes
    let new_file_size = (first_file_end + 4) as u32; // exclude second file's data
    beyond_file_size[0x08] = (new_file_size >> 24) as u8;
    beyond_file_size[0x09] = (new_file_size >> 16) as u8;
    beyond_file_size[0x0A] = (new_file_size >> 8) as u8;
    beyond_file_size[0x0B] = new_file_size as u8;
    // The slice still contains both files' data, but file_size now cuts off
    // before the second file's range ends.
    assert_parse_error(&beyond_file_size);
}

#[test]
fn file_size_too_small() {
    // file_size smaller than the fixed headers must be rejected.
    let valid = build_sarc(Endian::Big, 0x65, &[("a", b"x")]);
    let mut too_small = valid.clone();
    too_small[0x08] = 0;
    too_small[0x09] = 0;
    too_small[0x0A] = 0;
    too_small[0x0B] = 0x14; // just the header, no SFAT
    assert_parse_error(&too_small);
}
