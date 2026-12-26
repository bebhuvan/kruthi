#!/bin/sh
# On a Mac, build Kruthi for Intel and Apple chips and put it into target/kruthi-beta-mac.dmg.
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
export MACOSX_DEPLOYMENT_TARGET=11.0
for chip in aarch64 x86_64; do
    rustup target add "$chip-apple-darwin"
    cargo build --release --locked -p kruthi-app --target "$chip-apple-darwin"
done
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
out=target/kruthi-mac
app="$out/Kruthi.app"
rm -rf "$out"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources/licenses"
lipo -create -output "$app/Contents/MacOS/kruthi" \
    target/aarch64-apple-darwin/release/kruthi target/x86_64-apple-darwin/release/kruthi
strip -x "$app/Contents/MacOS/kruthi"
sed "s/VERSION/$version/" packaging/mac/Info.plist >"$app/Contents/Info.plist"
cp packaging/mac/kruthi.icns "$app/Contents/Resources/"
cp crates/kruthi-app/fonts/*.txt "$app/Contents/Resources/licenses/"
test -s packaging/THIRD-PARTY.txt
cp LICENSE-MIT LICENSE-APACHE packaging/THIRD-PARTY.txt "$app/Contents/Resources/licenses/"
# Without a developer's name. Apple chips refuse programs with no signature at all.
codesign --force --sign - "$app"
codesign --verify --strict "$app"
# To drag the app onto.
ln -s /Applications "$out/Applications"
hdiutil create -quiet -ov -volname Kruthi -srcfolder "$out" -format UDZO target/kruthi-beta-mac.dmg
echo target/kruthi-beta-mac.dmg
