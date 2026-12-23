use super::{MonitorRect, compute_placements, parse_clear_color};

#[test]
fn fill_crops_wider_video_horizontally() {
    let monitors = [MonitorRect { left: 0, top: 0, right: 1920, bottom: 1200 }];
    let placements = compute_placements(1920, 1080, "fill", (1920, 1200), &monitors);
    assert_eq!(placements.len(), 1);
    let p = placements[0];
    assert_eq!(p.dst, [0, 0, 1920, 1200]);
    // 16:10 monitor vs 16:9 video -> visible width = 1.6 / (16/9) = 0.9, margin = 0.05
    assert!((p.src[0] - 0.05).abs() < 1e-4, "left={}", p.src[0]);
    assert!((p.src[2] - 0.95).abs() < 1e-4, "right={}", p.src[2]);
    assert_eq!(p.src[1], 0.0);
    assert_eq!(p.src[3], 1.0);
}

#[test]
fn fill_crops_taller_video_vertically() {
    let monitors = [MonitorRect { left: 0, top: 0, right: 2560, bottom: 1080 }];
    let placements = compute_placements(1920, 1080, "fill", (2560, 1080), &monitors);
    let p = placements[0];
    assert_eq!(p.dst, [0, 0, 2560, 1080]);
    assert_eq!(p.src[0], 0.0);
    assert_eq!(p.src[2], 1.0);
    // visible_h = (16/9) / (2560/1080) = 0.75, margin = 0.125
    assert!((p.src[1] - 0.125).abs() < 1e-4, "top={}", p.src[1]);
    assert!((p.src[3] - 0.875).abs() < 1e-4, "bottom={}", p.src[3]);
}

#[test]
fn fit_letterboxes_inside_monitor() {
    let monitors = [MonitorRect { left: 100, top: 50, right: 1100, bottom: 1050 }];
    let placements = compute_placements(2000, 1000, "fit", (1200, 1100), &monitors);
    let p = placements[0];
    assert_eq!(p.src, [0.0, 0.0, 1.0, 1.0]);
    assert_eq!(p.dst, [100, 300, 1100, 800]);
}

#[test]
fn span_uses_single_virtual_screen_rect() {
    let monitors = [
        MonitorRect { left: 0, top: 0, right: 1920, bottom: 1080 },
        MonitorRect { left: 1920, top: 0, right: 3840, bottom: 1080 },
    ];
    let placements = compute_placements(3840, 1080, "span", (3840, 1080), &monitors);
    assert_eq!(placements.len(), 1);
    assert_eq!(placements[0].dst, [0, 0, 3840, 1080]);
    assert_eq!(placements[0].src, [0.0, 0.0, 1.0, 1.0]);
}

#[test]
fn multi_monitor_places_independently() {
    let monitors = [
        MonitorRect { left: 0, top: 0, right: 1920, bottom: 1080 },
        MonitorRect { left: 1920, top: 0, right: 3000, bottom: 1920 },
    ];
    let placements = compute_placements(1920, 1080, "stretch", (3000, 1920), &monitors);
    assert_eq!(placements.len(), 2);
    assert_eq!(placements[0].dst, [0, 0, 1920, 1080]);
    assert_eq!(placements[1].dst, [1920, 0, 3000, 1920]);
}

#[test]
fn center_handles_smaller_and_larger_axes() {
    let monitors = [MonitorRect { left: 0, top: 0, right: 1000, bottom: 1000 }];
    let p = compute_placements(600, 2000, "center", (1000, 1000), &monitors)[0];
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
