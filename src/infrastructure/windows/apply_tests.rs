use std::collections::HashMap;

use image::{DynamicImage, Rgb, RgbImage};
use windows::Win32::Foundation::COLORREF;

use super::{
    MonitorDesc, StaticFillSpec, composite_for_monitor, enumerate_monitors, match_monitor_desc,
    parse_colorref, query_desktop_wallpaper_monitors,
};

#[test]
fn parses_hex_color_to_win32_bgr_colorref() {
    // Win32 COLORREF layout is 0x00BBGGRR
    assert_eq!(parse_colorref("#112233"), Some(COLORREF(0x0033_2211)));
    assert_eq!(parse_colorref("ff8000"), Some(COLORREF(0x0000_80ff)));
    assert_eq!(parse_colorref(" #000000 "), Some(COLORREF(0)));
    assert_eq!(parse_colorref("#fff"), None);
    assert_eq!(parse_colorref("invalid"), None);
}

#[test]
fn per_monitor_compositing_detects_mixed_fill_modes() {
    let monitors = vec![
        MonitorDesc {
            name: String::from("DISPLAY1"),
            label: String::from("DISPLAY1 (Primary)"),
            left: 0,
            top: 0,
            right: 2560,
            bottom: 1600,
            width: 2560,
            height: 1600,
        },
        MonitorDesc {
            name: String::from("DISPLAY2"),
            label: String::from("DISPLAY2"),
            left: 2560,
            top: 0,
            right: 5120,
            bottom: 1440,
            width: 2560,
            height: 1440,
        },
    ];

    let uniform = StaticFillSpec {
        global_mode: String::from("fill"),
        fill_modes: HashMap::new(),
        global_color: String::from("#000000"),
        background_colors: HashMap::new(),
    };
    assert!(!uniform.needs_per_monitor_compositing(&monitors));

    let mixed = StaticFillSpec {
        global_mode: String::from("fill"),
        fill_modes: HashMap::from([
            (String::from("DISPLAY1"), String::from("fit")),
            (String::from("DISPLAY2"), String::from("fill")),
        ]),
        global_color: String::from("#000000"),
        background_colors: HashMap::new(),
    };
    assert!(mixed.needs_per_monitor_compositing(&monitors));
    assert_eq!(mixed.effective_mode_for("DISPLAY1"), "fit");
    assert_eq!(mixed.effective_mode_for("DISPLAY2"), "fill");
}

#[test]
fn composite_for_monitor_handles_fit_fill_center_and_stretch() {
    let fg = Rgb([200, 40, 20]);
    let bg = [10, 20, 30];
    let src = DynamicImage::ImageRgb8(RgbImage::from_pixel(100, 50, fg));

    let fit = composite_for_monitor(&src, 200, 200, "fit", bg);
    assert_eq!(fit.dimensions(), (200, 200));
    assert_eq!(*fit.get_pixel(100, 10), Rgb(bg));
    assert_eq!(*fit.get_pixel(100, 100), fg);
    assert_eq!(*fit.get_pixel(100, 190), Rgb(bg));

    let fill = composite_for_monitor(&src, 200, 200, "fill", bg);
    assert_eq!(fill.dimensions(), (200, 200));
    assert_eq!(*fill.get_pixel(0, 0), fg);
    assert_eq!(*fill.get_pixel(199, 199), fg);

    let center = composite_for_monitor(&src, 200, 200, "center", bg);
    assert_eq!(*center.get_pixel(10, 10), Rgb(bg));
    assert_eq!(*center.get_pixel(100, 100), fg);
    assert_eq!(*center.get_pixel(190, 190), Rgb(bg));

    let stretch = composite_for_monitor(&src, 200, 200, "stretch", bg);
    assert_eq!(*stretch.get_pixel(0, 0), fg);
    assert_eq!(*stretch.get_pixel(199, 199), fg);
}

#[test]
fn desktop_wallpaper_com_monitors_match_enumerate_monitors() {
    let gdi = enumerate_monitors();
    let com = query_desktop_wallpaper_monitors().expect("IDesktopWallpaper monitors");
    assert!(!com.is_empty());
    for (idx, (_id, rect)) in com.iter().enumerate() {
        let matched = match_monitor_desc(&gdi, *rect, idx).expect("match COM monitor rect");
        assert_eq!(matched.left, rect.left);
        assert_eq!(matched.top, rect.top);
        assert_eq!(matched.right, rect.right);
        assert_eq!(matched.bottom, rect.bottom);
    }
}
