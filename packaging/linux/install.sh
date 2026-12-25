#!/bin/sh
# Install Kruthi for this user, or remove it with `./install.sh --remove`. Books and
# reading places are in ~/.local/share/kruthi and are never touched.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
bin="$HOME/.local/bin"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
desktop="$data/applications/kruthi.desktop"
icons="$data/icons/hicolor"
# The small ones are drawn for their size, not shrunk.
sizes="16 24 32 48 64 128 256 512"
refresh() {
    update-desktop-database "$data/applications" 2>/dev/null || true
    gtk-update-icon-cache -q "$icons" 2>/dev/null || true
}
case "${1:-}" in
"" | --remove) ;;
*)
    echo "Use ./install.sh to install Kruthi, or ./install.sh --remove to remove it." >&2
    exit 2
    ;;
esac
if [ "${1:-}" = "--remove" ]; then
    rm -f "$bin/kruthi" "$desktop"
    for size in $sizes; do rm -f "$icons/${size}x$size/apps/kruthi.png"; done
    refresh
    echo "Kruthi is removed. Your books are still in $data/kruthi."
    exit 0
fi
install -Dm755 "$here/kruthi" "$bin/kruthi"
for size in $sizes; do
    install -Dm644 "$here/icons/icon-$size.png" "$icons/${size}x$size/apps/kruthi.png"
done
mkdir -p "$(dirname "$desktop")"
# The full path, because ~/.local/bin is not always searched.
while IFS= read -r line; do
    case "$line" in
    Exec=kruthi*) printf 'Exec="%s"%s\n' "$bin/kruthi" "${line#Exec=kruthi}" ;;
    *) printf '%s\n' "$line" ;;
    esac
done < "$here/kruthi.desktop" > "$desktop"
refresh
echo "Kruthi is installed. Open it from your applications, or run $bin/kruthi."
