use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW,
};
use windows::core::w;

const RUN_SUBKEY: windows::core::PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const RUN_VALUE_NAME: windows::core::PCWSTR = w!("SkwdWall");

pub(super) fn is_autostart_enabled() -> bool {
    read_run_command().is_some_and(|cmd| parse_run_command_exe(&cmd).is_some())
}

pub(super) fn set_autostart_enabled(enabled: bool) -> Result<(), String> {
    if enabled {
        let exe = std::env::current_exe()
            .map_err(|err| format!("resolve current executable path: {err}"))?;
        let command = format_run_command(&exe);
        write_run_command(&command)?;
        log::info!("windows autostart enabled: {command}");
    } else {
        delete_run_command()?;
        log::info!("windows autostart disabled");
    }
    Ok(())
}

pub(super) fn format_run_command(exe: &Path) -> String {
    let cleaned = strip_verbatim_prefix(exe);
    format!("\"{}\" --minimized", cleaned.display())
}

pub(super) fn parse_run_command_exe(command: &str) -> Option<PathBuf> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('"') {
        let end = rest.find('"')?;
        let path = rest[..end].trim();
        return (!path.is_empty()).then(|| PathBuf::from(path));
    }
    let token = trimmed.split_whitespace().next()?;
    (!token.is_empty()).then(|| PathBuf::from(token))
}

fn read_run_command() -> Option<String> {
    let mut bytes = 0u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_SUBKEY,
            RUN_VALUE_NAME,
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
            RUN_SUBKEY,
            RUN_VALUE_NAME,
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
    Some(String::from_utf16_lossy(&wide[..len]))
}

fn write_run_command(command: &str) -> Result<(), String> {
    let mut key = HKEY::default();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            RUN_SUBKEY,
            0,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &raw mut key,
            None,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(format!("RegCreateKeyExW(Run) failed: {status:?}"));
    }

    let mut wide: Vec<u16> = std::ffi::OsStr::new(command).encode_wide().collect();
    wide.push(0);
    let bytes = unsafe {
        std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * size_of::<u16>())
    };
    let write_status = unsafe { RegSetValueExW(key, RUN_VALUE_NAME, 0, REG_SZ, Some(bytes)) };
    unsafe {
        let _ = RegCloseKey(key);
    }
    if write_status != ERROR_SUCCESS {
        return Err(format!("RegSetValueExW(SkwdWall) failed: {write_status:?}"));
    }
    Ok(())
}

fn delete_run_command() -> Result<(), String> {
    let mut key = HKEY::default();
    let status = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN_SUBKEY, 0, KEY_SET_VALUE, &raw mut key) };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    if status != ERROR_SUCCESS {
        return Err(format!("RegOpenKeyExW(Run) failed: {status:?}"));
    }
    let del_status = unsafe { RegDeleteValueW(key, RUN_VALUE_NAME) };
    unsafe {
        let _ = RegCloseKey(key);
    }
    if del_status == ERROR_SUCCESS || del_status == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(format!("RegDeleteValueW(SkwdWall) failed: {del_status:?}"))
    }
}

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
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
#[path = "windows_autostart_tests.rs"]
mod tests;
