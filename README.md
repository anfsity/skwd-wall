<img width="2800" height="1640" alt="Skwd wall cover" src="https://github.com/user-attachments/assets/2d95a1ae-ab01-433a-a21a-57d07a2ccc76" />

<div align="center">

**Skwd-wall for Windows** — Windows port of [liixini/skwd-wall](https://github.com/liixini/skwd-wall)

![Windows 10](https://img.shields.io/badge/Windows_10-0078D6?style=for-the-badge&logo=windows&logoColor=white)
![Rust](https://img.shields.io/badge/Rust-1.93%2B-000000?style=for-the-badge&logo=rust&logoColor=white)
![DirectX 12](https://img.shields.io/badge/DirectX_12-107C10?style=for-the-badge)
![License](https://img.shields.io/github/license/anfsity/skwd-wall?style=for-the-badge)
![Last Commit](https://img.shields.io/github/last-commit/anfsity/skwd-wall/windows?style=for-the-badge)

</div>

A lightweight, GPU-rendered wallpaper picker and manager for Windows, ported from [Skwd-wall v2](https://github.com/liixini/skwd-wall).

## Features

- **GPU-rendered transparent overlay** — Hardware-accelerated picker with multiple view modes (**Slices**, **Hex**, **Wall / Grid**, **Sandy**, **Depth**, **Hand**, **Collection**), filtering, sorting, tags, favourites, and colour palette previews. Works cleanly across mixed-DPI multi-monitor setups.
- **Static wallpapers** — Native Windows wallpaper support with independent per-monitor placement (`fill`, `fit`, `center`, `stretch`, `tile`, `span`), custom background colours, and automatic conversion for formats like `.webp` and `.gif`.
- **Built-in video wallpapers** — Hardware-accelerated desktop video playback via Windows Media Foundation without requiring Wallpaper Engine, supporting live per-monitor placement updates, audio mute/volume controls, manual pause, and auto-pause when fullscreen or maximized apps are in focus. Plays formats supported by your system codecs (H.264 `.mp4` / `.mkv` / `.mov` out of the box; HEVC / VP9 / AV1 when the corresponding Microsoft Store video extensions are installed).
- **Optional Wallpaper Engine & Steam Workshop integration** — Automatically detects installed Wallpaper Engine and local Steam Workshop libraries, lets you switch seamlessly between static, native video, and Wallpaper Engine wallpapers, and edit live **Scene Properties** inside the picker. When `skwd-steam.exe` (built from `skwd-deck`) is placed alongside `skwd-wall.exe` and Steam is running, you can also browse, preview, subscribe/download, and unsubscribe from Steam Workshop items directly in the picker.
- **Built-in online wallpaper browser** — Search, preview, and download wallpapers directly from **Wallhaven** (including user collections), **Bing Daily**, **Unsplash**, **Pexels**, and **Pixiv** (rankings, search, Following, and Public/Private Bookmarks with one-click browser OAuth PKCE sign-in or manual refresh token) into your local library. Automatically honors `HTTPS_PROXY`/`HTTP_PROXY`/`ALL_PROXY` and the Windows system proxy.
- **Desktop integration** — Automatic Windows display language detection, localized system tray menu (including **Start with Windows** toggle and log/config shortcuts), silent tray launch (`--minimized`), automatic wallpaper restore on startup, single-instance wake (`--mixer` / `--profile`), in-app **Settings → System → Windows desktop** controls (global hotkey, autostart, and Wallpaper Engine path), automatic folder watching, copy image/path to clipboard, and Recycle Bin deletion.

## Platform Support & Limitations

- **Tested on Windows 10 (22H2).** On **Windows 11 24H2+**, the picker overlay, static wallpapers, and Wallpaper Engine integration work via standard Windows APIs, while the built-in native video wallpaper layer has not yet been verified on a Windows 11 24H2+ machine.
- Wallpapers are unified across Windows virtual desktops (no per-virtual-desktop wallpapers).
- Linux-only features from upstream (Wayland compositor integrations, desktop shader transitions, playlists/schedules daemon, semantic search, and YouTube `yt-dlp` download) are not available on Windows.

## Download & Install

Prebuilt Windows (`x86_64`) packages are published on [GitHub Releases](https://github.com/anfsity/skwd-wall/releases). Both packages bundle `skwd-wall.exe`, `skwd-steam.exe`, and `steam_api64.dll` for Steam Workshop support:

- **Installer (`skwd-wall-<version>-windows-x86_64-setup.exe`)** *(Recommended)* — Per-user graphical installer (installs to `%LOCALAPPDATA%\Programs\skwd-wall`, creates Start Menu shortcut, optional login autostart, and standard Windows uninstaller).
- **Portable ZIP (`skwd-wall-<version>-windows-x86_64-portable.zip`)** — Extract and run `skwd-wall.exe` directly, or run `.\install-windows.ps1 -Launch` inside the extracted folder without needing Rust installed.
- **Checksums (`SHA256SUMS.txt`)** — SHA-256 hashes for verifying downloads.

Press `Ctrl+Win+T` (or click the system tray icon) to toggle the picker. You can also toggle **Start with Windows** anytime from the tray menu, or run `skwd-wall.exe --minimized` / `--enable-autostart` / `--disable-autostart`.

## Building from Source

### Prerequisites
- Windows 10 (22H2+) with a DirectX 12 GPU
- Rust `1.93+` (`x86_64-pc-windows-msvc`) and Visual Studio C++ Build Tools
- *(Optional)* `ffmpeg` / `ffprobe` in `PATH` as a fallback for generating video thumbnails

### Clone & Build

Place the workspace repositories side by side in the same directory:

```powershell
mkdir skwd-workspace; cd skwd-workspace

git clone https://github.com/anfsity/skwd-wall.git
git clone https://github.com/anfsity/skwd-deck.git
git clone https://github.com/anfsity/skwd-paper.git
git clone https://github.com/anfsity/skwd-iced-wgpu.git
git clone https://github.com/liixini/skwd-lens.git

# Optional: also build the Steam Workshop helper (installed automatically by install-windows.ps1)
cd skwd-deck
cargo build --release -p skwd-steam

cd ..\skwd-wall
cargo build --release --bin skwd-wall
```

Run `.\target\release\skwd-wall.exe` directly, or install it to `%LOCALAPPDATA%\Programs\skwd-wall\` with a Start Menu shortcut and login autostart:

```powershell
# Build incrementally, install release binary + skwd-steam helper, create Start Menu shortcut, and enable autostart (--minimized)
.\scripts\install-windows.ps1 -Launch

# Reuse existing target\release binaries without running cargo build
.\scripts\install-windows.ps1 -SkipBuild -Launch

# Uninstall (preserves config and cache unless -PurgeData is passed)
.\scripts\uninstall-windows.ps1
```

## Configuration

| Item | Default Path |
| --- | --- |
| Config file | `%APPDATA%\skwd-wall-v2\config.json` |
| Cache & thumbnails | `%LOCALAPPDATA%\skwd-wall-v2\` |
| Wallpaper folder | `%USERPROFILE%\Pictures\Wallpapers` |

Most options can be configured directly inside the in-app **Settings** panel. Windows-specific options in `config.json`:

```jsonc
{
  "windows": {
    "hotkey": "Ctrl+Win+T",
    // Optional: set manually if Wallpaper Engine is in a custom location
    // (can also be overridden via the SKWD_WALL_WE_EXE environment variable)
    "wallpaperEngineExe": "C:\\Program Files (x86)\\Steam\\steamapps\\common\\wallpaper_engine\\wallpaper64.exe"
  },
  "library": {
    "folders": [
      "C:\\Users\\You\\Pictures\\Wallpapers"
    ]
  },
  "display": {
    "fillMode": "fill",
    "fillColor": "#000000",
    "fillModes": {
      "DISPLAY1": "fit",
      "DISPLAY2": "fill"
    }
  },
  "features": {
    "steam": true
  }
}
```

## Upstream & Acknowledgements

- Based on **[Skwd-wall](https://github.com/liixini/skwd-wall)** by [liixini](https://github.com/liixini). For Linux / Wayland installation and documentation, see the upstream repository and [wiki.liixini.com](https://wiki.liixini.com/).
- Upstream inspirations and credits: Ilyamiro1, Horizon0427 ([Arch-Config](https://github.com/Horizon0427/Arch-Config)), Happyzxzxz, Harman1307 ([Iris](https://github.com/Harman1307/iris)), Achno ([Gowall](https://github.com/Achno/gowall)), InioX ([Matugen](https://github.com/InioX/matugen)), and Kian Blakey ([Pibble](https://github.com/kianblakley/pibble)).
