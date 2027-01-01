import AppKit
import RivuletControl
import SwiftUI

/// One node, without a second navigation stack. Group membership is part of
/// the same draft and the same patch as the connection settings.
struct AddNodeEditor: View {
    let model: NodesModel
    @State private var draft: NodeCreation
    @State private var appeared = false
    @State private var validating = false
    @State private var resetting = false
    @State private var discarding = false
    @State private var replacement: [String: JSONValue]?
    @State private var issue: String?
    @State private var largeSave: RuleEditing.Mode?
    @Environment(\.accessibilityReduceMotion) private var reducedMotion

    init(model: NodesModel, edit: ComponentEditing) {
        self.model = model
        _draft = State(initialValue: NodeCreation(edit, taken: model.tags))
    }

    private var busy: Bool { model.committing || validating }
    private var motion: Animation? { reducedMotion ? nil : .smooth(duration: 0.22) }
    private var problem: String? {
        if draft.edit.memberOf.contains(where: { $0.value && !model.groupTags.contains($0.key) }) {
            return L("所选的组已不在配置中，请取消后重新添加")
        }
        return model.problem(draft.edit)
    }
    private var canSave: Bool { !busy && model.editing?.id == draft.edit.id && problem == nil }

    var body: some View {
        workspace
            .navigationTitle("")
            .toolbar {
                ToolbarItem(placement: .navigation) {
                    Button(action: cancel) { Text(L("取消")).frame(minWidth: 46) }
                        .keyboardShortcut(.cancelAction).disabled(busy)
                }
                ToolbarItem(placement: .principal) {
                    Text(L("添加节点")).font(.system(size: 14, weight: .semibold))
                }.sharedBackgroundVisibility(.hidden)
                ToolbarItem(placement: .primaryAction) {
                    Button { resetting = true } label: { Label(L("还原所有更改"), systemImage: "arrow.uturn.backward") }
                        .help(L("还原所有更改")).disabled(!draft.dirty || busy)
                }
                ToolbarItem(placement: .primaryAction) { saveControls }
            }
            .onAppear { withAnimation(motion) { appeared = true } }
            .onChange(of: draft.edit.value) { sync() }
            .onChange(of: draft.edit.memberOf) { sync() }
            .confirmationDialog(L("放弃这个节点？"), isPresented: $discarding, titleVisibility: .visible) {
                Button(L("放弃更改"), role: .destructive) { close() }
                Button(L("继续编辑"), role: .cancel) {}
            }
            .confirmationDialog(L("还原本次填写的内容？"), isPresented: $resetting, titleVisibility: .visible) {
                Button(L("还原"), role: .destructive) {
                    draft = NodeCreation(draft.initial, taken: model.tags)
                    issue = nil
                }
                Button(L("取消"), role: .cancel) {}
            }
            .confirmationDialog(L("用链接中的连接设置替换已填写的内容？"),
                isPresented: Binding(get: { replacement != nil }, set: { if !$0 { replacement = nil } }),
                titleVisibility: .visible, presenting: replacement
            ) { node in
                Button(L("替换设置")) { draft.replace(with: node) }
                Button(L("取消"), role: .cancel) {}
            }
            .confirmLargePreview($largeSave) { save($0, confirmed: true) }
    }

    private var workspace: some View {
        GeometryReader { geo in
            let compact = geo.size.height < 525
            let width = min(882, geo.size.width - 88)
            ScrollView {
                VStack(alignment: .leading, spacing: compact ? 17 : 24) {
                    header
                    HStack(alignment: .top, spacing: 22) {
                        VStack(alignment: .leading, spacing: 12) {
                            if let spec = model.catalog.spec(draft.edit.type) {
                                NodeConnectionFields(model: model, spec: spec, edit: $draft.edit, compact: compact)
                                    .id(spec.type)
                                    .modifier(FocusSurface())
                            }
                            status
                        }
                        .frame(maxWidth: .infinity)
                        if !model.groupTags.isEmpty {
                            NodeDestinations(model: model, memberships: $draft.edit.memberOf, compact: compact)
                                .frame(width: (width * 0.32).rounded())
                                .modifier(FocusSurface())
                        }
                    }
                }
                .animation(motion, value: draft.edit.type)
                .frame(width: width)
                .padding(.top, compact ? 22 : 43).padding(.bottom, 28)
                .frame(maxWidth: .infinity)
            }
            .scrollBounceBehavior(.basedOnSize)
            .opacity(appeared || reducedMotion ? 1 : 0)
            .offset(y: appeared || reducedMotion ? 0 : 5)
        }
        .background(Theme.homePage)
        .disabled(busy)
    }

    private var header: some View {
        HStack(spacing: 15) {
            GlyphView(.node)
                .font(.system(size: 37, weight: .medium))
                .foregroundStyle(Color.accentColor).accessibilityHidden(true)
            Menu {
                Picker(L("协议"), selection: Binding(
                    get: { draft.edit.type },
                    set: { type in
                        guard let spec = model.catalog.spec(type) else { return }
                        draft.select(spec, catalog: model.catalog, taken: model.tags)
                    })
                ) {
                    ForEach(model.nodeTypes, id: \.type) { spec in Text(spec.title).tag(spec.type) }
                }.pickerStyle(.inline)
            } label: {
                HStack(spacing: 10) {
                    Text(model.catalog.label(draft.edit.type)).font(.system(size: 26, weight: .semibold))
                        .lineLimit(1).contentTransition(.opacity)
                    Image(systemName: "chevron.down").font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(.secondary)
                }.padding(.vertical, 5)
            }
            .menuStyle(.button).menuIndicator(.hidden).buttonStyle(OverviewButtonStyle())
            .fixedSize().accessibilityLabel(L("选择协议")).accessibilityValue(model.catalog.label(draft.edit.type))
            .help(L("选择协议"))
            Spacer(minLength: 12)
            Button(action: pasteLink) {
                Label(L("粘贴链接"), systemImage: "doc.on.clipboard")
                    .font(.system(size: 13, weight: .medium)).padding(.horizontal, 4)
            }
            .buttonStyle(.glass).controlSize(.large)
            .help(L("从剪贴板读取一个节点的分享链接"))
        }
    }

    @ViewBuilder private var status: some View {
        let missing = model.catalog.spec(draft.edit.type).flatMap { ComponentCheck.missingField(draft.edit.value, spec: $0) }
        let local = draft.dirty && problem != missing ? problem : nil
        let error = issue ?? local ?? model.commitError ?? (model.previewTooLarge ? nil : model.planError)
        if let error {
            Label(error, systemImage: "exclamationmark.circle")
                .font(.callout).foregroundStyle(Theme.danger).lineLimit(2).help(error)
        } else if model.previewTooLarge {
            Label(L("预演结果过大，添加时校验"), systemImage: "info.circle").foregroundStyle(.secondary)
        } else if let plan = model.plan, plan.affectedFlows > 0 {
            Text(L("影响 %@ 条连接", plan.affectedFlows)).foregroundStyle(.secondary)
        }
    }

    private func sync() {
        issue = nil
        let edit = draft.edit
        guard let current = model.editing, current.id == edit.id,
              current.value != edit.value || current.memberOf != edit.memberOf else { return }
        model.editing = edit
        model.schedulePlan()
    }

    private func pasteLink() {
        guard !busy else { return }
        let text = NSPasteboard.general.string(forType: .string) ?? ""
        validating = true
        issue = nil
        Task {
            defer { validating = false }
            do {
                let node = try await model.singleNode(text)
                guard model.editing?.id == draft.edit.id else { return }
                if draft.edit.value != draft.initial.value { replacement = node }
                else { draft.replace(with: node) }
            } catch let error as NodesModel.NodeInputError {
                issue = error.message
            } catch {
                // Parser diagnostics may contain a URL with credentials.
                issue = L("无法读取节点链接，请检查链接后重试")
            }
        }
    }

    private func cancel() {
        guard !busy else { return }
        if draft.dirty { discarding = true } else { close() }
    }
    private func close() {
        model.initialScope = draft.initial.creationScope
        model.selection = nil
        model.editing = nil
    }

    private var saveControls: some View {
        EditorSave(title: L("添加"), writable: model.fromFile, temporary: model.store.runs, enabled: canSave, busy: busy) { mode, duration in
            if let duration { draft.edit.duration = duration }
            save(mode)
        }
    }

    private func save(_ mode: RuleEditing.Mode, confirmed: Bool = false) {
        guard canSave else { return }
        var request = draft.edit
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
            guard draft.edit.value == request.value, draft.edit.memberOf == request.memberOf, problem == nil else { return }
            model.commit(mode)
        }
    }
}

private struct NodeDestinations: View {
    let model: NodesModel
    @Binding var memberships: [String: Bool]
    let compact: Bool
    @State private var search = ""
    @Environment(\.accessibilityReduceMotion) private var reducedMotion

    var body: some View {
        let groups = model.groupTags
        let shown = groups.filter { search.isEmpty || $0.localizedCaseInsensitiveContains(search) }
        let rowHeight: CGFloat = compact ? 46 : 53
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text(L("加入分组")).font(.system(size: 14, weight: .semibold))
                Spacer()
                Text("\(memberships.values.count(where: { $0 })) / \(groups.count)")
                    .monospacedDigit().foregroundStyle(.secondary)
            }
            .padding(.horizontal, 17).frame(height: compact ? 46 : 53)
            if groups.count > 6 || !search.isEmpty {
                SearchField(text: $search, prompt: L("搜索分组"), findShortcut: true)
                    .padding(.horizontal, 12).padding(.bottom, 9)
            }
            Divider()
            ScrollView {
                LazyVStack(spacing: 0) {
                    ForEach(shown, id: \.self) { tag in
                        let selected = memberships[tag] == true
                        Button { memberships[tag] = !selected } label: {
                            HStack(spacing: 10) {
                                Image(systemName: selected ? "checkmark.circle.fill" : "circle")
                                    .font(.system(size: 16))
                                    .foregroundStyle(selected ? Color.accentColor : Color.secondary.opacity(0.4))
                                    .contentTransition(.opacity)
                                    .animation(reducedMotion ? nil : .easeOut(duration: 0.14), value: selected)
                                Text(tag).lineLimit(1).truncationMode(.middle)
                                Spacer(minLength: 4)
                                Text("\(model.store.members(tag).count)").monospacedDigit().foregroundStyle(.secondary)
                            }
                            .padding(.horizontal, 10).frame(height: rowHeight - 4).contentShape(Rectangle())
                        }
                        .buttonStyle(OverviewButtonStyle(horizontalInset: 0))
                        .padding(.vertical, 2).help(tag)
                        .accessibilityValue(selected ? L("已加入") : L("未加入"))
                        .accessibilityAddTraits(selected ? .isSelected : [])
                    }
                }.padding(.horizontal, 7)
            }
            .scrollBounceBehavior(.basedOnSize)
            .frame(height: rowHeight * CGFloat(min(compact ? 5 : 7, groups.count)))
            .overlay { if shown.isEmpty { Text(L("没有匹配的分组")).foregroundStyle(.secondary) } }
        }
    }
}
