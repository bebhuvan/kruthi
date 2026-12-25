#!/bin/sh
# Build Kruthi and put what is needed to install it into target/kruthi-linux-ARCH.tar.gz.
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
if command -v cargo-zigbuild >/dev/null; then
    # So that it also runs on systems older than this one.
    target="$(uname -m)-unknown-linux-gnu"
    cargo zigbuild --release --locked -p kruthi-app --target "$target.2.31"
    built="target/$target/release/kruthi"
else
    cargo build --release --locked -p kruthi-app
    built=target/release/kruthi
fi
name="kruthi-linux-$(uname -m)"
out="target/$name"
rm -rf "$out"
mkdir -p "$out/licenses"
cp "$built" packaging/linux/kruthi.desktop packaging/linux/install.sh "$out/"
cp crates/kruthi-app/assets/icon-256.png "$out/kruthi.png"
cp crates/kruthi-app/fonts/*.txt "$out/licenses/"
strip "$out/kruthi"
tar -C target -czf "target/$name.tar.gz" "$name"
echo "target/$name.tar.gz"
