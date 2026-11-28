//! Small stable-Rust benchmark comparing owned and borrowed APIs.
//!
//! Run from the repository root with:
//! `cargo bench --all-features --bench owned_vs_borrowed`.
//! Numbers are informational; no performance threshold is enforced.

use std::{hint::black_box, time::Instant};

fn bench<R>(label: &str, iterations: usize, mut operation: impl FnMut() -> R) {
    for _ in 0..2 {
        black_box(operation());
    }
    let start = Instant::now();
    for _ in 0..iterations {
        black_box(operation());
    }
    let nanos = start.elapsed().as_nanos() as f64 / iterations as f64;
    println!("{label:<42} {nanos:>12.1} ns/op");
}

mod byml {
    use roead::byml::{Byml as OwnedByml, borrow::Byml as BorrowedByml};

    use super::{bench, black_box};

    fn traverse_owned(node: &OwnedByml) -> usize {
        match node {
            OwnedByml::String(value) => value.len(),
            OwnedByml::BinaryData(value) | OwnedByml::FileData(value) => value.len(),
            OwnedByml::Array(array) => array.iter().map(traverse_owned).sum(),
            OwnedByml::Map(map) => map.values().map(traverse_owned).sum(),
            OwnedByml::HashMap(map) => map.values().map(traverse_owned).sum(),
            OwnedByml::ValueHashMap(map) => {
                map.values().map(|(value, _)| traverse_owned(value)).sum()
            }
            _ => 1,
        }
    }

    fn traverse_borrowed(node: &BorrowedByml<'_>) -> usize {
        match node {
            BorrowedByml::String(value) => value.as_str().unwrap().len(),
            BorrowedByml::BinaryData(value) | BorrowedByml::FileData(value) => {
                value.as_bytes().unwrap().len()
            }
            BorrowedByml::Array(array) => array.iter().map(|value| traverse_borrowed(&value)).sum(),
            BorrowedByml::Map(map) => map.iter().map(|(_, value)| traverse_borrowed(&value)).sum(),
            BorrowedByml::HashMap(map) => {
                map.iter().map(|(_, value)| traverse_borrowed(&value)).sum()
            }
            BorrowedByml::ValueHashMap(map) => {
                map.iter()
                    .map(|(_, (value, _))| traverse_borrowed(&value))
                    .sum()
            }
            _ => 1,
        }
    }

    pub fn run() {
        let data = std::fs::read("test/byml/A-1_Dynamic.byml").unwrap();
        let owned = OwnedByml::from_binary(&data).unwrap();
        let borrowed = BorrowedByml::from_binary(data.as_slice()).unwrap();
        let key = owned.as_map().unwrap().keys().next().unwrap().clone();

        println!("\nBYML (A-1_Dynamic.byml)");
        bench("owned parse", 100, || {
            OwnedByml::from_binary(black_box(&data)).unwrap()
        });
        bench("borrowed parse", 100, || {
            BorrowedByml::from_binary(black_box(data.as_slice())).unwrap()
        });
        bench("owned full traversal", 100, || traverse_owned(&owned));
        bench("borrowed full traversal", 100, || {
            traverse_borrowed(&borrowed)
        });
        bench("owned single-key lookup", 1_000, || {
            owned.as_map().unwrap().get(black_box(key.as_str()))
        });
        bench("borrowed single-key lookup", 1_000, || {
            borrowed.as_map().unwrap().get(black_box(key.as_str()))
        });
        bench("owned YAML emission", 20, || owned.to_text());
        bench("borrowed direct YAML emission", 20, || borrowed.to_text());
    }
}

mod aamp {
    use roead::aamp::{
        Parameter as OwnedParameter, ParameterIO as OwnedParameterIO, ParameterList as OwnedList,
        ParameterListing as _,
        borrow::{
            Parameter as BorrowedParameter, ParameterIO as BorrowedParameterIO,
            ParameterList as BorrowedList, ParameterListing as _,
        },
    };

    use super::{bench, black_box};

    fn parameter_size_owned(parameter: &OwnedParameter) -> usize {
        match parameter {
            OwnedParameter::String32(value) => value.len(),
            OwnedParameter::String64(value) => value.len(),
            OwnedParameter::String256(value) => value.len(),
            OwnedParameter::StringRef(value) => value.len(),
            OwnedParameter::BufferInt(value) => value.len(),
            OwnedParameter::BufferF32(value) => value.len(),
            OwnedParameter::BufferU32(value) => value.len(),
            OwnedParameter::BufferBinary(value) => value.len(),
            _ => 1,
        }
    }

    fn traverse_owned(list: &OwnedList) -> usize {
        list.lists()
            .iter()
            .map(|(_, child)| traverse_owned(child))
            .sum::<usize>()
            + list
                .objects()
                .iter()
                .map(|(_, object)| {
                    object
                        .iter()
                        .map(|(_, value)| parameter_size_owned(value))
                        .sum::<usize>()
                })
                .sum::<usize>()
            + 1
    }

    fn parameter_size_borrowed(parameter: &BorrowedParameter<'_>) -> usize {
        match parameter {
            BorrowedParameter::String32(value)
            | BorrowedParameter::String64(value)
            | BorrowedParameter::String256(value)
            | BorrowedParameter::StringRef(value) => value.as_str().unwrap().len(),
            BorrowedParameter::Curve1(value) => value.iter().count(),
            BorrowedParameter::Curve2(value) => value.iter().count(),
            BorrowedParameter::Curve3(value) => value.iter().count(),
            BorrowedParameter::Curve4(value) => value.iter().count(),
            BorrowedParameter::BufferInt(value) => value.iter().count(),
            BorrowedParameter::BufferF32(value) => value.iter().count(),
            BorrowedParameter::BufferU32(value) => value.iter().count(),
            BorrowedParameter::BufferBinary(value) => value.as_bytes().unwrap().len(),
            _ => 1,
        }
    }

    fn traverse_borrowed(list: &BorrowedList<'_>) -> usize {
        list.lists()
            .iter()
            .map(|(_, child)| traverse_borrowed(&child))
            .sum::<usize>()
            + list
                .objects()
                .iter()
                .map(|(_, object)| {
                    object
                        .iter()
                        .map(|(_, value)| parameter_size_borrowed(&value))
                        .sum::<usize>()
                })
                .sum::<usize>()
            + 1
    }

    pub fn run() {
        let data = std::fs::read("test/aamp/Demo000_2.bdemo").unwrap();
        let owned = OwnedParameterIO::from_binary(&data).unwrap();
        let borrowed = BorrowedParameterIO::from_binary(data.as_slice()).unwrap();
        let object_name = owned
            .objects()
            .iter()
            .next()
            .map(|(name, _)| *name)
            .unwrap();

        println!("\nAAMP (Demo000_2.bdemo)");
        bench("owned parse", 100, || {
            OwnedParameterIO::from_binary(black_box(&data)).unwrap()
        });
        bench("borrowed parse", 100, || {
            BorrowedParameterIO::from_binary(black_box(data.as_slice())).unwrap()
        });
        bench("owned full traversal", 100, || {
            traverse_owned(&owned.param_root)
        });
        bench("borrowed full traversal", 100, || {
            traverse_borrowed(&borrowed.param_root)
        });
        bench("owned single-key lookup", 1_000, || {
            owned.object(black_box(object_name))
        });
        bench("borrowed single-key lookup", 1_000, || {
            borrowed.object(black_box(object_name))
        });
        bench("owned YAML emission", 20, || owned.to_text());
        bench("borrowed direct YAML emission", 20, || borrowed.to_text());
    }
}

fn main() {
    byml::run();
    aamp::run();
}
