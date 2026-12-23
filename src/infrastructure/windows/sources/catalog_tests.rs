use super::{parse_bing_json, parse_pexels_json, parse_unsplash_json};

#[test]
fn parses_bing_daily_response() {
    let raw = r#"{
        "images": [{
            "urlbase": "/th?id=OHR.AlpineGlow_EN-US1234",
            "startdate": "20261223",
            "title": "Alpine Glow",
            "copyright": "Mountains (© Photographer)",
            "copyrightlink": "https://www.bing.com/search?q=alps"
        }]
    }"#;
    let page = parse_bing_json(raw).expect("parse bing");
    assert_eq!(page.results.len(), 1);
    assert_eq!(page.results[0].id, "OHR.AlpineGlow_EN-US1234");
    assert_eq!(
        page.results[0].full_url,
        "https://www.bing.com/th?id=OHR.AlpineGlow_EN-US1234_UHD.jpg"
    );
}

#[test]
fn parses_unsplash_and_pexels_responses() {
    let unsplash = r#"{
        "total_pages": 5,
        "results": [{
            "id": "u1",
            "width": 3840,
            "height": 2160,
            "urls": { "full": "https://images.unsplash.com/u1", "small": "https://images.unsplash.com/u1-s" },
            "links": { "download_location": "https://api.unsplash.com/photos/u1/download" },
            "user": { "name": "Jane", "links": { "html": "https://unsplash.com/@jane" } }
        }]
    }"#;
    let up = parse_unsplash_json(unsplash, 1).expect("parse unsplash");
    assert_eq!(up.last_page, 5);
    assert_eq!(up.results[0].attribution, "Photo by Jane on Unsplash");
    assert!(up.results[0].attribution_url.contains("utm_source=skwd-wall"));

    let pexels = r#"{
        "total_results": 60,
        "photos": [{
            "id": 42,
            "width": 4000,
            "height": 2250,
            "url": "https://www.pexels.com/photo/42",
            "photographer": "Alex",
            "src": { "original": "https://images.pexels.com/photos/42/original.jpeg", "large": "https://images.pexels.com/photos/42/large.jpeg" }
        }]
    }"#;
    let pp = parse_pexels_json(pexels, 1, 30).expect("parse pexels");
    assert_eq!(pp.last_page, 2);
    assert_eq!(pp.results[0].id, "42");
    assert_eq!(pp.results[0].attribution, "Photo by Alex on Pexels");
}
