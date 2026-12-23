use std::collections::HashMap;
use std::path::Path;

use serde_json::{Map, Value};
use wall_proto::{WeProperty, WePropertyOption, we_property_kind};

pub(in crate::infrastructure::windows) fn read_properties(
    project_dir: &Path,
    overrides: Option<&HashMap<String, Value>>,
) -> Result<Vec<WeProperty>, String> {
    let project = paper_control::we_project::Project::resolve(project_dir)
        .map_err(|err| format!("read Wallpaper Engine project: {err}"))?;
    let declarations = project.declarations();
    let mut rows = Vec::with_capacity(declarations.len());

    for (name, raw) in declarations {
        let Some(obj) = raw.as_object() else {
            continue;
        };
        let declared = obj
            .get("type")
            .and_then(Value::as_str)
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        let kind = map_property_kind(&declared, obj);
        let default_val = obj.get("value").cloned().unwrap_or(Value::Null);
        let overridden_val = overrides.and_then(|map| map.get(&name));
        let (value, overridden) = match overridden_val {
            Some(val) if *val != default_val => (val.clone(), true),
            _ => (default_val.clone(), false),
        };
        let label = format_property_label(&name, obj.get("text").and_then(Value::as_str));
        let order = obj.get("order").and_then(Value::as_i64).unwrap_or(i64::MAX);
        let condition = obj
            .get("condition")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let min = obj.get("min").and_then(Value::as_f64);
        let max = obj.get("max").and_then(Value::as_f64);
        let step = obj.get("step").and_then(Value::as_f64).or_else(|| {
            if kind != we_property_kind::SLIDER {
                return None;
            }
            if obj.get("fraction").and_then(Value::as_bool) == Some(false) {
                return Some(1.0);
            }
            (obj.get("editable").and_then(Value::as_bool) == Some(true)).then_some(0.1)
        });
        let options = parse_combo_options(obj.get("options"));

        rows.push(WeProperty {
            name,
            label,
            kind: kind.to_string(),
            declared,
            value,
            default: default_val,
            overridden,
            min,
            max,
            step,
            options,
            condition,
            order,
        });
    }

    rows.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.name.cmp(&b.name)));
    Ok(rows)
}

pub(in crate::infrastructure::windows) fn build_apply_properties_payload(
    project_dir: &Path,
    overrides: &HashMap<String, Value>,
    reset: bool,
) -> Result<Value, String> {
    let mut payload = Map::new();
    if reset {
        let rows = read_properties(project_dir, None)?;
        for prop in rows {
            if prop.editable() && !prop.default.is_null() {
                payload.insert(prop.name, prop.default);
            }
        }
    } else {
        for (k, v) in overrides {
            payload.insert(k.clone(), v.clone());
        }
    }
    Ok(Value::Object(payload))
}

fn map_property_kind(declared: &str, obj: &Map<String, Value>) -> &'static str {
    match declared {
        "bool" => we_property_kind::BOOL,
        "color" => we_property_kind::COLOR,
        "slider" => we_property_kind::SLIDER,
        "combo" => we_property_kind::COMBO,
        "text" if obj.get("value").is_none() => we_property_kind::GROUP,
        _ => we_property_kind::UNSUPPORTED,
    }
}

fn format_property_label(name: &str, text: Option<&str>) -> String {
    let raw = text.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(name);
    if raw == "ui_browse_properties_scheme_color" {
        return String::from("Scheme color");
    }
    let cleaned = strip_html_markup(raw);
    if cleaned.is_empty() { name.to_string() } else { cleaned }
}

fn strip_html_markup(raw: &str) -> String {
    if !raw.contains('<') && !raw.contains('&') {
        return raw.trim().to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '<' {
            let mut tag = String::new();
            for next in chars.by_ref() {
                if next == '>' {
                    break;
                }
                tag.push(next);
            }
            let tag_name = tag.trim().trim_start_matches('/').to_ascii_lowercase();
            if tag_name.starts_with("br") {
                out.push_str(" / ");
            } else {
                out.push(' ');
            }
        } else {
            out.push(ch);
        }
    }
    let decoded = out
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ");
    let collapsed = decoded.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.trim_matches(|c: char| c == '/' || c.is_whitespace()).to_string()
}

fn parse_combo_options(raw: Option<&Value>) -> Vec<WePropertyOption> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|entry| {
            let obj = entry.as_object()?;
            let label = strip_html_markup(obj.get("label").and_then(Value::as_str)?);
            let value = obj
                .get("value")
                .and_then(|v| {
                    v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
                })?;
            Some(WePropertyOption { label, value })
        })
        .collect()
}

#[cfg(test)]
#[path = "properties_tests.rs"]
mod tests;
