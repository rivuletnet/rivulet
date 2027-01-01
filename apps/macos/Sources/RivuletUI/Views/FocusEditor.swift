import AppKit
import RivuletControl
import SwiftUI

struct FocusEditor: View {
    let model: NodesModel
    let initialID: UUID
    @State private var initial: GroupRevision
    @State private var baseline: JSONValue
    @State private var references: [String]
    @State private var deleting = false
    @State private var confirmReset = false
    @State private var draft: GroupRevision
    @State private var choosing: Bool
    @State private var library = LibraryFilter()
    @State private var renaming: Bool
    @State private var settings = false
    @State private var showReferences = false
    @State private var confirmClose = false
    @State private var validating = false
    @State private var largeSave: RuleEditing.Mode?
    @State private var appeared = false
    @FocusState private var inName: Bool
    @Environment(\.accessibilityReduceMotion) private var reducedMotion

    init(model: NodesModel, edit: ComponentEditing) {
        self.model = model
        initialID = edit.id
        let initial = GroupRevision(edit)
        _initial = State(initialValue: initial)
        _baseline = State(initialValue: model.effective)
        _references = State(initialValue: [])
        _draft = State(initialValue: initial)
        _renaming = State(initialValue: edit.original == nil)
        _choosing = State(initialValue: edit.original == nil && initial.rows.isEmpty)
    }

    private var changed: Bool { draft != initial || initial.original == nil }
    private var invalid: String? {
        if let old = initial.original, Profile.group(old, in: baseline) != Profile.group(old, in: model.effective) {
            return L("这个组已在别处修改，请取消后重新打开")
        }
        guard let edit = model.editing, edit.id == initialID else { return nil }
        return model.problem(draft.updating(edit))
    }
    private var busy: Bool { validating || model.committing }
    private var canSave: Bool {
        changed && !busy && invalid == nil && model.editing?.id == initialID
    }
    private var motion: Animation? { reducedMotion ? nil : .smooth(duration: 0.24) }
    private var workspace: some View {
        let matches = draft.included(in: model.store)
        let total = draft.members.count + matches.values.reduce(0) { $0 + $1.count }
        let planIssue = model.previewTooLarge ? nil : model.planError
        let issue = initial.original == nil && draft.rows.isEmpty ? nil : invalid
        return HStack(spacing: 0) {
            GeometryReader { geo in
                let short = geo.size.height < 515
                let narrow = geo.size.width < 735
                VStack(alignment: .leading, spacing: short ? 16 : 24) {
                    header(narrow: narrow, total: total)
                    FocusMembers(model: model, draft: $draft, choosing: $choosing, library: $library, included: matches, compact: narrow, short: short)
                    if let message = model.commitError ?? issue ?? planIssue, draft.nameProblem(in: model.effective) == nil {
                        Label(message, systemImage: "exclamationmark.circle").foregroundStyle(Theme.danger)
                            .font(.system(size: 13)).lineLimit(2).help(message)
                    } else if changed && model.previewTooLarge {
                        Label(L("预演结果过大，保存时校验"), systemImage: "info.circle")
                            .font(.system(size: 12)).foregroundStyle(.secondary)
                    } else if changed && issue == nil, let plan = model.plan, plan.affectedFlows > 0 {
                        Text(L("影响 %@ 条连接", plan.affectedFlows)).foregroundStyle(.secondary).font(.system(size: 12))
                    }
                }
                .padding(.horizontal, narrow ? 24 : 50)
                .padding(.top, short ? 20 : 35)
                .padding(.bottom, short ? 20 : 32)
                .frame(maxWidth: 1120, maxHeight: .infinity, alignment: .top)
                .frame(maxWidth: .infinity, alignment: .top)
            }
            if choosing {
                FocusPicker(model: model, draft: $draft, filter: $library, included: matches) { choosing = false }
                    .frame(width: 320)
                    .editorPanel()
            }
        }
        .background(Theme.homePage)
        .animation(motion, value: choosing)
        .opacity(appeared || reducedMotion ? 1 : 0)
        .offset(y: appeared || reducedMotion ? 0 : 5)
        .disabled(busy)
    }

    private var controls: some View {
        workspace
        .navigationTitle("")
        .toolbar {
            ToolbarItem(placement: .navigation) {
                Button(action: cancel) { Text(L("取消")).frame(minWidth: 46) }.keyboardShortcut(choosing ? nil : .cancelAction).disabled(busy)
            }
            ToolbarItem(placement: .principal) {
                Text(initial.original == nil ? L("新建组") : L("编辑组")).font(.system(size: 14, weight: .semibold))
            }
            .sharedBackgroundVisibility(.hidden)
            ToolbarItem(placement: .primaryAction) {
                Button { confirmReset = true } label: { Label(L("还原所有更改"), systemImage: "arrow.uturn.backward") }
                    .help(L("还原所有更改")).disabled(draft == initial || busy)
            }
            ToolbarItem(placement: .primaryAction) {
                saveControls
            }
        }
        .onChange(of: renaming, initial: true) { _, on in
            if on { inName = true }
        }
        .onAppear {
            withAnimation(reducedMotion ? nil : .easeOut(duration: 0.19)) { appeared = true }
            references = initial.references(in: model.effective)
        }
        .onChange(of: model.effective) { _, profile in
            references = initial.references(in: profile)
        }
        .onChange(of: draft) { _, value in
            guard let edit = model.editing, edit.id == initialID else { return }
            let updated = value.updating(edit)
            guard updated.value != edit.value else { return }
            model.editing = updated
            model.schedulePlan()
        }
    }

    var body: some View {
        controls
        .confirmLargePreview($largeSave) { save($0, confirmed: true) }
        .confirmationDialog(L("还原本次编辑的所有更改？"), isPresented: $confirmReset, titleVisibility: .visible) {
            Button(L("还原"), role: .destructive) {
                draft = initial
                library = LibraryFilter()
                renaming = initial.original == nil
                choosing = false
            }
            Button(L("取消"), role: .cancel) {}
        }
        .confirmationDialog(L("删除「%@」？", initial.name), isPresented: $deleting, titleVisibility: .visible) {
            if let tag = initial.original, model.deleteProblem(tag).isEmpty {
                if model.canWriteDelete(tag) {
                    Button(L("从配置文件删除"), role: .destructive) { model.delete(tag, mode: .write) }
                }
                if model.store.runs { Button(L("临时去掉 1 小时")) { model.delete(tag, mode: .temporary) } }
            }
            Button(L("取消"), role: .cancel) {}
        } message: {
            Text(initial.original.map(model.deleteMessage) ?? "")
        }
        .confirmationDialog(L("要放弃对「%@」的更改吗？", draft.tag), isPresented: $confirmClose, titleVisibility: .visible) {
            Button(L("放弃更改"), role: .destructive) { exit(initial.original) }
            Button(L("继续编辑"), role: .cancel) {}
        }
    }

    private func header(narrow: Bool, total: Int) -> some View {
        let nameProblem = draft.nameProblem(in: model.effective)
        return HStack(spacing: narrow ? 12 : 17) {
            GroupMark(kind: draft.kind, small: narrow)
            VStack(alignment: .leading, spacing: 7) {
                HStack(spacing: 9) {
                    if renaming {
                        TextField(L("组名"), text: $draft.name)
                            .textFieldStyle(.plain).font(.system(size: narrow ? 21 : 25, weight: .semibold))
                            .focused($inName)
                            .onSubmit { finishRename() }
                            .padding(.bottom, 2)
                            .overlay(alignment: .bottom) {
                                Rectangle().fill(nameProblem == nil ? Theme.accent : Theme.danger).frame(height: 1)
                            }
                            .frame(maxWidth: 385)
                        Button(L("完成"), action: finishRename).disabled(nameProblem != nil)
                    } else {
                        Button { renaming = true } label: {
                            Text(draft.tag.isEmpty ? L("未命名组") : draft.tag)
                                .font(.system(size: narrow ? 21 : 26, weight: .semibold))
                                .lineLimit(1).truncationMode(.middle)
                        }.buttonStyle(.plain).help(L("改组名 · ") + draft.name)
                        Button { renaming = true } label: {
                            Label(L("改名"), systemImage: "pencil").font(.system(size: 12))
                                .foregroundStyle(.secondary).fixedSize().padding(4).contentShape(Rectangle())
                        }.buttonStyle(OverviewButtonStyle(horizontalInset: -1))
                        .keyboardShortcut("r", modifiers: .command)
                    }
                }
                HStack(spacing: 9) {
                    if let problem = nameProblem {
                        Label(problem, systemImage: "exclamationmark.circle")
                            .foregroundStyle(Theme.danger).lineLimit(1).truncationMode(.middle)
                    } else {
                        Text(RivuletLanguage.current.count(.members, total)).monospacedDigit().lineLimit(1)
                        if !references.isEmpty {
                            Text("·")
                            Button { showReferences.toggle() } label: {
                                HStack(spacing: 3) {
                                    Text(draft.renamed ? L("将同步更新 %@ 处引用", references.count) : L("%@ 处引用", references.count))
                                    Image(systemName: "chevron.right").font(.system(size: 9, weight: .semibold))
                                }.lineLimit(1)
                            }
                            .buttonStyle(.plain)
                            .foregroundStyle(draft.renamed ? Theme.accentText : Theme.homeCaption)
                            .popover(isPresented: $showReferences) { referenceList }
                        }
                    }
                }.font(.system(size: 12.5)).foregroundStyle(Theme.homeCaption)
            }
            Spacer(minLength: 6)
            Button { settings.toggle() } label: {
                HStack(spacing: 7) {
                    Image(systemName: "slider.horizontal.3")
                    if !narrow || !renaming { Text(draft.kind.strategyName) }
                    Image(systemName: "chevron.down").font(.system(size: 10, weight: .medium)).foregroundStyle(.secondary)
                }.font(.system(size: 13, weight: .medium)).foregroundStyle(.primary).padding(.horizontal, 5).frame(height: 25)
            }
            .controlSize(.large).buttonStyle(.glass).fixedSize()
            .help(L("选择策略与切换设置")).accessibilityLabel(L("组设置，") + draft.kind.strategyName)
            .popover(isPresented: $settings) {
                FocusSettings(draft: $draft) {
                    settings = false
                    deleting = true
                }
            }
        }
        .frame(height: narrow ? 57 : 63)
        .padding(.horizontal, 3)
    }

    private var referenceList: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(draft.renamed ? L("改名时同步更新") : L("使用这个组的位置")).font(.headline)
            if draft.renamed, let old = initial.original {
                Text(old + " → " + draft.tag).lineLimit(1).truncationMode(.middle)
                    .foregroundStyle(Theme.accentText)
            }
            Divider()
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 10) {
                    ForEach(references.indices, id: \.self) { i in
                        Label(references[i], systemImage: references[i] == L("默认出口") ? "arrow.up.right" : "arrow.triangle.branch")
                            .lineLimit(2).help(references[i])
                    }
                }
            }
            .scrollBounceBehavior(.basedOnSize)
            .frame(maxHeight: 272)
            .fixedSize(horizontal: false, vertical: true)
        }.padding(16).frame(width: 274)
    }

    private func finishRename() {
        guard draft.nameProblem(in: model.effective) == nil else { inName = true; return }
        draft.name = draft.tag
        renaming = false
    }
    private func cancel() {
        guard !busy else { return }
        if draft != initial { confirmClose = true } else { exit(initial.original) }
    }
    private func exit(_ tag: String?) {
        if let tag { model.initialScope = .group(tag) }
        model.selection = nil
        model.editing = nil
    }

    private var saveControls: some View {
        let writable = model.fromFile && initial.original.map(model.inFile) ?? true
        return EditorSave(title: L("保存"), writable: writable, temporary: model.store.runs, enabled: canSave, busy: busy) { mode, duration in
            if let duration { model.editing?.duration = duration }
            save(mode)
        }
    }

    private func save(_ mode: RuleEditing.Mode, confirmed: Bool = false) {
        guard canSave, let edit = model.editing else { return }
        var request = draft.updating(edit)
        request.mode = mode
        validating = true
        Task {
            defer { validating = false }
            if confirmed {
                guard model.canConfirmLargePreview(request) else { return }
            } else if !(await model.prepareEditorSave(request)) {
                if model.canConfirmLargePreview(request) { largeSave = mode }
                return
            }
            guard draft.value == .object(request.value), invalid == nil else { return }
            model.commit(mode, returnToGroup: true)
        }
    }
}

private struct GroupMark: View {
    let kind: GroupKind
    let small: Bool

    private var glyph: Glyph {
        switch kind {
        case .selector, .unknown: AppObject.group.glyph
        case .urltest: "gauge.with.dots.needle.67percent"
        case .fallback: "list.number"
        }
    }

    var body: some View {
        GlyphView(glyph)
            .symbolRenderingMode(.hierarchical)
            .font(.system(size: small ? 36 : 45, weight: .medium))
            .foregroundStyle(Theme.accent.gradient)
            .frame(width: small ? 44 : 56)
            .accessibilityHidden(true)
    }
}
