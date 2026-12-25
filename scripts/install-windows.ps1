[CmdletBinding()]
param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\skwd-wall'),
    [string]$BinaryPath = '',
    [switch]$Build,
    [switch]$SkipBuild,
    [bool]$Autostart = $true,
    [switch]$NoShortcut,
    [switch]$Launch
)

$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
$customBinary = -not [string]::IsNullOrWhiteSpace($BinaryPath)
$bundledWallExe = Join-Path $PSScriptRoot 'skwd-wall.exe'
$isBundled = (-not $customBinary) -and (-not $Build) -and (Test-Path -LiteralPath $bundledWallExe -PathType Leaf)

if ($isBundled) {
    $BinaryPath = $bundledWallExe
} elseif (-not $customBinary) {
    $BinaryPath = Join-Path $repoRoot 'target\release\skwd-wall.exe'
}

$shouldBuildWall = (-not $isBundled) -and (
    $Build -or (-not $SkipBuild -and -not $customBinary) -or (-not (Test-Path -LiteralPath $BinaryPath))
)
if ($shouldBuildWall) {
    Write-Host 'Building release binary (cargo build --release --bin skwd-wall)...'
    Push-Location $repoRoot
    try {
        & cargo build --release --bin skwd-wall
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build failed with exit code $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }
}

if (-not (Test-Path -LiteralPath $BinaryPath)) {
    throw "Executable not found: $BinaryPath"
}

$installedExe = Join-Path $InstallDir 'skwd-wall.exe'

# Stop any running instances launched from the target install directory before replacing files.
$installDirPrefix = $InstallDir.TrimEnd('\') + '\'
$running = Get-Process -Name 'skwd-wall', 'skwd-steam' -ErrorAction SilentlyContinue | Where-Object {
    try {
        $_.Path -and $_.Path.StartsWith($installDirPrefix, [System.StringComparison]::OrdinalIgnoreCase)
    } catch {
        $false
    }
}
if ($running) {
    Write-Host 'Stopping existing installed skwd-wall processes...'
    $running | Stop-Process -Force
    Start-Sleep -Milliseconds 300
}

New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
Copy-Item -LiteralPath $BinaryPath -Destination $installedExe -Force
Write-Host "Installed: $installedExe"

# Optionally install skwd-steam.exe + steam_api64.dll for Steam Workshop browsing/downloading.
if ($isBundled) {
    $steamHelperExe = Join-Path $PSScriptRoot 'skwd-steam.exe'
    $steamApiDll = Join-Path $PSScriptRoot 'steam_api64.dll'
    $shouldBuildSteam = $false
} else {
    $deckRoot = Join-Path (Split-Path -Parent $repoRoot) 'skwd-deck'
    $steamHelperExe = Join-Path $deckRoot 'target\release\skwd-steam.exe'
    $steamApiDll = Join-Path $deckRoot 'target\release\steam_api64.dll'
    $shouldBuildSteam = (Test-Path -LiteralPath (Join-Path $deckRoot 'Cargo.toml')) -and (
        $Build -or (-not $SkipBuild -and -not $customBinary) -or
        (-not (Test-Path -LiteralPath $steamHelperExe)) -or
        (-not (Test-Path -LiteralPath $steamApiDll))
    )
}
if ($shouldBuildSteam) {
    Write-Host 'Building Steam Workshop helper (skwd-steam)...'
    Push-Location $deckRoot
    try {
        & cargo build --release -p skwd-steam
        if ($LASTEXITCODE -ne 0) {
            Write-Warning "skwd-steam build failed (exit code $LASTEXITCODE); continuing without Steam helper"
        }
    } finally {
        Pop-Location
    }
}
if ((Test-Path -LiteralPath $steamHelperExe) -and (Test-Path -LiteralPath $steamApiDll)) {
    Copy-Item -LiteralPath $steamHelperExe -Destination (Join-Path $InstallDir 'skwd-steam.exe') -Force
    Copy-Item -LiteralPath $steamApiDll -Destination (Join-Path $InstallDir 'steam_api64.dll') -Force
    Write-Host "Installed Steam helper: $(Join-Path $InstallDir 'skwd-steam.exe')"
}

if (-not $NoShortcut) {
    $startMenuDir = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'
    $shortcutPath = Join-Path $startMenuDir 'Skwd-wall.lnk'
    $shell = New-Object -ComObject WScript.Shell
    $shortcut = $shell.CreateShortcut($shortcutPath)
    $shortcut.TargetPath = $installedExe
    $shortcut.WorkingDirectory = $InstallDir
    $shortcut.Description = 'Skwd-wall GPU wallpaper manager'
    $shortcut.Save()
    Write-Host "Start Menu shortcut: $shortcutPath"
}

if ($Autostart) {
    & $installedExe --enable-autostart
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to enable autostart (exit code $LASTEXITCODE)"
    }
    Write-Host 'Autostart: enabled (starts minimized to system tray on login)'
} else {
    & $installedExe --disable-autostart
    Write-Host 'Autostart: disabled'
}

if ($Launch) {
    Start-Process -FilePath $installedExe -ArgumentList '--minimized' -WorkingDirectory $InstallDir
    Write-Host 'Launched skwd-wall minimized in system tray (press Ctrl+Win+T to toggle).'
}
