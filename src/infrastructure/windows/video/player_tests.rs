use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::time::Duration;

use futures_channel::mpsc::unbounded;
use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
use windows::core::w;

use super::{PlaybackPolicy, VideoPlayer, shutdown_global_video_player};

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
fn video_player_plays_pauses_and_cleans_up_workerw_host() {
    let has_desktop = unsafe { FindWindowW(w!("Progman"), None) }
        .is_ok_and(|hwnd| !hwnd.0.is_null());
    if !has_desktop {
        return;
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let mp4 = dir.path().join("sample.mp4");
    if !generate_sample_mp4(&mp4) {
        return;
    }

    let (wake_tx, _wake_rx) = unbounded();
    let player = VideoPlayer::start(wake_tx);
    player
        .play(
            mp4.clone(),
            String::from("fill"),
            HashMap::new(),
            "#000000",
            true,
            50,
            PlaybackPolicy::default(),
        )
        .expect("Media Foundation VideoPlayer should play H.264 mp4 on WorkerW");

    std::thread::sleep(Duration::from_millis(350));
    // Re-applying same video with a different fill mode updates in place cleanly.
    player
        .play(
            mp4,
            String::from("fit"),
            HashMap::from([(String::from("DISPLAY1"), String::from("center"))]),
            "#112233",
            true,
            50,
            PlaybackPolicy::default(),
        )
        .expect("in-place fill mode update should succeed");
    player.set_fill(String::from("stretch"), HashMap::new(), "#000000");
    player.set_audio(Some(false), Some(25));
    player.set_manual_paused(true);
    std::thread::sleep(Duration::from_millis(120));

    let snap = player.snapshot();
    assert!(snap.active, "video session should be active");
    assert!(!snap.mute, "mute should reflect set_audio(false)");
    assert_eq!(snap.volume, 25, "volume should reflect set_audio(25)");
    assert!(snap.manual_paused, "manual_paused should reflect set_manual_paused(true)");

    player.stop();
    let after_stop = player.snapshot();
    assert!(!after_stop.active, "video session should be inactive after stop");
    assert!(!after_stop.manual_paused);

    shutdown_global_video_player();
    let leftover = unsafe { FindWindowW(w!("SkwdWallV2VideoHost"), None) }
        .is_ok_and(|hwnd| !hwnd.0.is_null());
    assert!(!leftover, "SkwdWallV2VideoHost window must be destroyed cleanly after stop/shutdown");
}
