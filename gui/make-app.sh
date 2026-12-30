#!/bin/bash
# Build "Sayo Pad.app" (macOS) so the app can be started from Finder, Spotlight or the Dock.
#
#   ./make-app.sh              installs into ~/Applications
#   ./make-app.sh /Applications   or any other folder
#
# Run it again after changing the code to update the installed app.
set -euo pipefail

if [[ "$(uname)" != "Darwin" ]]; then
    echo "make-app.sh builds a macOS app bundle; on Linux use: cargo install --path gui" >&2
    exit 1
fi

cd "$(dirname "$0")"
# Homebrew's rustup is keg-only, so cargo may not be on PATH yet
export PATH="/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:$PATH"
command -v cargo >/dev/null || { echo "cargo not found; install Rust first (see README.md)" >&2; exit 1; }

DEST="${1:-$HOME/Applications}"
APP="$DEST/Sayo Pad.app"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
ID="local.sayo-pad"   # fixed, so macOS keeps the Input Monitoring permission across updates

echo "==> Building release binary"
cargo build --release

echo "==> Assembling $APP"
mkdir -p "$DEST"
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
B="$STAGE/Sayo Pad.app/Contents"
mkdir -p "$B/MacOS" "$B/Resources"
cp target/release/sayo-gui "$B/MacOS/sayo-gui"

# icon: assets/icon.png (1024 px) -> every size macOS wants -> .icns
ICONSET="$STAGE/AppIcon.iconset"
mkdir -p "$ICONSET"
for s in 16 32 128 256 512; do
    sips -z $s $s assets/icon.png --out "$ICONSET/icon_${s}x${s}.png" >/dev/null
    sips -z $((s * 2)) $((s * 2)) assets/icon.png --out "$ICONSET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$B/Resources/AppIcon.icns"

cat > "$B/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>               <string>Sayo Pad</string>
    <key>CFBundleDisplayName</key>        <string>Sayo Pad</string>
    <key>CFBundleIdentifier</key>         <string>$ID</string>
    <key>CFBundleExecutable</key>         <string>sayo-gui</string>
    <key>CFBundleIconFile</key>           <string>AppIcon</string>
    <key>CFBundlePackageType</key>        <string>APPL</string>
    <key>CFBundleVersion</key>            <string>$VERSION</string>
    <key>CFBundleShortVersionString</key> <string>$VERSION</string>
    <key>LSMinimumSystemVersion</key>     <string>11.0</string>
    <key>LSApplicationCategoryType</key>  <string>public.app-category.utilities</string>
    <key>NSHighResolutionCapable</key>    <true/>
</dict>
</plist>
PLIST
plutil -lint "$B/Info.plist" >/dev/null

# Ad-hoc signature: required on Apple Silicon, and gives macOS a stable identity to attach
# permissions to. (Not notarised; fine for an app you build yourself.)
codesign --force --sign - --identifier "$ID" "$STAGE/Sayo Pad.app"

# replace the old copy only now that the new one is complete
rm -rf "$APP"
mv "$STAGE/Sayo Pad.app" "$APP"
touch "$APP"   # make Finder/Dock pick up a changed icon

echo "==> Installed $APP (version $VERSION)"
echo "Open it from Finder, Spotlight or Launchpad. The first time it connects, macOS may ask"
echo "you to allow Input Monitoring for Sayo Pad (System Settings > Privacy & Security)."
