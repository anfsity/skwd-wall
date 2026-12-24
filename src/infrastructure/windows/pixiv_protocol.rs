use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegGetValueW, RegSetValueExW,
};
use windows::core::{PCWSTR, w};

const PIXIV_ROOT_SUBKEY: PCWSTR = w!(r"Software\Classes\pixiv");
const PIXIV_CMD_SUBKEY: PCWSTR = w!(r"Software\Classes\pixiv\shell\open\command");
const URL_PROTOCOL_NAME: PCWSTR = w!("URL Protocol");
const CALLBACK_MARKER: &str = "--pixiv-callback";

pub(crate) struct ProtocolRegistration {
    active: bool,
}

impl Drop for ProtocolRegistration {
    fn drop(&mut self) {
        if self.active {
            uninstall();
            self.active = false;
        }
    }
}

pub(crate) fn install(port: u16, nonce: &str) -> Result<ProtocolRegistration, String> {
    if let Some(existing) = read_default_value(PIXIV_CMD_SUBKEY)
        && !existing.contains(CALLBACK_MARKER)
    {
        return Err(String::from(
            "another application already owns the pixiv:// protocol; paste your refresh token instead",
        ));
    }
    let exe =
        std::env::current_exe().map_err(|err| format!("resolve current executable path: {err}"))?;
    let command = format_callback_command(&exe, port, nonce);
    write_string_value(PIXIV_ROOT_SUBKEY, PCWSTR::null(), "URL:Pixiv Auth Callback")?;
    write_string_value(PIXIV_ROOT_SUBKEY, URL_PROTOCOL_NAME, "")?;
    write_string_value(PIXIV_CMD_SUBKEY, PCWSTR::null(), &command)?;
    Ok(ProtocolRegistration { active: true })
}

fn uninstall() {
    let status = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PIXIV_ROOT_SUBKEY) };
    if status != ERROR_SUCCESS && status != ERROR_FILE_NOT_FOUND {
        log::warn!("cleanup HKCU\\Software\\Classes\\pixiv failed: {status:?}");
    }
}

fn format_callback_command(exe: &Path, port: u16, nonce: &str) -> String {
    let cleaned = strip_verbatim_prefix(exe);
    format!("\"{}\" {CALLBACK_MARKER} --port {port} --nonce {nonce} \"%1\"", cleaned.display())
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

fn read_default_value(subkey: PCWSTR) -> Option<String> {
    let mut bytes = 0u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey,
            PCWSTR::null(),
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
            subkey,
            PCWSTR::null(),
            RRF_RT_REG_SZ,
            None,
            Some(wide.as_mut_ptr().cast()),
            Some(&raw mut bytes),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let len = wide.iter().position(|&ch| ch == 0).unwrap_or(wide.len());
    Some(String::from_utf16_lossy(&wide[..len]))
}

fn write_string_value(subkey: PCWSTR, name: PCWSTR, value: &str) -> Result<(), String> {
    let mut key = HKEY::default();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey,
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
        return Err(format!("RegCreateKeyExW failed: {status:?}"));
    }

    let mut wide: Vec<u16> = std::ffi::OsStr::new(value).encode_wide().collect();
    wide.push(0);
    let bytes = unsafe {
        std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * size_of::<u16>())
    };
    let write_status = unsafe { RegSetValueExW(key, name, 0, REG_SZ, Some(bytes)) };
    unsafe {
        let _ = RegCloseKey(key);
    }
    if write_status != ERROR_SUCCESS {
        return Err(format!("RegSetValueExW failed: {write_status:?}"));
    }
    Ok(())
}
