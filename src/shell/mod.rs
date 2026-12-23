#[cfg(target_os = "linux")]
mod fontconfig_env;
#[cfg(target_os = "linux")]
mod fonts;
#[cfg(target_os = "windows")]
mod windows_autostart;
#[cfg(target_os = "windows")]
mod windows_tray;
#[allow(clippy::module_inception)]
mod shell;
mod tests;

pub use shell::*;
