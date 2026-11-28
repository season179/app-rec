#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
cargo build --release --locked
app="dist/App Snapper.app"
mkdir -p "$app/Contents/MacOS"
install -m 644 resources/Info.plist "$app/Contents/Info.plist"
install -m 755 target/release/app-snapper "$app/Contents/MacOS/app-snapper"
codesign --force --sign - --identifier my.season.appsnapper \
    --requirements '=designated => identifier "my.season.appsnapper"' "$app"
codesign --verify --strict "$app"
printf '%s\n' "$app"
