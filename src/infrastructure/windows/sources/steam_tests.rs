use super::{parse_helper_search_output, preview_cache_id, require_workshop_preview};

#[test]
fn parses_helper_search_ignoring_steam_banner_lines() {
    let stdout = "\
Setting breakpad minidump AppID = 431960\r\n\
SteamInternal_SetMinidumpSteamID: Caching Steam ID: 12345 [API loaded no]\r\n\
{\"results\":[{\"id\":\"2740023533\",\"title\":\"Paper Airplane\",\"preview_url\":\"https://images.steamusercontent.com/ugc/1/preview.jpg\",\"file_size\":12345,\"tags\":\"Anime, Scene\",\"workshop\":{\"description\":\"desc\",\"creator_id\":\"765611\",\"creator_name\":\"Author\",\"subscriptions\":99,\"votes_up\":10,\"votes_down\":1,\"time_created\":1,\"time_updated\":2,\"previews\":[]}}]}\r\n";

    let items = parse_helper_search_output(stdout).expect("parse search");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id, "2740023533");
    assert_eq!(items[0].title, "Paper Airplane");
    assert_eq!(items[0].workshop.creator_name, "Author");
    assert_eq!(items[0].workshop.subscriptions, Some(99));
}

#[test]
fn surfaces_helper_error_payload() {
    let stdout = "{\"error\":\"Steam is not running\"}\n";
    let err = parse_helper_search_output(stdout).expect_err("should error");
    assert!(err.contains("Steam is not running"));
}

#[test]
fn validates_workshop_and_youtube_preview_urls() {
    assert!(require_workshop_preview("https://images.steamusercontent.com/ugc/1/a.jpg").is_ok());
    assert!(require_workshop_preview("https://i.ytimg.com/vi/abcdefghijk/hqdefault.jpg").is_ok());
    assert!(require_workshop_preview("https://evil.example.com/a.jpg").is_err());

    let a = preview_cache_id("123", "https://images.steamusercontent.com/a.jpg");
    let b = preview_cache_id("123", "https://images.steamusercontent.com/b.jpg");
    assert_ne!(a, b);
    assert!(a.starts_with("123-"));
}
