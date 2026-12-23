use std::sync::OnceLock;

static DEBUG: OnceLock<bool> = OnceLock::new();

pub fn set_debug(debug: bool) {
    let _ = DEBUG.set(debug);
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn debug() -> bool {
    DEBUG.get().copied().unwrap_or(false)
}
