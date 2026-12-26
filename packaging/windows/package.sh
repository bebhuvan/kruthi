#!/bin/sh
# On Windows, in Git Bash, build Kruthi and put it into target/kruthi-beta-windows.zip.
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
target=x86_64-pc-windows-msvc
# So that nothing else has to be installed first.
export RUSTFLAGS="-C target-feature=+crt-static"
cargo build --release --locked -p kruthi-app --target "$target"
out=target/kruthi-windows/Kruthi
rm -rf target/kruthi-windows target/kruthi-beta-windows.zip
mkdir -p "$out/licenses"
cp "target/$target/release/kruthi.exe" "$out/Kruthi.exe"
cp crates/kruthi-app/fonts/*.txt "$out/licenses/"
test -s packaging/THIRD-PARTY.txt
cp LICENSE-MIT LICENSE-APACHE packaging/THIRD-PARTY.txt "$out/licenses/"
powershell -NoProfile -Command \
    "Compress-Archive -Path target/kruthi-windows/Kruthi -DestinationPath target/kruthi-beta-windows.zip"
echo target/kruthi-beta-windows.zip
