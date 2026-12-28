//! The app reads the library while the sync thread opens and writes it.

use std::{fs, path::Path, sync::Barrier, thread};

use codetta_core::store::Store;

#[test]
fn two_connections_can_open_a_new_library_at_once() {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("store");
    for round in 0..200 {
        fs::remove_dir_all(&folder).ok();
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("library.db");
        let start = Barrier::new(2);
        thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    start.wait();
                    if let Err(error) = Store::open(&path) {
                        panic!("round {round}: {error}");
                    }
                });
            }
        });
    }
}

#[test]
fn reading_does_not_wait_for_a_write() {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("store-reading");
    fs::remove_dir_all(&folder).ok();
    fs::create_dir_all(&folder).unwrap();
    let path = folder.join("library.db");
    assert!(Store::open_existing(&path).is_err());
    let mut store = Store::open(&path).unwrap();
    store.save_tracks(&[codetta_core::demo::track(1)]).unwrap();

    let writer = rusqlite::Connection::open(&path).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    let started = std::time::Instant::now();
    let reader = Store::open_existing(&path).unwrap();
    assert!(reader.liked_tracks().unwrap().is_empty());
    assert!(started.elapsed().as_secs() < 1);
}
