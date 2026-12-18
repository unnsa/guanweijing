#!/bin/bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
ASSETS_GEN="$REPO_ROOT/rust/xj_render_poc/sale/assets/_dreamina/gen"

if [ ! -d "$ASSETS_GEN" ]; then
  echo "找不到素材目录：$ASSETS_GEN" >&2
  exit 1
fi

APP="$SCRIPT_DIR/build/观微镜Mac.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources/assets/gen"
cp -R "$ASSETS_GEN/." "$APP/Contents/Resources/assets/gen/"

cat > "$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>观微镜Mac</string>
  <key>CFBundleDisplayName</key><string>观微镜</string>
  <key>CFBundleIdentifier</key><string>com.guanweijing.mac</string>
  <key>CFBundleVersion</key><string>1.0</string>
  <key>CFBundleShortVersionString</key><string>1.0</string>
  <key>CFBundleExecutable</key><string>GuanWeiJingMac</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>LSUIElement</key><true/>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSPrincipalClass</key><string>NSApplication</string>
</dict>
</plist>
PLIST

echo "编译中..."
xcrun swiftc \
  -O -whole-module-optimization \
  -target arm64-apple-macos13.0 \
  -framework AppKit -framework CoreGraphics -framework ImageIO -framework QuartzCore -framework IOKit \
  -o "$APP/Contents/MacOS/GuanWeiJingMac" \
  "$SCRIPT_DIR"/Sources/*.swift

codesign --force --deep --sign - "$APP" >/dev/null 2>&1 || true
echo "已生成：$APP"