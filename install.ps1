$ErrorActionPreference = 'Stop'
$dst = 'C:\Program Files\VideoBox'
New-Item -ItemType Directory -Force -Path $dst | Out-Null
Copy-Item 'C:\workspace-cc\videobox\target\release\videobox.exe' "$dst\videobox.exe" -Force
Copy-Item 'C:\workspace-cc\videobox\assets\VideoBox.ico' "$dst\VideoBox.ico" -Force
"installed to $dst"
Get-ChildItem $dst | Select-Object Name, Length | Format-Table -AutoSize | Out-String
