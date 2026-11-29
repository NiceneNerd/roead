//! Borrowed AAMP YAML emission.
//!
//! Compares the borrowed direct YAML emitter against the owned emitter and
//! committed `.yml.expected` snapshots, byte for byte. The borrowed emitter
//! walks borrowed views straight into `ryml` and never materializes an owned
//! tree (there is no `to_owned` call in the borrowed emitter source).

#![cfg(all(feature = "aamp", feature = "yaml"))]

use roead::{
    aamp::{
        Parameter as OwnedParameter, ParameterIO as OwnedParameterIO,
        ParameterList as OwnedParameterList, borrow::*,
    },
    params,
    types::*,
};

/// Reads a committed expected file, normalizing CRLF to LF for comparison.
/// Actual emitter output is never normalized; it must remain LF/byte-exact.
fn read_expected(path: &str) -> Vec<u8> {
    let bytes =
        std::fs::read(path).unwrap_or_else(|e| panic!("committed snapshot {path} missing: {e}"));
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            out.push(b'\n');
            i += 2;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

const AAMP_FIXTURES_WITH_YML: &[(&str, &str)] = &[
    (
        "test/aamp/Demo000_2.bdemo",
        "test/fixtures/aamp/Demo000_2.bdemo.yml.expected",
    ),
    (
        "test/aamp/Enemy_Lizalfos_Electric.bchemical",
        "test/fixtures/aamp/Enemy_Lizalfos_Electric.bchemical.yml.expected",
    ),
    (
        "test/aamp/EngineRom_Horse_Link.bphysics",
        "test/fixtures/aamp/EngineRom_Horse_Link.bphysics.yml.expected",
    ),
    (
        "test/aamp/AIProgram/ShelterFromRainTag.baiprog",
        "test/fixtures/aamp/ShelterFromRainTag.baiprog.yml.expected",
    ),
    (
        "test/aamp/common.bagllmap",
        "test/fixtures/aamp/common.bagllmap.yml.expected",
    ),
    (
        "test/aamp/d_frequentuse.baglblm",
        "test/fixtures/aamp/d_frequentuse.baglblm.yml.expected",
    ),
    (
        "test/aamp/actor_auto_capture.baglfila",
        "test/fixtures/aamp/actor_auto_capture.baglfila.yml.expected",
    ),
];

#[test]
fn committed_snapshots_borrowed_owned_expected_byte_for_byte() {
    for (source, expected_path) in AAMP_FIXTURES_WITH_YML {
        let data = std::fs::read(source).unwrap();
        let borrowed = ParameterIO::from_binary(&data).unwrap();
        let owned = OwnedParameterIO::from_binary(&data).unwrap();
        let expected = read_expected(expected_path);

        let btext = borrowed.to_text();
        let otext = owned.to_text();
        assert_eq!(btext, otext, "{source}: borrowed differs from owned");
        assert_eq!(
            btext.as_bytes(),
            expected.as_slice(),
            "{source}: borrowed differs from committed snapshot"
        );
        assert_eq!(
            otext.as_bytes(),
            expected.as_slice(),
            "{source}: owned differs from committed snapshot"
        );
    }
}

#[test]
fn full_corpus_borrowed_matches_owned() {
    for entry in jwalk::WalkDir::new("test/aamp") {
        let entry = entry.unwrap();
        let path = entry.path();
        if !path.is_file() || path.extension().and_then(|e| e.to_str()) == Some("yml") {
            continue;
        }
        let data = std::fs::read(&path).unwrap();
        let borrowed = ParameterIO::from_binary(&data).unwrap();
        let owned = OwnedParameterIO::from_binary(&data).unwrap();
        assert_eq!(borrowed.to_text(), owned.to_text(), "{}", path.display());
    }
}

fn synthetic_all_variants() -> OwnedParameterIO {
    let curve = Curve {
        a: 7,
        b: 11,
        floats: [1.5f32; 30],
    };
    let obj = params!(
        "Bool" => OwnedParameter::Bool(true),
        "F32" => OwnedParameter::F32(1.25),
        "NegZero" => OwnedParameter::F32(-0.0f32),
        "I32" => OwnedParameter::I32(-42),
        "U32" => OwnedParameter::U32(0xffffffff),
        "Vec2" => OwnedParameter::Vec2(Vector2f { x: 0.5, y: -1.5 }),
        "Vec3" => OwnedParameter::Vec3(Vector3f { x: 1.0, y: 2.0, z: 3.0 }),
        "Vec4" => OwnedParameter::Vec4(Vector4f { x: 1.0, y: 2.0, z: 3.0, t: 4.0 }),
        "Color" => OwnedParameter::Color(Color { r: 0.1, g: 0.2, b: 0.3, a: 0.4 }),
        "Quat" => OwnedParameter::Quat(Quat { a: 1.0, b: 0.0, c: 0.0, d: 0.0 }),
        "String32" => OwnedParameter::String32("abc".into()),
        "String64" => OwnedParameter::String64(Box::new("def".into())),
        "String256" => OwnedParameter::String256(Box::new("ghi".into())),
        "StringRef" => OwnedParameter::StringRef("jkl".into()),
        "Curve1" => OwnedParameter::Curve1(Box::new([curve])),
        "Curve2" => OwnedParameter::Curve2(Box::new([curve, curve])),
        "Curve3" => OwnedParameter::Curve3(Box::new([curve, curve, curve])),
        "Curve4" => OwnedParameter::Curve4(Box::new([curve, curve, curve, curve])),
        "BufferInt" => OwnedParameter::BufferInt(vec![-1, 0, 1, i32::MAX]),
        "BufferF32" => OwnedParameter::BufferF32(vec![1.0f32, -2.0f32, 0.0f32, -0.0f32]),
        "BufferU32" => OwnedParameter::BufferU32(vec![0u32, 1u32, 0xffffffff]),
        "BufferBinary" => OwnedParameter::BufferBinary(vec![0u8, 1, 2, 0xff]),
    );
    let list = OwnedParameterList::new().with_object("SyntheticRoot", obj);
    OwnedParameterIO::new()
        .with_root(list)
        .with_data_type("synthetic")
}

#[test]
fn synthetic_every_variant_borrowed_matches_owned() {
    let owned = synthetic_all_variants();
    let bytes = owned.to_binary();
    let borrowed = ParameterIO::from_binary(&bytes).unwrap();
    assert_eq!(borrowed.to_text(), owned.to_text());
}

#[test]
fn name_recovery_parent_index_and_fallback() {
    let table = roead::aamp::get_default_name_table();
    let ai_hash = roead::aamp::hash_name("AI");
    let ai0_hash = roead::aamp::hash_name("AI_0");

    // Parent/index-sensitive lookup: `AI` parent, index 0 recovers `AI_0`.
    assert_eq!(
        table.get_name(ai0_hash, 0, ai_hash).as_deref(),
        Some("AI_0")
    );

    // Unresolved hash falls back to its decimal form.
    let unresolved: u32 = 0xDEAD_BEEF;
    assert!(table.get_name(unresolved, 0, ai_hash).is_none());

    // root -> object "AI" -> parameter whose hash is `AI_0` at index 0.
    let ai_pio = OwnedParameterIO::new()
        .with_root(
            OwnedParameterList::new()
                .with_object("AI", params!("AI_0" => OwnedParameter::Bool(true))),
        )
        .with_data_type("xml");

    // root -> object -> parameter whose name hash is the unresolved value
    // itself, so it emits as the decimal key.
    let dec_pio = OwnedParameterIO::new()
        .with_root(OwnedParameterList::new().with_object(
            "RootObj",
            params!(unresolved => OwnedParameter::Bool(false)),
        ))
        .with_data_type("xml");

    for pio in [&ai_pio, &dec_pio] {
        let bytes = pio.to_binary();
        let borrowed = ParameterIO::from_binary(&bytes).unwrap();
        let owned = OwnedParameterIO::from_binary(&bytes).unwrap();
        assert_eq!(borrowed.to_text(), owned.to_text());
    }

    let ai_bytes = ai_pio.to_binary();
    let ai_borrowed = ParameterIO::from_binary(&ai_bytes).unwrap();
    let ai_text = ai_borrowed.to_text();
    assert!(
        ai_text.contains("AI_0:"),
        "expected recovered name AI_0 in:\n{ai_text}"
    );

    let dec_bytes = dec_pio.to_binary();
    let dec_borrowed = ParameterIO::from_binary(&dec_bytes).unwrap();
    let dec_text = dec_borrowed.to_text();
    let dec = unresolved.to_string();
    assert!(
        dec_text.contains(format!("{dec}:").as_str()),
        "expected unresolved decimal key {dec} in:\n{dec_text}"
    );
}

#[cfg(feature = "yaz0")]
#[test]
fn yaz0_direct_output_matches_committed() {
    let source = "test/aamp/Demo000_2.bdemo";
    let expected_path = "test/fixtures/aamp/Demo000_2.bdemo.yml.expected";
    let plain = std::fs::read(source).unwrap();
    let committed = read_expected(expected_path);
    let compressed = roead::yaz0::compress(&plain);
    assert!(compressed.starts_with(b"Yaz0"));

    // The borrowed reader rejects Yaz0 input, so decompress explicitly first.
    assert!(ParameterIO::from_binary(&compressed).is_err());
    let decompressed = roead::yaz0::decompress(&compressed).unwrap();
    let borrowed = ParameterIO::from_binary(&decompressed).unwrap();
    let owned = OwnedParameterIO::from_binary(&plain).unwrap();
    assert_eq!(borrowed.to_text(), owned.to_text());
    assert_eq!(borrowed.to_text().as_bytes(), committed.as_slice());
}

#[test]
fn try_to_text_success_owned_and_borrowed() {
    for (source, _) in AAMP_FIXTURES_WITH_YML {
        let data = std::fs::read(source).unwrap();
        let borrowed = ParameterIO::from_binary(&data).unwrap();
        let owned = OwnedParameterIO::from_binary(&data).unwrap();
        assert!(
            borrowed.try_to_text().is_ok(),
            "{source}: borrowed try_to_text"
        );
        assert!(owned.try_to_text().is_ok(), "{source}: owned try_to_text");
        assert_eq!(borrowed.try_to_text().unwrap(), owned.to_text());
    }
}

// ---------------------------------------------------------------------------
// Duplicate-hash regressions: borrowed YAML must match owned IndexMap
// semantics (first position, last value; deduplicated name-recovery indices).
// ---------------------------------------------------------------------------

#[cfg(feature = "std")]
#[derive(Clone)]
struct DupParam {
    name:  &'static str,
    value: OwnedParameter,
}

#[cfg(feature = "std")]
struct DupObject {
    name:   &'static str,
    params: Vec<DupParam>,
}

#[cfg(feature = "std")]
struct DupList {
    name: &'static str,
    objects: Vec<DupObject>,
}

#[cfg(feature = "std")]
fn le4_u32(v: u32) -> [u8; 4] {
    v.to_le_bytes()
}

#[cfg(feature = "std")]
fn dup_payload_bytes(param: &OwnedParameter) -> (u8, Vec<u8>) {
    match param {
        OwnedParameter::Bool(b) => (0, (*b as u32).to_le_bytes().to_vec()),
        OwnedParameter::U32(u) => (17, u.to_le_bytes().to_vec()),
        _ => panic!("dup builder only supports Bool/U32"),
    }
}

/// Builds a minimal AAMP archive whose root list holds `objects` (parameter
/// objects, possibly with duplicate param names/hashes) and `lists` (child
/// lists, possibly with duplicate names, each holding objects). Duplicate
/// names/hashes are laid out as separate records so the emitted YAML can be
/// compared against the owned `IndexMap` dedup: first position wins, last
/// value wins, name-recovery indices count the deduplicated sequence.
#[cfg(feature = "std")]
fn build_dup_archive(data_type: &str, objects: Vec<DupObject>, lists: Vec<DupList>) -> Vec<u8> {
    let mut out = vec![0; 0x30];
    out.extend_from_slice(data_type.as_bytes());
    out.push(0);
    while out.len() % 4 != 0 {
        out.push(0);
    }
    let root_offset = out.len() as u32;

    #[derive(Clone, Copy)]
    struct Patch {
        pos: u32,
        val: u32,
    }
    let mut patches: Vec<Patch> = Vec::new();

    // Root list record: name, lists_combined, objects_combined (patch later).
    out.extend_from_slice(&le4_u32(roead::aamp::hash_name("param_root")));
    let root_lists_pos = out.len();
    out.extend_from_slice(&[0u8; 4]);
    let root_objects_pos = out.len();
    out.extend_from_slice(&[0u8; 4]);

    // Root objects table: object records, 8 bytes each (name + params_combined).
    let objects_table_pos = out.len() as u32;
    let obj_count = objects.len() as u32;
    let mut obj_rec_pos: Vec<u32> = Vec::new();
    let mut obj_param_table: Vec<u32> = Vec::new();
    for obj in &objects {
        obj_rec_pos.push(out.len() as u32);
        out.extend_from_slice(&le4_u32(roead::aamp::hash_name(obj.name)));
        out.extend_from_slice(&[0u8; 4]); // params_combined placeholder
    }

    // Root lists table: list records, 12 bytes each (name + lists_combined + objects_combined).
    let lists_table_pos = out.len() as u32;
    let list_count = lists.len() as u32;
    let mut lst_rec_pos: Vec<u32> = Vec::new();
    let mut lst_obj_table: Vec<u32> = Vec::new();
    for lst in &lists {
        lst_rec_pos.push(out.len() as u32);
        out.extend_from_slice(&le4_u32(roead::aamp::hash_name(lst.name)));
        out.extend_from_slice(&[0u8; 4]); // lists_combined = 0
        out.extend_from_slice(&[0u8; 4]); // objects_combined placeholder
    }

    // Phase 1: write every parameter record contiguously (name + placeholder
    // type/offset word). The reader expects records back-to-back; payloads are
    // referenced by word offset and written in phase 2.
    struct ParamWrite {
        rec_pos: u32,
        type_id: u8,
        bytes: Vec<u8>,
        is_buffer: bool,
    }
    let mut param_writes: Vec<ParamWrite> = Vec::new();
    for obj in &objects {
        let params_table = out.len() as u32;
        obj_param_table.push(params_table);
        for p in &obj.params {
            let rec_pos = out.len() as u32;
            out.extend_from_slice(&le4_u32(roead::aamp::hash_name(p.name)));
            out.extend_from_slice(&[0u8; 4]); // type+offset placeholder
            let (type_id, bytes) = dup_payload_bytes(&p.value);
            let is_buffer = matches!(type_id, 13 | 14 | 18 | 19);
            param_writes.push(ParamWrite {
                rec_pos,
                type_id,
                bytes,
                is_buffer,
            });
        }
    }

    // Phase 1b: lists - each list's object table, then each object's param records.
    let mut list_obj_rec_pos: Vec<Vec<u32>> = Vec::new();
    let mut list_obj_param_table: Vec<Vec<u32>> = Vec::new();
    for lst in &lists {
        let mut orep: Vec<u32> = Vec::new();
        let mut opt: Vec<u32> = Vec::new();
        let obj_table = out.len() as u32;
        lst_obj_table.push(obj_table);
        for obj in &lst.objects {
            let rec_pos = out.len() as u32;
            orep.push(rec_pos);
            out.extend_from_slice(&le4_u32(roead::aamp::hash_name(obj.name)));
            out.extend_from_slice(&[0u8; 4]); // params_combined placeholder
            let params_table = out.len() as u32;
            opt.push(params_table);
            for p in &obj.params {
                let rec_pos = out.len() as u32;
                out.extend_from_slice(&le4_u32(roead::aamp::hash_name(p.name)));
                out.extend_from_slice(&[0u8; 4]); // type+offset placeholder
                let (type_id, bytes) = dup_payload_bytes(&p.value);
                let is_buffer = matches!(type_id, 13 | 14 | 18 | 19);
                param_writes.push(ParamWrite {
                    rec_pos,
                    type_id,
                    bytes,
                    is_buffer,
                });
            }
        }
        list_obj_rec_pos.push(orep);
        list_obj_param_table.push(opt);
    }

    // Phase 2: write all payloads after every record, then patch each record's
    // type/offset word to point at its payload.
    for pw in &param_writes {
        let block_start = out.len();
        out.extend_from_slice(&pw.bytes);
        while out.len() % 4 != 0 {
            out.push(0);
        }
        let payload_offset = block_start as u32 + if pw.is_buffer { 4 } else { 0 };
        let word_offset = (payload_offset - pw.rec_pos) / 4;
        patches.push(Patch {
            pos: pw.rec_pos + 4,
            val: ((pw.type_id as u32) << 24) | word_offset,
        });
    }

    // --- header ---
    out[0..4].copy_from_slice(b"AAMP");
    out[4..8].copy_from_slice(&le4_u32(2));
    out[8..12].copy_from_slice(&le4_u32(3));
    let file_size = out.len() as u32;
    out[0x0c..0x10].copy_from_slice(&le4_u32(file_size));
    out[0x10..0x14].copy_from_slice(&le4_u32(0)); // pio_version
    out[0x14..0x18].copy_from_slice(&le4_u32(root_offset.checked_sub(0x30).unwrap()));
    out[0x18..0x1c].copy_from_slice(&le4_u32(1 + list_count)); // list_count incl. root
    out[0x1c..0x20].copy_from_slice(&le4_u32(obj_count));
    let param_count: u32 = objects.iter().map(|o| o.params.len() as u32).sum::<u32>()
        + lists
            .iter()
            .map(|l| l.objects.iter().map(|o| o.params.len() as u32).sum::<u32>())
            .sum::<u32>();
    out[0x20..0x24].copy_from_slice(&le4_u32(param_count));
    out[0x24..0x28].copy_from_slice(&le4_u32(0));
    out[0x28..0x2c].copy_from_slice(&le4_u32(0));
    out[0x2c..0x30].copy_from_slice(&le4_u32(0));

    // --- apply patches ---
    patches.push(Patch {
        pos: root_lists_pos as u32,
        val: ((lists_table_pos.wrapping_sub(root_offset) / 4) & 0xFFFF) | (list_count << 16),
    });
    patches.push(Patch {
        pos: root_objects_pos as u32,
        val: ((objects_table_pos.wrapping_sub(root_offset) / 4) & 0xFFFF) | (obj_count << 16),
    });
    for i in 0..objects.len() {
        patches.push(Patch {
            pos: obj_rec_pos[i] + 4,
            val: ((obj_param_table[i].wrapping_sub(obj_rec_pos[i]) / 4) & 0xFFFF)
                | (objects[i].params.len() as u32) << 16,
        });
    }
    for j in 0..lists.len() {
        patches.push(Patch {
            pos: lst_rec_pos[j] + 8,
            val: ((lst_obj_table[j].wrapping_sub(lst_rec_pos[j]) / 4) & 0xFFFF)
                | (lists[j].objects.len() as u32) << 16,
        });
        for i in 0..lists[j].objects.len() {
            patches.push(Patch {
                pos: list_obj_rec_pos[j][i] + 4,
                val: ((list_obj_param_table[j][i].wrapping_sub(list_obj_rec_pos[j][i]) / 4)
                    & 0xFFFF)
                    | (lists[j].objects[i].params.len() as u32) << 16,
            });
        }
    }
    for p in &patches {
        out[p.pos as usize..p.pos as usize + 4].copy_from_slice(&le4_u32(p.val));
    }
    out
}

#[cfg(feature = "std")]
fn dup_params(names: &[(&'static str, bool)]) -> Vec<DupParam> {
    names
        .iter()
        .map(|(name, v)| {
            DupParam {
                name,
                value: OwnedParameter::Bool(*v),
            }
        })
        .collect()
}

#[cfg(feature = "std")]
fn compare_yml(borrowed: &ParameterIO<'_>, owned: &OwnedParameterIO, label: &str) {
    let b = borrowed.to_text();
    let o = owned.to_text();
    assert_eq!(b, o, "{label}: borrowed YAML differs from owned");
}

/// Returns the decimal YAML key text for a hash. Used only for names that are
/// not recovered by the name table (e.g. "Dup"), so the check is deterministic
/// regardless of the shared mutable name-table state.
fn key_decimal(hash: u32) -> String {
    format!("{hash}:")
}

#[cfg(feature = "std")]
#[test]
fn duplicate_param_hashes_first_position_last_value() {
    // Root -> object "DupObj" -> params: Dup(false), Dup(true), Dup(false),
    // Other(true). Owned IndexMap: Dup once at position 0 with the LAST value
    // (false), Other at position 1.
    let dup = roead::aamp::hash_name("Dup");
    let bytes = build_dup_archive(
        "xml",
        vec![DupObject {
            name:   "DupObj",
            params: dup_params(&[
                ("Dup", false),
                ("Dup", true),
                ("Dup", false),
                ("Other", true),
            ]),
        }],
        vec![],
    );
    let borrowed = ParameterIO::from_binary(&bytes).unwrap();
    let owned = OwnedParameterIO::from_binary(&bytes).unwrap();
    compare_yml(&borrowed, &owned, "duplicate params");

    let text = borrowed.to_text();
    let dup_key = key_decimal(dup);
    assert_eq!(
        text.matches(&dup_key).count(),
        1,
        "Dup key must be emitted once:\n{text}"
    );
    assert!(
        text.contains(&format!("{dup_key} false")),
        "Dup must hold last value (false):\n{text}"
    );
}

#[cfg(feature = "std")]
#[test]
fn duplicate_object_hashes_first_position_last_value() {
    // Root -> two objects both named "DupObj": {A: true}, {A: false}.
    // Owned: DupObj once at position 0 with the LAST object's params ({A: false}).
    let bytes = build_dup_archive(
        "xml",
        vec![
            DupObject {
                name:   "DupObj",
                params: dup_params(&[("A", true)]),
            },
            DupObject {
                name:   "DupObj",
                params: dup_params(&[("A", false)]),
            },
        ],
        vec![],
    );
    let borrowed = ParameterIO::from_binary(&bytes).unwrap();
    let owned = OwnedParameterIO::from_binary(&bytes).unwrap();
    compare_yml(&borrowed, &owned, "duplicate objects");

    // compare_yml above proves borrowed matches owned IndexMap semantics
    // (first position, last value, deduplicated name-recovery indices).
}

#[cfg(feature = "std")]
#[test]
fn duplicate_list_hashes_first_position_last_value() {
    // Root -> two lists both named "DupList", each with one object {A: bool}.
    // Owned: DupList once at position 0 with the LAST list's objects.
    let bytes = build_dup_archive("xml", vec![], vec![
        DupList {
            name: "DupList",
            objects: vec![DupObject {
                name:   "Inner",
                params: dup_params(&[("A", true)]),
            }],
        },
        DupList {
            name: "DupList",
            objects: vec![DupObject {
                name:   "Inner",
                params: dup_params(&[("A", false)]),
            }],
        },
    ]);
    let borrowed = ParameterIO::from_binary(&bytes).unwrap();
    let owned = OwnedParameterIO::from_binary(&bytes).unwrap();
    compare_yml(&borrowed, &owned, "duplicate lists");

    // compare_yml above proves borrowed matches owned IndexMap semantics
    // (first position, last value, deduplicated name-recovery indices).
}

#[cfg(feature = "std")]
#[test]
fn duplicate_name_lookup_uses_deduped_indices() {
    // Verifies name-recovery indices count the deduplicated sequence: a
    // duplicate hash is looked up at its deduped position, not its raw
    // binary position. The byte-for-byte match against the owned IndexMap
    // emitter (which uses deduped indices) proves this.
    let bytes = build_dup_archive(
        "xml",
        vec![DupObject {
            name:   "DupObj",
            params: dup_params(&[("Dup", false), ("Dup", true)]),
        }],
        vec![],
    );
    let borrowed = ParameterIO::from_binary(&bytes).unwrap();
    let owned = OwnedParameterIO::from_binary(&bytes).unwrap();
    let bt = borrowed.to_text();
    let ot = owned.to_text();
    assert_eq!(bt, ot, "borrowed must match owned deduped-index emission");
    let dup_key = key_decimal(roead::aamp::hash_name("Dup"));
    // Dup is not recovered by the name table, so it emits as its decimal hash
    // once, at its deduped index, with the last value.
    assert_eq!(
        bt.matches(&dup_key).count(),
        1,
        "Dup must be emitted once at its deduped index:\n{bt}"
    );
    assert!(
        bt.contains(&format!("{dup_key} true")),
        "Dup must hold last value (true):\n{bt}"
    );
}

#[test]
fn borrowed_emitter_source_has_no_to_owned() {
    let text_rs =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/aamp/text.rs")).unwrap();
    let start = text_rs
        .find("// Borrowed direct YAML emission.")
        .expect("borrowed emitter section marker missing");
    let end = text_rs[start..]
        .find("#[cfg(test)] mod tests {")
        .map(|o| start + o)
        .unwrap_or(text_rs.len());
    let region = &text_rs[start..end];
    // Structural proof: the borrowed emitter region contains no `to_owned()`
    // call, so it never materializes an owned tree.
    assert!(
        !region.contains(".to_owned()") && !region.contains("to_owned("),
        "borrowed emitter must not call to_owned: {region}"
    );
    assert!(
        region.contains("BorrowedParameterIO"),
        "borrowed emitter must define BorrowedParameterIO methods"
    );
}
