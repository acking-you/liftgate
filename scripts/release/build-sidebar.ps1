# Build and package the Flutter+Rust Liftgate Sidebar bundle for Windows.
# Usage: pwsh -File scripts/release/build-sidebar.ps1 -Target x86_64-pc-windows-msvc -OutDir dist
param(
    [string]$Target = "x86_64-pc-windows-msvc",
    [string]$OutDir = "dist"
)

$ErrorActionPreference = "Stop"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$OutDirAbs = (Resolve-Path $OutDir).Path

$MetaJson = cargo metadata --no-deps --format-version 1 | ConvertFrom-Json
$CargoTargetBase = $MetaJson.target_directory

Write-Host "==> Building Rust FFI library (liftgate-sidebar-ffi) for $Target"
Push-Location $RepoRoot
try {
    cargo build --locked --release -p liftgate-sidebar-ffi --target $Target
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
} finally {
    Pop-Location
}

$FfiDll = Join-Path $CargoTargetBase "$Target\release\liftgate_sidebar_ffi.dll"
if (-not (Test-Path $FfiDll)) {
    throw "Expected Rust FFI DLL not found at $FfiDll"
}

Write-Host "==> Building Flutter Windows release bundle"
Push-Location (Join-Path $RepoRoot "sidebar")
try {
    $env:LIFTGATE_SIDEBAR_FFI_LIB = $FfiDll
    flutter pub get
    if ($LASTEXITCODE -ne 0) { throw "flutter pub get failed" }
    flutter build windows --release
    if ($LASTEXITCODE -ne 0) { throw "flutter build windows failed" }
} finally {
    Remove-Item Env:LIFTGATE_SIDEBAR_FFI_LIB -ErrorAction SilentlyContinue
    Pop-Location
}

$ArchDir = if ($Target -like "aarch64-*") { "arm64" } else { "x64" }
$ReleaseSrc = Join-Path $RepoRoot "sidebar\build\windows\$ArchDir\runner\Release"
if (-not (Test-Path $ReleaseSrc)) {
    throw "Expected Flutter Windows release directory not found at $ReleaseSrc"
}

$StageRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("lg-sidebar-pkg-" + [System.Guid]::NewGuid().ToString("N"))
$BundleDest = Join-Path $StageRoot "liftgate-sidebar"
New-Item -ItemType Directory -Force -Path $BundleDest | Out-Null
try {
    Copy-Item -Recurse -Force (Join-Path $ReleaseSrc "*") $BundleDest
    Copy-Item -Force $FfiDll (Join-Path $BundleDest "liftgate_sidebar_ffi.dll")
    if (-not (Test-Path (Join-Path $BundleDest "liftgate_sidebar.exe"))) {
        throw "Expected liftgate_sidebar.exe missing in bundle"
    }

    $ArchivePath = Join-Path $OutDirAbs "liftgate-sidebar-$Target.zip"
    if (Test-Path $ArchivePath) { Remove-Item -Force $ArchivePath }
    Compress-Archive -Path $BundleDest -DestinationPath $ArchivePath
    Write-Host "==> Built $ArchivePath"
} finally {
    Remove-Item -Recurse -Force $StageRoot -ErrorAction SilentlyContinue
}
