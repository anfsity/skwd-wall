use std::ffi::OsStr;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

#[cfg(unix)]
pub fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
pub fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
}

fn find_in_dir(directory: &Path, name: &str) -> Option<PathBuf> {
    let candidate = directory.join(name);
    if is_executable(&candidate) {
        return Some(candidate);
    }
    #[cfg(windows)]
    if !name.ends_with(".exe") && !name.ends_with(".EXE") {
        let exe_candidate = directory.join(format!("{name}.exe"));
        if is_executable(&exe_candidate) {
            return Some(exe_candidate);
        }
    }
    None
}

pub fn find(
    names: &[&str],
    sibling_directory: Option<&Path>,
    search_path: Option<&OsStr>,
) -> Option<PathBuf> {
    for name in names {
        if let Some(directory) = sibling_directory
            && let Some(candidate) = find_in_dir(directory, name)
        {
            return Some(candidate);
        }
        if let Some(value) = search_path {
            for directory in std::env::split_paths(value) {
                if let Some(candidate) = find_in_dir(&directory, name) {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

pub fn discover(names: &[&str]) -> Option<PathBuf> {
    let executable = std::env::current_exe().ok();
    let sibling_directory = executable.as_deref().and_then(Path::parent);
    find(names, sibling_directory, std::env::var_os("PATH").as_deref())
}

#[cfg(all(test, unix))]
mod tests;
