#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
RELEASE_DIR="$ROOT/release"
APP_DIR="$RELEASE_DIR/VYP.app"
DMG_PATH="$RELEASE_DIR/VYP.dmg"

mkdir -p "$RELEASE_DIR"
rm -rf "$APP_DIR" "$DMG_PATH"

mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Frameworks" "$APP_DIR/Contents/Resources"

BIN_SRC="$ROOT/apps/macos/.build/release/VYP"
if [ ! -f "$BIN_SRC" ]; then
    BIN_SRC="$(find "$ROOT/apps/macos/.build" -type f -name VYP -path "*/Release/*" | head -n 1)"
fi

cp -f "$BIN_SRC" "$APP_DIR/Contents/MacOS/VYP"
strip -x "$APP_DIR/Contents/MacOS/VYP" 2>/dev/null || true
chmod +x "$APP_DIR/Contents/MacOS/VYP"

cp -f "$ROOT/target/release/libvyp_ffi.dylib" "$APP_DIR/Contents/Frameworks/libvyp_ffi.dylib"
install_name_tool -id "@rpath/libvyp_ffi.dylib" "$APP_DIR/Contents/Frameworks/libvyp_ffi.dylib"

OLD_DEP="$(otool -L "$APP_DIR/Contents/MacOS/VYP" | awk '/libvyp_ffi/{print $1}' | head -n 1)"
if [ -n "$OLD_DEP" ] && [ "$OLD_DEP" != "@rpath/libvyp_ffi.dylib" ]; then
    install_name_tool -change "$OLD_DEP" "@rpath/libvyp_ffi.dylib" "$APP_DIR/Contents/MacOS/VYP"
fi

cp -f "$ROOT/apps/macos/Info.plist" "$APP_DIR/Contents/Info.plist"
cp -f "$ROOT/apps/macos/Resources/AppIcon.icns" "$APP_DIR/Contents/Resources/AppIcon.icns"
cp -f "$ROOT/apps/macos/Resources/VypDocIcon.icns" "$APP_DIR/Contents/Resources/VypDocIcon.icns"
cp -f "$ROOT/assets/vyp_brand_master.png" "$APP_DIR/Contents/Resources/vyp_brand_master.png"

codesign --force --deep --sign - "$APP_DIR"

# Create styled DMG with custom Retina background
DMG_STAGING="$(mktemp -d)"
DMG_RW="$RELEASE_DIR/VYP_rw.dmg"
rm -f "$DMG_RW"
cp -R "$APP_DIR" "$DMG_STAGING/VYP.app"
ln -s /Applications "$DMG_STAGING/Applications"
mkdir -p "$DMG_STAGING/.background"
cp -f "$ROOT/assets/dmg_background.png" "$DMG_STAGING/.background/bg.png"

hdiutil create -volname "VYP 3.0" -srcfolder "$DMG_STAGING" -fs HFS+ -format UDRW -ov "$DMG_RW" >/dev/null
rm -rf "$DMG_STAGING"

MOUNT_DIR="$(hdiutil attach -readwrite -noverify -noautoopen "$DMG_RW" | awk '/\/Volumes\/VYP 3.0/{for(i=3;i<=NF;i++) printf $i (i==NF?"":" "); print ""}')"
if [ -n "$MOUNT_DIR" ]; then
    osascript <<APPLESCRIPT || true
tell application "Finder"
    tell disk "VYP 3.0"
        open
        set current view of container window to icon view
        set toolbar visible of container window to false
        set statusbar visible of container window to false
        set the bounds of container window to {160, 120, 820, 520}
        set viewOptions to the icon view options of container window
        set arrangement of viewOptions to not arranged
        set icon size of viewOptions to 112
        set background picture of viewOptions to file ".background:bg.png"
        set position of item "VYP.app" of container window to {180, 195}
        set position of item "Applications" of container window to {480, 195}
        close
        open
        update without registering applications
    end tell
end tell
APPLESCRIPT
    sync
    hdiutil detach "$MOUNT_DIR" -quiet || hdiutil detach "$MOUNT_DIR" -force -quiet || true
fi

hdiutil convert "$DMG_RW" -format UDZO -imagekey zlib-level=9 -ov -o "$DMG_PATH" >/dev/null
rm -f "$DMG_RW"

echo "Packaged:"
du -sh "$APP_DIR" "$DMG_PATH"
otool -L "$APP_DIR/Contents/MacOS/VYP"
