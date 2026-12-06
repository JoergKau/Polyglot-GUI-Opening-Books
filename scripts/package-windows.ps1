# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (c) 2026 Polyglot Studio contributors
#
# Build a self-contained Windows release archive: a portable zip containing the
# executable, application icon, license/credits files and install notes, plus a
# SHA-256 checksum file. The binary embeds all fonts and assets, so end users do
# not need the source tree or a Rust toolchain.
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File .\scripts\package-windows.ps1
#
# or double-click scripts\package-windows.cmd.
#
# Parameters:
#   -SkipBuild     reuse an existing target\release\polyglot-studio.exe
#   -NoStaticCrt   link against the MSVC runtime DLL instead of the static CRT
#
# Environment:
#   SKIP_BUILD=1   same as -SkipBuild

[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [switch]$NoStaticCrt
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Get-EnvValue([string]$Name) {
    return [System.Environment]::GetEnvironmentVariable($Name)
}

function Write-TextFile([string]$Path, [string]$Text) {
    $encoding = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($Path, $Text, $encoding)
}

if ([System.Environment]::OSVersion.Platform -ne [System.PlatformID]::Win32NT) {
    throw 'package-windows.ps1 must run on Windows'
}

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'cargo was not found on PATH; install the Rust toolchain first'
}

$root = Split-Path -Parent $PSScriptRoot
$originalRustFlags = Get-EnvValue 'RUSTFLAGS'
Push-Location $root

try {
    $cargoToml = Get-Content -LiteralPath (Join-Path $root 'Cargo.toml') -Raw
    if ($cargoToml -notmatch '(?m)^version\s*=\s*"([^"]+)"') {
        throw 'could not read version from Cargo.toml'
    }
    $version = $Matches[1]

    # PROCESSOR_ARCHITEW6432 is set when 32-bit PowerShell runs on 64-bit
    # Windows; prefer it so the package name matches the native build.
    $processorArch = Get-EnvValue 'PROCESSOR_ARCHITEW6432'
    if ([string]::IsNullOrEmpty($processorArch)) {
        $processorArch = Get-EnvValue 'PROCESSOR_ARCHITECTURE'
    }
    if ([string]::IsNullOrEmpty($processorArch)) {
        throw 'could not determine the Windows processor architecture'
    }
    switch ($processorArch.ToUpperInvariant()) {
        'AMD64' { $arch = 'x86_64' }
        'ARM64' { $arch = 'aarch64' }
        'X86' { $arch = 'i686' }
        default { $arch = $processorArch.ToLowerInvariant() }
    }

    $binName = 'polyglot-studio'
    $dist = Join-Path $root 'dist'
    $stage = Join-Path $dist "stage-windows-$arch"
    $pkgName = "Polyglot-Studio-$version-windows-$arch"
    $pkgDir = Join-Path $stage $pkgName
    $binary = Join-Path $root 'target\release\polyglot-studio.exe'
    $iconPng = Join-Path $pkgDir "$binName.png"
    $iconIco = Join-Path $pkgDir "$binName.ico"
    $zip = Join-Path $dist "$pkgName.zip"
    $sha = Join-Path $dist "$pkgName.sha256"

    $skip = $SkipBuild -or ((Get-EnvValue 'SKIP_BUILD') -eq '1')

    Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $zip -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $sha -Force -ErrorAction SilentlyContinue

    Write-Host "==> Building Polyglot Studio $version (Windows $arch)"
    if ($skip) {
        if (-not (Test-Path -LiteralPath $binary -PathType Leaf)) {
            throw "SKIP_BUILD is set but $binary is missing"
        }
    }
    else {
        if (-not $NoStaticCrt) {
            # A static CRT keeps the portable archive self-contained: users do
            # not need the Microsoft Visual C++ Redistributable installed.
            $rustFlags = @(Get-EnvValue 'RUSTFLAGS', '-C target-feature=+crt-static') |
                Where-Object { -not [string]::IsNullOrWhiteSpace($_) }
            $env:RUSTFLAGS = $rustFlags -join ' '
        }

        & cargo build --release --locked
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build failed with exit code $LASTEXITCODE"
        }
    }

    # Reject a non-PE file and architecture mismatches early so a stale or
    # cross-compiled artifact never ends up in the archive.
    $stream = [System.IO.File]::OpenRead($binary)
    try {
        $reader = New-Object System.IO.BinaryReader($stream)
        if ($reader.ReadUInt16() -ne 0x5A4D) {
            throw "$binary is not a Windows executable; build it natively on Windows"
        }
        $stream.Position = 0x3C
        $peOffset = $reader.ReadInt32()
        $stream.Position = $peOffset
        if ($reader.ReadUInt32() -ne 0x00004550) {
            throw "$binary has no valid PE header"
        }
        $machine = $reader.ReadUInt16()
    }
    finally {
        $stream.Dispose()
    }
    switch ($machine) {
        0x8664 { $binaryArch = 'x86_64' }
        0xAA64 { $binaryArch = 'aarch64' }
        0x014C { $binaryArch = 'i686' }
        default { $binaryArch = $null }
    }
    if ($null -ne $binaryArch -and $binaryArch -ne $arch) {
        throw "the binary targets $binaryArch but the host is $arch; rebuild natively"
    }

    Write-Host '==> Generating application icons'
    New-Item -ItemType Directory -Path $pkgDir -Force | Out-Null
    & cargo run --release --locked --example export_icon -- $iconPng 256
    if ($LASTEXITCODE -ne 0) {
        throw "PNG icon export failed with exit code $LASTEXITCODE"
    }
    & cargo run --release --locked --example export_icon -- $iconIco 256
    if ($LASTEXITCODE -ne 0) {
        throw "ICO icon export failed with exit code $LASTEXITCODE"
    }

    Write-Host '==> Staging release files'
    Copy-Item -LiteralPath $binary -Destination (Join-Path $pkgDir "$binName.exe")
    Copy-Item -LiteralPath (Join-Path $root 'LICENSE') -Destination $pkgDir
    Copy-Item -LiteralPath (Join-Path $root 'CREDITS.md') -Destination $pkgDir

    if ($NoStaticCrt) {
        $runtimeNote = '  - This build uses the dynamic MSVC runtime. Install the Microsoft' +
            "`n" + '    Visual C++ 2015-2022 Redistributable if it is not already present.'
    }
    else {
        $runtimeNote = '  - Official builds link the static MSVC runtime, so the Visual C++' +
            "`n" + '    Redistributable package is not normally required.'
    }

    $installText = @"
Polyglot Studio $version (Windows $arch)

Run without installing:
  $binName.exe

The application is a single portable executable. Move it anywhere you like and
create a desktop or Start Menu shortcut if desired. The included .ico and PNG
icons can be used for shortcuts and previews; all fonts and interface assets are
embedded in the executable.

Requirements:
  - Windows 10 or later with a DirectX 12 or Vulkan capable graphics adapter.
  - No Rust toolchain, source tree, Polyglot installation or pgn-extract
    installation is required.
$runtimeNote

Native file dialogs use the standard Windows common dialogs.

License: AGPL-3.0-or-later. See LICENSE.
Credits: see CREDITS.md.
Source code: see the project's GitHub repository.
"@
    Write-TextFile (Join-Path $pkgDir 'INSTALL.txt') ($installText -replace "`r`n", "`n")

    Write-Host "==> Creating $pkgName.zip"
    # Build the archive by hand so entry names always use forward slashes.
    # Windows PowerShell 5.1's Compress-Archive writes backslashes on some
    # systems, which other unzip tools treat as literal filename characters.
    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $archive = [System.IO.Compression.ZipFile]::Open(
        $zip,
        [System.IO.Compression.ZipArchiveMode]::Create
    )
    try {
        Get-ChildItem -LiteralPath $pkgDir -Recurse -File | ForEach-Object {
            $entryName = $_.FullName.Substring($stage.Length + 1) -replace '\\', '/'
            [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
                $archive,
                $_.FullName,
                $entryName,
                [System.IO.Compression.CompressionLevel]::Optimal
            ) | Out-Null
        }
    }
    finally {
        $archive.Dispose()
    }

    Write-Host '==> Writing checksum'
    $hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant()
    # Keep the sha256sum-compatible format used by the other packaging scripts.
    Write-TextFile $sha "$hash  $pkgName.zip`n"

    Remove-Item -LiteralPath $stage -Recurse -Force

    Write-Host ''
    Write-Host 'Built:'
    Write-Host "  $zip"
    Write-Host "  $sha"
}
finally {
    # Do not leak the static-CRT flag when the script is dot-sourced into an
    # interactive PowerShell session.
    [System.Environment]::SetEnvironmentVariable('RUSTFLAGS', $originalRustFlags, 'Process')
    Pop-Location
}
