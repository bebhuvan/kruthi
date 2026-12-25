#!/bin/sh
# Open the packaged app, and save a picture of the screen to target/window.png.
set -eu
cd "$(dirname "$0")/../.."
KRUTHI_HOME=$(cygpath -w "$(mktemp -d)")
export KRUTHI_HOME
powershell -NoProfile -Command '
    $ErrorActionPreference = "Stop"
    $app = Start-Process target/kruthi-windows/Kruthi/Kruthi.exe -PassThru
    Start-Sleep 15
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    $area = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $picture = New-Object System.Drawing.Bitmap $area.Width, $area.Height
    $canvas = [System.Drawing.Graphics]::FromImage($picture)
    $canvas.CopyFromScreen($area.Location, [System.Drawing.Point]::Empty, $area.Size)
    $picture.Save("$PWD\target\window.png")
    if ($app.HasExited) { throw "Kruthi closed by itself." }
    $app.CloseMainWindow() | Out-Null
    if (-not $app.WaitForExit(10000)) { throw "Kruthi did not close." }
    if ($app.ExitCode -ne 0) { throw "Kruthi ended with an error." }
'
test -f "$KRUTHI_HOME/library.sqlite"
