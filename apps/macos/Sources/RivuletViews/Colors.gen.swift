// Generated from apps/colors.toml by `cargo run -p rivulet-doccheck --bin colors`; do not edit.
// What each color means: apps/colors.toml.

import SwiftUI
#if canImport(AppKit)
import AppKit
typealias PlatformColor = NSColor
#else
import UIKit
typealias PlatformColor = UIColor
#endif

/// The color table's colors, each with its light and dark value. Window chrome, sidebar,
/// toolbar and controls are the system's own.
public enum Theme {
    public static let raised = pair(rgb(0xffffff), rgb(0x26262b))
    public static let panel = pair(rgb(0xf4f5f8), rgb(0x29292e))
    public static let raised2 = pair(rgb(0xf2f2f5), rgb(0x2e2e34))
    public static let selected = pair(rgb(0xffffff), rgb(0x3a3a40))
    public static let line = pair(rgb(0x000000, 0.08), rgb(0xffffff, 0.08))
    public static let fill = pair(rgb(0x000000, 0.05), rgb(0xffffff, 0.06))
    public static let t1 = pair(rgb(0x1d1d1f), rgb(0xf2f2f4))
    public static let t2 = pair(rgb(0x3c3c43), rgb(0xc7c7cc))
    public static let t3 = pair(rgb(0x6e6e73), rgb(0xa1a1a8))
    public static let t4 = pair(rgb(0x8e8e93), rgb(0x8a8a91))
    public static let onAccent = pair(rgb(0xffffff), rgb(0xffffff))
    public static let shadow = pair(rgb(0x000000), rgb(0x000000))
    public static let templateInk = pair(rgb(0x000000), rgb(0x000000))
    public static let codePaper = pair(rgb(0xffffff), rgb(0xffffff))
    public static let homeCaption = pair(rgb(0x63656c), rgb(0xb4b6bc))
    public static let iconPlate = pair(rgb(0xf4f4f6), rgb(0xdcdce0))
    public static let menu = pair(rgb(0xf7f7f7), rgb(0x2b2b2b))
    public static let dialog = pair(rgb(0xf5f5f5), rgb(0x333333))
    public static let dialogField = pair(rgb(0xffffff), rgb(0x1f1f1f))
    public static let toolbarSelection = pair(rgb(0x000000, 0.07), rgb(0xffffff, 0.16))
    public static let wallpaperStart = pair(rgb(0xdbe8f7), rgb(0x1a2138))
    public static let wallpaperEnd = pair(rgb(0xf7ede0), rgb(0x3d2b4d))
    public static let debugOutline = pair(rgb(0xff3b30), rgb(0xff453a))
    public static let accent = pair(rgb(0x007aff), rgb(0x0a84ff))
    public static let accentText = pair(rgb(0x0066cc), rgb(0x7cbcff))
    public static let down = pair(rgb(0x1a9fd6), rgb(0x64d2ff))
    public static let up = pair(rgb(0x9b5de5), rgb(0xbf9cff))
    public static let downText = pair(rgb(0x2367b7), rgb(0x89bfff))
    public static let upText = pair(rgb(0x7351b2), rgb(0xc2a7ff))
    public static let downBar = pair(rgb(0x498ce0), rgb(0x75aff5))
    public static let upBar = pair(rgb(0x9878cf), rgb(0xb697ef))
    public static let ok = pair(rgb(0x28b04f), rgb(0x30d158))
    public static let temporary = pair(rgb(0x946400), rgb(0xffd60a))
    public static let watchFill = pair(rgb(0xe9b000), rgb(0xffbf0a))
    public static let onTemporary = pair(rgb(0xffffff), rgb(0x1d1d1f))
    public static let reject = pair(rgb(0xf08c00), rgb(0xff9f0a))
    public static let danger = pair(rgb(0xe5372c), rgb(0xff6961))
    public static let legLocal = pair(rgb(0x4a8a80), rgb(0x7db3aa))
    public static let legNode = pair(rgb(0x5876ad), rgb(0x91a4cf))
    public static let legSite = pair(rgb(0x93699a), rgb(0xc09dc6))
    public static let codeKey = pair(rgb(0x007aff), rgb(0x0a84ff))
    public static let codeString = pair(rgb(0x34c759), rgb(0x30d158))
    public static let codeNumber = pair(rgb(0xff9500), rgb(0xff9f0a))

    static func rgb(_ hex: UInt32, _ alpha: Double = 1) -> PlatformColor {
        let (r, g, b) = (CGFloat((hex >> 16) & 0xff) / 255, CGFloat((hex >> 8) & 0xff) / 255, CGFloat(hex & 0xff) / 255)
        #if canImport(AppKit)
        return NSColor(srgbRed: r, green: g, blue: b, alpha: alpha)
        #else
        return UIColor(red: r, green: g, blue: b, alpha: alpha)
        #endif
    }

    /// A color that follows the appearance it is drawn in.
    static func pair(_ light: PlatformColor, _ dark: PlatformColor) -> Color {
        #if canImport(AppKit)
        Color(
            nsColor: NSColor(name: nil) { appearance in
                appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua ? dark : light
            })
        #else
        Color(uiColor: UIColor { $0.userInterfaceStyle == .dark ? dark : light })
        #endif
    }
}
