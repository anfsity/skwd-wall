use std::collections::HashMap;

use super::{MonitorRect, compute_placements, parse_clear_color};

fn mon(name: &str, left: i32, top: i32, right: i32, bottom: i32) -> MonitorRect {
    MonitorRect { name: name.to_string(), left, top, right, bottom }
}

#[test]
fn fill_crops_wider_video_horizontally() {
    let monitors = [mon("DISPLAY1", 0, 0, 1920, 1200)];
    let empty = HashMap::new();
    let placements = compute_placements(1920, 1080, "fill", &empty, (1920, 1200), &monitors);
    assert_eq!(placements.len(), 1);
    let p = placements[0];
    assert_eq!(p.dst, [0, 0, 1920, 1200]);
    assert!((p.src[0] - 0.05).abs() < 1e-4, "left={}", p.src[0]);
    assert!((p.src[2] - 0.95).abs() < 1e-4, "right={}", p.src[2]);
    assert_eq!(p.src[1], 0.0);
    assert_eq!(p.src[3], 1.0);
}

#[test]
fn fill_crops_taller_video_vertically() {
    let monitors = [mon("DISPLAY1", 0, 0, 2560, 1080)];
    let empty = HashMap::new();
    let placements = compute_placements(1920, 1080, "fill", &empty, (2560, 1080), &monitors);
    let p = placements[0];
    assert_eq!(p.dst, [0, 0, 2560, 1080]);
    assert_eq!(p.src[0], 0.0);
    assert_eq!(p.src[2], 1.0);
    assert!((p.src[1] - 0.125).abs() < 1e-4, "top={}", p.src[1]);
    assert!((p.src[3] - 0.875).abs() < 1e-4, "bottom={}", p.src[3]);
}

#[test]
fn fit_letterboxes_inside_monitor() {
    let monitors = [mon("DISPLAY1", 100, 50, 1100, 1050)];
    let empty = HashMap::new();
    let placements = compute_placements(2000, 1000, "fit", &empty, (1200, 1100), &monitors);
    let p = placements[0];
    assert_eq!(p.src, [0.0, 0.0, 1.0, 1.0]);
    assert_eq!(p.dst, [100, 300, 1100, 800]);
}

#[test]
fn span_uses_single_virtual_screen_rect() {
    let monitors = [
        mon("DISPLAY1", 0, 0, 1920, 1080),
        mon("DISPLAY2", 1920, 0, 3840, 1080),
    ];
    let empty = HashMap::new();
    let placements = compute_placements(3840, 1080, "span", &empty, (3840, 1080), &monitors);
    assert_eq!(placements.len(), 1);
    assert_eq!(placements[0].dst, [0, 0, 3840, 1080]);
    assert_eq!(placements[0].src, [0.0, 0.0, 1.0, 1.0]);
}

#[test]
fn multi_monitor_supports_per_monitor_fill_overrides() {
    let monitors = [
        mon("DISPLAY1", 0, 0, 1000, 1000),
        mon("DISPLAY2", 1000, 0, 2000, 1000),
    ];
    let overrides = HashMap::from([(String::from("DISPLAY1"), String::from("fit"))]);
    let placements = compute_placements(2000, 1000, "fill", &overrides, (2000, 1000), &monitors);
    assert_eq!(placements.len(), 2);
    // DISPLAY1 uses "fit" -> letterboxed vertically inside [0..1000, 0..1000]
    assert_eq!(placements[0].src, [0.0, 0.0, 1.0, 1.0]);
    assert_eq!(placements[0].dst, [0, 250, 1000, 750]);
    // DISPLAY2 falls back to global "fill" -> cropped horizontally, fills [1000..2000, 0..1000]
    assert!((placements[1].src[0] - 0.25).abs() < 1e-4);
    assert!((placements[1].src[2] - 0.75).abs() < 1e-4);
    assert_eq!(placements[1].dst, [1000, 0, 2000, 1000]);
}

#[test]
fn center_handles_smaller_and_larger_axes() {
    let monitors = [mon("DISPLAY1", 0, 0, 1000, 1000)];
    let empty = HashMap::new();
    let p = compute_placements(600, 2000, "center", &empty, (1000, 1000), &monitors)[0];
    assert_eq!(p.dst, [200, 0, 800, 1000]);
    assert_eq!(p.src[0], 0.0);
    assert_eq!(p.src[2], 1.0);
    assert!((p.src[1] - 0.25).abs() < 1e-4);
    assert!((p.src[3] - 0.75).abs() < 1e-4);
}

#[test]
fn parse_clear_color_parses_hex_and_defaults_black() {
    let c = parse_clear_color("#ff8000");
    assert!((c[0] - 1.0).abs() < 1e-4);
    assert!((c[1] - (128.0 / 255.0)).abs() < 1e-4);
    assert_eq!(c[2], 0.0);
    assert_eq!(c[3], 1.0);
    assert_eq!(parse_clear_color("invalid"), [0.0, 0.0, 0.0, 1.0]);
}
