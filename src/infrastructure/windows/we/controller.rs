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
use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
use windows::core::{PCWSTR, w};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CONTROL_TIMEOUT: Duration = Duration::from_secs(5);
const COLD_START_TIMEOUT: Duration = Duration::from_secs(12);
const COLD_START_SETTLE: Duration = Duration::from_millis(1200);
const TRAY_WAIT_GRACE: Duration = Duration::from_millis(1500);
const PROCESS_EXIT_GRACE: Duration = Duration::from_millis(1500);
const POLL_INTERVAL: Duration = Duration::from_millis(100);
const CONTROL_PACING: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct WeReadiness {
    pub process_running: bool,
    pub event_window: bool,
    pub tray_window: bool,
    pub dx_init_window: bool,
}

impl WeReadiness {
    pub(super) fn ipc_ready(self) -> bool {
        self.event_window && !self.dx_init_window
    }
}

pub(in crate::infrastructure::windows) struct WeController {
    exe: Option<PathBuf>,
    active: bool,
    active_monitors: Vec<usize>,
    muted: bool,
    paused: bool,
    last_control_at: Option<Instant>,
}

impl WeController {
    pub(in crate::infrastructure::windows) fn new(exe: Option<PathBuf>) -> Self {
        Self {
            exe,
            active: false,
            active_monitors: Vec::new(),
            muted: true,
            paused: false,
            last_control_at: None,
        }
    }

    pub(in crate::infrastructure::windows) fn set_exe(&mut self, exe: Option<PathBuf>) {
        self.exe = exe;
    }

    pub(in crate::infrastructure::windows) fn is_available(&self) -> bool {
        self.exe.as_ref().is_some_and(|p| p.is_file())
    }

    pub(in crate::infrastructure::windows) fn is_active(&self) -> bool {
        self.active && probe_we_readiness().ipc_ready()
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

        ensure_we_ipc_ready(&exe)?;

        for monitor in &targets {
            let mon_str = monitor.to_string();
            self.run_paced_control(
                &exe,
                &["-control", "openWallpaper", "-file", &file_arg, "-monitor", &mon_str],
            )?;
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
        let Some(exe) = self.exe.as_ref().filter(|p| p.is_file()).cloned() else {
            return;
        };
        if !probe_we_readiness().ipc_ready() {
            return;
        }
        if let Err(err) = self.run_paced_control(&exe, &["-control", "closeWallpaper"]) {
            warn!("wallpaper engine closeWallpaper failed: {err}");
        } else {
            info!("wallpaper engine closed active wallpaper");
        }
    }

    pub(in crate::infrastructure::windows) fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        let Some(exe) = self.exe.as_ref().filter(|p| p.is_file()).cloned() else {
            return;
        };
        if !probe_we_readiness().ipc_ready() {
            return;
        }
        let cmd = if muted { "mute" } else { "unmute" };
        if let Err(err) = self.run_paced_control(&exe, &["-control", cmd]) {
            warn!("wallpaper engine {cmd} failed: {err}");
        }
    }

    pub(in crate::infrastructure::windows) fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        let Some(exe) = self.exe.as_ref().filter(|p| p.is_file()).cloned() else {
            return;
        };
        if !probe_we_readiness().ipc_ready() {
            return;
        }
        let cmd = if paused { "pause" } else { "play" };
        if let Err(err) = self.run_paced_control(&exe, &["-control", cmd]) {
            warn!("wallpaper engine {cmd} failed: {err}");
        }
    }

    pub(in crate::infrastructure::windows) fn apply_properties(
        &mut self,
        payload: &Value,
    ) -> Result<(), String> {
        let Some(exe) = self.exe.as_ref().filter(|p| p.is_file()).cloned() else {
            return Ok(());
        };
        if !probe_we_readiness().ipc_ready() {
            return Ok(());
        }
        let encoded = format_apply_properties_arg(payload)?;
        let monitors = self.active_monitors.clone();
        if monitors.is_empty() {
            return self.run_paced_control(
                &exe,
                &["-control", "applyProperties", "-properties", &encoded],
            );
        }
        for monitor in monitors {
            let mon_str = monitor.to_string();
            self.run_paced_control(
                &exe,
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

    fn run_paced_control(&mut self, exe: &Path, args: &[&str]) -> Result<(), String> {
        if let Some(remaining) =
            self.last_control_at.and_then(|last| CONTROL_PACING.checked_sub(last.elapsed()))
            && !remaining.is_zero()
        {
            std::thread::sleep(remaining);
        }
        let result = run_control(exe, args);
        self.last_control_at = Some(Instant::now());
        result
    }
}

pub(super) fn format_apply_properties_arg(payload: &Value) -> Result<String, String> {
    let json_text = serde_json::to_string(payload)
        .map_err(|err| format!("serialize WE properties payload: {err}"))?;
    Ok(format!("RAW~({json_text})~END"))
}

fn ensure_we_ipc_ready(exe: &Path) -> Result<(), String> {
    let initial = probe_we_readiness();
    if initial.ipc_ready() {
        return Ok(());
    }

    let launched_here = if initial.process_running {
        info!("wallpaper engine process already running; waiting for WPEEventWindow");
        false
    } else {
        // Wallpaper Engine's `-control` commands require an already-running background
        // daemon (`WPEEventWindow`), so launch it silently first without `-control`.
        info!("wallpaper engine not running; launching {} -silent", exe.display());
        spawn_detached(exe, &["-silent"])?;
        true
    };

    wait_for_we_ready(
        launched_here,
        COLD_START_TIMEOUT,
        COLD_START_SETTLE,
        TRAY_WAIT_GRACE,
        PROCESS_EXIT_GRACE,
        POLL_INTERVAL,
        probe_we_readiness,
        std::thread::sleep,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn wait_for_we_ready(
    launched_here: bool,
    timeout: Duration,
    settle: Duration,
    tray_grace: Duration,
    process_exit_grace: Duration,
    poll_interval: Duration,
    mut probe: impl FnMut() -> WeReadiness,
    mut sleep: impl FnMut(Duration),
) -> Result<(), String> {
    let mut elapsed = Duration::ZERO;
    let mut event_seen_at: Option<Duration> = None;
    let mut ready_since: Option<Duration> = None;

    loop {
        let state = probe();
        if state.ipc_ready() {
            let seen_at = *event_seen_at.get_or_insert(elapsed);
            if state.tray_window || elapsed.saturating_sub(seen_at) >= tray_grace {
                let since = *ready_since.get_or_insert(elapsed);
                if elapsed.saturating_sub(since) >= settle {
                    return Ok(());
                }
            }
        } else {
            ready_since = None;
            if launched_here
                && !state.process_running
                && !state.event_window
                && elapsed >= process_exit_grace
            {
                return Err(String::from(
                    "Wallpaper Engine exited before its control window became ready",
                ));
            }
        }

        if elapsed >= timeout {
            return if state.ipc_ready() {
                Ok(())
            } else {
                Err(String::from(
                    "Wallpaper Engine did not finish initializing its control window in time",
                ))
            };
        }

        let step = poll_interval.min(timeout.saturating_sub(elapsed));
        sleep(step);
        elapsed += step;
    }
}

fn probe_we_readiness() -> WeReadiness {
    WeReadiness {
        process_running: is_we_process_running(),
        event_window: has_window_class(w!("WPEEventWindow")),
        tray_window: has_window_class(w!("WPETrayWindow")),
        dx_init_window: has_window_class(w!("WPEDesktopDXInitWindow")),
    }
}

fn has_window_class(class_name: PCWSTR) -> bool {
    unsafe { FindWindowW(class_name, PCWSTR::null()) }.is_ok_and(|hwnd| !hwnd.is_invalid())
}

fn is_we_process_running() -> bool {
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

fn build_we_command(exe: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    cmd
}

fn spawn_detached(exe: &Path, args: &[&str]) -> Result<(), String> {
    build_we_command(exe, args)
        .spawn()
        .map(|_| ())
        .map_err(|err| format!("spawn {} failed: {err}", exe.display()))
}

fn run_control(exe: &Path, args: &[&str]) -> Result<(), String> {
    let mut child = build_we_command(exe, args)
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
