// Generated from apps/colors.toml by `cargo run -p rivulet-doccheck --bin colors`; do not edit.
// What each color means: apps/colors.toml.

import SwiftUI

/// The colors the gradient setting moves (`Wash`), as the table has them.
public enum WashColor: String, CaseIterable, Sendable {
    case page, homePage, overviewTop, overviewMiddle, overviewBase, homeCard, trafficWashDown, trafficWashUp, glowDown, glowUp, glowDownQuiet, glowUpQuiet, sidebarTop, sidebarMiddle

    var source: WashSource {
        switch self {
        case .page: .init(light: .init(0xf3f3f6), dark: .init(0x1b1b1e), over: .page)
        case .homePage: .init(light: .init(0xf2f3f7), dark: .init(0x141519), over: .homePage)
        case .overviewTop: .init(light: .init(0xe0efff), dark: .init(0x1b2d40), over: .page)
        case .overviewMiddle: .init(light: .init(0xf2f7fe), dark: .init(0x1a202c), over: .page)
        case .overviewBase: .init(light: .init(0xf1f3f8), dark: .init(0x191a1f), over: .page)
        case .homeCard: .init(light: .init(0xffffff), dark: .init(0x232429), over: .homeCard)
        case .trafficWashDown: .init(light: .init(0xebf4ff), dark: .init(0x202d40), over: .homeCard)
        case .trafficWashUp: .init(light: .init(0xf4f3fd), dark: .init(0x28263a), over: .homeCard)
        case .glowDown: .init(light: .init(0x498ce0, 0.055), dark: .init(0x75aff5, 0.055), over: .glowDown)
        case .glowUp: .init(light: .init(0x9878cf, 0.05), dark: .init(0xb697ef, 0.05), over: .glowUp)
        case .glowDownQuiet: .init(light: .init(0x498ce0, 0.035), dark: .init(0x75aff5, 0.035), over: .glowDownQuiet)
        case .glowUpQuiet: .init(light: .init(0x9878cf, 0.033), dark: .init(0xb697ef, 0.033), over: .glowUpQuiet)
        case .sidebarTop: .init(light: .init(0x1496ff, 0.12), dark: .init(0x004eb5, 0.2), over: .sidebarTop)
        case .sidebarMiddle: .init(light: .init(0x1496ff, 0.0396), dark: .init(0x004eb5, 0.12), over: .sidebarMiddle)
        }
    }
}

/// The colors the gradient setting offers; the table is written in the first.
public enum WashPreset: String, CaseIterable, Sendable {
    case presetBlue, presetTeal, presetAmber, presetRose, presetViolet, presetGraphite

    public var rgb: UInt32 {
        switch self {
        case .presetBlue: 0x007aff
        case .presetTeal: 0x29b5a8
        case .presetAmber: 0xe7a13c
        case .presetRose: 0xe36c87
        case .presetViolet: 0x9973df
        case .presetGraphite: 0x868686
        }
    }
}

@MainActor extension Theme {
    public static var page: Color { WashSetting.shared[.page] }
    public static var homePage: Color { WashSetting.shared[.homePage] }
    public static var overviewTop: Color { WashSetting.shared[.overviewTop] }
    public static var overviewMiddle: Color { WashSetting.shared[.overviewMiddle] }
    public static var overviewBase: Color { WashSetting.shared[.overviewBase] }
    public static var homeCard: Color { WashSetting.shared[.homeCard] }
    public static var trafficWashDown: Color { WashSetting.shared[.trafficWashDown] }
    public static var trafficWashUp: Color { WashSetting.shared[.trafficWashUp] }
    public static var glowDown: Color { WashSetting.shared[.glowDown] }
    public static var glowUp: Color { WashSetting.shared[.glowUp] }
    public static var glowDownQuiet: Color { WashSetting.shared[.glowDownQuiet] }
    public static var glowUpQuiet: Color { WashSetting.shared[.glowUpQuiet] }
    public static var sidebarTop: Color { WashSetting.shared[.sidebarTop] }
    public static var sidebarMiddle: Color { WashSetting.shared[.sidebarMiddle] }
}
