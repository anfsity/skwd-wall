use windows::Win32::Foundation::COLORREF;

use super::parse_colorref;

#[test]
fn parses_hex_color_to_win32_bgr_colorref() {
    // Win32 COLORREF layout is 0x00BBGGRR
    assert_eq!(parse_colorref("#112233"), Some(COLORREF(0x0033_2211)));
    assert_eq!(parse_colorref("ff8000"), Some(COLORREF(0x0000_80ff)));
    assert_eq!(parse_colorref(" #000000 "), Some(COLORREF(0)));
    assert_eq!(parse_colorref("#fff"), None);
    assert_eq!(parse_colorref("invalid"), None);
}
