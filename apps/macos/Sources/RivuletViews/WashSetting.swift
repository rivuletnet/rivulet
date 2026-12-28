import Observation
import SwiftUI

/// The gradient chosen on this device, kept in the app's own defaults, and the colors it makes.
/// `Theme` reads its moved colors here, so every window follows a drag.
@MainActor @Observable
public final class WashSetting {
    public static let shared = WashSetting(defaults: .standard)

    enum Key {
        static let color = "washColor"
        static let strength = "washStrength"
    }

    public var choice: Wash {
        didSet {
            guard choice != oldValue else { return }
            defaults.set(String(format: "#%06x", choice.color), forKey: Key.color)
            defaults.set(choice.strength, forKey: Key.strength)
            mix()
        }
    }
    /// The system asks for less transparency or more contrast, which comes before the choice.
    public internal(set) var plain: Bool { didSet { mix() } }
    /// See ``Wash/reach``.
    private(set) var reach: CGFloat = 1

    private var colors: [WashColor: Color] = [:]
    @ObservationIgnored private let defaults: UserDefaults

    public init(defaults: UserDefaults) {
        self.defaults = defaults
        var choice = Wash.standard
        if let text = defaults.string(forKey: Key.color), let rgb = UInt32(text.dropFirst(), radix: 16) { choice.color = rgb }
        if defaults.object(forKey: Key.strength) != nil {
            choice = Wash(color: choice.color, strength: defaults.double(forKey: Key.strength))
        }
        self.choice = choice
        plain = Self.systemIsPlain
        mix()
        Self.watchSystem { [weak self] in self?.plain = Self.systemIsPlain }
    }

    subscript(color: WashColor) -> Color { colors[color]! }

    /// The choice as drawn.
    var drawn: Wash {
        plain ? Wash(color: choice.color, strength: min(choice.strength, Wash.standard.strength)) : choice
    }

    /// Kept, so that a color stays the same value to SwiftUI until the choice changes.
    private func mix() {
        let wash = drawn
        colors = Dictionary(uniqueKeysWithValues: WashColor.allCases.map { color in
            let (light, dark) = (wash.value(color, dark: false), wash.value(color, dark: true))
            return (color, Theme.pair(Theme.rgb(light.rgb, light.alpha), Theme.rgb(dark.rgb, dark.alpha)))
        })
        reach = wash.reach
    }

    #if canImport(AppKit)
    private static var systemIsPlain: Bool {
        NSWorkspace.shared.accessibilityDisplayShouldReduceTransparency
            || NSWorkspace.shared.accessibilityDisplayShouldIncreaseContrast
    }

    private static func watchSystem(_ changed: @escaping @MainActor () -> Void) {
        NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.accessibilityDisplayOptionsDidChangeNotification, object: nil, queue: .main
        ) { _ in MainActor.assumeIsolated(changed) }
    }
    #else
    private static var systemIsPlain: Bool {
        UIAccessibility.isReduceTransparencyEnabled || UIAccessibility.isDarkerSystemColorsEnabled
    }

    private static func watchSystem(_ changed: @escaping @MainActor () -> Void) {
        for name in [UIAccessibility.reduceTransparencyStatusDidChangeNotification,
                     UIAccessibility.darkerSystemColorsStatusDidChangeNotification] {
            NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { _ in
                MainActor.assumeIsolated(changed)
            }
        }
    }
    #endif
}
