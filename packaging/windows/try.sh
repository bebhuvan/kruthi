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
    # Most of what is seen has to be the colour of a page.
    $points = foreach ($x in 1..19) { foreach ($y in 1..19) {
        $picture.GetPixel($area.Width * $x / 20, $area.Height * $y / 20).ToArgb() -band 0xffffff
    } }
    $page = @($points | Where-Object { $_ -eq 0xffffff }).Count
    Write-Output "$page of $($points.Count) points have the colour of a page."
    if ($page -lt $points.Count / 2) { throw "The window cannot be seen." }
    $app.CloseMainWindow() | Out-Null
    if (-not $app.WaitForExit(10000)) { throw "Kruthi did not close." }
    if ($app.ExitCode -ne 0) { throw "Kruthi ended with an error." }
'
test -f "$KRUTHI_HOME/library.sqlite"
