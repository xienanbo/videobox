$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$dst = 'C:\Program Files\VideoBox'
New-Item -ItemType Directory -Force -Path $dst | Out-Null
Copy-Item (Join-Path $root 'target\release\videobox.exe') "$dst\videobox.exe" -Force
Copy-Item (Join-Path $root 'assets\VideoBox.ico') "$dst\VideoBox.ico" -Force
"installed to $dst"
Get-ChildItem $dst | Select-Object Name, Length | Format-Table -AutoSize | Out-String
