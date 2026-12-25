[CmdletBinding()]
param(
    [string]$Version = '',
    [string]$OutDir = '',
    [string]$WallExe = '',
    [string]$SteamExe = '',
    [string]$SteamApiDll = '',
    [switch]$SkipInstaller,
    [switch]$RequireInstaller
)

$ErrorActionPreference = 'Stop'

if ($SkipInstaller -and $RequireInstaller) {
    throw 'Cannot pass both -SkipInstaller and -RequireInstaller.'
}

$repoRoot = Split-Path -Parent $PSScriptRoot
$workspaceRoot = Split-Path -Parent $repoRoot

if ([string]::IsNullOrWhiteSpace($Version)) {
    $cargoToml = Get-Content -LiteralPath (Join-Path $repoRoot 'Cargo.toml') -Raw
    if ($cargoToml -match '(?ms)^\[workspace\.package\].*?^\s*version\s*=\s*"([^"]+)"') {
        $Version = $Matches[1]
    } else {
        throw 'Failed to read workspace.package.version from Cargo.toml; pass -Version explicitly.'
    }
}
$Version = $Version.Trim().TrimStart('v', 'V')
if ([string]::IsNullOrWhiteSpace($Version)) {
    throw 'Version must not be empty.'
}

if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $repoRoot 'dist'
}
if (-not [System.IO.Path]::IsPathRooted($OutDir)) {
    $OutDir = Join-Path $repoRoot $OutDir
}
if ([string]::IsNullOrWhiteSpace($WallExe)) {
    $WallExe = Join-Path $repoRoot 'target\release\skwd-wall.exe'
}
if ([string]::IsNullOrWhiteSpace($SteamExe)) {
    $SteamExe = Join-Path $workspaceRoot 'skwd-deck\target\release\skwd-steam.exe'
}
if ([string]::IsNullOrWhiteSpace($SteamApiDll)) {
    $SteamApiDll = Join-Path $workspaceRoot 'skwd-deck\target\release\steam_api64.dll'
}

foreach ($required in @(
    @{ Label = 'skwd-wall.exe'; Path = $WallExe },
    @{ Label = 'skwd-steam.exe'; Path = $SteamExe },
    @{ Label = 'steam_api64.dll'; Path = $SteamApiDll }
)) {
    if (-not (Test-Path -LiteralPath $required.Path -PathType Leaf)) {
        throw "Required release binary not found ($($required.Label)): $($required.Path)"
    }
}

$installerStage = Join-Path $OutDir 'stage-installer'
$portableStage = Join-Path $OutDir 'stage-portable'
foreach ($dir in @($installerStage, $portableStage)) {
    if (Test-Path -LiteralPath $dir) {
        Remove-Item -LiteralPath $dir -Recurse -Force
    }
}
New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
New-Item -ItemType Directory -Path $installerStage -Force | Out-Null
New-Item -ItemType Directory -Path $portableStage -Force | Out-Null

# Assemble core runtime + license payload shared by both the installer and the portable ZIP.
Copy-Item -LiteralPath $WallExe -Destination (Join-Path $installerStage 'skwd-wall.exe') -Force
Copy-Item -LiteralPath $SteamExe -Destination (Join-Path $installerStage 'skwd-steam.exe') -Force
Copy-Item -LiteralPath $SteamApiDll -Destination (Join-Path $installerStage 'steam_api64.dll') -Force
foreach ($doc in @('LICENSE', 'LICENSING.md', 'README.md')) {
    Copy-Item -LiteralPath (Join-Path $repoRoot $doc) -Destination (Join-Path $installerStage $doc) -Force
}
Copy-Item -LiteralPath (Join-Path $repoRoot 'LICENSES') -Destination (Join-Path $installerStage 'LICENSES') -Recurse -Force

# Portable ZIP adds install/uninstall scripts for optional one-command local installation.
Copy-Item -Path (Join-Path $installerStage '*') -Destination $portableStage -Recurse -Force
foreach ($script in @('install-windows.ps1', 'uninstall-windows.ps1')) {
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot $script) -Destination (Join-Path $portableStage $script) -Force
}

$artifacts = New-Object System.Collections.Generic.List[string]

$portableZipName = "skwd-wall-$Version-windows-x86_64-portable.zip"
$portableZipPath = Join-Path $OutDir $portableZipName
if (Test-Path -LiteralPath $portableZipPath) {
    Remove-Item -LiteralPath $portableZipPath -Force
}
Compress-Archive -Path (Join-Path $portableStage '*') -DestinationPath $portableZipPath -CompressionLevel Optimal
$artifacts.Add($portableZipPath)
Write-Host "Packaged portable ZIP: $portableZipPath"

if (-not $SkipInstaller) {
    $iscc = $null
    $isccCmd = Get-Command iscc -ErrorAction SilentlyContinue
    if ($isccCmd) {
        $iscc = $isccCmd.Source
    } else {
        foreach ($candidate in @(
            'C:\Program Files (x86)\Inno Setup 6\ISCC.exe',
            'C:\Program Files\Inno Setup 6\ISCC.exe'
        )) {
            if (Test-Path -LiteralPath $candidate -PathType Leaf) {
                $iscc = $candidate
                break
            }
        }
    }

    if (-not $iscc) {
        if ($RequireInstaller) {
            throw 'Inno Setup compiler (iscc.exe) not found, and -RequireInstaller was specified.'
        }
        Write-Warning 'Inno Setup compiler (iscc.exe) not found; skipping .exe installer build.'
    } else {
        $setupBaseName = "skwd-wall-$Version-windows-x86_64-setup"
        $setupExePath = Join-Path $OutDir "$setupBaseName.exe"
        if (Test-Path -LiteralPath $setupExePath) {
            Remove-Item -LiteralPath $setupExePath -Force
        }
        $issPath = Join-Path $PSScriptRoot 'skwd-wall.iss'
        Write-Host "Building Inno Setup installer via $iscc..."
        & $iscc /Q `
            "/DAppVersion=$Version" `
            "/DSourceDir=$installerStage" `
            "/DOutputDir=$OutDir" `
            "/DOutputBaseFilename=$setupBaseName" `
            $issPath
        if ($LASTEXITCODE -ne 0) {
            throw "ISCC failed with exit code $LASTEXITCODE"
        }
        if (-not (Test-Path -LiteralPath $setupExePath -PathType Leaf)) {
            throw "Expected installer not produced: $setupExePath"
        }
        $artifacts.Add($setupExePath)
        Write-Host "Packaged installer EXE: $setupExePath"
    }
}

# Remove temporary staging folders so OutDir contains only release deliverables.
foreach ($dir in @($installerStage, $portableStage)) {
    if (Test-Path -LiteralPath $dir) {
        Remove-Item -LiteralPath $dir -Recurse -Force
    }
}

# Write SHA256SUMS.txt (UTF-8 without BOM, LF line endings) for all packaged artifacts.
$checksumLines = foreach ($file in ($artifacts | Sort-Object { Split-Path -Leaf $_ })) {
    $hash = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash  $(Split-Path -Leaf $file)"
}
$checksumPath = Join-Path $OutDir 'SHA256SUMS.txt'
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
[System.IO.File]::WriteAllText($checksumPath, ($checksumLines -join "`n") + "`n", $utf8NoBom)
Write-Host "Wrote checksums: $checksumPath"
