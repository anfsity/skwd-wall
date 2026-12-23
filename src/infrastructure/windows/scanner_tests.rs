use std::path::Path;

use super::{MediaFileKind, classify_media_file};

#[test]
fn classifies_static_and_video_extensions() {
    assert_eq!(classify_media_file(Path::new("wall.png")), Some(MediaFileKind::Static));
    assert_eq!(classify_media_file(Path::new("WALL.WEBP")), Some(MediaFileKind::Static));
    assert_eq!(classify_media_file(Path::new("loop.mp4")), Some(MediaFileKind::Video));
    assert_eq!(classify_media_file(Path::new("clip.WEBM")), Some(MediaFileKind::Video));
    assert_eq!(classify_media_file(Path::new("scene.mkv")), Some(MediaFileKind::Video));
    assert_eq!(classify_media_file(Path::new("movie.mov")), Some(MediaFileKind::Video));
    assert_eq!(classify_media_file(Path::new("notes.txt")), None);
}
