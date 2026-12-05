<#
.SYNOPSIS  Build PhotoPile.scr (and optionally install it for the current user).
.EXAMPLE   .\build-scr.ps1            # build -> dist-scr\PhotoPile.scr
.EXAMPLE   .\build-scr.ps1 -Install   # build + set as your screensaver (no admin)
Prereqs: Node 18+, Rust (rustup), MSVC Build Tools ("Desktop development with C++").
  winget install OpenJS.NodeJS.LTS Rustlang.Rustup Microsoft.VisualStudio.2022.BuildTools
#>
param([switch]$Install)
$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot
# rustup only updates PATH for terminals opened after it was installed.
$cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
if (-not (Get-Command cargo -ErrorAction SilentlyContinue) -and (Test-Path (Join-Path $cargoBin "cargo.exe"))) { $env:Path += ";$cargoBin" }
foreach ($t in "node","npm","cargo") { if (-not (Get-Command $t -ErrorAction SilentlyContinue)) { throw "$t not found. See prerequisites at the top of this script." } }
npm install
# The Tauri CLI enables tauri/custom-protocol (embedded assets). A plain `cargo build`
# would build a dev binary that loads http://localhost:1420 (see mistakes.md #7).
npx tauri build --no-bundle
if ($LASTEXITCODE -ne 0) { throw "tauri build failed" }
$exe = @("target\release\photopile.exe","src-tauri\target\release\photopile.exe") | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $exe) { throw "photopile.exe not found after build" }
New-Item -ItemType Directory -Force dist-scr | Out-Null
Copy-Item $exe dist-scr\PhotoPile.scr -Force
Write-Host "Built dist-scr\PhotoPile.scr  (right-click > Test / Configure / Install)" -ForegroundColor Green
if ($Install) {
  $dir = Join-Path $env:LOCALAPPDATA "PhotoPile"; New-Item -ItemType Directory -Force $dir | Out-Null
  $dest = Join-Path $dir "PhotoPile.scr"
  # The installed copy is locked while it runs (e.g. the Screen Saver Settings preview).
  Get-Process -Name PhotoPile -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $dest } | Stop-Process -Force
  Start-Sleep -Milliseconds 500
  Copy-Item dist-scr\PhotoPile.scr $dest -Force
  $short = (New-Object -ComObject Scripting.FileSystemObject).GetFile($dest).ShortPath
  Set-ItemProperty "HKCU:\Control Panel\Desktop" -Name "SCRNSAVE.EXE" -Value $short
  Set-ItemProperty "HKCU:\Control Panel\Desktop" -Name "ScreenSaveActive" -Value "1"
  Start-Process control.exe "desk.cpl,,@screensaver"
  Write-Host "Installed to $dest" -ForegroundColor Green
}
