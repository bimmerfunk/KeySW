#!/bin/sh
# Build a universal KeySW.app and zip it. Run on macOS from the repo root.
set -eu
rustup target add aarch64-apple-darwin x86_64-apple-darwin
cargo build --release -p keysw-mac --target aarch64-apple-darwin
cargo build --release -p keysw-mac --target x86_64-apple-darwin
APP=target/KeySW.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
lipo -create -output "$APP/Contents/MacOS/keysw-mac" \
  target/aarch64-apple-darwin/release/keysw-mac \
  target/x86_64-apple-darwin/release/keysw-mac
cp crates/keysw-mac/macos/Info.plist "$APP/Contents/Info.plist"
cp crates/keysw-mac/macos/KeySW.icns "$APP/Contents/Resources/KeySW.icns"
# Ad-hoc signature: no Apple Developer account needed, but macOS asks to
# confirm the first launch and Accessibility must be re-granted after updates.
codesign --force --deep --sign - "$APP"
ditto -c -k --keepParent "$APP" target/KeySW-mac.zip
echo "built target/KeySW-mac.zip"
