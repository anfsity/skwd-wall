use std::time::Duration;

use serde_json::json;

use super::{WeController, WeReadiness, format_apply_properties_arg, wait_for_we_ready};

#[test]
fn formats_apply_properties_raw_envelope() {
    let payload = json!({ "schemecolor": "1 0 0", "speed": 1.5 });
    let formatted = format_apply_properties_arg(&payload).expect("format payload");
    assert!(formatted.starts_with("RAW~({"));
    assert!(formatted.ends_with("})~END"));
    assert!(formatted.contains("\"schemecolor\":\"1 0 0\""));
    assert!(formatted.contains("\"speed\":1.5"));
}

#[test]
fn missing_executable_reports_clear_error() {
    let mut ctrl = WeController::new(None);
    assert!(!ctrl.is_available());
    let err = ctrl
        .open_wallpaper(std::path::Path::new("project.json"), 1, None)
        .expect_err("should fail without exe");
    assert!(err.contains("wallpaper64.exe"));
}

#[test]
fn wait_for_we_ready_resets_settle_while_dx_init_window_is_open() {
    let mut ticks = 0u32;
    let mut slept = Duration::ZERO;
    let res = wait_for_we_ready(
        true,
        Duration::from_secs(5),
        Duration::from_millis(300),
        Duration::from_millis(200),
        Duration::from_millis(500),
        Duration::from_millis(100),
        || {
            ticks += 1;
            match ticks {
                // Process starting up, no event window yet.
                1 => WeReadiness {
                    process_running: true,
                    event_window: false,
                    tray_window: false,
                    dx_init_window: false,
                },
                // DX init opens on ticks 3-4: must reset settle countdown started on tick 2.
                3 | 4 => WeReadiness {
                    process_running: true,
                    event_window: true,
                    tray_window: true,
                    dx_init_window: true,
                },
                // Tick 2 (briefly ready before DX init) and ticks 5+ (post-DX settle).
                _ => WeReadiness {
                    process_running: true,
                    event_window: true,
                    tray_window: true,
                    dx_init_window: false,
                },
            }
        },
        |d| slept += d,
    );
    assert!(res.is_ok(), "should succeed after DX init clears: {res:?}");
    // Tick 5 is first post-DX ready (at 400ms), needs +300ms settle => 700ms total.
    assert_eq!(slept, Duration::from_millis(700));
}

#[test]
fn wait_for_we_ready_succeeds_even_when_tray_icon_is_hidden() {
    let mut slept = Duration::ZERO;
    let res = wait_for_we_ready(
        true,
        Duration::from_secs(5),
        Duration::from_millis(200),
        Duration::from_millis(300),
        Duration::from_millis(500),
        Duration::from_millis(100),
        || WeReadiness {
            process_running: true,
            event_window: true,
            tray_window: false,
            dx_init_window: false,
        },
        |d| slept += d,
    );
    assert!(res.is_ok());
    // Waits tray_grace (300ms) + settle (200ms) = 500ms.
    assert_eq!(slept, Duration::from_millis(500));
}

#[test]
fn wait_for_we_ready_fails_fast_if_launched_process_exits() {
    let mut slept = Duration::ZERO;
    let err = wait_for_we_ready(
        true,
        Duration::from_secs(10),
        Duration::from_millis(200),
        Duration::from_millis(200),
        Duration::from_millis(400),
        Duration::from_millis(100),
        || WeReadiness {
            process_running: false,
            event_window: false,
            tray_window: false,
            dx_init_window: false,
        },
        |d| slept += d,
    )
    .expect_err("should fail fast when process never stays running");
    assert!(err.contains("exited"));
    assert_eq!(slept, Duration::from_millis(400));
}
