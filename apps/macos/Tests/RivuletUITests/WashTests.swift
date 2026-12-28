import AppKit
import SwiftUI
import Testing

@testable import RivuletUI
@testable import RivuletViews

/// The gradient setting: what the app comes with is the color table, no choice makes text
/// hard to read, and the results are the ones in `apps/fixtures/wash`, which every client meets.
@MainActor @Suite struct WashTests {
    static let sample = ConclusionsFixtureTests.root.appendingPathComponent("apps/fixtures/wash/wash.json")

    struct Sample: Codable, Equatable {
        struct Preset: Codable, Equatable {
            var name: String
            var color: String
        }
        struct Case: Codable, Equatable {
            var color: String
            var strength: Double
            var dark: Bool
            var reach: Double
            /// By the table's names; a translucent color has its opacity after it: `#498ce0 5.5%`.
            var colors: [String: String]
        }
        /// Where the slider's thumb is and what strength that is.
        struct Stop: Codable, Equatable {
            var position: Double
            var strength: Double
        }
        struct Slider: Codable, Equatable {
            var draggedTo: [Stop]
            var shownAt: [Stop]
        }
        var presets: [Preset]
        var slider: Slider
        var cases: [Case]
    }

    static func hex(_ rgb: UInt32) -> String { String(format: "#%06x", rgb) }

    static func text(_ value: WashValue) -> String {
        value.alpha == 1 ? hex(value.rgb) : "\(hex(value.rgb)) \((value.alpha * 100_000).rounded() / 1000)%"
    }

    /// `RIVULET_WRITE_WASH=1` writes the sample anew after a change to the table or the rules.
    @Test func matchesTheSharedSample() throws {
        var cases: [Sample.Case] = []
        let presets = WashPreset.allCases
        let colors = presets.map(\.rgb) + [0xffee00, 0x000000, 0xffffff, 0x00000f, 0xdfe6d0]
        for color in colors {
            for strength in [0, Wash.weakest, 0.35, 0.5, 0.75, 1] {
                for dark in [false, true] {
                    let wash = Wash(color: color, strength: strength)
                    cases.append(.init(
                        color: Self.hex(color), strength: strength, dark: dark, reach: wash.reach,
                        colors: Dictionary(uniqueKeysWithValues: WashColor.allCases.map { ($0.rawValue, Self.text(wash.value($0, dark: dark))) })))
                }
            }
        }
        func rounded(_ x: Double) -> Double { (x * 10_000).rounded() / 10_000 }
        let slider = Sample.Slider(
            draggedTo: [0, 0.09, 0.1, 0.15, 0.2, 0.22, 0.23, 0.35, 0.47, 0.48, 0.52, 0.53, 0.8, 0.97, 0.98, 1].map {
                .init(position: $0, strength: rounded(Wash.strength(draggedTo: $0)))
            },
            shownAt: [0, 0.05, 0.1, 0.2, 0.35, 0.5, 0.75, 1].map { .init(position: rounded(Wash(color: 0, strength: $0).strength), strength: $0) })
        let made = Sample(presets: presets.map { .init(name: $0.title, color: Self.hex($0.rgb)) }, slider: slider, cases: cases)
        if ProcessInfo.processInfo.environment["RIVULET_WRITE_WASH"] != nil {
            // One case a line: a change shows as the cases it changes.
            let encoder = JSONEncoder()
            encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
            func lines(_ values: [some Encodable]) throws -> String {
                try values.map { "    " + String(decoding: try encoder.encode($0), as: UTF8.self) }.joined(separator: ",\n")
            }
            let text = """
                {
                  "presets": [
                \(try lines(made.presets))
                  ],
                  "slider": {
                    "draggedTo": [
                \(try lines(made.slider.draggedTo))
                    ],
                    "shownAt": [
                \(try lines(made.slider.shownAt))
                    ]
                  },
                  "cases": [
                \(try lines(made.cases))
                  ]
                }

                """
            try FileManager.default.createDirectory(at: Self.sample.deletingLastPathComponent(), withIntermediateDirectories: true)
            try text.write(to: Self.sample, atomically: true, encoding: .utf8)
        }
        let kept = try JSONDecoder().decode(Sample.self, from: Data(contentsOf: Self.sample))
        #expect(kept.presets == made.presets)
        #expect(kept.slider == made.slider)
        #expect(kept.cases.count == made.cases.count)
        for (a, b) in zip(kept.cases, made.cases) { #expect(a == b) }
    }

    @Test func theSliderStaysWhereItIsShown() {
        for strength in [0, Wash.weakest, 0.35, Wash.standard.strength, 0.75, 1] {
            #expect(Wash.strength(draggedTo: strength) == strength)
        }
        #expect(Wash(color: 0, strength: 0.1).strength == Wash.weakest)
        var wash = Wash.standard
        wash.strength = 0.15
        #expect(wash.strength == Wash.weakest)
        #expect(wash.value(.overviewTop, dark: true) == Wash(color: wash.color, strength: Wash.weakest).value(.overviewTop, dark: true))
    }

    @Test(arguments: WashColor.allCases) func comesWithTheColorsOfTheTable(_ color: WashColor) {
        #expect(Wash.standard.value(color, dark: false) == color.source.light)
        #expect(Wash.standard.value(color, dark: true) == color.source.dark)
        #expect(Wash.standard.reach == 1)
    }

    @Test(arguments: [false, true]) func offIsOnePlainColor(dark: Bool) {
        let off = Wash(color: WashPreset.presetRose.rgb, strength: 0)
        let page = off.value(.page, dark: dark)
        #expect(Self.isGray(page.rgb))
        for color in [WashColor.overviewTop, .overviewMiddle, .overviewBase] { #expect(off.value(color, dark: dark) == page) }
        for color in [WashColor.trafficWashDown, .trafficWashUp] { #expect(off.value(color, dark: dark) == off.value(.homeCard, dark: dark)) }
        for color in [WashColor.glowDown, .glowUp, .glowDownQuiet, .glowUpQuiet, .sidebarTop, .sidebarMiddle] {
            #expect(off.value(color, dark: dark).alpha == 0)
        }
    }

    @Test(arguments: [0x000000, 0xffffff, 0x808080] as [UInt32]) func colorlessChoicesMakeGrays(_ color: UInt32) {
        for strength in [0.5, 1] {
            for dark in [false, true] {
                let wash = Wash(color: color, strength: strength)
                for color in WashColor.allCases { #expect(Self.isGray(wash.value(color, dark: dark).rgb), "\(color)") }
                #expect(wash.value(.overviewTop, dark: dark) != wash.value(.page, dark: dark))
            }
        }
    }

    static func isGray(_ rgb: UInt32) -> Bool { rgb >> 16 == rgb & 0xff && (rgb >> 8) & 0xff == rgb & 0xff }

    // MARK: contrast

    typealias Channels = SIMD3<Double>

    static func channels(_ rgb: UInt32) -> Channels { Channels(Double(rgb >> 16), Double((rgb >> 8) & 0xff), Double(rgb & 0xff)) / 255 }

    static func luminance(_ c: Channels) -> Double {
        func linear(_ x: Double) -> Double { x <= 0.04045 ? x / 12.92 : pow((x + 0.055) / 1.055, 2.4) }
        return 0.2126 * linear(c.x) + 0.7152 * linear(c.y) + 0.0722 * linear(c.z)
    }

    static func contrast(_ a: Double, _ b: Double) -> Double { (max(a, b) + 0.05) / (min(a, b) + 0.05) }

    /// The darkest and the lightest luminance text can lie on: the drawn background of each
    /// style in a Mac window and on a phone, and the cards.
    static func grounds(_ setting: WashSetting, dark: Bool) throws -> [Double] {
        var grounds: [Double] = []
        func add(_ view: some View) throws {
            let renderer = ImageRenderer(content: view.environment(\.colorScheme, dark ? .dark : .light))
            renderer.scale = 0.1
            let bitmap = NSBitmapImageRep(cgImage: try #require(renderer.cgImage)).converting(to: .sRGB, renderingIntent: .default)!
            for y in 0..<bitmap.pixelsHigh {
                for x in stride(from: 0, to: bitmap.pixelsWide, by: 6) {
                    let c = bitmap.colorAt(x: x, y: y)!
                    try #require(c.alphaComponent == 1)
                    grounds.append(luminance(Channels(c.redComponent, c.greenComponent, c.blueComponent)))
                }
            }
        }
        for size in [CGSize(width: 1040, height: 680), CGSize(width: 390, height: 840)] {
            for style in [WorkspaceBackground.Style.overview, .directory, .toolbar] {
                try add(WorkspaceBackground(style: style, wash: setting).frame(width: size.width, height: size.height))
            }
        }
        grounds += [WashColor.homePage, .homeCard, .trafficWashDown, .trafficWashUp].map {
            luminance(channels(setting.drawn.value($0, dark: dark).rgb))
        }
        return [grounds.min()!, grounds.max()!]
    }

    static let inks: [(String, Color)] = [
        ("t1", Theme.t1), ("t2", Theme.t2), ("t3", Theme.t3), ("homeCaption", Theme.homeCaption), ("accentText", Theme.accentText),
        ("downText", Theme.downText), ("upText", Theme.upText), ("down", Theme.down), ("up", Theme.up),
        ("ok", Theme.ok), ("reject", Theme.reject), ("danger", Theme.danger),
    ]

    static func worst(_ ink: Color, on grounds: [Double], dark: Bool) -> Double {
        var environment = EnvironmentValues()
        environment.colorScheme = dark ? .dark : .light
        let c = ink.resolve(in: environment)
        let own = luminance(Channels(Double(c.red), Double(c.green), Double(c.blue)))
        return grounds.map { contrast(own, $0) }.min()!
    }

    /// Around the wheel at every strength, and the choices that are hardest on text.
    @Test(arguments: [false, true]) func noChoiceMakesTextHardToRead(dark: Bool) throws {
        let setting = WashSetting(defaults: Self.defaults())
        let own = try Self.grounds(setting, dark: dark)
        let comesWith = Self.inks.map { Self.worst($0.1, on: own, dark: dark) }
        let wheel = stride(from: 0.0, to: 1, by: 1.0 / 24).map { Wash.rgb(Color(NSColor(hue: $0, saturation: 1, brightness: 1, alpha: 1))) }
        for color in wheel + WashPreset.allCases.map(\.rgb) + [0x000000, 0xffffff, 0x808080, 0xfffbd0] {
            for strength in [0, Wash.weakest, 0.35, 0.5, 0.75, 1] {
                setting.choice = Wash(color: color, strength: strength)
                let grounds = try Self.grounds(setting, dark: dark)
                for (ink, before) in zip(Self.inks, comesWith) {
                    let worst = Self.worst(ink.1, on: grounds, dark: dark)
                    #expect(worst >= min(4.5, before * 0.9), "\(ink.0) \(worst) on \(Self.hex(color)) at \(strength), \(before) as it comes")
                }
            }
        }
    }

    // MARK: the sidebar

    /// The sidebar's gradient from top to bottom, or the page's beside it, as drawn. The system's
    /// material shows what lies behind the window; here it is the plain fill the screenshots have.
    static func column(sidebar: Bool, _ setting: WashSetting, dark: Bool) throws -> [Channels] {
        let height = 680.0
        let view = ZStack {
            if sidebar {
                Color(nsColor: .underPageBackgroundColor)
                SidebarWash(wash: setting)
            } else {
                WorkspaceBackground(style: .overview, wash: setting).frame(width: 836).frame(width: 4, alignment: .leading).clipped()
            }
        }.frame(width: 4, height: height)
        let renderer = ImageRenderer(content: view.environment(\.colorScheme, dark ? .dark : .light))
        let bitmap = NSBitmapImageRep(cgImage: try #require(renderer.cgImage)).converting(to: .sRGB, renderingIntent: .default)!
        return try (0..<bitmap.pixelsHigh).map { y in
            let c = bitmap.colorAt(x: 1, y: y)!
            try #require(c.alphaComponent == 1)
            return Channels(c.redComponent, c.greenComponent, c.blueComponent)
        }
    }

    @Test(arguments: [false, true]) func theSidebarJoinsThePage(dark: Bool) throws {
        func apart(_ a: Channels, _ b: Channels) -> Double {
            let (a, b) = (OKLab(Self.packed(a)), OKLab(Self.packed(b)))
            return sqrt(pow(a.l - b.l, 2) + pow(a.a - b.a, 2) + pow(a.b - b.b, 2))
        }
        let setting = WashSetting(defaults: Self.defaults())
        setting.choice.strength = 0
        let bare = try Self.column(sidebar: true, setting, dark: dark)
        #expect(bare.allSatisfy { $0 == bare[0] })
        for preset in WashPreset.allCases {
            for strength in [Wash.weakest, 0.35, 0.5, 0.75, 1] {
                setting.choice = Wash(color: preset.rgb, strength: strength)
                let sidebar = try Self.column(sidebar: true, setting, dark: dark)
                let top = apart(sidebar[0], try Self.column(sidebar: false, setting, dark: dark)[0])
                // What is translucent grows more slowly past the table's own strength.
                #expect(top < (setting.choice == .standard ? 0.012 : 0.037), "\(preset) at \(strength): \(top)")
                #expect(strength > 0.75 || sidebar.last == bare[0], "\(preset) at \(strength)")
                for (above, below) in zip(sidebar, sidebar.dropFirst()) {
                    #expect(apart(below, bare[0]) <= apart(above, bare[0]) + 0.004, "\(preset) at \(strength)")
                }
            }
        }
    }

    static func packed(_ c: Channels) -> UInt32 {
        [c.x, c.y, c.z].reduce(0) { $0 << 8 | UInt32(($1 * 255).rounded()) }
    }

    /// What the sidebar shows, where it is, held to what the page's inks are. The selection is
    /// measured without its glass.
    @Test(arguments: [false, true]) func noChoiceMakesTheSidebarHardToRead(dark: Bool) throws {
        var environment = EnvironmentValues()
        environment.colorScheme = dark ? .dark : .light
        func opaque(_ color: Color) -> Channels {
            let c = color.resolve(in: environment)
            return Channels(Double(c.red), Double(c.green), Double(c.blue))
        }
        let label = dark ? Channels(1, 1, 1) : Channels(0, 0, 0), reject = opaque(Theme.reject), icon = opaque(Theme.accentText)
        let picked = dark ? (opaque(Theme.accent), 0.10) : (opaque(Theme.onAccent), 0.49)
        func marks(_ setting: WashSetting) throws -> [(name: String, value: Double)] {
            let column = try Self.column(sidebar: true, setting, dark: dark).map { (ground: $0, selection: $0 * (1 - picked.1) + picked.0 * picked.1) }
            func worst(_ ink: Channels, _ alpha: Double = 1, on grounds: [Channels]) -> Double {
                grounds.map { Self.contrast(Self.luminance($0 * (1 - alpha) + ink * alpha), Self.luminance($0)) }.min()!
            }
            // The label color is itself translucent. The endpoints, whose rows can warn, come after
            // the pages: even in the tallest window they are below its first quarter.
            let grounds = column.map(\.ground), primary = 0.85, secondary = dark ? 0.55 : 0.5
            return [
                ("title", worst(label, 0.9 * primary, on: grounds)), ("icon", worst(label, (dark ? 0.8 : 0.73) * primary, on: grounds)),
                ("caption", worst(label, secondary, on: grounds)), ("warning", worst(reject, on: Array(grounds.dropFirst(grounds.count / 4)))),
                ("selected title", worst(label, 0.96 * primary, on: column.map(\.selection))), ("selected icon", worst(icon, on: column.map(\.selection))),
                ("selection", column.map { Self.contrast(Self.luminance($0.selection), Self.luminance($0.ground)) }.min()!),
            ]
        }
        let setting = WashSetting(defaults: Self.defaults())
        let comesWith = try marks(setting)
        let wheel = stride(from: 0.0, to: 1, by: 1.0 / 24).map { Wash.rgb(Color(NSColor(hue: $0, saturation: 1, brightness: 1, alpha: 1))) }
        for color in wheel + WashPreset.allCases.map(\.rgb) + [0x000000, 0xffffff, 0x808080, 0xfffbd0] {
            for strength in [0, Wash.weakest, 0.5, 1] {
                setting.choice = Wash(color: color, strength: strength)
                for (mark, before) in zip(try marks(setting), comesWith) {
                    #expect(mark.value >= min(4.5, before.value * 0.9), "\(mark) on \(Self.hex(color)) at \(strength), \(before.value) as it comes")
                }
            }
        }
    }

    // MARK: the setting

    static func defaults() -> UserDefaults {
        let name = "wash-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: name)!
        defaults.removePersistentDomain(forName: name)
        return defaults
    }

    @Test func isKeptOnThisDevice() {
        let defaults = Self.defaults()
        let setting = WashSetting(defaults: defaults)
        #expect(setting.choice == .standard)
        setting.choice = Wash(color: 0x0a0b0c, strength: 0)
        #expect(WashSetting(defaults: defaults).choice == Wash(color: 0x0a0b0c, strength: 0))
        defaults.set("#nonsense", forKey: WashSetting.Key.color)
        defaults.set(7, forKey: WashSetting.Key.strength)
        #expect(WashSetting(defaults: defaults).choice == Wash(color: Wash.standard.color, strength: 1))
    }

    @Test func theSystemsContrastComesFirst() {
        let setting = WashSetting(defaults: Self.defaults())
        setting.choice = Wash(color: WashPreset.presetTeal.rgb, strength: 1)
        setting.plain = true
        #expect(setting.drawn == Wash(color: WashPreset.presetTeal.rgb, strength: 0.5))
        #expect(setting.reach == 1)
        setting.choice.strength = 0.2
        #expect(setting.drawn.strength == 0.2)
        setting.plain = false
        setting.choice.strength = 1
        #expect(setting.reach > 1)
    }

    /// The system's picker, whose colors can lie outside sRGB.
    /// The wheel's button opens the system's panel; here the panel is listened to without showing it.
    @Test func takesAnyColorFromThePicker() throws {
        let setting = WashSetting(defaults: Self.defaults()), panel = NSColorPanel.shared
        SystemColorPicker.shared.follow(at: Color(Theme.rgb(setting.choice.color))) { setting.choice.color = Wash.rgb($0) }
        defer { SystemColorPicker.shared.close() }
        #expect(!panel.showsAlpha)
        #expect(setting.choice == Wash.standard)
        for (picked, kept) in [(NSColor(srgbRed: 1, green: 0.8, blue: 0, alpha: 1), 0xffcc00), (NSColor(displayP3Red: 1, green: 0, blue: 0, alpha: 1), 0xff0000)] {
            panel.color = picked
            SystemColorPicker.shared.choose(panel)
            #expect(setting.choice.color == UInt32(kept))
        }
        #expect(setting.choice.strength == Wash.standard.strength)
    }

    /// What a screen reader has of the slider: it reads the stop's name, and its steps, a tenth of
    /// the slider, get to both ends. The names stand under the middle of the thumb at their stops.
    @Test func readsAsItsStops() async throws {
        // SwiftUI describes its views only once something asks for accessibility.
        _ = NSApplication.shared
        NSApp.perform(NSSelectorFromString("accessibilitySetValue:forAttribute:"), with: true as NSNumber, with: "AXEnhancedUserInterface")
        let setting = WashSetting(defaults: Self.defaults())
        let window = NSWindow(contentRect: NSRect(x: -5000, y: -5000, width: 206, height: 120), styleMask: .borderless, backing: .buffered, defer: false)
        // The system's slider as it comes, under ours: its thumb is where ours has its own.
        let root = NSHostingView(rootView: VStack {
            WashStrength(setting: setting)
            ForEach([0, 0.2, 1], id: \.self) { Slider(value: .constant($0)).labelsHidden().controlSize(.small) }
        })
        window.contentView = root
        func elements(_ element: NSObject) -> [NSObject] {
            [element] + (ClickableTests.read(element, "AXChildren") as? [NSObject] ?? []).flatMap(elements)
        }
        func all(_ role: String) -> [NSObject] { elements(root).filter { ClickableTests.read($0, "AXRole") as? String == role } }
        func said() -> String? { all("AXSlider").first.flatMap { ClickableTests.read($0, "AXValueDescription") as? String } }
        func says(_ value: String) async -> Bool { await until(.seconds(5)) { root.layoutSubtreeIfNeeded(); return said() == value } }
        func middle(_ element: NSObject) -> CGFloat { (ClickableTests.read(element, "AXFrame") as? NSValue)?.rectValue.midX ?? 0 }
        #expect(await says("50%"))

        for (step, end, name) in [("AXDecrement", 0.0, "关"), ("AXIncrement", 1, "最强")] {
            var passed: [Double] = []
            for _ in 0..<20 where setting.choice.strength != end {
                ClickableTests.perform(step, on: try #require(all("AXSlider").first))
                passed.append(setting.choice.strength)
                await Task.yield()
                root.layoutSubtreeIfNeeded()
            }
            #expect(setting.choice.strength == end && passed.contains(Wash.weakest), "\(passed)")
            #expect(await says(name))
        }

        let thumbs = all("AXValueIndicator").map(middle)
        #expect(thumbs.count == 3)
        for (name, thumb) in zip(["关", "最弱", "最强"], thumbs) {
            let button = try #require(all("AXButton").first { ClickableTests.read($0, "AXDescription") as? String == name })
            #expect(abs(middle(button) - thumb) <= 1, "\(name)")
        }
    }

    /// The arrow keys and a screen reader get from one end to the other and back whatever the size
    /// of a step, by way of every stop.
    @Test(arguments: [0.01, 0.05, 0.1, 0.3, 0.6]) func stepsPassNoStop(step: Double) {
        for (from, to, sign) in [(0.0, 1.0, 1.0), (1, 0, -1)] {
            var strength = from, passed = [from]
            for _ in 0..<200 where strength != to {
                strength = Wash.strength(steppedTo: min(max(strength + sign * step, 0), 1), from: strength)
                passed.append(strength)
            }
            #expect(strength == to)
            #expect(passed.contains(Wash.weakest) && passed.contains(Wash.standard.strength))
            #expect(passed.allSatisfy { $0 == 0 || $0 >= Wash.weakest })
        }
    }
}
