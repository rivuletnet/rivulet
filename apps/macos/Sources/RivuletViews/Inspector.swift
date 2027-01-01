import RivuletKit
import SwiftUI

// What the panels beside a list are made of: a node's, a rule's, a rule set's.

/// A form under a header that stays, over a bar that comes when there is something to save.
package struct Inspector<Header: View, Content: View, Bar: View>: View {
    var busy = false
    @ViewBuilder let content: Content
    @ViewBuilder let header: Header
    @ViewBuilder let bar: Bar

    package init(busy: Bool = false, @ViewBuilder content: () -> Content, @ViewBuilder header: () -> Header, @ViewBuilder bar: () -> Bar) {
        self.busy = busy
        self.content = content()
        self.header = header()
        self.bar = bar()
    }

    package var body: some View {
        #if os(macOS)
        // What scrolls fades out at the title and the bar, into the panel's own ground. The
        // system's own edge draws a line there and cuts the text at it, in every style.
        Form { content }
            .formStyle(.grouped)
            .scrollContentBackground(.hidden)
            .safeAreaInset(edge: .top, spacing: 0) {
                header.padding(.horizontal, 18).padding(.vertical, 13).inspectorEdge(.top)
            }
            .safeAreaInset(edge: .bottom, spacing: 0) { bar }
            .disabled(busy)
        #else
        WorkspaceForm {
            // A phone's scrolls with the rest.
            header
            content
        }
        .safeAreaInset(edge: .bottom, spacing: 0) { bar }
        #endif
    }
}

#if os(macOS)
/// The panel's ground behind its title or its bar, thinning out over what scrolls beside it.
private struct FadingEdge: ViewModifier {
    let under: VerticalEdge
    private let reach: CGFloat = 18

    func body(content: Content) -> some View {
        content.background {
            Theme.panel.overlay(alignment: under == .top ? .bottom : .top) {
                LinearGradient(colors: [Theme.panel, Theme.panel.opacity(0)], startPoint: under == .top ? .top : .bottom, endPoint: under == .top ? .bottom : .top)
                    .frame(height: reach).offset(y: under == .top ? reach : -reach)
            }
            .allowsHitTesting(false).accessibilityHidden(true)
        }
    }
}
#endif

extension View {
    /// The title or the bar of a panel, at which what scrolls ends: on a phone with a line.
    @ViewBuilder package func inspectorEdge(_ edge: VerticalEdge) -> some View {
        #if os(macOS)
        modifier(FadingEdge(under: edge)).zIndex(1)
        #else
        if edge == .top {
            self
            Divider()
        } else {
            VStack(spacing: 0) {
                Divider()
                self
            }
            .background(.bar)
        }
        #endif
    }
}

/// What the panel is about: its name, a line under it, what there is to say of it now, and
/// the way out.
package struct InspectorTitle<Name: View, Note: View, Beside: View>: View {
    var close: (() -> Void)?
    @ViewBuilder let name: Name
    @ViewBuilder let note: Note
    @ViewBuilder let beside: Beside

    package init(close: (() -> Void)?, @ViewBuilder name: () -> Name, @ViewBuilder note: () -> Note, @ViewBuilder beside: () -> Beside = { EmptyView() }) {
        self.close = close
        self.name = name()
        self.note = note()
        self.beside = beside()
    }

    package var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            VStack(alignment: .leading, spacing: 3) {
                name
                HStack(spacing: 4) { note }
            }
            Spacer(minLength: 8)
            beside
            if let close { CloseButton(action: close) }
        }
    }
}

/// What is seldom changed, folded. On the Mac what unfolds are rows of the card like any other,
/// where a disclosure group would press them all into one.
package struct InspectorMore<Content: View>: View {
    let title: String
    @Binding var open: Bool
    @ViewBuilder let content: Content
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    package init(_ title: String = L("更多设置"), open: Binding<Bool>, @ViewBuilder content: () -> Content) {
        self.title = title
        _open = open
        self.content = content()
    }

    package var body: some View {
        #if os(macOS)
        Button {
            withAnimation(reduceMotion ? nil : .smooth(duration: 0.24)) { open.toggle() }
        } label: {
            HStack(spacing: 6) {
                Image(systemName: "chevron.right").font(.system(size: 9, weight: .semibold)).foregroundStyle(.tertiary)
                    .rotationEffect(.degrees(open ? 90 : 0))
                Text(title)
                Spacer(minLength: 0)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityValue(open ? L("已展开") : L("已收起"))
        if open { content }
        #else
        RowDisclosure(title, isExpanded: $open) { content }
        #endif
    }
}

/// Says what a change does, or what keeps it from being saved, beside its buttons.
package struct InspectorBar<Status: View, Buttons: View>: View {
    @ViewBuilder let status: Status
    @ViewBuilder let buttons: Buttons

    package init(@ViewBuilder status: () -> Status, @ViewBuilder buttons: () -> Buttons) {
        self.status = status()
        self.buttons = buttons()
    }

    package var body: some View {
        HStack(spacing: 8) {
            status.font(.editorBar).lineLimit(2)
            Spacer(minLength: 8)
            buttons
        }
        // As high without its buttons, so that nothing moves when they go.
        .frame(minHeight: 24)
        .padding(.horizontal, 16).padding(.vertical, 10)
        .inspectorEdge(.bottom)
    }
}

/// A bar that slides in at the foot of a panel when there is something to save, and out again.
package struct SlidingBar<Bar: View>: View {
    let shows: Bool
    @ViewBuilder let bar: Bar
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    package init(shows: Bool, @ViewBuilder bar: () -> Bar) {
        self.shows = shows
        self.bar = bar()
    }

    package var body: some View {
        // Something is always there, so that the first time slides in as well.
        VStack(spacing: 0) {
            if shows { bar.transition(reduceMotion ? .opacity : .move(edge: .bottom).combined(with: .opacity)) }
        }
        .frame(maxWidth: .infinity)
        .animation(reduceMotion ? .easeOut(duration: 0.15) : .smooth(duration: 0.2), value: shows)
    }
}

/// Saves into the file, or for a while from its menu.
package struct SaveMenu: View {
    var title = L("保存")
    let ready: Bool
    let write: () -> Void
    let apply: (RerouteDraft.Duration) -> Void

    package init(title: String = L("保存"), ready: Bool, write: @escaping () -> Void, apply: @escaping (RerouteDraft.Duration) -> Void) {
        self.title = title
        self.ready = ready
        self.write = write
        self.apply = apply
    }

    package var body: some View {
        Menu {
            ForEach(RerouteDraft.Duration.temporary, id: \.self) { d in
                Button(L("临时应用 %@", d.label)) { apply(d) }
            }
        } label: {
            Text(title)
        } primaryAction: {
            write()
        }
        .fixedSize()
        .buttonStyle(.borderedProminent)
        .disabled(!ready)
        .help(L("写进配置文件；菜单里可以只临时应用"))
    }
}
