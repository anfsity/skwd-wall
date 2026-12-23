use std::process::{Command, Stdio};

use super::extract_via_media_foundation;

fn generate_sample_mp4(path: &std::path::Path) -> bool {
    Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=1.5:size=640x360:rate=30",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success() && path.is_file())
}

#[test]
fn media_foundation_extracts_mp4_thumbnail_and_duration() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mp4 = dir.path().join("sample.mp4");
    if !generate_sample_mp4(&mp4) {
        return;
    }
    let thumb = dir.path().join("thumb.jpg");
    let res = extract_via_media_foundation(&mp4, &thumb)
        .expect("Media Foundation should decode H.264 mp4 thumbnail");

    assert_eq!(res.analysis.width, 640);
    assert_eq!(res.analysis.height, 360);
    assert!(res.duration_ms >= 1000, "duration_ms={}", res.duration_ms);
    assert!(thumb.is_file(), "thumbnail jpeg should exist");

    let img = image::open(&thumb).expect("open generated thumb").to_rgb8();
    assert_eq!(img.dimensions(), (640, 360));
    let non_black = img.pixels().filter(|p| p[0] > 16 || p[1] > 16 || p[2] > 16).count();
    assert!(non_black > 10_000, "thumbnail should contain visible video frame pixels");
}
