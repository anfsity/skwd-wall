[CmdletBinding()]
param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\skwd-wall'),
    [string]$BinaryPath = '',
    [switch]$Build,
    [bool]$Autostart = $true,
    [switch]$NoShortcut,
    [switch]$Launch
)

$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($BinaryPath)) {
    $BinaryPath = Join-Path $repoRoot 'target\release\skwd-wall.exe'
}

if ($Build -or -not (Test-Path -LiteralPath $BinaryPath)) {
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

# Stop any running instance launched from the target install directory before replacing it.
$running = Get-Process -Name 'skwd-wall' -ErrorAction SilentlyContinue | Where-Object {
    try {
        $_.Path -and ($_.Path.Equals($installedExe, [System.StringComparison]::OrdinalIgnoreCase))
    } catch {
        $false
    }
}
if ($running) {
    Write-Host 'Stopping existing installed skwd-wall instance...'
    $running | Stop-Process -Force
    Start-Sleep -Milliseconds 300
}

New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
Copy-Item -LiteralPath $BinaryPath -Destination $installedExe -Force
Write-Host "Installed: $installedExe"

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
