use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;
use wall_proto::pixiv::{
    APP_OS, APP_OS_VERSION, APP_USER_AGENT, APP_VERSION, ListQuery, OAUTH_TOKEN_URL, TokenPair,
    build_list_url, client_time_and_hash, parse_illusts_json, parse_token_response,
    token_exchange_form, token_refresh_form,
};

use super::catalog::{CatalogItem, CatalogPage};
use super::http::agent;

struct CachedToken {
    refresh_token: String,
    access_token: String,
    user_id: String,
    expires_at: Instant,
}

static TOKEN_CACHE: OnceLock<Mutex<Option<CachedToken>>> = OnceLock::new();

fn token_cache() -> &'static Mutex<Option<CachedToken>> {
    TOKEN_CACHE.get_or_init(|| Mutex::new(None))
}

fn apply_pixiv_headers(req: ureq::Request) -> ureq::Request {
    let (time, hash) = client_time_and_hash(SystemTime::now());
    req.set("User-Agent", APP_USER_AGENT)
        .set("App-OS", APP_OS)
        .set("App-OS-Version", APP_OS_VERSION)
        .set("App-Version", APP_VERSION)
        .set("Accept-Language", "en-us")
        .set("X-Client-Time", &time)
        .set("X-Client-Hash", &hash)
}

fn post_oauth_form(form: &[(&str, &str)]) -> Result<TokenPair, String> {
    let req = apply_pixiv_headers(agent().post(OAUTH_TOKEN_URL));
    let response = req.send_form(form).map_err(|err| match err {
        ureq::Error::Status(code, resp) => {
            if let Ok(body) = resp.into_string()
                && let Err(msg) = parse_token_response(&body)
            {
                return format!("{msg} (HTTP {code})");
            }
            format!("Pixiv auth failed: HTTP {code}")
        }
        ureq::Error::Transport(transport) => format!("Pixiv auth failed: {transport}"),
    })?;
    let body = response
        .into_string()
        .map_err(|err| format!("Pixiv auth response decode failed: {err}"))?;
    parse_token_response(&body)
}

fn store_cached_token(config_refresh: &str, pair: &TokenPair) {
    let ttl = pair.expires_in.saturating_sub(60).max(30);
    let mut guard = token_cache().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let user_id = if pair.user_id.is_empty() {
        guard
            .as_ref()
            .filter(|entry| entry.refresh_token == config_refresh)
            .map(|entry| entry.user_id.clone())
            .unwrap_or_default()
    } else {
        pair.user_id.clone()
    };
    *guard = Some(CachedToken {
        refresh_token: config_refresh.to_string(),
        access_token: pair.access_token.clone(),
        user_id,
        expires_at: Instant::now() + Duration::from_secs(ttl),
    });
}

fn session(refresh_token: &str, force_refresh: bool) -> Result<(String, String), String> {
    if !force_refresh {
        let guard = token_cache().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = guard.as_ref()
            && entry.refresh_token == refresh_token
            && Instant::now() < entry.expires_at
        {
            return Ok((entry.access_token.clone(), entry.user_id.clone()));
        }
    }
    let form = token_refresh_form(refresh_token);
    let pair = post_oauth_form(&form)?;
    store_cached_token(refresh_token, &pair);
    let user_id = {
        let guard = token_cache().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.as_ref().map(|entry| entry.user_id.clone()).unwrap_or_default()
    };
    Ok((pair.access_token, user_id))
}

fn fetch_with_token(url: &str, token: &str) -> Result<String, (Option<u16>, String)> {
    let req = apply_pixiv_headers(agent().get(url)).set("Authorization", &format!("Bearer {token}"));
    match req.call() {
        Ok(resp) => resp
            .into_string()
            .map_err(|err| (None, format!("Pixiv response decode failed: {err}"))),
        Err(ureq::Error::Status(code, _)) => {
            Err((Some(code), format!("Pixiv request failed: HTTP {code}")))
        }
        Err(ureq::Error::Transport(transport)) => {
            Err((None, format!("Pixiv request failed: {transport}")))
        }
    }
}

pub(in crate::infrastructure) fn exchange_code(
    code: &str,
    code_verifier: &str,
) -> Result<String, String> {
    let code = code.trim();
    let verifier = code_verifier.trim();
    if code.is_empty() || verifier.is_empty() {
        return Err(String::from("missing Pixiv authorization code or verifier"));
    }
    let form = token_exchange_form(code, verifier);
    let pair = post_oauth_form(&form)?;
    if pair.refresh_token.is_empty() {
        return Err(String::from("Pixiv auth response missing refresh_token"));
    }
    store_cached_token(&pair.refresh_token, &pair);
    Ok(pair.refresh_token)
}

pub(super) fn list(params: &Value, config: &Value) -> Result<CatalogPage, String> {
    let refresh_token = skwd_config::pixiv_refresh_token(config);
    let refresh_token = refresh_token.trim();
    if refresh_token.is_empty() {
        return Err(String::from(
            "No Pixiv refresh token. Sign in or paste one in Settings > Sources.",
        ));
    }

    let page = params.get("page").and_then(Value::as_u64).unwrap_or(1).max(1) as u32;
    let query = params.get("query").and_then(Value::as_str).unwrap_or_default();
    let cursor = params.get("cursor").and_then(Value::as_str).unwrap_or_default();
    let mode = params.get("mode").and_then(Value::as_str).unwrap_or("day");
    let sort = params.get("sort").and_then(Value::as_str).unwrap_or("date_desc");
    let orientation = params
        .get("orientation")
        .and_then(Value::as_str)
        .filter(|value| matches!(*value, "landscape" | "portrait" | "square"))
        .unwrap_or_default();
    let safety = match params.get("content_filter").and_then(Value::as_str) {
        Some("r18") => "r18",
        _ => "sfw",
    };
    let hide_ai = params.get("hide_ai").and_then(Value::as_bool).unwrap_or(true);
    let restrict = match params.get("restrict").and_then(Value::as_str) {
        Some("private") => "private",
        _ => "public",
    };

    let (mut token, mut user_id) = session(refresh_token, false)?;
    if query.trim().is_empty() && mode == "bookmarks" && user_id.is_empty() {
        let refreshed = session(refresh_token, true)?;
        token = refreshed.0;
        user_id = refreshed.1;
        if user_id.is_empty() {
            return Err(String::from("Pixiv auth response missing user_id for bookmarks"));
        }
    }

    let url = build_list_url(ListQuery {
        query,
        page,
        cursor,
        mode,
        sort,
        orientation,
        safety,
        hide_ai,
        user_id: &user_id,
        restrict,
    });

    let body = match fetch_with_token(&url, &token) {
        Ok(body) => body,
        Err((Some(401 | 403), _)) => {
            let (fresh, _) = session(refresh_token, true)?;
            fetch_with_token(&url, &fresh).map_err(|(_, err)| err)?
        }
        Err((_, err)) => return Err(err),
    };

    let parsed = parse_illusts_json(&body, page, orientation, safety == "r18", hide_ai)?;
    let results = parsed
        .results
        .into_iter()
        .map(|item| CatalogItem {
            id: item.id,
            full_url: item.full_url,
            thumb_url: item.thumb_url,
            resolution: item.resolution,
            title: item.title,
            attribution: item.attribution,
            attribution_url: item.attribution_url,
            track_url: String::new(),
        })
        .collect();
    Ok(CatalogPage {
        results,
        last_page: parsed.last_page,
        current_page: parsed.current_page,
        next_cursor: parsed.next_cursor,
    })
}
