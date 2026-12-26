#!/bin/sh
# Build the app's Rust code for Android and put it where Gradle looks for it.
#
#     packaging/android/build-native.sh arm64-v8a armeabi-v7a x86_64
#
# Needs ANDROID_NDK_HOME, and the Rust target of each kind of phone (rustup target add).
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
# The oldest Android the app runs on, as in android/app/build.gradle.kts.
api=26
tools=$(echo "$ANDROID_NDK_HOME"/toolchains/llvm/prebuilt/*/bin)
out=android/app/src/main/jniLibs
rm -rf "$out"
for abi in "$@"; do
    case $abi in
        arm64-v8a) target=aarch64-linux-android clang=aarch64-linux-android ;;
        armeabi-v7a) target=armv7-linux-androideabi clang=armv7a-linux-androideabi ;;
        x86_64) target=x86_64-linux-android clang=x86_64-linux-android ;;
        *) echo "unknown kind of phone: $abi" >&2; exit 2 ;;
    esac
    name=$(echo "$target" | tr - _)
    upper=$(echo "$name" | tr '[:lower:]' '[:upper:]')
    # Newer phones have memory pages of 16 KB, which the library must be laid out for.
    env "CC_$name=$tools/$clang$api-clang" \
        "AR_$name=$tools/llvm-ar" \
        "CARGO_TARGET_${upper}_LINKER=$tools/$clang$api-clang" \
        "CARGO_TARGET_${upper}_RUSTFLAGS=-C link-arg=-Wl,-z,max-page-size=16384" \
        cargo build --release --locked -p kruthi-android --target "$target"
    mkdir -p "$out/$abi"
    "$tools/llvm-strip" --strip-unneeded -o "$out/$abi/libkruthi.so" \
        "target/$target/release/libkruthi.so"
done
# The licences of Kruthi, of its typefaces and of the software inside it go into the app.
licences=android/app/src/main/assets/licenses
rm -rf "$licences"
mkdir -p "$licences"
test -s packaging/THIRD-PARTY.txt
cp LICENSE-MIT LICENSE-APACHE packaging/THIRD-PARTY.txt crates/kruthi-app/fonts/*.txt "$licences/"
ls -l "$out"/*
