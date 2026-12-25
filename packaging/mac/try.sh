#!/bin/sh
# Open the packaged app from its disk image, and save a picture of the screen to target/window.png.
set -eu
cd "$(dirname "$0")/../.."
KRUTHI_HOME=$(mktemp -d)
export KRUTHI_HOME
place=$(mktemp -d)
hdiutil attach -quiet -nobrowse -mountpoint "$place" target/kruthi-beta-mac.dmg
"$place/Kruthi.app/Contents/MacOS/kruthi" &
app=$!
sleep 15
screencapture -x target/window.png || true
# Fails if the app has already ended.
kill "$app"
test -f "$KRUTHI_HOME/library.sqlite"
sleep 2
hdiutil detach -quiet "$place" || true
