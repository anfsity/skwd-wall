use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::Value;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
use windows::core::w;

const WE_APP_ID: &str = "431960";
const WE_EXE_CONFIG_KEY: &str = "windows.wallpaperEngineExe";
const FALLBACK_STEAM_ROOTS: &[&str] = &[
    r"C:\Program Files (x86)\Steam",
    r"C:\Program Files\Steam",
    r"D:\Steam",
    r"D:\SteamLibrary",
    r"E:\Steam",
    r"E:\SteamLibrary",
    r"F:\Steam",
    r"F:\SteamLibrary",
];

#[derive(Debug, Clone, Default)]
pub(in crate::infrastructure::windows) struct WeEnvironment {
    pub exe: Option<PathBuf>,
    pub workshop_dirs: Vec<PathBuf>,
}

impl WeEnvironment {
    pub(in crate::infrastructure::windows) fn is_available(&self) -> bool {
        self.exe.as_ref().is_some_and(|p| p.is_file())
    }
}

pub(in crate::infrastructure::windows) fn discover_we(config: &Value) -> WeEnvironment {
    let mut steam_roots = Vec::new();
    let mut seen_roots = HashSet::new();

    let push_root = |roots: &mut Vec<PathBuf>, seen: &mut HashSet<String>, path: PathBuf| {
        let cleaned = normalize_win_path(&path);
        let key = cleaned.to_string_lossy().to_ascii_lowercase();
        if !key.is_empty() && seen.insert(key) {
            roots.push(cleaned);
        }
    };

    // 1. Explicit Steam path from config.json
    let cfg_steam = skwd_config::str_at(config, skwd_config::keys::paths::STEAM, "");
    if !cfg_steam.trim().is_empty() {
        let root = PathBuf::from(skwd_config::resolve(cfg_steam.trim()));
        collect_library_roots(&root, &mut steam_roots, &mut seen_roots, &push_root);
    }

    // 2. Steam Registry HKCU\Software\Valve\Steam -> SteamPath
    if let Some(reg_steam) = read_steam_registry_path() {
        collect_library_roots(&reg_steam, &mut steam_roots, &mut seen_roots, &push_root);
    }

    // 3. Common fallback install locations
    for fallback in FALLBACK_STEAM_ROOTS {
        let root = PathBuf::from(fallback);
        if root.is_dir() {
            collect_library_roots(&root, &mut steam_roots, &mut seen_roots, &push_root);
        }
    }

    // Resolve wallpaper64.exe / wallpaper32.exe
    let exe = resolve_explicit_exe(config).or_else(|| {
        steam_roots.iter().find_map(|root| {
            let dir = root.join("steamapps").join("common").join("wallpaper_engine");
            let exe64 = dir.join("wallpaper64.exe");
            if exe64.is_file() {
                return Some(exe64);
            }
            let exe32 = dir.join("wallpaper32.exe");
            exe32.is_file().then_some(exe32)
        })
    });

    // Resolve Workshop 431960 content directories
    let mut workshop_dirs = Vec::new();
    let mut seen_ws = HashSet::new();
    let mut push_ws = |dir: PathBuf| {
        if !dir.is_dir() {
            return;
        }
        let cleaned = normalize_win_path(&dir);
        let key = cleaned.to_string_lossy().to_ascii_lowercase();
        if seen_ws.insert(key) {
            workshop_dirs.push(cleaned);
        }
    };

    let cfg_workshop = skwd_config::str_at(config, skwd_config::keys::paths::STEAM_WORKSHOP, "");
    if !cfg_workshop.trim().is_empty() {
        let candidate = PathBuf::from(skwd_config::resolve(cfg_workshop.trim()));
        let nested = candidate.join(WE_APP_ID);
        if nested.is_dir() {
            push_ws(nested);
        } else {
            push_ws(candidate);
        }
    }

    for root in &steam_roots {
        push_ws(root.join("steamapps").join("workshop").join("content").join(WE_APP_ID));
    }

    WeEnvironment { exe, workshop_dirs }
}

fn resolve_explicit_exe(config: &Value) -> Option<PathBuf> {
    if let Ok(env_exe) = std::env::var("SKWD_WALL_WE_EXE") {
        let path = PathBuf::from(env_exe.trim());
        if path.is_file() {
            return Some(normalize_win_path(&path));
        }
    }
    let cfg_exe = skwd_config::str_at(config, WE_EXE_CONFIG_KEY, "");
    if !cfg_exe.trim().is_empty() {
        let path = PathBuf::from(skwd_config::resolve(cfg_exe.trim()));
        if path.is_file() {
            return Some(normalize_win_path(&path));
        }
    }
    None
}

fn collect_library_roots(
    steam_root: &Path,
    roots: &mut Vec<PathBuf>,
    seen: &mut HashSet<String>,
    push: &impl Fn(&mut Vec<PathBuf>, &mut HashSet<String>, PathBuf),
) {
    if !steam_root.is_dir() {
        return;
    }
    push(roots, seen, steam_root.to_path_buf());
    let vdf = steam_root.join("steamapps").join("libraryfolders.vdf");
    if let Ok(text) = std::fs::read_to_string(&vdf) {
        for lib in parse_library_folders_vdf(&text) {
            if lib.is_dir() {
                push(roots, seen, lib);
            }
        }
    }
}

pub(super) fn parse_library_folders_vdf(vdf_text: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for line in vdf_text.lines() {
        let mut tokens = quoted_tokens(line);
        let Some(first) = tokens.next() else {
            continue;
        };
        let Some(second) = tokens.next() else {
            continue;
        };
        let is_path_key = first.eq_ignore_ascii_case("path")
            || (first.bytes().all(|b| b.is_ascii_digit())
                && (second.contains('\\') || second.contains('/')));
        if is_path_key && !second.trim().is_empty() {
            out.push(PathBuf::from(unescape_vdf_path(&second)));
        }
    }
    out
}

fn quoted_tokens(line: &str) -> impl Iterator<Item = String> + '_ {
    let mut rest = line;
    std::iter::from_fn(move || {
        let start = rest.find('"')?;
        rest = &rest[start + 1..];
        let mut buf = String::new();
        let mut chars = rest.char_indices();
        while let Some((idx, ch)) = chars.next() {
            if ch == '\\'
                && let Some((_, next)) = chars.next()
            {
                buf.push('\\');
                buf.push(next);
                continue;
            }
            if ch == '"' {
                rest = &rest[idx + 1..];
                return Some(buf);
            }
            buf.push(ch);
        }
        rest = "";
        None
    })
}

fn unescape_vdf_path(raw: &str) -> String {
    raw.replace(r"\\", r"\").replace('/', r"\")
}

fn read_steam_registry_path() -> Option<PathBuf> {
    let mut bytes = 0u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Valve\Steam"),
            w!("SteamPath"),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&raw mut bytes),
        )
    };
    if status != ERROR_SUCCESS || bytes < 2 {
        return None;
    }
    let mut wide = vec![0u16; (bytes as usize).div_ceil(2)];
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Valve\Steam"),
            w!("SteamPath"),
            RRF_RT_REG_SZ,
            None,
            Some(wide.as_mut_ptr().cast()),
            Some(&raw mut bytes),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let len = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
    let text = String::from_utf16_lossy(&wide[..len]);
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| PathBuf::from(trimmed.replace('/', r"\")))
}

pub(super) fn normalize_win_path(path: &Path) -> PathBuf {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = canonical.to_string_lossy();
    if let Some(stripped) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{stripped}"))
    } else if let Some(stripped) = text.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        canonical
    }
}

#[cfg(test)]
#[path = "discovery_tests.rs"]
mod tests;
