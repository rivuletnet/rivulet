import RivuletControl
import RivuletKit
import SwiftUI

/// What the colors are for, beyond their names in the color table (`Colors.gen.swift`).
/// The legs of a way have one quiet hue each wherever a leg is drawn: its part of a bar, its
/// line over time and the line's legend, the dot before its name on hover.
extension Theme {
    /// A leg's hue; going direct, the way to the site is the site's.
    public static func leg(_ leg: HomeLayers.Leg) -> Color {
        switch leg {
        case .local: legLocal
        case .node: legNode
        case .site: legSite
        }
    }
    public static func tone(_ t: LatencyTone) -> Color {
        switch t {
        case .none: t4
        case .fast: ok
        case .usable: reject
        case .slow: danger
        }
    }
}

public struct Dot: View {
    let color: Color

    public init(color: Color) {
        self.color = color
    }

    public var body: some View {
        Circle().fill(color).frame(width: 7, height: 7)
    }
}

/// A latency value with its dot; the number stays grey. Clicking retests when `onTest` is
/// given. The width is fixed so the column does not move while values change.
public struct LatencyLabel: View {
    let result: LatencyResult?
    var testing = false
    var onTest: (() -> Void)?
    var compact = false

    public init(result: LatencyResult?, testing: Bool = false, onTest: (() -> Void)? = nil, compact: Bool = false) {
        self.result = result
        self.testing = testing
        self.onTest = onTest
        self.compact = compact
    }

    public var body: some View {
        let content = HStack(spacing: 5) {
            if testing {
                ProgressView().controlSize(.mini).frame(width: 7, height: 7)
                Text(L("测量中")).foregroundStyle(Theme.t3)
            } else {
                Dot(color: Theme.tone(LatencyTone(result)))
                Text(LatencyText.short(result)).foregroundStyle(result == nil ? Theme.t4 : Theme.t2)
            }
        }
        .font(Self.font.monospacedDigit())
        .lineLimit(1)
        .frame(minWidth: compact ? nil : 64, alignment: .trailing)
        .help(testing ? L("正在测速") : LatencyText.detail(result, now: Date()))
        if let onTest {
            Button(action: onTest) { content }.buttonStyle(.plain).disabled(testing)
        } else {
            content
        }
    }

    #if os(macOS)
    static let font = Font.system(size: 12)
    #else
    static let font = Font.footnote
    #endif
}

/// Conditions as small capsules on one line.
public struct TokenLine: View {
    let tokens: [String]

    public init(tokens: [String]) {
        self.tokens = tokens
    }

    public var body: some View {
        HStack(spacing: 4) {
            ForEach(Array(tokens.enumerated()), id: \.offset) { _, t in
                Text(t)
                    .font(.caption)
                    .lineLimit(1)
                    .padding(.horizontal, 7).padding(.vertical, 2)
                    .background(Color.secondary.opacity(0.12), in: Capsule())
                    .foregroundStyle(.secondary)
            }
        }
    }
}
