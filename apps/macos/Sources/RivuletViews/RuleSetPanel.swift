import RivuletControl
import RivuletKit
import SwiftUI

/// A rule set beside the list, in the same panel: how it stands, where it is from, how it
/// updates.
package struct RuleSetPanel: View {
    package init(model: RulesModel, editor: RuleSetEditor, delete: @escaping (String) -> Void) {
        self.model = model
        self.editor = editor
        self.delete = delete
    }

    let model: RulesModel
    @Bindable var editor: RuleSetEditor
    let delete: (String) -> Void

    package var body: some View {
        let status = model.ruleSets.first { $0.name == editor.name }
        Inspector(busy: editor.busy) {
            if editor.ready { RuleSetForm(editor: editor, summary: status.map(RuleSetText.line), writes: model.writes) }
            #if os(iOS)
            if let error = editor.error, !editor.ready {
                Text(error).foregroundStyle(Theme.danger)
                Button(TextTable.text(.button, "retry_managed")) { Task { await editor.load() } }
            }
            #endif
            if let status, model.store.runs { state(status) }
            if let name = editor.name, editor.ready, model.writes {
                Section { Button(L("删除这个规则集…"), role: .destructive) { delete(name) } }
            }
        } header: {
            #if os(macOS)
            InspectorTitle(close: model.close) {
                Text(editor.name ?? L("添加规则集")).font(.editorName).lineLimit(1).truncationMode(.middle)
            } note: {
                if let status { Text(RuleSetText.line(status)).font(.editorNote).foregroundStyle(.secondary) }
            }
            #endif
        } bar: {
            #if os(iOS)
            RuleActions(shows: editor.changed || editor.name == nil, ready: editor.changed && editor.problem == nil,
                        title: editor.name == nil ? L("添加") : L("保存"), save: model.saveSet,
                        discard: editor.changed ? { if editor.name == nil { editor.discard(); model.close() } else { editor.discard() } } : nil,
                        message: editor.error ?? (editor.changed ? editor.problem : nil), restored: editor.restored)
                .disabled(editor.busy)
            #else
            SlidingBar(shows: editor.changed || editor.restored || editor.name == nil || editor.error != nil) {
                InspectorBar { trouble } buttons: {
                    if editor.busy { ProgressView().controlSize(.small) }
                    if editor.name != nil, editor.changed { Button(L("不保存")) { editor.discard() }.disabled(editor.busy) }
                    if editor.ready, !editor.restored {
                        Button(editor.name == nil ? L("添加") : L("保存")) { model.saveSet() }
                            .fixedSize().buttonStyle(.borderedProminent)
                            .disabled(!editor.changed || editor.problem != nil || editor.busy)
                    }
                }
            }
            #endif
        }
        #if os(iOS)
        .disabled(editor.busy)
        #endif
    }

    @ViewBuilder private var trouble: some View {
        if editor.restored {
            Text(L("已还原")).foregroundStyle(.secondary)
        } else if let error = editor.error {
            Text(error).foregroundStyle(Theme.danger).help(error)
        } else if editor.changed, let problem = editor.problem {
            Text(problem).foregroundStyle(.secondary)
        }
    }

    @ViewBuilder private func state(_ r: RuleSetStatus) -> some View {
        let v = RuleSetText.view(r, now: model.now, errorKind: model.failureKinds[r.name])
        Section(header: EditorHeading(L("更新"))) {
            if v.tone == .danger {
                Text(v.short).foregroundStyle(Theme.danger).help(v.status)
            }
            if let note = cachedDownload(r.code, updated: r.updatedAtMs, now: model.now) { Text(note).foregroundStyle(Theme.t3) }
            else if let updated = r.updatedAtMs { LabeledContent(L("上次更新")) { Text(Format.ago(updated, now: model.now)) } }
            if r.type == .remote {
                if let next = r.nextUpdateMs { LabeledContent(L("下次检查")) { Text(Format.until(next, now: model.now)) } }
                Button(L("现在更新")) { model.update([r.name]) }.disabled(model.updating.contains(r.name))
            }
        }
    }
}
