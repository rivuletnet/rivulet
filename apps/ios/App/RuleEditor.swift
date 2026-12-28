import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI

extension RulesModel {
    var inspecting: Bool { editing != nil || setEditor != nil || noting != nil }
}

/// One destination for the rules tab and for another configuration's navigation stack.
/// Keep the page that is sliding away even after the model has closed it.
struct RuleEditor: View {
    let model: RulesModel
    @State private var edit: RuleEditing?
    @State private var editor: RuleSetEditor?
    @State private var note: RuleNoting?
    @State private var deleting: RuleOrigin?
    @State private var deletingSet: String?
    @FocusState private var writing: Bool
    @Environment(\.verticalSizeClass) private var height

    init(model: RulesModel) {
        self.model = model
        _edit = State(initialValue: model.editing)
        _editor = State(initialValue: model.setEditor)
        _note = State(initialValue: model.noting)
    }

    var body: some View {
        let guarded = model.unsaved || model.saving || model.committing || model.notingBusy
        Group {
            if let editor {
                RuleSetPanel(model: model, editor: editor) { deletingSet = $0 }
                    .environment(\.secretsShown, Screenshot.value("showSecrets") == "YES")
                    .navigationTitle(editor.name ?? "添加规则集")
            } else if let note {
                comment(note)
            } else if let edit {
                let current = model.editing ?? edit
                RulePanel(model: model, edit: current) { deleting = $0 }
                    .navigationTitle(current.isNew ? model.title(current) : RuleText.title(model.shown?.rule ?? edit.draft.rule))
                    .onChange(of: model.editing?.draft) { if let current = model.editing { self.edit = current } }
            }
        }
        .disabled(model.undoing)
        .workspacePage()
        .contentMargins(.top, 12, for: .scrollContent)
        .listSectionSpacing(18)
        .disclosureGroupStyle(RuleDisclosure())
        .navigationBarTitleDisplayMode(.inline)
        .unusedProfile(model.store)
        .scrollDismissesKeyboard(.interactively)
        .environment(\.editorStartsAtBottom, Screenshot.atBottom("editor"))
        .navigationBarBackButtonHidden(guarded)
        .toolbar {
            if guarded {
                ToolbarItem(placement: .topBarLeading) {
                    Button("返回", systemImage: "chevron.backward", action: model.close)
                        .keyboardShortcut(.cancelAction)
                }
            }
        }
        // With the system Back button hidden, an edge swipe asks the very same question.
        .simultaneousGesture(DragGesture(minimumDistance: 24).onEnded { swipe in
            if swipe.startLocation.x < 36, swipe.translation.width > 46,
               swipe.translation.width > abs(swipe.translation.height) * 2 { model.close() }
        }, isEnabled: guarded)
        .accessibilityAction(.escape, model.close)
        .modifier(RuleLeaving(model: model))
        .modifier(RuleRemoval(model: model, deleting: $deleting))
        .confirmationDialog("从配置中删除规则集「\(deletingSet ?? "")」？",
                            isPresented: Binding(get: { deletingSet != nil }, set: { if !$0 { deletingSet = nil } }), titleVisibility: .visible) {
            Button("删除规则集", role: .destructive) { model.removeSet() }
            Button("取消", role: .cancel) {}
        }
    }

    private func comment(_ initial: RuleNoting) -> some View {
        let current = model.noting ?? initial
        return Inspector {
            Section {
                TextField("注释", text: Binding(get: { model.noting?.text ?? initial.text }, set: { if !model.notingBusy { model.noting?.text = $0 } }),
                          prompt: Text(RuleText.ui("add_note")), axis: .vertical)
                    .lineLimit(3...(height == .compact && writing ? 3 : Int.max))
                    .focused($writing).accessibilityIdentifier("block-comment")
                    .background { if height == .compact && writing { TypingRow() } }
                if let error = current.error { Text(error).font(.footnote).foregroundStyle(Theme.danger) }
            }
        } header: {
        } bar: {
            RuleActions(shows: current.changed, ready: current.changed, save: model.saveNote,
                        discard: model.discardNote)
        }
        .allowsHitTesting(!model.notingBusy)
        .onChange(of: model.noting?.text) { _, text in
            if let text { note?.text = text }
        }
        .navigationTitle(initial.was.isEmpty ? RuleText.ui("add_note") : RuleText.ui("edit_note"))
        .onAppear { writing = true }
    }
}

/// The same chevron weight and colour as the value menus, independent of the switch tint.
private struct RuleDisclosure: DisclosureGroupStyle {
    @Environment(\.accessibilityReduceMotion) private var reduced

    func makeBody(configuration: Configuration) -> some View {
        Button {
            withAnimation(reduced ? .easeOut(duration: 0.15) : .smooth(duration: 0.24)) {
                configuration.isExpanded.toggle()
            }
        } label: {
            HStack {
                configuration.label
                Spacer()
                Image(systemName: "chevron.right").font(.footnote.weight(.semibold)).foregroundStyle(.secondary)
                    .rotationEffect(.degrees(configuration.isExpanded ? 90 : 0))
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        if configuration.isExpanded { configuration.content.transition(.opacity) }
    }
}

struct RuleRemoval: ViewModifier {
    let model: RulesModel
    @Binding var deleting: RuleOrigin?

    func body(content: Content) -> some View {
        content.confirmationDialog(
            "删除规则「\(deleting.map { RuleText.title($0.rule) } ?? "")」？",
            isPresented: Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } }),
            titleVisibility: .visible, presenting: deleting
        ) { o in
            if model.writes, model.removable(o) {
                Button("从配置文件删除", role: .destructive) { remove(o, mode: .write) }
            }
            if model.store.runs {
                Button("临时去掉 1 小时") { remove(o, mode: .temporary) }
            }
            Button("取消", role: .cancel) {}
        }
    }

    private func remove(_ origin: RuleOrigin, mode: RuleEditing.Mode) {
        model.remove(origin, mode: mode, told: true)
        if model.shown == origin { model.discard(); model.close() }
    }
}
