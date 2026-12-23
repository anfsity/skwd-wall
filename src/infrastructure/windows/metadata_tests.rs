use super::{LastActiveWallpaper, LibraryStore};

#[test]
fn persists_and_clears_last_active_wallpaper() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut store = LibraryStore::default();
    let active = LastActiveWallpaper {
        kind: String::from("video"),
        key: String::from("video:loop.mp4"),
        path: String::from(r"C:\Walls\loop.mp4"),
        we_id: String::new(),
        name: String::from("loop.mp4"),
    };
    store.set_last_active(active.clone());
    store.save(dir.path());

    let mut loaded = LibraryStore::load(dir.path());
    assert_eq!(loaded.last_active, Some(active));

    loaded.clear_last_active_if_key("video:other.mp4");
    assert!(loaded.last_active.is_some());

    loaded.clear_last_active_if_key("video:loop.mp4");
    assert!(loaded.last_active.is_none());
}
