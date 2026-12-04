<#
  One-click build. Output stays in .\target\ (MSVC toolchain, as wry requires).
  Usage: powershell -ExecutionPolicy Bypass -File tools\build.ps1
#>
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path -Parent $PSScriptRoot)
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"

& cargo +stable-x86_64-pc-windows-msvc build --release
if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }

$exe = Join-Path $PWD 'target\release\videobox.exe'
if (-not (Test-Path $exe)) { throw "build artifact not found: $exe" }

$kb = [math]::Round((Get-Item $exe).Length / 1KB, 1)
Write-Host "OK -> $exe  ($kb KB)"
