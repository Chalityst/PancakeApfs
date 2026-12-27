#!/bin/bash
# Run on macOS after changing the logo. Draws AppIcon.icns from the shapes in Pages.swift.
set -euo pipefail
cd "$(dirname "$0")/.."
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
mkdir "$TMP/AppIcon.iconset"
cat > "$TMP/main.swift" <<'SWIFT'
import AppKit
import SwiftUI

@MainActor func draw(_ pixels: Int, _ name: String) throws {
    // The tile is 824 of 1024 pixels. Small icons get less margin and a bigger stack, to stay readable.
    let small = pixels <= 32
    let tile = CGFloat(pixels) * (small ? 0.875 : 824 / 1024)
    let icon = RoundedRectangle(cornerRadius: tile * 0.225, style: .continuous)
        .fill(AppBadge.gradient)
        .overlay(PancakeStack().fill(.white, style: FillStyle(eoFill: true)).scaleEffect(small ? 1.25 : 1))
        .frame(width: tile, height: tile)
        .frame(width: CGFloat(pixels), height: CGFloat(pixels))
    let image = NSBitmapImageRep(cgImage: ImageRenderer(content: icon).cgImage!)
    try image.representation(using: .png, properties: [:])!
        .write(to: URL(fileURLWithPath: "\(CommandLine.arguments[1])/icon_\(name).png"))
}

try MainActor.assumeIsolated {
    for size in [16, 32, 128, 256, 512] {
        try draw(size, "\(size)x\(size)")
        try draw(size * 2, "\(size)x\(size)@2x")
    }
}
SWIFT
swiftc -o "$TMP/draw" "$TMP/main.swift" Sources/PancakeApfs/{Pages,Style,Drives}.swift
"$TMP/draw" "$TMP/AppIcon.iconset"
iconutil -c icns -o Resources/AppIcon.icns "$TMP/AppIcon.iconset"
echo "Made Resources/AppIcon.icns"
