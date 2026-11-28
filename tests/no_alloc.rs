//! Runtime allocation checks for the uncompressed core readers and Yaz0.
//!
//! Each integration test binary has its own global allocator, so this counter
//! is independent from the AAMP-specific allocation test.

#![cfg(feature = "std")]

// Miri interprets every operation instead of executing native code, which is
// orders of magnitude slower than the compiled test. The smallest fixtures
// are used there; the larger ones keep running natively.
#[cfg(miri)]
const BYML_FIXTURE: &str = "test/byml/Mrg_01e57204_MrgD100_B4-B3-B2-1A90E17A.bcett.byml";
#[cfg(not(miri))]
const BYML_FIXTURE: &str = "test/byml/A-1_Dynamic.byml";

#[cfg(miri)]
const SARC_FIXTURE: &str = "test/sarc/ActorObserverByActorTagTag.sarc";
#[cfg(not(miri))]
const SARC_FIXTURE: &str = "test/sarc/A-1.00.sarc";

use core::{
    alloc::{GlobalAlloc, Layout},
    cell::Cell,
};
use std::alloc::System;

struct CountingAllocator;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

fn record_allocation() {
    let _ = ALLOCATIONS.try_with(|count| count.set(count.get() + 1));
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_allocation();
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record_allocation();
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record_allocation();
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn reset_allocations() {
    ALLOCATIONS.with(|count| count.set(0));
}

fn allocation_count() -> usize {
    ALLOCATIONS.with(Cell::get)
}

#[cfg(feature = "byml")]
fn traverse_byml(node: &roead::byml::borrow::Byml<'_>) {
    use roead::byml::borrow::Byml;

    match node {
        Byml::String(value) => {
            let _ = value.as_str().unwrap().len();
        }
        Byml::BinaryData(value) | Byml::FileData(value) => {
            let _ = value.as_bytes().unwrap().len();
        }
        Byml::Array(array) => {
            for value in array.iter() {
                traverse_byml(&value);
            }
        }
        Byml::Map(map) => {
            for (key, value) in map.iter() {
                let _ = key.as_str().unwrap().len();
                traverse_byml(&value);
            }
        }
        Byml::HashMap(map) => {
            for (_, value) in map.iter() {
                traverse_byml(&value);
            }
        }
        Byml::ValueHashMap(map) => {
            for (_, (value, _)) in map.iter() {
                traverse_byml(&value);
            }
        }
        Byml::Bool(_)
        | Byml::I32(_)
        | Byml::Float(_)
        | Byml::U32(_)
        | Byml::I64(_)
        | Byml::U64(_)
        | Byml::Double(_)
        | Byml::Null => {}
    }
}

#[cfg(feature = "byml")]
#[test]
fn byml_parse_lookup_and_traversal_allocate_nothing() {
    let data = std::fs::read(BYML_FIXTURE).unwrap();

    reset_allocations();
    let root = roead::byml::borrow::Byml::from_binary(data.as_slice()).unwrap();
    traverse_byml(&root);
    if let roead::byml::borrow::Byml::Map(map) = &root {
        if let Some((key, _)) = map.iter().next() {
            assert!(map.get(key.as_str().unwrap()).is_some());
        }
    }
    assert_eq!(allocation_count(), 0);
}

#[cfg(feature = "sarc")]
#[test]
fn sarc_parse_lookup_and_traversal_allocate_nothing() {
    let data = std::fs::read(SARC_FIXTURE).unwrap();

    reset_allocations();
    let archive = roead::sarc::Sarc::new(data.as_slice()).unwrap();
    for (index, file) in archive.files().enumerate() {
        assert_eq!(file.index(), index);
        if let Some(name) = file.name() {
            assert_eq!(archive.get(name).unwrap().data(), file.data());
        }
        let _ = file.data().len();
    }
    assert_eq!(allocation_count(), 0);
}

#[cfg(feature = "yaz0")]
#[test]
fn caller_buffer_yaz0_allocate_nothing() {
    let source = b"caller provided buffers only; caller provided buffers only".repeat(32);
    let compressed = roead::yaz0::compress(&source);
    let mut decompressed = vec![0; source.len()];
    let mut packed = vec![0; roead::yaz0::compress_bound(source.len()).unwrap()];
    let mut scratch_storage = vec![0u32; roead::yaz0::COMPRESS_SCRATCH_U32_LEN];

    reset_allocations();
    assert_eq!(
        roead::yaz0::decompress_into(&compressed, &mut decompressed).unwrap(),
        source.len()
    );
    assert_eq!(decompressed, source);
    let scratch = roead::yaz0::CompressScratch::new(&mut scratch_storage).unwrap();
    let written = roead::yaz0::compress_into(&source, &mut packed, scratch).unwrap();
    assert_eq!(&packed[..written], compressed);
    assert_eq!(allocation_count(), 0);
}
