<#
  Release script: set version -> build -> Inno Setup package -> optional GitHub Release.
  Usage:
    .\tools\release.ps1 -Version 1.1.0
    .\tools\release.ps1 -Version 1.1.0 -Publish

  -Publish commits the working tree, pushes, creates tag vX.Y.Z and uploads the
  installer as a fixed asset name VideoBox-Setup.exe (the auto-updater depends on
  that stable name). Requires `gh auth login` first.
#>
param(
    [Parameter(Mandatory = $true)][string]$Version,
    [string]$NotesFile = '',
    [string]$Iscc = "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
    [switch]$Publish
)
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path -Parent $PSScriptRoot)

if ($Version -notmatch '^\d+\.\d+\.\d+$') { throw "version must be x.y.z: $Version" }

$cargoToml = Join-Path $PWD 'Cargo.toml'
$text = [System.IO.File]::ReadAllText($cargoToml, [System.Text.Encoding]::UTF8)
$cur = [regex]::Match($text, '(?m)^version\s*=\s*"([^"]+)"').Groups[1].Value
if (-not $cur) { throw 'version not found in Cargo.toml' }
if ($cur -ne $Version) {
    $text = [regex]::Replace($text, '(?m)^version\s*=\s*"[^"]+"', "version = `"$Version`"", 1)
    [System.IO.File]::WriteAllText($cargoToml, $text, (New-Object System.Text.UTF8Encoding($false)))
    Write-Host "Cargo.toml: $cur -> $Version"
}

$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
Write-Host 'Building...'
& cargo +stable-x86_64-pc-windows-msvc build --release
if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
$exe = Join-Path $PWD 'target\release\videobox.exe'
if (-not (Test-Path $exe)) { throw "build artifact not found: $exe" }

if (-not (Test-Path $Iscc)) { throw "ISCC.exe not found; install Inno Setup 6 or pass -Iscc: $Iscc" }
Write-Host 'Packaging...'
& $Iscc "/DMyAppVersion=$Version" 'installer\videobox.iss'
if ($LASTEXITCODE -ne 0) { throw 'Inno Setup packaging failed' }

$setup = Join-Path $PWD "dist\VideoBox-Setup-$Version.exe"
if (-not (Test-Path $setup)) { throw "installer not found: $setup" }
$hash = (Get-FileHash $setup -Algorithm SHA256).Hash.ToLower()
$size = (Get-Item $setup).Length
Write-Host ("installer: {0}  ({1} bytes)" -f $setup, $size)
Write-Host ("SHA256: {0}" -f $hash)

# Upload with a fixed name so /releases/latest/download/VideoBox-Setup.exe stays valid
$stage = Join-Path $env:TEMP 'VideoBoxRelease'
New-Item -ItemType Directory -Force -Path $stage | Out-Null
$asset = Join-Path $stage 'VideoBox-Setup.exe'
Copy-Item $setup $asset -Force

if (-not $Publish) {
    Write-Host ''
    Write-Host 'Not uploaded. When ready:'
    Write-Host ("  .\tools\release.ps1 -Version {0} -Publish" -f $Version)
    exit 0
}

# ---- publish ----
& gh auth status *> $null
if ($LASTEXITCODE -ne 0) { throw 'gh is not logged in; run: gh auth login' }

$tag = "v$Version"
$branch = (& git rev-parse --abbrev-ref HEAD).Trim()
$notes = if ($NotesFile) {
    if (-not (Test-Path $NotesFile)) { throw "notes file not found: $NotesFile" }
    $NotesFile
} else {
    $tmp = Join-Path $stage 'notes.md'
    Set-Content -Path $tmp -Value "VideoBox $Version" -Encoding utf8
    $tmp
}

Write-Host 'Committing and pushing...'
& git add -A
if ($LASTEXITCODE -ne 0) { throw 'git add failed' }
$dirty = (& git status --porcelain)
if ($dirty) {
    & git commit -m "release: v$Version"
    if ($LASTEXITCODE -ne 0) { throw 'git commit failed' }
} else {
    Write-Host 'nothing to commit, using current HEAD'
}
& git push
if ($LASTEXITCODE -ne 0) { throw 'git push failed' }

Write-Host 'Creating GitHub Release...'
& gh release create $tag $asset --title "VideoBox $Version" --notes-file $notes --latest --target $branch
if ($LASTEXITCODE -ne 0) { throw 'release creation failed' }

Write-Host 'Verifying latest Release...'
$rel = Invoke-RestMethod "https://api.github.com/repos/xienanbo/videobox/releases/latest"
$latest = $rel.assets | Where-Object name -eq 'VideoBox-Setup.exe' | Select-Object -First 1
Write-Host ("latest tag: {0}" -f $rel.tag_name)
if ($latest) {
    Write-Host ("asset: {0}  size={1}  digest={2}" -f $latest.name, $latest.size, $latest.digest)
} else {
    throw 'latest Release has no VideoBox-Setup.exe asset'
}
if ($rel.tag_name -ne $tag) { throw "latest tag is not $tag" }
