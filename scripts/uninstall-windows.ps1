[CmdletBinding()]
param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\skwd-wall'),
    [switch]$PurgeData
)

$ErrorActionPreference = 'Stop'

$installedExe = Join-Path $InstallDir 'skwd-wall.exe'

$running = Get-Process -Name 'skwd-wall' -ErrorAction SilentlyContinue | Where-Object {
    try {
        $_.Path -and ($_.Path.Equals($installedExe, [System.StringComparison]::OrdinalIgnoreCase))
    } catch {
        $false
    }
}
if ($running) {
    Write-Host 'Stopping running skwd-wall instance...'
    $running | Stop-Process -Force
    Start-Sleep -Milliseconds 300
}

$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
if (Test-Path -LiteralPath $runKey) {
    $existing = Get-ItemProperty -LiteralPath $runKey -Name 'SkwdWall' -ErrorAction SilentlyContinue
    if ($null -ne $existing) {
        Remove-ItemProperty -LiteralPath $runKey -Name 'SkwdWall'
        Write-Host 'Removed Windows autostart entry (HKCU\...\Run\SkwdWall)'
    }
}

$pixivRootKey = 'HKCU:\Software\Classes\pixiv'
$pixivCmdKey = 'HKCU:\Software\Classes\pixiv\shell\open\command'
if (Test-Path -LiteralPath $pixivCmdKey) {
    $cmdDefault = (Get-ItemProperty -LiteralPath $pixivCmdKey -ErrorAction SilentlyContinue).'(default)'
    if ($cmdDefault -and $cmdDefault.Contains('--pixiv-callback')) {
        Remove-Item -LiteralPath $pixivRootKey -Recurse -Force
        Write-Host 'Removed leftover Skwd-wall Pixiv OAuth protocol handler (HKCU\Software\Classes\pixiv)'
    }
}

$shortcutPath = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Skwd-wall.lnk'
if (Test-Path -LiteralPath $shortcutPath) {
    Remove-Item -LiteralPath $shortcutPath -Force
    Write-Host "Removed Start Menu shortcut: $shortcutPath"
}

if (Test-Path -LiteralPath $InstallDir) {
    Remove-Item -LiteralPath $InstallDir -Recurse -Force
    Write-Host "Removed install directory: $InstallDir"
}

if ($PurgeData) {
    foreach ($dir in @(
        (Join-Path $env:APPDATA 'skwd-wall-v2'),
        (Join-Path $env:LOCALAPPDATA 'skwd-wall-v2')
    )) {
        if (Test-Path -LiteralPath $dir) {
            Remove-Item -LiteralPath $dir -Recurse -Force
            Write-Host "Removed data directory: $dir"
        }
    }
} else {
    Write-Host 'Config and cache preserved. Pass -PurgeData to remove %APPDATA%\skwd-wall-v2 and %LOCALAPPDATA%\skwd-wall-v2.'
}
