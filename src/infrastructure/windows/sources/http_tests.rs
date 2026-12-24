use super::{ext_from_url, require_source, safe_segment};

#[test]
fn validates_allowed_source_hosts_and_blocks_private_urls() {
    assert!(require_source("wallhaven", "https://w.wallhaven.cc/full/ab/wallhaven-ab1234.jpg").is_ok());
    assert!(require_source("steam", "https://images.steamusercontent.com/ugc/1234/preview.jpg").is_ok());
    assert!(require_source("bing", "https://www.bing.com/th?id=OHR.Test_UHD.jpg").is_ok());
    assert!(require_source("unsplash", "https://images.unsplash.com/photo-123").is_ok());
    assert!(require_source("pexels", "https://images.pexels.com/photos/1/pexels.jpeg").is_ok());
    assert!(require_source("pixiv", "https://i.pximg.net/img-original/img/12345_p0.png").is_ok());
    assert!(require_source("pixiv", "https://evil.example.com/12345_p0.png").is_err());

    assert!(require_source("wallhaven", "https://evil.example.com/a.jpg").is_err());
    assert!(require_source("wallhaven", "http://127.0.0.1/secret.jpg").is_err());
    assert!(require_source("steam", "file:///C:/Windows/win.ini").is_err());
}

#[test]
fn extracts_extensions_and_sanitizes_segments() {
    assert_eq!(ext_from_url("https://w.wallhaven.cc/full/12/wallhaven-123456.png?foo=1"), "png");
    assert_eq!(ext_from_url("https://images.steamusercontent.com/ugc/123/"), "jpg");
    assert_eq!(safe_segment("../../evil/id_123"), "evilid_123");
    assert_eq!(safe_segment("///"), "item");
}
