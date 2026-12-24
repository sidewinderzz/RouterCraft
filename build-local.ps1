# Builds RouterCraft on this PC. The first run takes about 10 minutes, after that a rebuild takes well under
# a minute because only the changed code is compiled.
#
# Needs (one-time installs):
#   Rust:                     winget install Rustlang.Rustup
#   Node.js 22.18 or newer:   winget install OpenJS.NodeJS.LTS
#   C++ build tools:          winget install Microsoft.VisualStudio.2022.BuildTools
#                             (tick "Desktop development with C++" in the installer)
#
# Run from this folder:   powershell -ExecutionPolicy Bypass -File build-local.ps1
# Add -Run to start the app straight from the build instead of making an installer.
param([switch]$Run)
$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot

foreach ($tool in "cargo", "npm") {
  if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) {
    Write-Host "$tool is not installed. See the list at the top of this file." -ForegroundColor Red
    exit 1
  }
}

Push-Location ui
if (-not (Test-Path node_modules)) { npm ci }
npm run build
Pop-Location

Push-Location src-tauri
if ($Run) {
  # The Tauri CLI switches the app to its built-in UI files; plain "cargo run" would not.
  npx -y "@tauri-apps/cli@2" build --no-bundle
  & (Get-ChildItem target\release\*.exe | Where-Object { $_.Name -notlike "*setup*" } | Select-Object -First 1).FullName
} else {
  npx -y "@tauri-apps/cli@2" build --bundles nsis
  Write-Host ""
  Write-Host "Installer:" -ForegroundColor Green
  Get-ChildItem target\release\bundle\nsis\*.exe | ForEach-Object { Write-Host "  $($_.FullName)" }
}
Pop-Location
