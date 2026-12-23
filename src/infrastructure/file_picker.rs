use std::path::{Path, PathBuf};
#[cfg(not(windows))]
use std::process::{Command, Output};

#[cfg(not(windows))]
const ZENITY: &str = "zenity";
#[cfg(not(windows))]
const FILE_SELECTION: &str = "--file-selection";
#[cfg(not(windows))]
const DIRECTORY: &str = "--directory";
#[cfg(not(windows))]
const SAVE: &str = "--save";
#[cfg(not(windows))]
const CONFIRM_OVERWRITE: &str = "--confirm-overwrite";
#[cfg(not(windows))]
const TITLE: &str = "--title";
#[cfg(not(windows))]
const FILTER: &str = "--file-filter";
#[cfg(not(windows))]
const FILENAME: &str = "--filename";
#[cfg(not(windows))]
const CANCELLED: i32 = 1;

pub struct FilePicker<'a> {
    pub title: &'a str,
    pub directory: bool,
    pub filters: &'a [String],
    pub start: Option<&'a Path>,
}

#[cfg(windows)]
pub fn choose(spec: &FilePicker<'_>) -> Result<Option<PathBuf>, String> {
    use windows::Win32::Foundation::ERROR_CANCELLED;
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::UI::Shell::{
        FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, IShellItem,
        SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
    };
    use windows::core::HSTRING;

    unsafe {
        let com_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| -> Result<Option<PathBuf>, String> {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL)
                .map_err(|err| format!("create file dialog: {err}"))?;
            let title = HSTRING::from(spec.title);
            let _ = dialog.SetTitle(&title);
            let mut options = dialog
                .GetOptions()
                .map_err(|err| format!("get file dialog options: {err}"))?;
            options |= FOS_FORCEFILESYSTEM;
            if spec.directory {
                options |= FOS_PICKFOLDERS;
            }
            dialog
                .SetOptions(options)
                .map_err(|err| format!("set file dialog options: {err}"))?;
            if !spec.directory && !spec.filters.is_empty() {
                let owned: Vec<(HSTRING, HSTRING)> = spec
                    .filters
                    .iter()
                    .filter_map(|raw| parse_zenity_filter(raw))
                    .map(|(name, pattern)| (HSTRING::from(name), HSTRING::from(pattern)))
                    .collect();
                if !owned.is_empty() {
                    let specs: Vec<windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC> = owned
                        .iter()
                        .map(|(name, pattern)| {
                            windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC {
                                pszName: windows::core::PCWSTR(name.as_ptr()),
                                pszSpec: windows::core::PCWSTR(pattern.as_ptr()),
                            }
                        })
                        .collect();
                    let _ = dialog.SetFileTypes(&specs);
                }
            }
            if let Some(start) = spec.start {
                let start_path = HSTRING::from(start.as_os_str());
                if let Ok(folder) =
                    SHCreateItemFromParsingName::<_, _, IShellItem>(&start_path, None)
                {
                    let _ = dialog.SetFolder(&folder);
                }
            }
            match dialog.Show(None) {
                Ok(()) => {}
                Err(err) if err.code() == ERROR_CANCELLED.to_hresult() => return Ok(None),
                Err(err) => return Err(format!("show file dialog: {err}")),
            }
            let item = dialog.GetResult().map_err(|err| format!("read dialog result: {err}"))?;
            let display = item
                .GetDisplayName(SIGDN_FILESYSPATH)
                .map_err(|err| format!("read selected path: {err}"))?;
            let path = display.to_string().map_err(|err| err.to_string())?;
            windows::Win32::System::Com::CoTaskMemFree(Some(display.0.cast()));
            Ok((!path.is_empty()).then(|| PathBuf::from(path)))
        })();
        if com_init.is_ok() {
            CoUninitialize();
        }
        result
    }
}

#[cfg(windows)]
fn parse_zenity_filter(raw: &str) -> Option<(String, String)> {
    let (label, globs) = match raw.split_once('|') {
        Some((label, globs)) => (label.trim(), globs.trim()),
        None => (raw.trim(), raw.trim()),
    };
    let patterns: Vec<&str> = globs.split_whitespace().filter(|p| !p.is_empty()).collect();
    if patterns.is_empty() {
        return None;
    }
    let name = if label.is_empty() { String::from("Files") } else { label.to_string() };
    Some((name, patterns.join(";")))
}

#[cfg(windows)]
pub fn save(title: &str, suggested: &Path) -> Result<Option<PathBuf>, String> {
    use windows::Win32::Foundation::ERROR_CANCELLED;
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::UI::Shell::{
        FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FileSaveDialog, IFileSaveDialog, IShellItem,
        SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
    };
    use windows::core::HSTRING;

    unsafe {
        let com_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| -> Result<Option<PathBuf>, String> {
            let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_ALL)
                .map_err(|err| format!("create save dialog: {err}"))?;
            let title_h = HSTRING::from(title);
            let _ = dialog.SetTitle(&title_h);
            let mut options = dialog
                .GetOptions()
                .map_err(|err| format!("get save dialog options: {err}"))?;
            options |= FOS_FORCEFILESYSTEM | FOS_OVERWRITEPROMPT;
            dialog
                .SetOptions(options)
                .map_err(|err| format!("set save dialog options: {err}"))?;
            if let Some(parent) = suggested.parent() {
                let parent_h = HSTRING::from(parent.as_os_str());
                if let Ok(folder) =
                    SHCreateItemFromParsingName::<_, _, IShellItem>(&parent_h, None)
                {
                    let _ = dialog.SetFolder(&folder);
                }
            }
            if let Some(file_name) = suggested.file_name() {
                let name_h = HSTRING::from(file_name);
                let _ = dialog.SetFileName(&name_h);
            }
            match dialog.Show(None) {
                Ok(()) => {}
                Err(err) if err.code() == ERROR_CANCELLED.to_hresult() => return Ok(None),
                Err(err) => return Err(format!("show save dialog: {err}")),
            }
            let item = dialog.GetResult().map_err(|err| format!("read save result: {err}"))?;
            let display = item
                .GetDisplayName(SIGDN_FILESYSPATH)
                .map_err(|err| format!("read save path: {err}"))?;
            let path = display.to_string().map_err(|err| err.to_string())?;
            windows::Win32::System::Com::CoTaskMemFree(Some(display.0.cast()));
            Ok((!path.is_empty()).then(|| PathBuf::from(path)))
        })();
        if com_init.is_ok() {
            CoUninitialize();
        }
        result
    }
}

#[cfg(not(windows))]
pub fn choose(spec: &FilePicker<'_>) -> Result<Option<PathBuf>, String> {
    let mut command = Command::new(ZENITY);
    command.arg(FILE_SELECTION).arg(format!("{TITLE}={}", spec.title));
    if spec.directory {
        command.arg(DIRECTORY);
    }
    for filter in spec.filters {
        command.arg(format!("{FILTER}={filter}"));
    }
    if let Some(start) = spec.start {
        command.arg(format!("{FILENAME}={}/", start.display()));
    }
    selected(command.output().map_err(|err| format!("start file picker: {err}"))?)
}

#[cfg(not(windows))]
pub fn save(title: &str, suggested: &Path) -> Result<Option<PathBuf>, String> {
    let mut command = Command::new(ZENITY);
    command
        .arg(FILE_SELECTION)
        .arg(SAVE)
        .arg(CONFIRM_OVERWRITE)
        .arg(format!("{TITLE}={title}"))
        .arg(format!("{FILENAME}={}", suggested.display()));
    selected(command.output().map_err(|err| format!("start file picker: {err}"))?)
}

#[cfg(not(windows))]
fn selected(output: Output) -> Result<Option<PathBuf>, String> {
    if output.status.code() == Some(CANCELLED) {
        return Ok(None);
    }
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if error.is_empty() {
            format!("file picker exited: {}", output.status)
        } else {
            error
        });
    }
    let path = String::from_utf8(output.stdout).map_err(|err| err.to_string())?;
    let path = path.strip_suffix('\n').unwrap_or(&path);
    Ok((!path.is_empty()).then(|| PathBuf::from(path)))
}

#[cfg(all(test, unix))]
mod tests;
