#!/bin/bash
set -euo pipefail

if [[ "$(uname -s)" != Darwin || "$(uname -m)" != arm64 ]]; then
    echo "Run this script on Apple Silicon macOS." >&2
    exit 1
fi

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
temp_root="$(cd "${TMPDIR:-/tmp}" && pwd -P)"
case "$temp_root/" in
    "$repo/"*) echo "TMPDIR must be outside the repository." >&2; exit 1 ;;
esac
work="$(mktemp -d "$temp_root/mobamac-dmg.XXXXXXXX")"
trap 'rm -rf -- "$work"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

cd "$repo"
version="$(sed -n '/^\[workspace\.package\]/,/^\[/{s/^version = "\([^"]*\)"/\1/p;}' "$repo/Cargo.toml")"
if [[ -z "$version" ]]; then
    echo "Failed to read workspace version from Cargo.toml." >&2
    exit 1
fi
cargo build --release --locked -p mobamac-desktop
target_dir="$(cargo metadata --format-version 1 --no-deps --locked |
    /usr/bin/plutil -extract target_directory raw -o - -)"
binary="$target_dir/release/mobamac-desktop"
if [[ "$(/usr/bin/lipo -archs "$binary")" != arm64 ]]; then
    echo "Expected an arm64 release executable." >&2
    exit 1
fi

stage="$work/staging"
app="$stage/MobaMac.app"
contents="$app/Contents"
mkdir -p "$contents/MacOS" "$contents/Resources"
install -m 755 "$binary" "$contents/MacOS/mobamac-desktop"
ln -s /Applications "$stage/Applications"

cat > "$contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>MobaMac</string>
    <key>CFBundleDisplayName</key><string>MobaMac</string>
    <key>CFBundleIdentifier</key><string>com.mobamac.desktop</string>
    <key>CFBundleExecutable</key><string>mobamac-desktop</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>${version}</string>
    <key>CFBundleVersion</key><string>2</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>LSMinimumSystemVersion</key><string>13.0</string>
</dict>
</plist>
PLIST

generate_icon() {
    local iconset="$work/AppIcon.iconset" size
    mkdir "$iconset" || return 1
    cat > "$work/icon.swift" <<'SWIFT'
import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers

let canvas = CGRect(x: 0, y: 0, width: 1024, height: 1024)
let colorSpace = CGColorSpace(name: CGColorSpace.sRGB)!
let context = CGContext(data: nil, width: Int(canvas.width), height: Int(canvas.height),
                        bitsPerComponent: 8, bytesPerRow: 0, space: colorSpace,
                        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
let tile = CGPath(roundedRect: canvas.insetBy(dx: 92, dy: 92),
                  cornerWidth: 180, cornerHeight: 180, transform: nil)

context.saveGState()
context.addPath(tile)
context.clip()
let gradient = CGGradient(colorSpace: colorSpace, colorComponents: [
    0.12, 0.22, 0.36, 1, 0.04, 0.08, 0.16, 1,
], locations: [0, 1], count: 2)!
context.drawLinearGradient(gradient, start: CGPoint(x: 0, y: 1024),
                           end: CGPoint(x: 700, y: 0),
                           options: [.drawsBeforeStartLocation, .drawsAfterEndLocation])
context.addPath(tile)
context.setStrokeColor(red: 0.56, green: 0.73, blue: 1, alpha: 0.30)
context.setLineWidth(8)
context.strokePath()
context.restoreGState()

context.setStrokeColor(red: 0.74, green: 0.89, blue: 1, alpha: 1)
context.setLineWidth(55)
context.setLineCap(.round)
context.setLineJoin(.round)
context.move(to: CGPoint(x: 322, y: 627))
context.addLine(to: CGPoint(x: 450, y: 512))
context.addLine(to: CGPoint(x: 322, y: 397))
context.move(to: CGPoint(x: 529, y: 397))
context.addLine(to: CGPoint(x: 698, y: 397))
context.strokePath()

let url = URL(fileURLWithPath: CommandLine.arguments[1])
let png = CGImageDestinationCreateWithURL(url as CFURL, UTType.png.identifier as CFString, 1, nil)!
CGImageDestinationAddImage(png, context.makeImage()!, nil)
guard CGImageDestinationFinalize(png) else { exit(1) }
SWIFT
    /usr/bin/swift -module-cache-path "$work/swift-cache" "$work/icon.swift" "$work/icon.png" || return 1
    for size in 16 32 128 256 512; do
        /usr/bin/sips -z "$size" "$size" "$work/icon.png" \
            --out "$iconset/icon_${size}x${size}.png" >/dev/null || return 1
        /usr/bin/sips -z "$((size * 2))" "$((size * 2))" "$work/icon.png" \
            --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null || return 1
    done
    /usr/bin/iconutil -c icns "$iconset" -o "$work/AppIcon.icns" &&
        [[ -s "$work/AppIcon.icns" ]]
}

if generate_icon; then
    install -m 644 "$work/AppIcon.icns" "$contents/Resources/AppIcon.icns"
    /usr/bin/plutil -insert CFBundleIconFile -string AppIcon "$contents/Info.plist"
else
    echo "AppIcon generation failed. macOS will use its default app icon." >&2
fi

/usr/bin/plutil -lint "$contents/Info.plist"
/usr/bin/codesign --force --deep --sign - "$app"
/usr/bin/codesign --verify --deep --strict "$app"

name="MobaMac-${version}-arm64.dmg"
/usr/bin/hdiutil create -volname "MobaMac" -srcfolder "$stage" -ov -format UDZO "$work/$name"
/usr/bin/hdiutil verify "$work/$name"
mkdir -p "$repo/dist"
mv -f "$work/$name" "$repo/dist/$name"
/usr/bin/stat -f '%N (%z bytes)' "$repo/dist/$name"
