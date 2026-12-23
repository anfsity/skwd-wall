use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use log::{info, warn};
use serde_json::Value;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CONTROL_TIMEOUT: Duration = Duration::from_secs(5);
const COLD_START_WAIT: Duration = Duration::from_millis(1800);

pub(in crate::infrastructure::windows) struct WeController {
    exe: Option<PathBuf>,
    active: bool,
    active_monitors: Vec<usize>,
    muted: bool,
    paused: bool,
}

impl WeController {
    pub(in crate::infrastructure::windows) fn new(exe: Option<PathBuf>) -> Self {
        Self { exe, active: false, active_monitors: Vec::new(), muted: true, paused: false }
    }

    pub(in crate::infrastructure::windows) fn set_exe(&mut self, exe: Option<PathBuf>) {
        self.exe = exe;
    }

    pub(in crate::infrastructure::windows) fn is_available(&self) -> bool {
        self.exe.as_ref().is_some_and(|p| p.is_file())
    }

    pub(in crate::infrastructure::windows) fn is_active(&self) -> bool {
        self.active && is_we_running()
    }

    pub(in crate::infrastructure::windows) fn is_muted(&self) -> bool {
        self.muted
    }

    pub(in crate::infrastructure::windows) fn is_paused(&self) -> bool {
        self.paused
    }

    pub(in crate::infrastructure::windows) fn open_wallpaper(
        &mut self,
        project_json: &Path,
        monitor_count: usize,
        explicit_monitor: Option<usize>,
    ) -> Result<(), String> {
        let exe = self
            .exe
            .as_ref()
            .filter(|p| p.is_file())
            .cloned()
            .ok_or_else(|| {
                String::from(
                    "Wallpaper Engine (wallpaper64.exe) not found; install Wallpaper Engine or set `windows.wallpaperEngineExe` in config.json",
                )
            })?;
        if !project_json.is_file() {
            return Err(format!(
                "Wallpaper Engine project.json not found: {}",
                project_json.display()
            ));
        }

        let file_arg = super::discovery::normalize_win_path(project_json)
            .to_string_lossy()
            .into_owned();
        let targets: Vec<usize> = match explicit_monitor {
            Some(idx) => vec![idx],
            None => (0..monitor_count.max(1)).collect(),
        };

        let was_running = is_we_running();
        let mut iter = targets.iter().copied();
        if !was_running
            && let Some(first_monitor) = iter.next()
        {
            // Cold launch: spawning wallpaper64.exe -control openWallpaper becomes the
            // long-running Wallpaper Engine daemon, so launch detached and let IPC initialize.
            let mon_str = first_monitor.to_string();
            spawn_detached(
                &exe,
                &["-control", "openWallpaper", "-file", &file_arg, "-monitor", &mon_str],
            )?;
            wait_for_we_startup(COLD_START_WAIT);
            for monitor in iter {
                let mon_str = monitor.to_string();
                run_control(
                    &exe,
                    &["-control", "openWallpaper", "-file", &file_arg, "-monitor", &mon_str],
                )?;
            }
        } else {
            for monitor in iter {
                let mon_str = monitor.to_string();
                run_control(
                    &exe,
                    &["-control", "openWallpaper", "-file", &file_arg, "-monitor", &mon_str],
                )?;
            }
        }

        self.active = true;
        self.active_monitors = targets;
        self.paused = false;
        info!("wallpaper engine applied: {file_arg}");
        Ok(())
    }

    pub(in crate::infrastructure::windows) fn close_wallpaper(&mut self) {
        self.active = false;
        self.active_monitors.clear();
        self.paused = false;
        let Some(exe) = self.exe.as_ref().filter(|p| p.is_file()) else {
            return;
        };
        if !is_we_running() {
            return;
        }
        if let Err(err) = run_control(exe, &["-control", "closeWallpaper"]) {
            warn!("wallpaper engine closeWallpaper failed: {err}");
        } else {
            info!("wallpaper engine closed active wallpaper");
        }
    }

    pub(in crate::infrastructure::windows) fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        let Some(exe) = self.exe.as_ref().filter(|p| p.is_file()) else {
            return;
        };
        if !is_we_running() {
            return;
        }
        let cmd = if muted { "mute" } else { "unmute" };
        if let Err(err) = run_control(exe, &["-control", cmd]) {
            warn!("wallpaper engine {cmd} failed: {err}");
        }
    }

    pub(in crate::infrastructure::windows) fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        let Some(exe) = self.exe.as_ref().filter(|p| p.is_file()) else {
            return;
        };
        if !is_we_running() {
            return;
        }
        let cmd = if paused { "pause" } else { "play" };
        if let Err(err) = run_control(exe, &["-control", cmd]) {
            warn!("wallpaper engine {cmd} failed: {err}");
        }
    }

    pub(in crate::infrastructure::windows) fn apply_properties(
        &self,
        payload: &Value,
    ) -> Result<(), String> {
        let Some(exe) = self.exe.as_ref().filter(|p| p.is_file()) else {
            return Ok(());
        };
        if !is_we_running() {
            return Ok(());
        }
        let encoded = format_apply_properties_arg(payload)?;
        if self.active_monitors.is_empty() {
            return run_control(exe, &["-control", "applyProperties", "-properties", &encoded]);
        }
        for &monitor in &self.active_monitors {
            let mon_str = monitor.to_string();
            run_control(
                exe,
                &[
                    "-control",
                    "applyProperties",
                    "-monitor",
                    &mon_str,
                    "-properties",
                    &encoded,
                ],
            )?;
        }
        Ok(())
    }
}

pub(super) fn format_apply_properties_arg(payload: &Value) -> Result<String, String> {
    let json_text = serde_json::to_string(payload)
        .map_err(|err| format!("serialize WE properties payload: {err}"))?;
    Ok(format!("RAW~({json_text})~END"))
}

pub(super) fn is_we_running() -> bool {
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return false;
    };
    if snapshot.is_invalid() {
        return false;
    }
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut found = false;
    if unsafe { Process32FirstW(snapshot, &raw mut entry) }.is_ok() {
        loop {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            if name.eq_ignore_ascii_case("wallpaper64.exe")
                || name.eq_ignore_ascii_case("wallpaper32.exe")
            {
                found = true;
                break;
            }
            if unsafe { Process32NextW(snapshot, &raw mut entry) }.is_err() {
                break;
            }
        }
    }
    unsafe {
        let _ = CloseHandle(snapshot);
    }
    found
}

fn wait_for_we_startup(timeout: Duration) {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if is_we_running() {
            // Give Wallpaper Engine's IPC window a short window to finish binding.
            std::thread::sleep(Duration::from_millis(1100));
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn spawn_detached(exe: &Path, args: &[&str]) -> Result<(), String> {
    Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(|_| ())
        .map_err(|err| format!("spawn {} failed: {err}", exe.display()))
}

fn run_control(exe: &Path, args: &[&str]) -> Result<(), String> {
    let mut child = Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|err| format!("spawn {} failed: {err}", exe.display()))?;

    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    Ok(())
                } else {
                    Err(format!(
                        "Wallpaper Engine CLI {:?} exited with {status}",
                        args.get(1).copied().unwrap_or("")
                    ))
                };
            }
            Ok(None) => {
                if start.elapsed() >= CONTROL_TIMEOUT {
                    warn!(
                        "Wallpaper Engine CLI {:?} stayed resident past {}ms; continuing",
                        args.get(1).copied().unwrap_or(""),
                        CONTROL_TIMEOUT.as_millis()
                    );
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(err) => return Err(format!("wait for Wallpaper Engine CLI failed: {err}")),
        }
    }
}

#[cfg(test)]
#[path = "controller_tests.rs"]
mod tests;
