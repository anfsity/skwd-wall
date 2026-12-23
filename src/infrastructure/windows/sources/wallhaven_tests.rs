use super::{parse_search_json, within_max};

#[test]
fn parses_wallhaven_search_payload() {
    let raw = r#"{
        "data": [{
            "id": "ab12cd",
            "path": "https://w.wallhaven.cc/full/ab/wallhaven-ab12cd.png",
            "resolution": "3840x2160",
            "file_size": 4200000,
            "purity": "sfw",
            "category": "anime",
            "thumbs": {
                "small": "https://th.wallhaven.cc/small/ab/ab12cd.jpg",
                "large": "https://th.wallhaven.cc/lg/ab/ab12cd.jpg"
            }
        }],
        "meta": { "current_page": 2, "last_page": 10 }
    }"#;
    let page = parse_search_json(raw).expect("parse wallhaven search");
    assert_eq!(page.current_page, 2);
    assert_eq!(page.last_page, 10);
    assert_eq!(page.results.len(), 1);
    assert_eq!(page.results[0].id, "ab12cd");
    assert_eq!(page.results[0].thumb_large, "https://th.wallhaven.cc/lg/ab/ab12cd.jpg");
}

#[test]
fn filters_max_resolution_bounds() {
    assert!(within_max("2560x1440", "3840x2160"));
    assert!(!within_max("5120x2880", "3840x2160"));
    assert!(within_max("invalid", "3840x2160"));
}
