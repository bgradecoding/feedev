#!/bin/sh
# macOS 앱 묶음(FEEDEV.app)을 만든다. 묶음에는 데스크톱 앱, 서버, 브라우저용 검토 화면이 함께 들어간다.
# 앱을 열면 이 컴퓨터의 서버가 함께 뜨고, 닫으면 함께 꺼진다. PostgreSQL 은 이 컴퓨터에 떠 있어야 한다.
#
# 쓰는 법: tools/package-macos.sh            → dist/FEEDEV.app (배포용 빌드)
#          tools/package-macos.sh debug      → dist/debug/FEEDEV.app (확인용 빌드)
#
# 이 컴퓨터에서 쓰는 서명(ad-hoc)만 한다. 다른 사람의 Mac에 나눠 주려면 Developer ID 서명과 공증이 따로 필요하다.
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
PLATFORM=$(dirname "$HERE")
PROFILE="${1:-release}"
cd "$PLATFORM"

case "$PROFILE" in
  release) cargo build --locked --release -p feedev-desktop -p feedev-server; BIN="$PLATFORM/target/release"; OUT="$PLATFORM/dist" ;;
  debug) cargo build --locked -p feedev-desktop -p feedev-server; BIN="$PLATFORM/target/debug"; OUT="$PLATFORM/dist/debug" ;;
  *) echo "쓰는 법: $0 [release|debug]" >&2; exit 1 ;;
esac

FINAL="$OUT/FEEDEV.app"
# 새 묶음은 옆에 만들어 놓고 다 된 뒤에 바꿔치기한다. 앱이 열려 있을 때 다시 묶어도 쓰던 앱이 깨지지 않는다
# (열려 있던 앱은 예전 것으로 계속 돌고, 다시 열면 새 것이 뜬다)
APP="$OUT/.FEEDEV.app.new"
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources/app"
cp "$BIN/feedev" "$BIN/feedev-server" "$APP/Contents/MacOS/"
# 검토 페이지(shell/). 묶음 안에서는 Resources/app 에 둔다(앱이 서버를 띄울 때 이 폴더를 넘긴다)
cp "$PLATFORM"/shell/index.html "$PLATFORM"/shell/*.js "$PLATFORM"/shell/*.css "$APP/Contents/Resources/app/"

# 아이콘은 한 번 그려 두고 다시 쓴다
ICON="$PLATFORM/dist/AppIcon.icns"
if [ ! -f "$ICON" ]; then
  WORK=$(mktemp -d)
  python3 "$HERE/make-icon.py" "$WORK/icon.png"
  mkdir "$WORK/AppIcon.iconset"
  for size in 16 32 128 256 512; do
    sips -z "$size" "$size" "$WORK/icon.png" --out "$WORK/AppIcon.iconset/icon_${size}x${size}.png" >/dev/null
    sips -z "$((size * 2))" "$((size * 2))" "$WORK/icon.png" --out "$WORK/AppIcon.iconset/icon_${size}x${size}@2x.png" >/dev/null
  done
  mkdir -p "$PLATFORM/dist"
  iconutil -c icns "$WORK/AppIcon.iconset" -o "$ICON"
  cp "$WORK/icon.png" "$PLATFORM/dist/AppIcon.png"
  rm -rf "$WORK"
fi
cp "$ICON" "$APP/Contents/Resources/AppIcon.icns"

cat >"$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>ko</string>
  <key>CFBundleDisplayName</key><string>FEEDEV</string>
  <key>CFBundleExecutable</key><string>feedev</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundleIdentifier</key><string>io.wabs.feedev</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>FEEDEV</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
  <!-- 가운데 웹뷰가 이 컴퓨터의 서버(http://127.0.0.1)를 연다. 이 컴퓨터와 안쪽 망으로 가는 http 만 허용한다 -->
  <key>NSAppTransportSecurity</key>
  <dict>
    <key>NSAllowsLocalNetworking</key><true/>
  </dict>
  <!-- 프로젝트의 설계 저장소 폴더가 문서·데스크탑·다운로드 폴더 아래에 있으면 macOS가 접근을 물을 때 이 글을 보인다 -->
  <key>NSDocumentsFolderUsageDescription</key><string>프로젝트로 등록한 설계 저장소 폴더를 읽고, 그 폴더의 data/ 에 피드백 세션 기록을 씁니다.</string>
  <key>NSDesktopFolderUsageDescription</key><string>프로젝트로 등록한 설계 저장소 폴더를 읽고, 그 폴더의 data/ 에 피드백 세션 기록을 씁니다.</string>
  <key>NSDownloadsFolderUsageDescription</key><string>프로젝트로 등록한 설계 저장소 폴더를 읽고, 자료실에서 내려받은 파일을 저장합니다.</string>
</dict>
</plist>
PLIST

codesign --force --deep --sign - "$APP" 2>/dev/null
rm -rf "$OUT/.FEEDEV.app.old"
[ -d "$FINAL" ] && mv "$FINAL" "$OUT/.FEEDEV.app.old"
mv "$APP" "$FINAL"
rm -rf "$OUT/.FEEDEV.app.old"
echo "만들었습니다: $FINAL ($(du -sh "$FINAL" | cut -f1))"
if pgrep -f "$FINAL/Contents/MacOS/feedev\$" >/dev/null 2>&1; then
  echo "앱이 열려 있습니다. 닫았다가 다시 열면 새 버전이 뜹니다."
fi
