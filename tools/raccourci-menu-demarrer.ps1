# Cree le raccourci "SpatialHub" dans le menu Demarrer (liste "Toutes les applications").
# Windows ne permet pas d'epingler par script : clic droit sur le raccourci > Epingler.
$exe = Join-Path $PSScriptRoot '..\target\release\spatialhub.exe' | Resolve-Path
$dir = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'
$lnk = Join-Path $dir 'SpatialHub.lnk'
$shell = New-Object -ComObject WScript.Shell
$s = $shell.CreateShortcut($lnk)
$s.TargetPath = $exe.Path
$s.WorkingDirectory = Split-Path $exe.Path
$s.IconLocation = "$($exe.Path),0"
$s.Description = 'Son spatial pour tout le PC'
$s.Save()
Write-Host "Raccourci cree : $lnk"
