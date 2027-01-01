import RivuletControl
import RivuletKit
import SwiftUI

/// What a group takes of a source: its name filters (only names matching, none matching) and
/// how many of its nodes pass them now.
package struct SourceFilters: View {
    let model: NodesModel
    @Binding var draft: GroupRevision
    let source: GroupSource

    package init(model: NodesModel, draft: Binding<GroupRevision>, source: GroupSource) {
        self.model = model
        self._draft = draft
        self.source = source
    }

    private func set(_ key: KeyPath<GroupSource, String>, _ pattern: String) {
        draft.filter(source, include: key == \.include ? pattern : source.include, exclude: key == \.exclude ? pattern : source.exclude)
    }

    package var body: some View {
        let nodes = model.store.members(source.name)
        let passing = GroupFilter.passing(
            nodes.map { NodeName.short($0, source: source.name) }, include: source.include, exclude: source.exclude)
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text(source.name).font(.overview(12.5, .subheadline, weight: .medium))
                Spacer()
                Text(passing.map { L("%@ / %@ 个", $0.count, nodes.count) } ?? TextTable.text(.reason, "import.invalid_item"))
                    .font(.overview(11, .footnote).monospacedDigit())
                    .foregroundStyle(passing == nil ? Theme.danger : .secondary)
            }
            filter(L("只取名字匹配的"), \.include, placeholder: L("比如 香港|HK"))
            filter(L("去掉名字匹配的"), \.exclude, placeholder: L("比如 过期|剩余"))
            let picked = NamePattern(source.include).names.count, dropped = NamePattern(source.exclude).names.count
            if picked + dropped > 0 {
                HStack(spacing: 6) {
                    Text([picked > 0 ? L("单独勾了 %@ 个", picked) : nil, dropped > 0 ? L("单独去掉 %@ 个", dropped) : nil]
                        .compactMap { $0 }.joined(separator: L("，")))
                        .font(.overview(11, .footnote)).foregroundStyle(.secondary)
                    Spacer()
                    Button(L("清掉单独的勾选")) {
                        draft.filter(
                            source, include: NamePattern(source.include).custom, exclude: NamePattern(source.exclude).custom)
                    }
                    .buttonStyle(.borderless).font(.overview(11, .footnote))
                }
            }
        }
        .padding(.vertical, 2)
    }

    private func filter(_ label: String, _ key: KeyPath<GroupSource, String>, placeholder: String) -> some View {
        HStack(spacing: 6) {
            Text(label).font(.overview(11, .footnote)).foregroundStyle(.secondary)
                .lineLimit(1).frame(minWidth: 84, alignment: .leading).layoutPriority(1)
            TextField(
                label,
                text: Binding(
                    get: { NamePattern(source[keyPath: key]).custom },
                    set: {
                        var p = NamePattern(source[keyPath: key])
                        p.custom = $0
                        set(key, p.pattern)
                    }),
                prompt: Text(placeholder)
            )
            .textFieldStyle(.roundedBorder)
            .labelsHidden()
            .font(.overview(12, .subheadline).monospaced())
            .autocorrectionDisabled()
        }
        .help(L("按名字筛选，可以写正则"))
    }
}
