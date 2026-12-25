#!/bin/sh
# Install Kruthi for this user, or remove it with `./install.sh --remove`. Books and
# reading places are in ~/.local/share/kruthi and are never touched.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
bin="$HOME/.local/bin"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
desktop="$data/applications/kruthi.desktop"
icon="$data/icons/hicolor/256x256/apps/kruthi.png"
if [ "${1:-}" = "--remove" ]; then
    rm -f "$bin/kruthi" "$desktop" "$icon"
    echo "Kruthi is removed. Your books are still in $data/kruthi."
    exit 0
fi
install -Dm755 "$here/kruthi" "$bin/kruthi"
install -Dm644 "$here/kruthi.png" "$icon"
mkdir -p "$(dirname "$desktop")"
# The full path, because ~/.local/bin is not always searched.
sed "s|^Exec=kruthi|Exec=\"$bin/kruthi\"|" "$here/kruthi.desktop" > "$desktop"
update-desktop-database "$data/applications" 2>/dev/null || true
gtk-update-icon-cache -q "$data/icons/hicolor" 2>/dev/null || true
echo "Kruthi is installed. Open it from your applications, or run $bin/kruthi."
