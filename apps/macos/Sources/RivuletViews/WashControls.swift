import RivuletControl
import SwiftUI

/// The gradient's color: the ones offered, then a wheel for any other, which opens the system's
/// picker and turns into the color picked there.
package struct WashColors: View {
    private let setting: WashSetting
    private let dot: CGFloat
    private let cell: CGFloat
    #if os(iOS)
    @State private var picking = false
    #endif

    /// `dot` is the size of a color, `cell` of the area to hit.
    package init(dot: CGFloat, cell: CGFloat, setting: WashSetting = .shared) {
        self.setting = setting
        self.dot = dot
        self.cell = cell
    }

    package var body: some View {
        let color = setting.choice.color
        let own = !WashPreset.allCases.contains { $0.rgb == color }
        HStack(spacing: 0) {
            ForEach(WashPreset.allCases, id: \.self) { preset in
                button(preset.title, chosen: color == preset.rgb) { setting.choice.color = preset.rgb } label: {
                    Circle().fill(Color(Theme.rgb(preset.rgb)))
                }
            }
            button(L("其他颜色"), chosen: own, action: pick) {
                if own { Circle().fill(Color(Theme.rgb(color))) }
                else { Circle().strokeBorder(Self.wheel, lineWidth: dot / 4) }
            }
        }
        .accessibilityElement(children: .contain).accessibilityLabel(L("渐变"))
        #if os(macOS)
        .onDisappear { SystemColorPicker.shared.close() }
        #else
        .sheet(isPresented: $picking) {
            SystemColorPicker(color: Color(Theme.rgb(color))) { setting.choice.color = Wash.rgb($0) }
                .ignoresSafeArea().presentationDetents([.medium, .large])
        }
        #endif
    }

    private func button(
        _ title: String, chosen: Bool, action: @escaping () -> Void, @ViewBuilder label: () -> some View
    ) -> some View {
        Button(action: action) {
            label().frame(width: dot, height: dot)
                .overlay {
                    if chosen { Circle().strokeBorder(Theme.t3, lineWidth: 1.5).padding(-3.5) }
                }
                .frame(width: cell, height: cell).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(title).accessibilityAddTraits(chosen ? .isSelected : []).help(title)
    }

    private func pick() {
        #if os(macOS)
        SystemColorPicker.shared.open(at: Color(Theme.rgb(setting.choice.color))) { setting.choice.color = Wash.rgb($0) }
        #else
        picking = true
        #endif
    }

    /// Around the wheel through the colors offered, the gray left out.
    private static let wheel: AngularGradient = {
        let around = [WashPreset.presetRose, .presetAmber, .presetTeal, .presetBlue, .presetViolet, .presetRose]
        return AngularGradient(colors: around.map { Color(Theme.rgb($0.rgb)) }, center: .center)
    }()
}

/// How strongly the gradient shows: a slider over its named stops, off, the weakest and the
/// strongest, and a mark at what the app comes with. A name goes to its stop.
package struct WashStrength: View {
    private let setting: WashSetting

    package init(setting: WashSetting = .shared) {
        self.setting = setting
    }

    /// Past this size the names of off and the weakest would touch.
    package var body: some View { Stops(setting: setting).dynamicTypeSize(...DynamicTypeSize.accessibility1) }

    /// The width of the system's thumb: its middle runs from half of it inside the slider's left
    /// end to as far from the right. The tests hold it to the system's; asking the system while a
    /// view is drawn crashes.
    #if os(macOS)
    static let thumb: CGFloat = 18
    #else
    static let thumb: CGFloat = 37
    #endif
}

private struct Stops: View {
    let setting: WashSetting
    /// The marks and the names under them.
    @ScaledMetric(relativeTo: .caption) private var names: CGFloat = 24

    var body: some View {
        let strength = setting.choice.strength
        let stop = Self.stops.firstIndex { $0.strength == strength }
        Slider(value: Binding(get: { strength }, set: { to in
            setting.choice.strength = Self.pressingKey ? Wash.strength(steppedTo: to, from: strength) : Wash.strength(draggedTo: to)
        }), in: 0...1)
            #if os(macOS)
            .controlSize(.small).frame(maxWidth: 206)
            #endif
            .accessibilityRepresentation {
                Slider(value: Binding(get: { strength }, set: { setting.choice.strength = Wash.strength(steppedTo: $0, from: strength) }), in: 0...1) {
                    Text(L("明显程度"))
                }
                .accessibilityValue(stop.flatMap { Self.stops[$0].name } ?? strength.formatted(.percent.precision(.fractionLength(0)).locale(RivuletLanguage.current.locale)))
            }
            .padding(.bottom, names)
            .overlay(alignment: .bottom) {
                GeometryReader { box in
                    let track = box.size.width - WashStrength.thumb
                    ForEach(Array(Self.stops.enumerated()), id: \.offset) { i, mark in
                        let x = WashStrength.thumb / 2 + mark.strength * track
                        Rectangle().fill(Theme.t4).frame(width: 1, height: 4).position(x: x, y: 2)
                        if let name = mark.name {
                            Button { setting.choice.strength = mark.strength } label: {
                                let short = i == 1 ? L("最弱短标签") : i == 3 ? L("最强短标签") : name
                                Text(short).lineLimit(1).minimumScaleFactor(0.8).font(Self.font.weight(stop == i ? .semibold : .regular))
                                    .foregroundStyle(stop == i ? Theme.t1 : Theme.t3)
                                    .frame(width: track * 0.19, height: names - 4)
                                    .padding(.bottom, Self.under).contentShape(Rectangle())
                            }
                            .buttonStyle(.plain).fixedSize().accessibilityLabel(name).help(name)
                            .accessibilityAddTraits(stop == i ? .isSelected : [])
                            .position(x: x, y: 4 + (names - 4 + Self.under) / 2)
                        }
                    }
                }
                .frame(height: names)
            }
            .alignmentGuide(VerticalAlignment.center) { [names] in ($0.height - names) / 2 }
            .sensoryFeedback(trigger: stop) { _, stop in stop == nil ? nil : Self.caught }
    }

    private static let stops: [(strength: Double, name: String?)] = [
        (0, TextTable.text(.word, "switch.off")), (Wash.weakest, TextTable.text(.word, "strength.weakest")),
        (Wash.standard.strength, nil), (1, TextTable.text(.word, "strength.strongest")),
    ]

    // `under` is how far below itself a name can be tapped.
    #if os(macOS)
    private static let font = Font.system(size: 11)
    private static let under: CGFloat = 0
    private static let caught = SensoryFeedback.alignment
    private static var pressingKey: Bool { NSApp.currentEvent?.type == .keyDown }
    #else
    private static let font = Font.caption
    private static let under: CGFloat = 12
    private static let caught = SensoryFeedback.selection
    /// A keyboard adjusts an iPhone's slider as a screen reader does.
    private static let pressingKey = false
    #endif
}

extension Wash {
    /// The nearest sRGB color.
    static func rgb(_ color: Color) -> UInt32 {
        let c = color.resolve(in: EnvironmentValues())
        return [c.red, c.green, c.blue].reduce(0) { $0 << 8 | UInt32((min(max($1, 0), 1) * 255).rounded()) }
    }
}

package extension WashPreset {
    var title: String {
        switch self {
        case .presetBlue: L("Rivulet 蓝")
        case .presetTeal: L("青")
        case .presetAmber: L("琥珀")
        case .presetRose: L("玫瑰")
        case .presetViolet: L("紫")
        case .presetGraphite: L("石墨")
        }
    }
}
