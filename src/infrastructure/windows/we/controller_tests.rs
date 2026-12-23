use serde_json::json;

use super::{WeController, format_apply_properties_arg};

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
