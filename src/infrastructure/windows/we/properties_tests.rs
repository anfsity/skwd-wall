use std::collections::HashMap;

use serde_json::json;
use wall_proto::we_property_kind;

use super::{build_apply_properties_payload, read_properties};

#[test]
fn parses_we_project_properties_and_overrides() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("project.json"),
        r#"{
            "title": "Test Scene",
            "type": "scene",
            "general": {
                "properties": {
                    "schemecolor": {
                        "order": 0,
                        "text": "ui_browse_properties_scheme_color",
                        "type": "color",
                        "value": "0.1 0.2 0.3"
                    },
                    "bloom": {
                        "order": 2,
                        "text": "Bloom",
                        "type": "bool",
                        "value": true
                    },
                    "speed": {
                        "order": 1,
                        "text": "Playback Speed",
                        "type": "slider",
                        "min": 0.5,
                        "max": 2.0,
                        "value": 1.0
                    },
                    "quality": {
                        "order": 3,
                        "text": "Quality",
                        "type": "combo",
                        "value": 1,
                        "options": [
                            { "label": "Low", "value": "0" },
                            { "label": "High", "value": 1 }
                        ]
                    }
                }
            }
        }"#,
    )
    .expect("write project.json");

    let overrides = HashMap::from([(String::from("speed"), json!(1.5))]);
    let rows = read_properties(dir.path(), Some(&overrides)).expect("read_properties");
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].name, "schemecolor");
    assert_eq!(rows[0].label, "Scheme color");
    assert_eq!(rows[0].kind, we_property_kind::COLOR);
    assert!(!rows[0].overridden);

    assert_eq!(rows[1].name, "speed");
    assert_eq!(rows[1].kind, we_property_kind::SLIDER);
    assert_eq!(rows[1].value, json!(1.5));
    assert_eq!(rows[1].default, json!(1.0));
    assert!(rows[1].overridden);

    assert_eq!(rows[2].name, "bloom");
    assert_eq!(rows[2].kind, we_property_kind::BOOL);

    assert_eq!(rows[3].name, "quality");
    assert_eq!(rows[3].kind, we_property_kind::COMBO);
    assert_eq!(rows[3].options.len(), 2);
    assert_eq!(rows[3].options[0].value, 0.0);

    let reset_payload =
        build_apply_properties_payload(dir.path(), &overrides, true).expect("reset payload");
    assert_eq!(reset_payload["speed"], json!(1.0));
    assert_eq!(reset_payload["bloom"], json!(true));
}

#[test]
fn strips_html_labels_and_infers_integer_slider_step() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("project.json"),
        r#"{
            "title": "HTML Scene",
            "type": "scene",
            "general": {
                "properties": {
                    "av_count": {
                        "order": 1,
                        "text": "<hr/><p><big>Bar count<br/>可视化数量 &amp; 大小</big></p>",
                        "type": "slider",
                        "fraction": false,
                        "min": 0,
                        "max": 100,
                        "value": 28
                    }
                }
            }
        }"#,
    )
    .expect("write project.json");

    let rows = read_properties(dir.path(), None).expect("read_properties");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].label, "Bar count / 可视化数量 & 大小");
    assert_eq!(rows[0].step, Some(1.0));
}
