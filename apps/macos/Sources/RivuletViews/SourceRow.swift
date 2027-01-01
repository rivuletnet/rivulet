import RivuletControl
import RivuletKit
import SwiftUI

/// A subscription on the configuration page, whether nodes come from it or the whole
/// configuration does: its name, one line of what is left and until when, a bar of it, and why
/// the last update failed. Every line starts at the same edge.
package struct SourceRow<Actions: View>: View {
    package struct Failure: Equatable {
        /// In a few words, and all of it for the tooltip.
        let text: String
        let help: String

        package init(_ text: String, help: String) { (self.text, self.help) = (text, help) }
    }

    let name: String
    let read: String?
    let info: UserInfo?
    let failure: Failure?
    let note: String?
    /// Opens the address, when that is what the failure is about.
    let correct: (() -> Void)?
    @ViewBuilder let actions: Actions
    @Environment(\.dynamicTypeSize) private var typeSize
    @Environment(\.accessibilityReduceMotion) private var reducedMotion

    /// `read` says when it was last current, or that it is being read for the first time: shown
    /// when the provider says nothing of what is left.
    package init(name: String, read: String?, info: UserInfo?, failure: Failure?, note: String? = nil, correct: (() -> Void)? = nil,
                 @ViewBuilder actions: () -> Actions) {
        (self.name, self.read, self.info, self.failure, self.correct) = (name, read, info, failure, correct)
        self.note = note
        self.actions = actions()
    }

    package var body: some View {
        let large = typeSize.isAccessibilitySize
        let layout = large ? AnyLayout(VStackLayout(alignment: .leading, spacing: 12)) : AnyLayout(HStackLayout(spacing: 12))
        VStack(alignment: .leading, spacing: 9) {
            layout {
                VStack(alignment: .leading, spacing: 2) {
                    Text(name).font(.headline).lineLimit(large ? 2 : 1).truncationMode(.middle).help(name)
                    facts.font(Self.small).foregroundStyle(Theme.t3)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                HStack(spacing: 8) { actions }.fixedSize()
            }
            if let left = Cleaning.allowance(info) { RemainingBar(fraction: left.fraction) }
            if let failure { trouble(failure).transition(.opacity) }
            else if let note { Text(note).font(Self.small).foregroundStyle(Theme.t3) }
        }
        .animation(reducedMotion ? nil : .smooth(duration: 0.25), value: failure)
    }

    private var facts: some View {
        let left = Cleaning.allowance(info).map { Text(L("剩余 %@", $0.remaining)) }
        let ends = Cleaning.ending(info).map { Text($0.text).foregroundStyle($0.near ? Theme.reject : Theme.t3) }
        return Group {
            if let left, let ends { Text.run(left, Text(" · "), ends) } else { left ?? ends ?? Text(read ?? " ") }
        }
        .monospacedDigit()
        .help(Cleaning.allowance(info).map { L("共 %@", $0.total) } ?? "")
    }

    private func trouble(_ failure: Failure) -> some View {
        let layout = typeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 8)) : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: 10))
        return layout {
            Text.run(Text(Image(systemName: "exclamationmark.triangle.fill")).foregroundStyle(Theme.reject), Text(" \(failure.text)").foregroundStyle(Theme.t2))
                .fixedSize(horizontal: false, vertical: true).help(failure.help)
            if let correct {
                Button(L("修改网址…"), action: correct).buttonStyle(.borderless).tint(Theme.accentText).fixedSize()
            }
        }
        .font(Self.small)
    }

    #if os(macOS)
    private static var small: Font { .system(size: 12) }
    #else
    private static var small: Font { .subheadline }
    #endif
}

/// The one cloud beside a card of subscriptions, however many there are: as large as the glyphs
/// of what the configuration holds, and in their column.
struct SourceRows<Rows: View>: View {
    @ViewBuilder let rows: Rows
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            if !typeSize.isAccessibilitySize {
                GlyphView(.subscription).font(.system(size: 15)).foregroundStyle(Theme.accentText)
                    .frame(width: 22).accessibilityHidden(true)
            }
            rows
        }
    }
}

/// What is left of an allowance: a bar that empties.
private struct RemainingBar: View {
    let fraction: Double
    @Environment(\.accessibilityReduceMotion) private var reducedMotion

    var body: some View {
        Capsule().fill(Theme.fill).frame(height: 4)
            .overlay(alignment: .leading) {
                GeometryReader { place in
                    Capsule().fill(fraction < 0.1 ? Theme.reject : Theme.accent)
                        .frame(width: fraction > 0 ? max(4, place.size.width * fraction) : 0)
                        .animation(reducedMotion ? nil : .smooth(duration: 0.35), value: fraction)
                }
            }
            #if os(macOS)
            .frame(maxWidth: 240)
            #endif
            .accessibilityHidden(true)
    }
}

/// 更新: busy while it does, and then a check for a moment, as nothing else may have changed.
package struct UpdateButton: View {
    let updating: Bool
    let failed: Bool
    let action: () -> Void
    @State private var done = false

    package init(updating: Bool, failed: Bool, action: @escaping () -> Void) {
        (self.updating, self.failed, self.action) = (updating, failed, action)
    }

    package var body: some View {
        Button(action: action) {
            label.opacity(updating ? 0 : 1).overlay { if updating { ProgressView().controlSize(.small) } }
        }
        #if os(iOS)
        .buttonStyle(.bordered).buttonBorderShape(.circle).tint(.secondary)
        #endif
        .disabled(updating).accessibilityLabel(updating ? L("正在更新") : done ? L("已更新") : L("更新"))
        .onChange(of: updating) { _, now in done = !now && !failed }
        .task(id: done) {
            guard done else { return }
            try? await Task.sleep(for: .seconds(1.6))
            done = false
        }
    }

    @ViewBuilder private var label: some View {
        #if os(macOS)
        Text(L("更新")).opacity(done ? 0 : 1).overlay { if done { Image(systemName: "checkmark").foregroundStyle(Theme.ok) } }
        #else
        Image(systemName: done ? "checkmark" : "arrow.clockwise").contentTransition(.symbolEffect(.replace))
            .font(.subheadline.weight(.medium)).foregroundStyle(done ? Theme.ok : Theme.t2).frame(width: 20, height: 20)
        #endif
    }
}
