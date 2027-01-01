import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI

/// What an agent changed, entry by entry, over the configuration's versions, and the button
/// that puts it back. The two versions come from the kernel.
struct AgentChangeSheet: View {
    let store: KernelStore
    /// As it was when opened; the list says what it is now.
    let opened: AgentChange
    @State private var versions: Versions?
    @Environment(\.dismiss) private var dismiss

    struct Versions: Equatable {
        var from: JSONValue?
        var to: JSONValue?
        var lines: [ConfigChangeLine] {
            guard let from, let to else { return [] }
            return ConfigChangeLine.lines(from: from, to: to)
        }
    }

    private var change: AgentChange { store.agentChanges.first { $0.id == opened.id } ?? opened }

    var body: some View {
        let change = change
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 12) {
                Image(systemName: "pencil.circle.fill").font(.title).foregroundStyle(Theme.t2)
                VStack(alignment: .leading, spacing: 4) {
                    Text(AgentChangeText.title(change)).font(.title3.weight(.semibold))
                    Text(meta(change)).font(.callout).foregroundStyle(.secondary)
                }
            }.padding(22)
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    if let versions {
                        AgentChangeLines(lines: versions.lines)
                    } else {
                        ProgressView().controlSize(.small).frame(maxWidth: .infinity)
                    }
                    if let detail = AgentChangeText.detail(change) { Text(detail).foregroundStyle(Theme.t2) }
                    if let error = store.actionError { Text(error).foregroundStyle(Theme.danger) }
                }
                .frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 22).padding(.bottom, 16)
            }
            Divider()
            HStack {
                Spacer()
                Button(L("关闭")) { dismiss() }.keyboardShortcut(.cancelAction)
                if change.undoable {
                    Button(L("撤销")) { store.undoAgent(change.id) {} }
                        .keyboardShortcut(.defaultAction)
                        .disabled(!store.status.isOpen || store.undoing != nil)
                }
            }.padding(18)
        }
        .frame(width: 524, height: 410)
        .task(id: change.generation) { await load(change) }
        // Undone here or elsewhere: nothing is left to show.
        .onChange(of: store.agentChanges.contains { $0.id == opened.id }) { _, listed in if !listed { dismiss() } }
    }

    private func meta(_ c: AgentChange) -> String {
        Date(timeIntervalSince1970: Double(c.atMs) / 1000).formatted(Date.FormatStyle(date: .omitted, time: .shortened, locale: RivuletLanguage.current.locale))
    }

    private func load(_ c: AgentChange) async {
        async let from = try? store.connection.call(Methods.configGet, generation: c.fromGeneration)
        async let to = try? store.connection.call(Methods.configGet, generation: c.generation)
        let (before, after) = await (from, to)
        guard !Task.isCancelled else { return }
        versions = Versions(from: before?.config, to: after?.config)
    }
}

/// The entries two versions differ by, under a title for each section.
struct AgentChangeLines: View {
    let lines: [ConfigChangeLine]

    var body: some View {
        let sections = lines.reduce(into: [String]()) { if !$0.contains($1.section) { $0.append($1.section) } }
        ForEach(sections, id: \.self) { section in
            VStack(alignment: .leading, spacing: 7) {
                Text(title(section)).font(.headline)
                ForEach(lines.filter { $0.section == section }) { line in
                    HStack(alignment: .firstTextBaseline, spacing: 9) {
                        Image(systemName: symbol(line.kind)).font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(color(line.kind)).frame(width: 14).accessibilityLabel(word(line.kind))
                        Text(line.text).foregroundStyle(line.kind == .removed ? Theme.t2 : Theme.t1)
                            .strikethrough(line.kind == .removed, color: Theme.t3)
                        if let target = line.target {
                            Image(systemName: "arrow.right").font(.system(size: 10)).foregroundStyle(Theme.t4).accessibilityHidden(true)
                            Text(target).foregroundStyle(Theme.t2)
                        }
                    }
                    .font(.system(size: 13)).lineLimit(2).textSelection(.enabled)
                }
            }
        }
    }

    private func title(_ section: String) -> String {
        ProfileDifference.Section(rawValue: section)?.title ?? section
    }

    private func symbol(_ kind: ConfigChangeLine.Kind) -> String {
        switch kind {
        case .added: "plus"
        case .removed: "minus"
        case .edited: "pencil"
        }
    }

    private func word(_ kind: ConfigChangeLine.Kind) -> String {
        switch kind {
        case .added: TextTable.text(.reason, "component.added")
        case .removed: L("移除")
        case .edited: L("修改")
        }
    }

    private func color(_ kind: ConfigChangeLine.Kind) -> Color {
        switch kind {
        case .added: Theme.accent
        case .removed: Theme.reject
        case .edited: Theme.t3
        }
    }
}
