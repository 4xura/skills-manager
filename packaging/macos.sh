#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
cargo build --release --locked
bundle="dist/macos/Skills Manager.app"
mkdir -p "$bundle/Contents/MacOS" "$bundle/Contents/Resources"
cp "${CARGO_TARGET_DIR:-target}/release/skills-manager" "$bundle/Contents/MacOS/skills-manager"
cp assets/skills-manager.icns "$bundle/Contents/Resources/"
cp LICENSE "$bundle/Contents/Resources/LICENSE.txt"
cp packaging/Info.plist "$bundle/Contents/"
codesign --force --sign - "$bundle"
codesign --verify --strict "$bundle"
printf '%s\n' "$bundle"
