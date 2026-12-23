use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use futures_channel::mpsc::UnboundedSender;
use log::{info, warn};
use serde_json::json;
use windows::Win32::Foundation::{BOOL, HMODULE, RECT, S_OK};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_FLAG, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
    ID3D11RenderTargetView, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_MWA_NO_ALT_ENTER, DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
    IDXGIDevice, IDXGIFactory2, IDXGISwapChain1,
};
use windows::Win32::Media::MediaFoundation::{
    CLSID_MFMediaEngineClassFactory, IMFAttributes, IMFDXGIDeviceManager, IMFMediaEngine,
    IMFMediaEngineClassFactory, IMFMediaEngineNotify, IMFMediaEngineNotify_Impl,
    MF_MEDIA_ENGINE_CALLBACK, MF_MEDIA_ENGINE_DXGI_MANAGER, MF_MEDIA_ENGINE_EVENT_CANPLAY,
    MF_MEDIA_ENGINE_EVENT_ENDED, MF_MEDIA_ENGINE_EVENT_ERROR,
    MF_MEDIA_ENGINE_EVENT_FIRSTFRAMEREADY, MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA,
    MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, MF_VERSION, MFCreateAttributes,
    MFCreateDXGIDeviceManager, MFSTARTUP_FULL, MFShutdown, MFStartup, MFVideoNormalizedRect,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::core::{BSTR, IUnknown, Interface, implement};

use crate::infrastructure::ipc::IpcMsg;
use crate::infrastructure::runtime::Wake;

use super::geometry::{compute_placements, parse_clear_color};
use super::workerw::{DesktopHostWindow, WindowOcclusion, detect_foreground_occlusion};

const IDLE_POLL_MS: u64 = 100;
const ACTIVE_FRAME_WAIT_MS: u64 = 8;
const HOUSEKEEPING_INTERVAL: Duration = Duration::from_millis(250);
const PLAY_ACK_TIMEOUT: Duration = Duration::from_millis(1200);

static GLOBAL_VIDEO_TX: OnceLock<Mutex<Option<Sender<PlayerCommand>>>> = OnceLock::new();

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::infrastructure::windows) struct PlaybackPolicy {
    pub pause_fullscreen: bool,
    pub pause_maximized: bool,
    pub resume_delay_ms: u64,
}

impl PlaybackPolicy {
    pub(in crate::infrastructure::windows) fn from_config(config: &serde_json::Value) -> Self {
        let pause_fullscreen =
            skwd_config::bool_at(config, skwd_config::keys::playback::FULLSCREEN, false);
        let pause_maximized =
            skwd_config::bool_at(config, skwd_config::keys::playback::MAXIMIZED, false);
        let resume_delay_s =
            skwd_config::num_at(config, skwd_config::keys::playback::RESUME_DELAY, 1.0)
                .clamp(0.0, 30.0);
        Self {
            pause_fullscreen,
            pause_maximized,
            resume_delay_ms: (resume_delay_s * 1000.0).round() as u64,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(in crate::infrastructure::windows) struct VideoStateSnapshot {
    pub active: bool,
    pub path: String,
    pub mute: bool,
    pub volume: u32,
    pub manual_paused: bool,
    pub auto_paused: bool,
    pub maximized_paused: bool,
    pub resume_pending: bool,
}

impl VideoStateSnapshot {
    pub(in crate::infrastructure::windows) fn is_paused(&self) -> bool {
        self.manual_paused || self.auto_paused
    }
}

enum PlayerCommand {
    Play {
        path: PathBuf,
        fill: String,
        fill_modes: HashMap<String, String>,
        fill_color: [f32; 4],
        mute: bool,
        volume: u32,
        policy: PlaybackPolicy,
        ack: Sender<Result<(), String>>,
    },
    Stop {
        ack: Option<Sender<()>>,
    },
    SetAudio {
        mute: Option<bool>,
        volume: Option<u32>,
    },
    SetFill {
        fill: String,
        fill_modes: HashMap<String, String>,
        fill_color: [f32; 4],
    },
    SetManualPaused(bool),
    UpdatePolicy(PlaybackPolicy),
    Shutdown(Sender<()>),
}

#[derive(Clone)]
pub(in crate::infrastructure::windows) struct VideoPlayer {
    tx: Sender<PlayerCommand>,
    state: Arc<Mutex<VideoStateSnapshot>>,
}

impl VideoPlayer {
    pub(in crate::infrastructure::windows) fn start(wake_tx: UnboundedSender<Wake>) -> Self {
        let (tx, rx) = mpsc::channel::<PlayerCommand>();
        let state = Arc::new(Mutex::new(VideoStateSnapshot {
            mute: true,
            volume: 100,
            ..VideoStateSnapshot::default()
        }));

        let global = GLOBAL_VIDEO_TX.get_or_init(|| Mutex::new(None));
        *global.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(tx.clone());

        let thread_state = Arc::clone(&state);
        std::thread::Builder::new()
            .name("win-video".into())
            .spawn(move || video_thread_main(&rx, &thread_state, &wake_tx))
            .expect("spawn windows video wallpaper thread");

        Self { tx, state }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::infrastructure::windows) fn play(
        &self,
        path: PathBuf,
        fill: String,
        fill_modes: HashMap<String, String>,
        fill_color_hex: &str,
        mute: bool,
        volume: u32,
        policy: PlaybackPolicy,
    ) -> Result<(), String> {
        let (ack_tx, ack_rx) = mpsc::channel();
        self.tx
            .send(PlayerCommand::Play {
                path,
                fill,
                fill_modes,
                fill_color: parse_clear_color(fill_color_hex),
                mute,
                volume: volume.min(100),
                policy,
                ack: ack_tx,
            })
            .map_err(|_| String::from("windows video player thread is not running"))?;
        ack_rx
            .recv_timeout(Duration::from_secs(4))
            .unwrap_or(Ok(()))
    }

    pub(in crate::infrastructure::windows) fn set_fill(
        &self,
        fill: String,
        fill_modes: HashMap<String, String>,
        fill_color_hex: &str,
    ) {
        let _ = self.tx.send(PlayerCommand::SetFill {
            fill,
            fill_modes,
            fill_color: parse_clear_color(fill_color_hex),
        });
    }

    pub(in crate::infrastructure::windows) fn stop(&self) {
        let (ack_tx, ack_rx) = mpsc::channel();
        if self.tx.send(PlayerCommand::Stop { ack: Some(ack_tx) }).is_ok() {
            let _ = ack_rx.recv_timeout(Duration::from_secs(2));
        }
    }

    pub(in crate::infrastructure::windows) fn set_audio(
        &self,
        mute: Option<bool>,
        volume: Option<u32>,
    ) {
        let _ = self.tx.send(PlayerCommand::SetAudio {
            mute,
            volume: volume.map(|v| v.min(100)),
        });
    }

    pub(in crate::infrastructure::windows) fn set_manual_paused(&self, paused: bool) {
        let _ = self.tx.send(PlayerCommand::SetManualPaused(paused));
    }

    pub(in crate::infrastructure::windows) fn update_policy(&self, policy: PlaybackPolicy) {
        let _ = self.tx.send(PlayerCommand::UpdatePolicy(policy));
    }

    pub(in crate::infrastructure::windows) fn snapshot(&self) -> VideoStateSnapshot {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }
}

pub fn shutdown_global_video_player() {
    let Some(slot) = GLOBAL_VIDEO_TX.get() else {
        return;
    };
    let tx = slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
    let Some(tx) = tx else {
        return;
    };
    let (ack_tx, ack_rx) = mpsc::channel();
    if tx.send(PlayerCommand::Shutdown(ack_tx)).is_ok() {
        let _ = ack_rx.recv_timeout(Duration::from_millis(1500));
    }
}

#[implement(IMFMediaEngineNotify)]
struct MediaEngineCallback {
    events: Sender<(u32, usize, u32)>,
}

impl IMFMediaEngineNotify_Impl for MediaEngineCallback_Impl {
    fn EventNotify(&self, event: u32, param1: usize, param2: u32) -> windows::core::Result<()> {
        let _ = self.events.send((event, param1, param2));
        Ok(())
    }
}

struct ActiveSession {
    host: DesktopHostWindow,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    swap_chain: IDXGISwapChain1,
    rtv: Option<ID3D11RenderTargetView>,
    _dxgi_manager: IMFDXGIDeviceManager,
    engine: IMFMediaEngine,
    mf_events: Receiver<(u32, usize, u32)>,
    path: PathBuf,
    fill: String,
    fill_modes: HashMap<String, String>,
    fill_color: [f32; 4],
    mute: bool,
    volume: u32,
    video_w: u32,
    video_h: u32,
    has_first_frame: bool,
    force_redraw: bool,
    manual_paused: bool,
    auto_paused: bool,
    maximized_paused: bool,
    resume_pending: bool,
    unoccluded_since: Option<Instant>,
    policy: PlaybackPolicy,
    pending_ack: Option<(Sender<Result<(), String>>, Instant)>,
}

impl ActiveSession {
    fn create(
        path: &Path,
        fill: String,
        fill_modes: HashMap<String, String>,
        fill_color: [f32; 4],
        mute: bool,
        volume: u32,
        policy: PlaybackPolicy,
    ) -> Result<Self, String> {
        let host = DesktopHostWindow::create()?;
        let (device, context) = create_d3d11_device()?;
        let (swap_chain, rtv) = create_swap_chain(
            &device,
            host.hwnd,
            host.bounds.width as u32,
            host.bounds.height as u32,
        )?;
        let dxgi_manager = create_dxgi_device_manager(&device)?;
        let (engine, mf_events) = create_media_engine(&dxgi_manager)?;

        let mut session = Self {
            host,
            device,
            context,
            swap_chain,
            rtv: Some(rtv),
            _dxgi_manager: dxgi_manager,
            engine,
            mf_events,
            path: PathBuf::new(),
            fill,
            fill_modes,
            fill_color,
            mute,
            volume,
            video_w: 0,
            video_h: 0,
            has_first_frame: false,
            force_redraw: true,
            manual_paused: false,
            auto_paused: false,
            maximized_paused: false,
            resume_pending: false,
            unoccluded_since: None,
            policy,
            pending_ack: None,
        };
        session.load_source(path)?;
        Ok(session)
    }

    fn load_source(&mut self, path: &Path) -> Result<(), String> {
        let cleaned = clean_windows_path(path);
        if !cleaned.is_file() {
            return Err(format!("video file not found: {}", cleaned.display()));
        }
        self.path.clone_from(&cleaned);
        self.video_w = 0;
        self.video_h = 0;
        self.has_first_frame = false;
        self.force_redraw = true;
        self.manual_paused = false;
        self.auto_paused = false;
        self.maximized_paused = false;
        self.resume_pending = false;
        self.unoccluded_since = None;

        // Drain stale MF events from any previous video.
        while self.mf_events.try_recv().is_ok() {}

        let url = BSTR::from(cleaned.to_string_lossy().as_ref());
        unsafe {
            let _ = self.engine.SetLoop(true);
            let _ = self.engine.SetMuted(self.mute);
            let _ = self.engine.SetVolume(f64::from(self.volume) / 100.0);
            self.engine
                .SetSource(&url)
                .map_err(|err| format!("IMFMediaEngine::SetSource failed: {err}"))?;
            self.engine
                .Play()
                .map_err(|err| format!("IMFMediaEngine::Play failed: {err}"))?;
        }
        Ok(())
    }

    fn apply_audio(&mut self, mute: Option<bool>, volume: Option<u32>) {
        if let Some(m) = mute {
            self.mute = m;
        }
        if let Some(v) = volume {
            self.volume = v.min(100);
        }
        unsafe {
            let _ = self.engine.SetMuted(self.mute);
            let _ = self.engine.SetVolume(f64::from(self.volume) / 100.0);
        }
    }

    fn sync_engine_pause_state(&self) {
        let paused = self.manual_paused || self.auto_paused;
        unsafe {
            if paused {
                let _ = self.engine.Pause();
            } else {
                let _ = self.engine.Play();
            }
        }
    }

    fn is_paused(&self) -> bool {
        self.manual_paused || self.auto_paused
    }

    fn resize_swap_chain(&mut self) -> Result<(), String> {
        self.rtv = None;
        unsafe {
            self.context.OMSetRenderTargets(None, None);
            self.context.Flush();
            self.swap_chain
                .ResizeBuffers(
                    2,
                    self.host.bounds.width.max(1) as u32,
                    self.host.bounds.height.max(1) as u32,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )
                .map_err(|err| format!("IDXGISwapChain::ResizeBuffers failed: {err}"))?;
            let back_buffer: ID3D11Texture2D = self
                .swap_chain
                .GetBuffer(0)
                .map_err(|err| format!("GetBuffer after resize: {err}"))?;
            let mut rtv = None;
            self.device
                .CreateRenderTargetView(&back_buffer, None, Some(&raw mut rtv))
                .map_err(|err| format!("CreateRenderTargetView after resize: {err}"))?;
            self.rtv = rtv;
        }
        self.force_redraw = true;
        Ok(())
    }

    fn tick_and_render(&mut self) -> Result<bool, String> {
        let mut pts = 0i64;
        let hr = unsafe {
            (Interface::vtable(&self.engine).OnVideoStreamTick)(
                Interface::as_raw(&self.engine),
                &raw mut pts,
            )
        };
        let has_new_frame = hr == S_OK;
        if has_new_frame {
            self.has_first_frame = true;
        }
        if !(has_new_frame || self.force_redraw && self.has_first_frame) {
            return Ok(false);
        }

        if self.video_w == 0 || self.video_h == 0 {
            let (mut w, mut h) = (0u32, 0u32);
            if unsafe { self.engine.GetNativeVideoSize(Some(&raw mut w), Some(&raw mut h)) }.is_ok()
                && w > 0
                && h > 0
            {
                self.video_w = w;
                self.video_h = h;
            }
        }

        let Some(rtv) = self.rtv.as_ref() else {
            return Ok(false);
        };
        let back_buffer: ID3D11Texture2D = unsafe { self.swap_chain.GetBuffer(0) }
            .map_err(|err| format!("swap_chain.GetBuffer(0): {err}"))?;
        let back_unk: IUnknown =
            back_buffer.cast().map_err(|err| format!("cast backbuffer to IUnknown: {err}"))?;

        let placements = compute_placements(
            self.video_w,
            self.video_h,
            &self.fill,
            &self.fill_modes,
            (self.host.bounds.width, self.host.bounds.height),
            &self.host.bounds.monitors,
        );

        unsafe {
            self.context.ClearRenderTargetView(rtv, &self.fill_color);
            for placement in placements {
                let src = MFVideoNormalizedRect {
                    left: placement.src[0],
                    top: placement.src[1],
                    right: placement.src[2],
                    bottom: placement.src[3],
                };
                let dst = RECT {
                    left: placement.dst[0],
                    top: placement.dst[1],
                    right: placement.dst[2],
                    bottom: placement.dst[3],
                };
                if let Err(err) = self.engine.TransferVideoFrame(
                    &back_unk,
                    Some(&raw const src),
                    &raw const dst,
                    None,
                )
                {
                    // TransferVideoFrame can transiently fail while media is seeking/initializing.
                    if has_new_frame {
                        warn!("TransferVideoFrame transient error: {err}");
                    }
                    return Ok(false);
                }
            }
            let present_hr = self.swap_chain.Present(1, DXGI_PRESENT(0));
            if present_hr.is_err() {
                warn!("DXGI Present failed: {present_hr:?}");
            }
        }
        self.force_redraw = false;
        Ok(true)
    }

    fn snapshot(&self) -> VideoStateSnapshot {
        VideoStateSnapshot {
            active: true,
            path: self.path.to_string_lossy().into_owned(),
            mute: self.mute,
            volume: self.volume,
            manual_paused: self.manual_paused,
            auto_paused: self.auto_paused,
            maximized_paused: self.maximized_paused,
            resume_pending: self.resume_pending,
        }
    }
}

impl Drop for ActiveSession {
    fn drop(&mut self) {
        if let Some((ack, _)) = self.pending_ack.take() {
            let _ = ack.send(Ok(()));
        }
        unsafe {
            let _ = self.engine.Pause();
            let _ = self.engine.Shutdown();
        }
        self.rtv = None;
    }
}

fn video_thread_main(
    rx: &Receiver<PlayerCommand>,
    state: &Arc<Mutex<VideoStateSnapshot>>,
    wake_tx: &UnboundedSender<Wake>,
) {
    let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let mf_ok = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.is_ok();
    if !mf_ok {
        warn!("MFStartup failed on windows video thread");
    }

    let mut session: Option<ActiveSession> = None;
    let mut last_housekeeping = Instant::now();

    loop {
        // When idle (no video playing), block completely so CPU/GPU usage is 0%.
        let next_cmd = match session.as_ref() {
            None => match rx.recv() {
                Ok(cmd) => Some(cmd),
                Err(_) => break,
            },
            Some(active) => {
                let wait = if active.is_paused() {
                    Duration::from_millis(IDLE_POLL_MS)
                } else {
                    Duration::from_millis(ACTIVE_FRAME_WAIT_MS)
                };
                match rx.recv_timeout(wait) {
                    Ok(cmd) => Some(cmd),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        };

        if let Some(cmd) = next_cmd
            && handle_command(cmd, &mut session, state, wake_tx)
        {
            break;
        }
        // Drain any burst of queued commands immediately.
        let mut should_exit = false;
        while let Ok(cmd) = rx.try_recv() {
            if handle_command(cmd, &mut session, state, wake_tx) {
                should_exit = true;
                break;
            }
        }
        if should_exit {
            break;
        }

        let Some(active) = session.as_mut() else {
            continue;
        };

        active.host.pump_messages();

        // Process Media Foundation engine events.
        let mut fatal_error: Option<String> = None;
        while let Ok((event, param1, param2)) = active.mf_events.try_recv() {
            if event == MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA.0 as u32
                || event == MF_MEDIA_ENGINE_EVENT_CANPLAY.0 as u32
            {
                let (mut w, mut h) = (0u32, 0u32);
                if unsafe { active.engine.GetNativeVideoSize(Some(&raw mut w), Some(&raw mut h)) }
                    .is_ok()
                    && w > 0
                    && h > 0
                {
                    active.video_w = w;
                    active.video_h = h;
                }
                if !active.is_paused() {
                    unsafe {
                        let _ = active.engine.Play();
                    }
                }
                if let Some((ack, _)) = active.pending_ack.take() {
                    let _ = ack.send(Ok(()));
                }
            } else if event == MF_MEDIA_ENGINE_EVENT_FIRSTFRAMEREADY.0 as u32 {
                active.has_first_frame = true;
                active.force_redraw = true;
                if let Some((ack, _)) = active.pending_ack.take() {
                    let _ = ack.send(Ok(()));
                }
            } else if event == MF_MEDIA_ENGINE_EVENT_ENDED.0 as u32 {
                unsafe {
                    let _ = active.engine.SetCurrentTime(0.0);
                    if !active.is_paused() {
                        let _ = active.engine.Play();
                    }
                }
            } else if event == MF_MEDIA_ENGINE_EVENT_ERROR.0 as u32 {
                let msg = format!(
                    "Windows Media Foundation cannot decode {} (err={param1}, hr=0x{param2:08x})",
                    active.path.display()
                );
                warn!("{msg}");
                fatal_error = Some(msg);
                break;
            }
        }

        if let Some(err) = fatal_error {
            if let Some((ack, _)) = active.pending_ack.take() {
                let _ = ack.send(Err(err));
            }
            session = None;
            clear_snapshot(state);
            emit_playback_event(wake_tx, state);
            continue;
        }

        if let Some((_, started)) = active.pending_ack.as_ref()
            && started.elapsed() >= PLAY_ACK_TIMEOUT
            && let Some((ack, _)) = active.pending_ack.take()
        {
            let _ = ack.send(Ok(()));
        }

        if last_housekeeping.elapsed() >= HOUSEKEEPING_INTERVAL {
            last_housekeeping = Instant::now();
            if !active.host.is_alive() {
                info!("windows video host parent lost (explorer restart?), recreating host");
                let path = active.path.clone();
                let fill = active.fill.clone();
                let fill_modes = active.fill_modes.clone();
                let fill_color = active.fill_color;
                let mute = active.mute;
                let volume = active.volume;
                let policy = active.policy;
                let manual_paused = active.manual_paused;
                session = None;
                match ActiveSession::create(
                    &path,
                    fill,
                    fill_modes,
                    fill_color,
                    mute,
                    volume,
                    policy,
                ) {
                    Ok(mut rebuilt) => {
                        rebuilt.manual_paused = manual_paused;
                        rebuilt.sync_engine_pause_state();
                        update_snapshot(state, &rebuilt);
                        session = Some(rebuilt);
                    }
                    Err(err) => {
                        warn!("failed to recreate windows video host: {err}");
                        clear_snapshot(state);
                    }
                }
                continue;
            }
            if active.host.sync_bounds()
                && let Err(err) = active.resize_swap_chain()
            {
                warn!("windows video swapchain resize failed: {err}");
            }
            if update_auto_pause(active) {
                update_snapshot(state, active);
                emit_playback_event(wake_tx, state);
            }
        }

        if let Err(err) = active.tick_and_render() {
            warn!("windows video render tick error: {err}");
        }
    }

    drop(session);
    clear_snapshot(state);
    if mf_ok {
        unsafe {
            let _ = MFShutdown();
        }
    }
    if com_ok {
        unsafe {
            CoUninitialize();
        }
    }
}

/// Returns `true` if the video thread should exit.
fn handle_command(
    cmd: PlayerCommand,
    session: &mut Option<ActiveSession>,
    state: &Arc<Mutex<VideoStateSnapshot>>,
    wake_tx: &UnboundedSender<Wake>,
) -> bool {
    match cmd {
        PlayerCommand::Play { path, fill, fill_modes, fill_color, mute, volume, policy, ack } => {
            let cleaned = clean_windows_path(&path);
            if let Some(active) = session.as_mut()
                && active.host.is_alive()
                && active.path.to_string_lossy().eq_ignore_ascii_case(&cleaned.to_string_lossy())
            {
                // Same video already active: update fill/color/audio in place without restarting!
                active.fill = fill;
                active.fill_modes = fill_modes;
                active.fill_color = fill_color;
                active.policy = policy;
                active.apply_audio(Some(mute), Some(volume));
                active.force_redraw = true;
                update_snapshot(state, active);
                emit_playback_event(wake_tx, state);
                let _ = ack.send(Ok(()));
                return false;
            }

            let result = if let Some(active) = session.as_mut()
                && active.host.is_alive()
            {
                active.fill = fill;
                active.fill_modes = fill_modes;
                active.fill_color = fill_color;
                active.policy = policy;
                active.apply_audio(Some(mute), Some(volume));
                active.load_source(&path)
            } else {
                *session = None;
                match ActiveSession::create(
                    &path,
                    fill,
                    fill_modes,
                    fill_color,
                    mute,
                    volume,
                    policy,
                ) {
                    Ok(created) => {
                        *session = Some(created);
                        Ok(())
                    }
                    Err(err) => Err(err),
                }
            };

            match result {
                Ok(()) => {
                    if let Some(active) = session.as_mut() {
                        active.pending_ack = Some((ack, Instant::now()));
                        update_snapshot(state, active);
                        emit_playback_event(wake_tx, state);
                    }
                }
                Err(err) => {
                    *session = None;
                    clear_snapshot(state);
                    emit_playback_event(wake_tx, state);
                    let _ = ack.send(Err(err));
                }
            }
            false
        }
        PlayerCommand::Stop { ack } => {
            if session.take().is_some() {
                info!("windows video wallpaper stopped");
            }
            clear_snapshot(state);
            emit_playback_event(wake_tx, state);
            if let Some(ack) = ack {
                let _ = ack.send(());
            }
            false
        }
        PlayerCommand::SetAudio { mute, volume } => {
            if let Some(active) = session.as_mut() {
                active.apply_audio(mute, volume);
                update_snapshot(state, active);
            } else {
                let mut guard = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(m) = mute {
                    guard.mute = m;
                }
                if let Some(v) = volume {
                    guard.volume = v.min(100);
                }
            }
            false
        }
        PlayerCommand::SetFill { fill, fill_modes, fill_color } => {
            if let Some(active) = session.as_mut() {
                active.fill = fill;
                active.fill_modes = fill_modes;
                active.fill_color = fill_color;
                active.force_redraw = true;
            }
            false
        }
        PlayerCommand::SetManualPaused(paused) => {
            if let Some(active) = session.as_mut() {
                active.manual_paused = paused;
                active.sync_engine_pause_state();
                update_snapshot(state, active);
                emit_playback_event(wake_tx, state);
            }
            false
        }
        PlayerCommand::UpdatePolicy(policy) => {
            if let Some(active) = session.as_mut() {
                active.policy = policy;
                if update_auto_pause(active) {
                    update_snapshot(state, active);
                    emit_playback_event(wake_tx, state);
                }
            }
            false
        }
        PlayerCommand::Shutdown(ack) => {
            *session = None;
            clear_snapshot(state);
            let _ = ack.send(());
            true
        }
    }
}

fn update_auto_pause(active: &mut ActiveSession) -> bool {
    let want_check = active.policy.pause_fullscreen || active.policy.pause_maximized;
    let occ =
        if want_check { detect_foreground_occlusion() } else { WindowOcclusion::default() };
    let fullscreen_hit = active.policy.pause_fullscreen && occ.fullscreen;
    let maximized_hit = active.policy.pause_maximized && occ.maximized;
    let occluded = fullscreen_hit || maximized_hit;

    let prev = (active.auto_paused, active.maximized_paused, active.resume_pending);

    if occluded {
        active.unoccluded_since = None;
        active.auto_paused = true;
        active.maximized_paused = maximized_hit && !fullscreen_hit;
        active.resume_pending = false;
    } else if active.auto_paused {
        let now = Instant::now();
        let since = *active.unoccluded_since.get_or_insert(now);
        if since.elapsed() >= Duration::from_millis(active.policy.resume_delay_ms) {
            active.auto_paused = false;
            active.maximized_paused = false;
            active.resume_pending = false;
            active.unoccluded_since = None;
        } else {
            active.resume_pending = true;
        }
    }

    let next = (active.auto_paused, active.maximized_paused, active.resume_pending);
    if prev.0 != next.0 {
        active.sync_engine_pause_state();
        info!(
            "windows video auto-pause: {} (fullscreen={fullscreen_hit}, maximized={maximized_hit})",
            if next.0 { "paused" } else { "resumed" }
        );
    }
    prev != next
}

fn update_snapshot(state: &Arc<Mutex<VideoStateSnapshot>>, active: &ActiveSession) {
    *state.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = active.snapshot();
}

fn clear_snapshot(state: &Arc<Mutex<VideoStateSnapshot>>) {
    let mut guard = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.active = false;
    guard.path.clear();
    guard.manual_paused = false;
    guard.auto_paused = false;
    guard.maximized_paused = false;
    guard.resume_pending = false;
}

fn emit_playback_event(wake_tx: &UnboundedSender<Wake>, state: &Arc<Mutex<VideoStateSnapshot>>) {
    let snap = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    let payload = playback_status_json(&snap);
    let _ = wake_tx.unbounded_send(Wake::Ipc(IpcMsg::Event {
        name: wall_proto::ev::PLAYBACK.to_string(),
        data: payload,
    }));
}

pub(in crate::infrastructure::windows) fn playback_status_json(
    snap: &VideoStateSnapshot,
) -> serde_json::Value {
    json!({
        "fullscreen_supported": true,
        "maximized_supported": true,
        "maximized_paused": snap.maximized_paused,
        "focused_supported": false,
        "focused_paused": false,
        "full_width_supported": false,
        "full_width_paused": false,
        "overview_paused": false,
        "processes": [],
        "outputs": [],
        "all_displays": true,
        "automatic_paused": snap.auto_paused,
        "resume_pending": snap.resume_pending,
        "other_audio_supported": false,
        "audio_ducked": false,
    })
}

fn create_d3d11_device() -> Result<(ID3D11Device, ID3D11DeviceContext), String> {
    let levels = [
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];
    let attempts = [
        (D3D_DRIVER_TYPE_HARDWARE, D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT),
        (D3D_DRIVER_TYPE_HARDWARE, D3D11_CREATE_DEVICE_BGRA_SUPPORT),
        (D3D_DRIVER_TYPE_WARP, D3D11_CREATE_DEVICE_BGRA_SUPPORT),
    ];

    let mut last_err = String::new();
    for (driver, flags) in attempts {
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        let res = unsafe {
            D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(flags.0),
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&raw mut device),
                None,
                Some(&raw mut context),
            )
        };
        match (res, device, context) {
            (Ok(()), Some(dev), Some(ctx)) => {
                if let Ok(mt) = dev.cast::<ID3D11Multithread>() {
                    unsafe {
                        let _ = mt.SetMultithreadProtected(true);
                    }
                }
                return Ok((dev, ctx));
            }
            (Err(err), _, _) => {
                last_err = format!("D3D11CreateDevice({driver:?}): {err}");
            }
            _ => {
                last_err = format!("D3D11CreateDevice({driver:?}) returned null interface");
            }
        }
    }
    Err(last_err)
}

fn create_swap_chain(
    device: &ID3D11Device,
    hwnd: windows::Win32::Foundation::HWND,
    width: u32,
    height: u32,
) -> Result<(IDXGISwapChain1, ID3D11RenderTargetView), String> {
    let dxgi_device: IDXGIDevice =
        device.cast().map_err(|err| format!("cast IDXGIDevice: {err}"))?;
    let adapter = unsafe { dxgi_device.GetAdapter() }
        .map_err(|err| format!("IDXGIDevice::GetAdapter: {err}"))?;
    let factory: IDXGIFactory2 =
        unsafe { adapter.GetParent() }.map_err(|err| format!("IDXGIAdapter::GetParent: {err}"))?;

    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: width.max(1),
        Height: height.max(1),
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        Stereo: BOOL(0),
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        Scaling: DXGI_SCALING_STRETCH,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        AlphaMode: DXGI_ALPHA_MODE_IGNORE,
        Flags: 0,
    };

    let swap_chain = unsafe { factory.CreateSwapChainForHwnd(device, hwnd, &raw const desc, None, None) }
        .map_err(|err| format!("CreateSwapChainForHwnd: {err}"))?;
    unsafe {
        let _ = factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER);
    }

    let back_buffer: ID3D11Texture2D = unsafe { swap_chain.GetBuffer(0) }
        .map_err(|err| format!("IDXGISwapChain::GetBuffer(0): {err}"))?;
    let mut rtv = None;
    unsafe {
        device
            .CreateRenderTargetView(&back_buffer, None, Some(&raw mut rtv))
            .map_err(|err| format!("CreateRenderTargetView: {err}"))?;
    }
    let rtv = rtv.ok_or_else(|| String::from("CreateRenderTargetView returned null"))?;
    Ok((swap_chain, rtv))
}

fn create_dxgi_device_manager(device: &ID3D11Device) -> Result<IMFDXGIDeviceManager, String> {
    let mut reset_token = 0u32;
    let mut manager: Option<IMFDXGIDeviceManager> = None;
    unsafe {
        MFCreateDXGIDeviceManager(&raw mut reset_token, &raw mut manager)
            .map_err(|err| format!("MFCreateDXGIDeviceManager: {err}"))?;
    }
    let manager = manager.ok_or_else(|| String::from("MFCreateDXGIDeviceManager returned null"))?;
    unsafe {
        manager
            .ResetDevice(device, reset_token)
            .map_err(|err| format!("IMFDXGIDeviceManager::ResetDevice: {err}"))?;
    }
    Ok(manager)
}

fn create_media_engine(
    dxgi_manager: &IMFDXGIDeviceManager,
) -> Result<(IMFMediaEngine, Receiver<(u32, usize, u32)>), String> {
    let (event_tx, event_rx) = mpsc::channel();
    let callback: IMFMediaEngineNotify = MediaEngineCallback { events: event_tx }.into();

    let mut attrs: Option<IMFAttributes> = None;
    unsafe {
        MFCreateAttributes(&raw mut attrs, 4)
            .map_err(|err| format!("MFCreateAttributes: {err}"))?;
    }
    let attrs = attrs.ok_or_else(|| String::from("MFCreateAttributes returned null"))?;

    unsafe {
        attrs
            .SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &callback)
            .map_err(|err| format!("SetUnknown(MF_MEDIA_ENGINE_CALLBACK): {err}"))?;
        attrs
            .SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, dxgi_manager)
            .map_err(|err| format!("SetUnknown(MF_MEDIA_ENGINE_DXGI_MANAGER): {err}"))?;
        attrs
            .SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32)
            .map_err(|err| format!("SetUINT32(MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT): {err}"))?;

        let factory: IMFMediaEngineClassFactory =
            CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|err| format!("CoCreateInstance(MFMediaEngineClassFactory): {err}"))?;
        let engine = factory
            .CreateInstance(0, &attrs)
            .map_err(|err| format!("IMFMediaEngineClassFactory::CreateInstance: {err}"))?;
        Ok((engine, event_rx))
    }
}

fn clean_windows_path(path: &Path) -> PathBuf {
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
#[path = "player_tests.rs"]
mod tests;
