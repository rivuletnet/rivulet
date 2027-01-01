import RivuletControl
import SwiftUI

/// It reads the counts by itself: when one changes, the rest of the toolbar stays.
struct LinkStatusPicker: View {
    let state: LinkInvestigation
    let board: LinkBoard
    let compact: Bool
    var narrow = false

    var body: some View {
        let totals = board.totals
        let selection = Binding(get: { state.status }, set: state.selectStatus)
        let options = InsightConnections.Show.allCases
        if narrow {
            Picker(L("连接状态"), selection: selection) {
                ForEach(options, id: \.self) { kind in
                    Text(kind.title + (board.loaded ? "  " + String(totals[kind, default: 0]) : "")).tag(kind)
                }
            }.labelsHidden().monospacedDigit().pickerStyle(.menu).fixedSize()
        } else {
            WorkspaceSegments(title: L("连接状态"), options: options, selection: selection) { kind, active in
                let count = board.loaded ? totals[kind, default: 0] : nil
                if compact {
                    Text(kind.title).frame(width: 48, height: 27)
                        .accessibilityLabel(kind.title + (count.map { " " + String($0) } ?? "")).help(count.map { RivuletLanguage.current.count(.connections, $0) } ?? "")
                } else {
                    CountedSegment(title: kind.title, count: count, active: active,
                                   color: kind == .failed ? board.troubled ? Theme.danger : Theme.t3 : nil)
                }
            }
        }
    }
}

/// Toolbar items have their own focus scope. Pass the window find command
/// to the attached AppKit field without changing focus on live updates.
struct LinkSearch: NSViewRepresentable {
    @Binding var query: String
    let focus: Focus
    var placeholder = L("搜索连接")

    @MainActor final class Focus {
        weak var field: NSSearchField?
        func find() { field?.selectText(nil) }
    }

    @MainActor final class Coordinator: NSObject, NSSearchFieldDelegate {
        var query: Binding<String>
        init(_ query: Binding<String>) { self.query = query }

        func controlTextDidChange(_ notification: Notification) {
            if let field = notification.object as? NSSearchField { update(field) }
        }

        @objc func update(_ field: NSSearchField) {
            if query.wrappedValue != field.stringValue { query.wrappedValue = field.stringValue }
        }
    }

    func makeCoordinator() -> Coordinator { Coordinator($query) }

    func makeNSView(context: Context) -> NSSearchField {
        let field = NSSearchField()
        field.placeholderString = placeholder
        field.setAccessibilityLabel(placeholder)
        field.toolTip = placeholder + "  ⌘F"
        field.focusRingType = .default
        field.delegate = context.coordinator
        field.target = context.coordinator
        field.action = #selector(Coordinator.update(_:))
        field.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        focus.field = field
        return field
    }

    func updateNSView(_ field: NSSearchField, context: Context) {
        context.coordinator.query = $query
        if field.placeholderString != placeholder {
            field.placeholderString = placeholder
            field.setAccessibilityLabel(placeholder)
            field.toolTip = placeholder + "  ⌘F"
        }
        if field.stringValue != query { field.stringValue = query }
    }
}

/// What moves now, all of the list's connections together, and what the list covers.
struct LinkFooter: View {
    let window: WindowModel
    let state: LinkInvestigation
    let board: LinkBoard
    let compact: Bool
    private var model: FlowGroupsModel { board.model }

    var body: some View {
        HStack(spacing: compact ? 10 : 18) {
            if state.evidenceTitle == nil {
                Button {
                    state.paused = state.paused == nil ? board.listing.frame : nil
                } label: {
                    Image(systemName: state.paused == nil ? "pause.circle" : "play.circle.fill")
                        .font(.system(size: 16)).frame(width: 22, height: 24)
                }.buttonStyle(OverviewButtonStyle(horizontalInset: -2)).padding(.trailing, compact ? 0 : -6)
                    .accessibilityLabel(state.paused == nil ? L("暂停刷新") : L("回到实时"))
                    .help(state.paused == nil ? L("暂停刷新") : L("回到实时"))
                LinkPace(board: board, spacing: compact ? 10 : 18)
            } else {
                Text(RivuletLanguage.current.count(.connections, board.count))
            }
            if board.incomplete {
                Image(systemName: "circle.lefthalf.filled").foregroundStyle(Theme.reject)
                    .help(state.evidenceTitle != nil ? L("部分记录") : model.flows.unavailable ?? L("部分记录 · 未载入 %@ 条", model.flows.omitted))
                    .accessibilityLabel(L("部分记录"))
            }
            Spacer(minLength: 0)
            if let first = board.first, let anchor = state.anchor, anchor != first {
                Button { state.anchor = first } label: {
                    Image(systemName: "arrow.up.to.line").frame(width: 22, height: 24).contentShape(Rectangle())
                }.buttonStyle(.plain).help(state.sort == .recent ? L("回到最新") : L("回到顶部"))
                    .accessibilityLabel(L("回到顶部"))
            }
            if state.evidenceTitle == nil { scope }
        }.lineLimit(1).font(.system(size: 12)).monospacedDigit()
            .padding(.horizontal, 13).frame(height: 35)
            .background(.bar)
            .overlay(alignment: .top) { Theme.line.frame(height: 1) }
            .background {
                Group {
                    Button(L("返回")) { window.goBack() }.disabled(!window.canGoBack).keyboardShortcut("[", modifiers: .command)
                    Button(L("固定")) { state.toggleWatch(state.filters) }.disabled(state.filters.isEmpty).keyboardShortcut("d", modifiers: .command)
                }.opacity(0).allowsHitTesting(false).accessibilityHidden(true)
            }
    }

    private var scope: some View {
        HStack(spacing: 14) {
            if let paused = state.paused {
                Text(L("暂停于 ") + TimelineRows.clock(paused.end, seconds: true)).foregroundStyle(Theme.reject)
            } else {
                ScopeMenu(model: model, window: window).frame(maxWidth: compact ? 72 : 130, alignment: .trailing).fixedSize(horizontal: true, vertical: false)
            }
            Menu {
                ForEach(LinkInvestigation.Period.allCases, id: \.self) { period in
                    Button {
                        state.resetTime(period)
                    } label: {
                        let name = L("近 %@ 分钟", period.rawValue / 60)
                        if period == state.period { Label(name, systemImage: "checkmark") }
                        else { Text(name) }
                    }
                }
            } label: {
                HStack(spacing: 5) {
                    Text(L("近 %@ 分钟", state.period.rawValue / 60)).monospacedDigit()
                    Image(systemName: "chevron.down").font(.system(size: 8, weight: .semibold)).foregroundStyle(Theme.t4)
                }
            }.menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        }.font(.system(size: 12)).foregroundStyle(Theme.t2).lineLimit(1)
    }
}

/// How many connections are active and what they move: the part of the footer that changes
/// every second.
private struct LinkPace: View {
    let board: LinkBoard
    let spacing: CGFloat

    var body: some View {
        HStack(spacing: spacing) {
            HStack(spacing: 6) {
                Circle().fill(Theme.ok).frame(width: 7, height: 7)
                Text(String(board.totals[.active, default: 0])).fontWeight(.medium)
                Text(L("活动")).foregroundStyle(Theme.t2)
            }.accessibilityElement(children: .combine)
            rate("↓", "side.download", board.moving.down, Theme.downText)
            rate("↑", "side.upload", board.moving.up, Theme.upText)
        }.opacity(board.loaded ? 1 : 0)
    }

    private func rate(_ arrow: String, _ name: String, _ value: UInt64, _ color: Color) -> some View {
        HStack(spacing: 5) {
            Text(arrow).foregroundStyle(color)
            Text(Format.rate(Double(value))).fontWeight(.medium)
        }.fixedSize().accessibilityElement(children: .ignore)
            .accessibilityLabel(TextTable.text(.word, name) + " " + Format.rate(Double(value)))
    }
}

/// 当前网络 or 全部网络, named as the network is.
struct ScopeMenu: View {
    @Bindable var model: FlowGroupsModel
    let window: WindowModel

    var body: some View {
        let current = window.store.info?.network.map { window.store.networkName($0.id) ?? NetworkNames.label($0) }
        let title = model.scope == .all ? L("全部网络") : current ?? L("当前网络")
        Menu {
            Picker(L("范围"), selection: $model.scope) {
                Text(current ?? L("当前网络")).tag(FlowGroupsModel.Scope.current)
                Text(L("全部网络")).tag(FlowGroupsModel.Scope.all)
            }
            .pickerStyle(.inline).labelsHidden()
        } label: {
            HStack(spacing: 5) {
                Text(title).font(.system(size: 12)).foregroundStyle(Theme.t2).lineLimit(1).truncationMode(.middle)
                Image(systemName: "chevron.down").font(.system(size: 8, weight: .semibold)).foregroundStyle(Theme.t4)
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden)
        .help(title)
    }
}
