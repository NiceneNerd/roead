//! Borrowed AAMP/BYML views are `Send + Sync` in every feature configuration —
//! including with `yaz0` enabled — so they can be shared across threads and
//! driven with Rayon. The borrowed readers only ever borrow the caller's
//! buffer (never an `Rc`/`Arc` copy of it), which is what makes this hold.
//!
//! Run with the default features or `--all-features` (both include `yaz0`):
//! `cargo test --test parallel_borrowed`.

#![cfg(all(feature = "byml", feature = "yaz0"))]

use rayon::prelude::*;
use roead::byml::borrow::{
    Array, ArrayIter, Byml, Bytes, HashMap, HashMapIter, Map, MapIter, MapKeys, MapValues, Str,
    ValueHashMap, ValueHashMapIter,
};

fn assert_send_sync<T: Send + Sync>() {}

#[test]
fn byml_borrowed_views_are_send_sync() {
    assert_send_sync::<Byml<'_>>();
    assert_send_sync::<Str<'_>>();
    assert_send_sync::<Bytes<'_>>();
    assert_send_sync::<Array<'_>>();
    assert_send_sync::<Map<'_>>();
    assert_send_sync::<HashMap<'_>>();
    assert_send_sync::<ValueHashMap<'_>>();
    assert_send_sync::<ArrayIter<'_>>();
    assert_send_sync::<MapIter<'_>>();
    assert_send_sync::<MapKeys<'_>>();
    assert_send_sync::<MapValues<'_>>();
    assert_send_sync::<HashMapIter<'_>>();
    assert_send_sync::<ValueHashMapIter<'_>>();
}

/// ActorInfo has a large `Actors` array of maps: enough elements to make a
/// parallel traversal meaningful.
#[test]
fn byml_array_parallel_traversal() {
    let data = std::fs::read("test/byml/ActorInfo.product.byml").unwrap();
    let doc = Byml::from_binary(&data).unwrap();
    let actors_node = doc.get("Actors").unwrap();
    let actors = actors_node.as_array().unwrap();
    let n = actors.len();
    assert!(n > 100, "expected a sizable Actors array, got {n}");

    // Indexed parallel iteration: Rayon splits the range.
    let parallel = (0..n)
        .into_par_iter()
        .map(|i| actors.get(i).unwrap())
        .filter(|actor| actor.as_map().is_ok())
        .count();
    let sequential = actors.iter().filter(|actor| actor.as_map().is_ok()).count();
    assert_eq!(parallel, sequential);
    assert_eq!(parallel, n);

    // `par_bridge` over the borrowed iterator itself.
    let bridged = actors
        .iter()
        .par_bridge()
        .map(|actor| actor.get("name").is_some())
        .filter(|b| *b)
        .count();
    let bridged_seq = actors
        .iter()
        .map(|actor| actor.get("name").is_some())
        .filter(|b| *b)
        .count();
    assert_eq!(bridged, bridged_seq);

    // Views can be shared with another thread while the document is alive.
    let first = actors.get(0).unwrap();
    std::thread::scope(|s| {
        s.spawn(|| assert!(first.as_map().is_ok()));
    });
}

/// A Yaz0-compressed document is rejected by the borrowed reader, but once
/// decompressed the borrowed views are still `Send + Sync` and parallel-safe.
#[test]
fn byml_yaz0_roundtrip_parallel() {
    let data = std::fs::read("test/byml/ActorInfo.product.byml").unwrap();
    let compressed = roead::yaz0::compress(&data);
    assert!(compressed.starts_with(b"Yaz0"));
    assert!(Byml::from_binary(&compressed).is_err());

    let decompressed = roead::yaz0::decompress(&compressed).unwrap();
    let doc = Byml::from_binary(&decompressed).unwrap();
    let actors_node = doc.get("Actors").unwrap();
    let actors = actors_node.as_array().unwrap();
    let n = actors.len();
    let count = (0..n)
        .into_par_iter()
        .map(|i| actors.get(i).is_some())
        .filter(|b| *b)
        .count();
    assert_eq!(count, n);
}

#[cfg(feature = "aamp")]
mod aamp {
    use rayon::prelude::*;
    use roead::aamp::borrow::{
        Buffer, BufferIter, Curves, CurvesIter, Parameter, ParameterIO, ParameterIter,
        ParameterList, ParameterListMap, ParameterListing, ParameterObject, ParameterObjectMap,
        Str,
    };

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn aamp_borrowed_views_are_send_sync() {
        assert_send_sync::<ParameterIO<'_>>();
        assert_send_sync::<ParameterList<'_>>();
        assert_send_sync::<ParameterObject<'_>>();
        assert_send_sync::<Parameter<'_>>();
        assert_send_sync::<ParameterListMap<'_>>();
        assert_send_sync::<ParameterObjectMap<'_>>();
        assert_send_sync::<ParameterIter<'_>>();
        assert_send_sync::<Str<'_>>();
        assert_send_sync::<Buffer<'_, u32>>();
        assert_send_sync::<BufferIter<'_, u32>>();
        assert_send_sync::<Curves<'_, 4>>();
        assert_send_sync::<CurvesIter<'_, 4>>();
    }

    #[test]
    fn aamp_parallel_list_traversal() {
        let data = std::fs::read("test/aamp/DamageReactionTable.bxml").unwrap();
        let pio = ParameterIO::from_binary(&data).unwrap();
        let lists = pio.lists();
        assert!(lists.len() > 1);

        // `par_bridge` over the borrowed list-map iterator, with a parallel sum.
        let parallel: usize = lists
            .iter()
            .par_bridge()
            .map(|(_name, list)| list.objects_len())
            .sum();
        let sequential: usize = lists.iter().map(|(_name, list)| list.objects_len()).sum();
        assert_eq!(parallel, sequential);
        assert!(parallel > 0);

        // `par_bridge` over a child object map as well.
        let first_list = lists.iter().next().unwrap().1;
        let objects = first_list.objects();
        let n = objects.len();
        assert!(n > 0);
        let parallel_objs = objects.iter().par_bridge().count();
        assert_eq!(parallel_objs, n);

        // Views can be shared with another thread while the archive is alive.
        let root = pio.param_root.clone();
        std::thread::scope(|s| {
            s.spawn(|| assert_eq!(root.lists_len(), lists.len()));
        });
    }
}
