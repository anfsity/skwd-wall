use crate::frontend::browser::{
    Browser, PHOTO_ORIENTATIONS, PIXIV_AI, PIXIV_MODES, PIXIV_RESTRICT, PIXIV_SAFETY, PIXIV_SORTS,
};
use crate::i18n::tr;

use super::super::super::bar::BarItem;
use super::item::{photo_orientation_label_key, push_item};
use super::types::BrowserAct;

fn mode_label_key(key: &str) -> &'static str {
    match key {
        "week" => "browser-week",
        "month" => "browser-month",
        "follow" => "browser-pixiv-following",
        "bookmarks" => "browser-favourites",
        _ => "browser-day",
    }
}

fn sort_label_key(key: &str) -> &'static str {
    match key {
        "popular_desc" => "browser-top",
        _ => "browser-latest",
    }
}

fn safety_label_key(key: &str) -> &'static str {
    match key {
        "r18" => "browser-nsfw",
        _ => "browser-sfw",
    }
}

fn ai_label_key(key: &str) -> &'static str {
    match key {
        "show" => "browser-pixiv-with-ai",
        _ => "browser-pixiv-no-ai",
    }
}

fn restrict_label_key(key: &str) -> &'static str {
    match key {
        "private" => "browser-pixiv-private",
        _ => "browser-pixiv-public",
    }
}

pub(super) fn build_rows(
    browser: &Browser,
    scale: f32,
    mut x: f32,
    output: &mut Vec<(BarItem, BrowserAct)>,
) {
    let empty_query = browser.request.query.trim().is_empty();
    if empty_query {
        for (key, _) in PIXIV_MODES {
            push_item(
                output,
                scale,
                &mut x,
                0.0,
                tr(mode_label_key(key)),
                false,
                10.0 * scale,
                browser.request.catalog.pixiv.mode == key,
                BrowserAct::CatalogFilter("pixiv-mode", key.to_string()),
            );
        }
    } else {
        for (key, _) in PIXIV_SORTS {
            push_item(
                output,
                scale,
                &mut x,
                0.0,
                tr(sort_label_key(key)),
                false,
                10.0 * scale,
                browser.request.catalog.pixiv.sort == key,
                BrowserAct::CatalogFilter("pixiv-sort", key.to_string()),
            );
        }
    }

    let row_height = 30.0 * scale;
    let mut safety_x = 0.0;
    for (key, _) in PIXIV_SAFETY {
        push_item(
            output,
            scale,
            &mut safety_x,
            row_height,
            tr(safety_label_key(key)),
            false,
            10.0 * scale,
            browser.request.catalog.pixiv.safety == key,
            BrowserAct::CatalogFilter("pixiv-safety", key.to_string()),
        );
    }
    safety_x += 12.0 * scale;
    for (key, _) in PHOTO_ORIENTATIONS {
        push_item(
            output,
            scale,
            &mut safety_x,
            row_height,
            tr(photo_orientation_label_key(key)),
            false,
            10.0 * scale,
            browser.request.catalog.pixiv.orientation == key,
            BrowserAct::CatalogFilter("pixiv-orientation", key.to_string()),
        );
    }

    let mut options_x = 0.0;
    let ai_value = if browser.request.catalog.pixiv.hide_ai { "hide" } else { "show" };
    for (key, _) in PIXIV_AI {
        push_item(
            output,
            scale,
            &mut options_x,
            2.0 * row_height,
            tr(ai_label_key(key)),
            false,
            10.0 * scale,
            ai_value == key,
            BrowserAct::CatalogFilter("pixiv-ai", key.to_string()),
        );
    }
    if empty_query && browser.request.catalog.pixiv.mode == "bookmarks" {
        options_x += 12.0 * scale;
        for (key, _) in PIXIV_RESTRICT {
            push_item(
                output,
                scale,
                &mut options_x,
                2.0 * row_height,
                tr(restrict_label_key(key)),
                false,
                10.0 * scale,
                browser.request.catalog.pixiv.restrict == key,
                BrowserAct::CatalogFilter("pixiv-restrict", key.to_string()),
            );
        }
    }
}
