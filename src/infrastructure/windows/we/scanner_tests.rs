use crate::infrastructure::windows::metadata::LibraryStore;
use super::scan_workshop;

#[test]
fn scans_workshop_project_json_and_merges_tags() {
    let root = tempfile::tempdir().expect("tempdir");
    let cache = tempfile::tempdir().expect("cache");
    let item_dir = root.path().join("123456789");
    std::fs::create_dir_all(&item_dir).expect("mkdir");

    let img = image::RgbImage::from_pixel(64, 36, image::Rgb([40, 120, 220]));
    img.save(item_dir.join("preview.jpg")).expect("save preview");
    std::fs::write(
        item_dir.join("project.json"),
        r#"{
            "title": "Neon Skyline",
            "type": "scene",
            "file": "scene.json",
            "preview": "preview.jpg",
            "tags": ["Cyberpunk", "Landscape"]
        }"#,
    )
    .expect("write project.json");

    // Folder without project.json must be skipped cleanly.
    std::fs::create_dir_all(root.path().join("999999")).expect("mkdir invalid");

    let mut store = LibraryStore::default();
    store.set_tags("we:123456789", vec![String::from("cyberpunk"), String::from("Night")]);

    let out = scan_workshop(&[root.path().to_path_buf()], cache.path(), &store);
    assert_eq!(out.items.len(), 1);
    assert_eq!(out.pending_thumbs.len(), 1);
    assert_eq!(out.id_to_dir.get("123456789"), Some(&item_dir));

    let item = &out.items[0];
    assert_eq!(item.key.as_deref(), Some("we:123456789"));
    assert_eq!(item.we_id.as_deref(), Some("123456789"));
    assert_eq!(item.kind.as_deref(), Some("we"));
    assert_eq!(item.name.as_deref(), Some("Neon Skyline"));
    assert!(item.steam_subscribed);
    assert!(item.video_file.is_none());
    let tags: Vec<String> =
        serde_json::from_str(item.tags.as_deref().expect("tags")).expect("parse tags");
    assert_eq!(tags, vec!["Cyberpunk", "Landscape", "Night"]);
}
