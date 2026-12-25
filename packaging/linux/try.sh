#!/bin/sh
# Open the packaged app on a screen of its own, and save a picture of it to target/window.png.
set -eu
cd "$(dirname "$0")/../.."
KRUTHI_HOME=$(mktemp -d)
export KRUTHI_HOME
place=$(mktemp -d)
tar -C "$place" -xzf "target/kruthi-linux-$(uname -m).tar.gz"
KRUTHI="$place/kruthi-linux-$(uname -m)/kruthi" xvfb-run -a -s "-screen 0 1440x900x24" sh -eu -c '
    "$KRUTHI" &
    app=$!
    sleep 10
    import -window root target/window.png
    # Fails if the app has already ended.
    kill "$app"
'
test -f "$KRUTHI_HOME/library.sqlite"
# Most of what is seen has to be the colour of a page.
seen=$(convert target/window.png -sample 19x19! txt:- | grep -ci "#ffffff")
echo "$seen of 361 points have the colour of a page."
test "$seen" -gt 180
