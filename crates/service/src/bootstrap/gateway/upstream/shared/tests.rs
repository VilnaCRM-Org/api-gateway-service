use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use super::SharedMap;

fn counter(start: u32) -> (Box<str>, AtomicU32) {
    (Box::from("a"), AtomicU32::new(start))
}

#[test]
fn a_key_without_an_entry_is_none_until_it_is_inserted() {
    let map: SharedMap<Box<str>, AtomicU32> = SharedMap::new();
    assert!(map.get("a").is_none());

    let inserted = map.get_or_insert("a", || counter(1));

    assert_eq!(inserted.load(Ordering::Relaxed), 1);
    assert!(Arc::ptr_eq(&inserted, &map.get("a").unwrap()));
}

#[test]
fn a_known_key_returns_its_entry_and_builds_nothing() {
    let map: SharedMap<Box<str>, AtomicU32> = SharedMap::new();
    let first = map.get_or_insert("a", || counter(1));

    let second = map.get_or_insert("a", || counter(9));

    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(second.load(Ordering::Relaxed), 1);
    assert_eq!(map.len(), 1);
}

#[test]
fn concurrent_inserts_of_many_keys_keep_every_key_once() {
    let map: Arc<SharedMap<u32, AtomicU32>> = Arc::new(SharedMap::new());
    let threads: Vec<_> = (0..4_u32)
        .map(|thread| {
            let map = Arc::clone(&map);
            std::thread::spawn(move || {
                for key in 0..64_u32 {
                    let entry = map.get_or_insert(&key, || (key, AtomicU32::new(0)));
                    entry.fetch_add(1, Ordering::Relaxed);
                }
                thread
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }

    assert_eq!(map.len(), 64);
    for key in 0..64_u32 {
        assert_eq!(map.get(&key).unwrap().load(Ordering::Relaxed), 4);
    }
}

#[test]
fn an_entry_published_while_a_request_waited_to_grow_the_map_is_the_one_it_gets() {
    let map: SharedMap<Box<str>, AtomicU32> = SharedMap::new();
    let published = map.get_or_insert("a", || counter(1));

    let found = map.grow("a", || counter(9));

    assert!(Arc::ptr_eq(&published, &found));
}

/// Grows the map with the entry of `"a"` through one closure type, so that one instantiation of
/// `grow` both publishes the entry and finds it once it is published.
fn grow_a(map: &SharedMap<Box<str>, AtomicU32>, start: u32) -> Arc<AtomicU32> {
    map.grow("a", move || counter(start))
}

#[test]
fn growing_the_map_twice_with_one_key_publishes_its_entry_once() {
    let map: SharedMap<Box<str>, AtomicU32> = SharedMap::new();

    let published = grow_a(&map, 1);
    let found = grow_a(&map, 9);

    assert!(Arc::ptr_eq(&published, &found));
    assert_eq!(found.load(Ordering::Relaxed), 1);
    assert_eq!(map.len(), 1);
}
