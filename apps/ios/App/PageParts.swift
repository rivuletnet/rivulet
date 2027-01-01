import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI

/// 完成 on a sheet that is only read: at full height nothing shows that it slides away.
struct SheetDone: ToolbarContent {
    @Environment(\.dismiss) private var dismiss

    var body: some ToolbarContent {
        ToolbarItem(placement: .confirmationAction) { Button(phoneText("Done")) { dismiss() } }
    }
}

/// Words on a line, one of them chosen, with a count where there is one.
struct TextTabs<Value: Hashable>: View {
    let options: [Value]
    @Binding var selection: Value
    let title: (Value) -> String
    var count: (Value) -> Int? = { _ in nil }

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView(.horizontal) { words }
                .scrollIndicators(.hidden).scrollBounceBehavior(.basedOnSize)
                // The chosen word is never the one cut off.
                .onChange(of: selection, initial: true) { proxy.scrollTo(selection) }
        }
        .font(.subheadline.monospacedDigit())
    }

    private var words: some View {
        HStack(spacing: 18) {
            ForEach(options, id: \.self) { option in
                let on = selection == option
                Button { selection = option } label: {
                    Text.run(
                        Text(title(option)).foregroundStyle(on ? Theme.t1 : Theme.t3).fontWeight(on ? .semibold : .regular),
                        Text(count(option).map { " \($0)" } ?? "").foregroundStyle(on ? Theme.accentText : Theme.t4))
                        .frame(minHeight: 36).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityAddTraits(on ? .isSelected : [])
            }
        }
    }
}

/// A menu's words with their arrow, on a page.
struct MenuWords: View {
    let text: String

    var body: some View {
        HStack(spacing: 4) {
            Text(text).lineLimit(1).truncationMode(.middle)
            Image(systemName: "chevron.down").font(.caption2.weight(.semibold)).foregroundStyle(Theme.t4)
        }
        .font(.subheadline.monospacedDigit()).foregroundStyle(Theme.t2)
        .frame(minHeight: 36).contentShape(Rectangle())
    }
}

/// "更改走向": the shared choices, for a while or for good.
struct RerouteSheet: View {
    let model: ConnectionsModel
    @State var draft: RerouteDraft

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    RerouteFields(model: model, draft: $draft)
                } header: {
                    HStack(spacing: 4) {
                        Text(draft.target).textCase(nil)
                        HelpTip(phoneText("Connections that change routes will reconnect. “Always” saves the rule to your configuration. Other choices expire automatically. Rule position: \(model.placement(draft))."))
                    }
                }
            }
            .navigationTitle(phoneText("Change route"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(phoneText("Cancel")) { model.reroute = nil }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(phoneText("Change")) { model.commitReroute(draft) }
                        .disabled(draft.outbound == draft.current)
                }
            }
            // The position arrives once the connection is explained.
            .onChange(of: model.reroute?.position) { _, p in if let p { draft.position = p } }
        }
        .presentationDetents([.medium, .large])
    }
}

/// A full-width row that shades while pressed, as a list's does.
struct ListRowStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.background(configuration.isPressed ? Theme.fill : .clear)
    }
}

/// A part's name on a page without cards, and the way to all of it.
struct PartTitle: View {
    let title: String
    var more: String?
    var open: () -> Void = {}

    init(_ title: String, more: String? = nil, open: @escaping () -> Void = {}) {
        self.title = title
        self.more = more
        self.open = open
    }

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Text(title).font(.title3.weight(.semibold)).lineLimit(2).foregroundStyle(Theme.t1).accessibilityAddTraits(.isHeader)
            Spacer(minLength: 0)
            if let more {
                Button(action: open) {
                    HStack(spacing: 4) {
                        Text(more).monospacedDigit().fixedSize()
                        Image(systemName: "chevron.right").font(.caption.weight(.semibold))
                    }.font(.subheadline).foregroundStyle(Theme.t3).contentShape(Rectangle().inset(by: -14))
                }.buttonStyle(.plain).accessibilityLabel(title + " " + more)
            }
        }.lineLimit(1).frame(minHeight: 44)
    }
}

/// Side by side, or one under the other where the text is too large for that.
struct SideBySide<Content: View>: View {
    var spacing: CGFloat = 12
    @ViewBuilder let content: Content
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        let layout = typeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 4)) : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: spacing))
        layout { content }
    }
}

/// On the pages of a configuration that is not in use: which it is, and what went wrong there.
private struct UnusedProfile: ViewModifier {
    let store: KernelStore

    func body(content: Content) -> some View {
        if let name = store.profile {
            content
                .navigationSubtitle(name + " · " + TextTable.text(.message, "profile_unused"))
                .safeAreaInset(edge: .bottom, spacing: 0) {
                    if let error = store.actionError { PageCapsule(failed: error) }
                }
        } else {
            content
        }
    }
}

extension View {
    func unusedProfile(_ store: KernelStore) -> some View { modifier(UnusedProfile(store: store)) }

    /// A name on one line, on two where the text is very large.
    func nameLines(_ size: DynamicTypeSize) -> some View { lineLimit(size > .xLarge ? 2 : 1).truncationMode(.middle) }

    /// A row of a page without cards: inset, with a thin line under what it says.
    func partRow(line inset: CGFloat = 0, last: Bool = false) -> some View {
        overlay(alignment: .bottom) { if !last { Theme.line.frame(height: 0.5).padding(.leading, inset) } }
    }
}

/// 取消 over an editor: at once where nothing was changed, else it asks, from the button itself.
struct CancelButton: View {
    var asks = true
    var title = phoneText("Discard changes?")
    let discard: () -> Void
    @State private var asking = false

    var body: some View {
        Button(phoneText("Cancel")) { if asks { asking = true } else { discard() } }
            .confirmationDialog(title, isPresented: $asking, titleVisibility: .visible) {
                Button(phoneText("Discard changes"), role: .destructive, action: discard)
                Button(phoneText("Keep editing"), role: .cancel) {}
            }
    }
}

/// In the place of what is being read, once that takes a while.
struct LateProgress: View {
    @State private var late = false

    var body: some View {
        ProgressView().opacity(late ? 1 : 0).task {
            try? await Task.sleep(for: .milliseconds(300))
            withAnimation(.smooth(duration: 0.2)) { late = true }
        }
    }
}
