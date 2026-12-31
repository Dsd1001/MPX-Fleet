# Installs the client on a clean Windows, starts it, and removes it again.
$ErrorActionPreference = "Stop"
$version = (Select-String -Path Cargo.toml -Pattern '^version = "([0-9.]+)"').Matches[0].Groups[1].Value
$setup = (Resolve-Path "dist/MPX-Fleet-$version-Windows-Setup.exe").Path
$dir = Join-Path $env:LOCALAPPDATA "Programs\MPX Fleet"
$app = Join-Path $dir "MPX-Fleet.exe"
function Install { $p = Start-Process $setup -ArgumentList "/S" -Wait -PassThru; if ($p.ExitCode) { throw "Installer: $($p.ExitCode)" } }
function Running($name) { @(Get-Process $name -ErrorAction SilentlyContinue).Count }
function Until($what, [scriptblock]$check) { foreach ($i in 1..60) { if (& $check) { "ok   $what"; return }; Start-Sleep -Milliseconds 500 }; throw "FAILED $what" }

Install
Until "installed" { (Test-Path $app) -and (Test-Path "$dir\core\mpx-fleet.exe") }
Start-Process $app
Until "the app and its core run" { (Running "MPX-Fleet") -eq 2 }
Start-Sleep 8
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$image = New-Object System.Drawing.Bitmap $b.Width, $b.Height
[System.Drawing.Graphics]::FromImage($image).CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
$image.Save("$PWD\screen.png")
Start-Process $app -Wait
Until "a second start leaves one running" { (Running "MPX-Fleet") -eq 2 }
Install
Until "installing again ends the old one" { (Running "MPX-Fleet") -eq 0 }
Start-Process $app -ArgumentList "--hidden"
Until "started hidden" { (Running "MPX-Fleet") -eq 2 }
Start-Process $app -ArgumentList "--quit" -Wait
Until "quit" { (Running "MPX-Fleet") -eq 0 }
Start-Process "$dir\Uninstall.exe" -ArgumentList "/S" -Wait
Until "removed" { -not (Test-Path $app) }
