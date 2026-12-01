#!/usr/bin/env pwsh
<#
.SYNOPSIS
    Build the lightweight GlazeClip Windows NSIS installer (.exe) and optional portable (.zip).

.DESCRIPTION
    Mirrors scripts/build-dmg.sh for Windows. Locates makensis, reads the workspace version
    from Cargo.toml when -Version is omitted, compiles packaging/windows/installer.nsi with
    LZMA solid compression, and optionally signs both binaries with signtool if signing
    parameters or environment variables (WINDOWS_SIGNING_CERT_B64 / WINDOWS_SIGNING_CERT_PASSWORD)
    are provided.

.EXAMPLE
    .\scripts\build-windows-installer.ps1
    .\scripts\build-windows-installer.ps1 -ExePath target\x86_64-pc-windows-msvc\release\glazeclip.exe -Tag v0.4.6 -PortableZip
#>
[CmdletBinding()]
param(
    [string]$ExePath = "",
    [string]$Version = "",
    [string]$Tag = "",
    [string]$OutDir = "",
    [switch]$PortableZip
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$RootDir = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

if ([string]::IsNullOrWhiteSpace($Version)) {
    $cargoToml = Get-Content -Raw (Join-Path $RootDir "Cargo.toml")
    if ($cargoToml -match '(?m)^\s*version\s*=\s*"([^"]+)"') {
        $Version = $Matches[1]
    } else {
        throw "Could not determine version from Cargo.toml"
    }
}

if ([string]::IsNullOrWhiteSpace($Tag)) {
    $Tag = "v$Version"
}

# Build strict 4-part numeric version (X.Y.Z.0) required by NSIS VIProductVersion
$cleanSemver = ($Version -split '[-+]')[0]
$parts = $cleanSemver -split '\.'
while ($parts.Count -lt 4) { $parts += "0" }
$ViVersion = ($parts[0..3] -join '.')

if ([string]::IsNullOrWhiteSpace($ExePath)) {
    $candidates = @(
        (Join-Path $RootDir "target\x86_64-pc-windows-msvc\release\glazeclip.exe"),
        (Join-Path $RootDir "target\release\glazeclip.exe")
    )
    $ExePath = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
}

if ([string]::IsNullOrWhiteSpace($ExePath) -or -not (Test-Path $ExePath)) {
    throw "glazeclip.exe not found. Build it first with: cargo build --release -p glazeclip --features bundled-sqlite"
}
$ExePath = (Resolve-Path $ExePath).Path

if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $RootDir "dist"
}
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$OutDir = (Resolve-Path $OutDir).Path

# Locate makensis (PATH first, then default NSIS installation paths)
function Find-MakeNsis {
    $cmd = Get-Command makensis -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }

    $searchPaths = @(
        "${env:ProgramFiles(x86)}\NSIS\makensis.exe",
        "${env:ProgramFiles}\NSIS\makensis.exe",
        "C:\ProgramData\chocolatey\bin\makensis.exe"
    )
    foreach ($p in $searchPaths) {
        if ($p -and (Test-Path $p)) { return $p }
    }
    throw "makensis.exe not found. Install NSIS (e.g. 'winget install NSIS.NSIS' or 'choco install nsis')."
}

# Optional Authenticode signing via signtool when CI secrets are configured
function Find-SignTool {
    $cmd = Get-Command signtool -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }

    $kitsRoot = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
    if (Test-Path $kitsRoot) {
        $found = Get-ChildItem -Path $kitsRoot -Filter "signtool.exe" -Recurse -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -match '\\x64\\signtool\.exe$' } |
            Sort-Object FullName -Descending |
            Select-Object -First 1
        if ($found) { return $found.FullName }
    }
    return $null
}

$TempPfx = $null
$SignTool = $null
$CertPassword = $env:WINDOWS_SIGNING_CERT_PASSWORD
if (-not [string]::IsNullOrWhiteSpace($env:WINDOWS_SIGNING_CERT_B64)) {
    $SignTool = Find-SignTool
    if (-not $SignTool) {
        throw "WINDOWS_SIGNING_CERT_B64 is set, but signtool.exe was not found."
    }
    $TempPfx = Join-Path ([System.IO.Path]::GetTempPath()) ("glazeclip-sign-" + [System.Guid]::NewGuid().ToString("N") + ".pfx")
    [System.IO.File]::WriteAllBytes($TempPfx, [Convert]::FromBase64String($env:WINDOWS_SIGNING_CERT_B64))
}

function Invoke-CodeSign {
    param([string]$FilePath)
    if (-not $TempPfx) { return }
    Write-Host "Signing $FilePath ..."
    $signArgs = @(
        "sign", "/fd", "SHA256",
        "/f", $TempPfx,
        "/tr", "http://timestamp.digicert.com",
        "/td", "SHA256"
    )
    if (-not [string]::IsNullOrWhiteSpace($CertPassword)) {
        $signArgs += @("/p", $CertPassword)
    }
    $signArgs += $FilePath
    & $SignTool @signArgs
    if ($LASTEXITCODE -ne 0) {
        throw "signtool failed for $FilePath (exit code $LASTEXITCODE)"
    }
}

try {
    # Stage a copy of glazeclip.exe so optional signing doesn't mutate target/release
    $StageDir = Join-Path ([System.IO.Path]::GetTempPath()) ("glazeclip-stage-" + [System.Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Force -Path $StageDir | Out-Null
    $StagedExe = Join-Path $StageDir "glazeclip.exe"
    Copy-Item -Path $ExePath -Destination $StagedExe -Force

    Invoke-CodeSign -FilePath $StagedExe

    $MakeNsis = Find-MakeNsis
    $NsiScript = Join-Path $RootDir "packaging\windows\installer.nsi"
    $SetupOut = Join-Path $OutDir "GlazeClip-$Tag-x64-setup.exe"

    Write-Host "Building NSIS installer: $SetupOut (version $Version / $ViVersion)..."
    & $MakeNsis `
        "/V3" `
        "/DAPP_VERSION=$Version" `
        "/DAPP_VI_VERSION=$ViVersion" `
        "/DAPP_EXE=$StagedExe" `
        "/DOUT_FILE=$SetupOut" `
        "/DROOT_DIR=$RootDir" `
        $NsiScript

    if ($LASTEXITCODE -ne 0) {
        throw "makensis failed with exit code $LASTEXITCODE"
    }

    Invoke-CodeSign -FilePath $SetupOut

    $setupSize = (Get-Item $SetupOut).Length
    Write-Host ("Created installer: {0} ({1:N0} bytes)" -f $SetupOut, $setupSize)

    if ($PortableZip) {
        $ZipOut = Join-Path $OutDir "GlazeClip-$Tag-x64-portable.zip"
        if (Test-Path $ZipOut) { Remove-Item $ZipOut -Force }
        $PortableStage = Join-Path $StageDir "portable"
        New-Item -ItemType Directory -Force -Path $PortableStage | Out-Null
        Copy-Item -Path $StagedExe -Destination (Join-Path $PortableStage "glazeclip.exe") -Force
        Copy-Item -Path (Join-Path $RootDir "LICENSE") -Destination (Join-Path $PortableStage "LICENSE.txt") -Force
        Compress-Archive -Path (Join-Path $PortableStage "*") -DestinationPath $ZipOut -CompressionLevel Optimal
        $zipSize = (Get-Item $ZipOut).Length
        Write-Host ("Created portable zip: {0} ({1:N0} bytes)" -f $ZipOut, $zipSize)
    }
} finally {
    if ($TempPfx -and (Test-Path $TempPfx)) {
        Remove-Item $TempPfx -Force -ErrorAction SilentlyContinue
    }
    if ((Get-Variable -Name StageDir -ErrorAction SilentlyContinue) -and $StageDir -and (Test-Path $StageDir)) {
        Remove-Item $StageDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
