#if os(macOS)
import AppKit
#endif
import RivuletKit
import RivuletControl
import SwiftUI

/// A rule beside the list, or one being added, in the panel nodes are edited in. Opening it
/// changes nothing, and what is changed in it waits for 保存.
package struct RulePanel: View {
    package init(model: RulesModel, edit: RuleEditing, delete: @escaping (RuleOrigin) -> Void) {
        self.model = model
        self.edit = edit
        self.delete = delete
    }

    @Bindable var model: RulesModel
    let edit: RuleEditing
    let delete: (RuleOrigin) -> Void
    @State private var last: RuleOrigin?
    @State private var recent: [FlowRow]?

    package var body: some View {
        // While the panel slides out or fades into the next one, it shows what it did.
        let live = model.editing?.id == edit.id
        let o = live ? model.shown : last
        Inspector(busy: model.saving || model.committing || model.store.managedBusy) {
            if edit.isNew { RuleAddition(model: model, draft: draft) } else { facts(o) }
        } header: {
            #if os(macOS)
            InspectorTitle(close: model.close) {
                Text(edit.isNew ? L("添加规则") : o.map { RuleText.title($0.rule) } ?? RuleText.title(edit.draft.rule))
                    .font(.editorName).lineLimit(1).truncationMode(.tail)
                    .help(o.map { RuleText.conditions($0.rule) } ?? "")
            } note: {
                if let o { RuleState(model: model, origin: o) }
            }
            #endif
        } bar: {
            RuleBar(model: model, edit: edit)
        }
        #if os(macOS)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(edit.isNew ? L("添加规则") : L("规则详情"))
        #else
        // Disabling a focused TextField would dismiss and then reopen the keyboard on save.
        .allowsHitTesting(!model.saving && !model.committing && !model.store.managedBusy)
        #endif
        .onChange(of: model.recent, initial: true) { _, now in
            if live { recent = now }
        }
        .onChange(of: live ? model.shown : nil, initial: true) { _, now in if let now { last = now } }
    }

    private var draft: Binding<RuleDraft> {
        Binding {
            model.editing?.id == edit.id ? model.editing?.draft ?? edit.draft : edit.draft
        } set: { new in
            guard model.editing?.id == edit.id, !model.undoing, !model.saving, !model.committing, model.editing?.draft != new else { return }
            model.editing?.draft = new
        }
    }

    @ViewBuilder private func facts(_ o: RuleOrigin?) -> some View {
        Section {
            RuleWords(draft: draft, commented: o?.overlay == nil && (model.writes || !draft.wrappedValue.comment.isEmpty), writes: model.writes)
        } header: {
            #if os(iOS)
            if let o { RuleState(model: model, origin: o) }
            #endif
        }
        RuleConditions(model: model, draft: draft)
        Section { RoutePicker(model: model, draft: draft) }
        RuleMore(model: model, draft: draft, until: o?.overlay?.expiresAtMs, temporary: o?.overlay != nil, keeps: o.map(model.canKeep) == true, now: model.now)
        // Insert both sections in the same update so the delete button never moves under a finger.
        if let o, let recent {
            if model.store.runs { RuleHits(model: model, origin: o, recent: recent) }
            Section { removal(o) }
        }
    }

    @ViewBuilder private func removal(_ o: RuleOrigin) -> some View {
        if o.overlay != nil {
            Button(L("撤销这条临时规则"), role: .destructive) { model.leave { $0.end(o); $0.close() } }
        } else if model.writes {
            Button(L("删除这条规则…"), role: .destructive) { delete(o) }
        } else if model.store.runs {
            #if os(macOS)
            Button(L("临时去掉 1 小时"), role: .destructive) { model.remove(o, mode: .temporary, duration: .hour) }
            #else
            Button(L("临时去掉 1 小时"), role: .destructive) { delete(o) }
            #endif
        }
    }
}

/// Where a rule stands and what is unusual about it, in one quiet line.
private struct RuleState: View {
    let model: RulesModel
    let origin: RuleOrigin

    var body: some View {
        let o = origin
        let words = [
            L("规则 %@", o.index + 1), o.disabled ? L("已停用") : nil,
            model.shadowed[o.index].flatMap { RuleText.neverMatches($0) && !o.disabled ? RuleText.finding($0) : nil },
        ].compactMap { $0 }
        HStack(spacing: 6) {
            #if os(iOS)
            EditorHeading(words.joined(separator: " · "))
            #else
            Text(words.joined(separator: " · ")).foregroundStyle(.secondary)
            #endif
            if let overlay = o.overlay {
                Label(overlay.expiresAtMs.map { L("%@到期", Format.until($0, now: model.now)) } ?? L("临时"), systemImage: "timer").foregroundStyle(Theme.temporary)
            }
        }
        .font(.editorNote)
        #if os(macOS)
        .lineLimit(1)
        #endif
    }
}

/// Its name and what is written beside it.
struct RuleWords: View {
    @Binding var draft: RuleDraft
    /// Only the file has comments.
    let commented: Bool
    var writes = true
    #if os(iOS)
    @FocusState private var focused: String?
    @Environment(\.verticalSizeClass) private var height
    #endif

    var body: some View {
        #if os(iOS)
        entry(L("名称"), text: $draft.name, prompt: L("无"))
        #else
        TextField(L("名称"), text: $draft.name, prompt: Text(L("无")))
        #endif
        if commented {
            if writes {
                #if os(iOS)
                entry(L("注释"), text: $draft.comment, prompt: RuleText.ui("add_note"))
                #else
                TextField(L("注释"), text: $draft.comment, prompt: Text(RuleText.ui("add_note")), axis: .vertical).lineLimit(1...8)
                    // As long as one likes: Return is another line of it.
                    .onKeyPress(.return) {
                        guard let field = NSApp.keyWindow?.firstResponder as? NSTextView, !field.hasMarkedText() else { return .ignored }
                        field.insertNewlineIgnoringFieldEditor(nil)
                        return .handled
                    }
                #endif
            } else {
                LabeledContent(L("注释")) { Text(draft.comment).multilineTextAlignment(.trailing).textSelection(.enabled) }
            }
        }
    }

    #if os(iOS)
    private func entry(_ title: String, text: Binding<String>, prompt: String) -> some View {
        let compact = height == .compact && focused == title
        return LabeledContent(title) {
            // Form can cache the height of a single-line field as its editor grows. Size
            // the row from the same text, including an empty line after a final Return.
            ZStack(alignment: .trailing) {
                Text(text.wrappedValue + "\u{200B}").lineLimit(compact ? 2 : nil).fixedSize(horizontal: false, vertical: true)
                    .hidden().accessibilityHidden(true)
                TextField(title, text: text, prompt: Text(prompt), axis: .vertical)
                    .lineLimit(compact ? 2 : nil).fixedSize(horizontal: false, vertical: true)
                    .focused($focused, equals: title)
                    .accessibilityIdentifier(title == L("注释") ? "rule-comment" : "rule-name")
                    .multilineTextAlignment(.trailing).autocorrectionDisabled().textInputAutocapitalization(.never)
            }
        }
        .background { if compact { TypingRow() } }
    }
    #endif
}

/// The conditions, one a row, and whether all of them or any one is asked for.
struct RuleConditions: View {
    let model: RulesModel
    @Binding var draft: RuleDraft

    var body: some View {
        Section(header: EditorHeading(L("条件"))) {
            if draft.rows.count > 1, draft.extra.isEmpty {
                Picker(L("条件"), selection: $draft.either) {
                    Text(L("全部满足")).tag(false)
                    Text(L("任一满足")).tag(true)
                }
                .pickerStyle(.segmented).labelsHidden().frame(maxWidth: .infinity)
            }
            if draft.rows.isEmpty && draft.extra.isEmpty { Text(L("所有连接")) }
            ForEach(draft.rows) { row in
                ConditionRow(model: model, row: $draft.rows.row(row)) { draft.rows.removeAll { $0.id == row.id } }
            }
            ForEach(draft.extra.keys.sorted(), id: \.self) { key in
                // Kept as it is; changed in the configuration's text.
                Text(RuleText.combo(key, draft.extra[key])).foregroundStyle(.secondary).textSelection(.enabled).help(L("要改请到配置页"))
            }
            Menu {
                ForEach(RuleText.fields, id: \.key) { field in
                    Button(field.label) {
                        var row = RuleDraft.Row(field: field.key)
                        row.begin(network: model.store.info?.network?.kind.rawValue)
                        draft.rows.append(row)
                    }
                }
            } label: {
                HStack(spacing: 4) {
                    Text(L("添加条件"))
                    Image(systemName: "chevron.down").font(.system(size: 8, weight: .semibold)).foregroundStyle(.tertiary)
                }
                #if os(macOS)
                .foregroundStyle(.secondary)
                #else
                .foregroundStyle(Color.accentColor)
                #endif
                .contentShape(Rectangle())
            }
            #if os(macOS)
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            #else
            .buttonStyle(.borderless)
            #endif
        }
    }
}

/// Where the rule sends connections: groups, no proxy, refusing, single nodes.
struct RoutePicker: View {
    let model: RulesModel
    @Binding var draft: RuleDraft

    private enum Way: Hashable { case none, to(String), reject, drop }

    var body: some View {
        let store = model.store
        let groups = store.allGroups
        let rest = model.outbounds.filter { !groups.contains($0) }
        // One that refuses is 拦截 itself.
        let nodes = rest.filter { !store.isDirect($0) && store.role($0) != .block }
        Picker(L("走向"), selection: Binding(get: { way }, set: choose)) {
            if way == .none { Text(L("选一个")).tag(Way.none) }
            ForEach(groups, id: \.self, content: outbound)
            Divider()
            ForEach(rest.filter(store.isDirect), id: \.self, content: outbound)
            Text(L("拦截")).tag(Way.reject)
            Text(L("丢弃")).tag(Way.drop)
            Divider()
            ForEach(nodes, id: \.self, content: outbound)
            if case .to(let name) = way, !(groups + nodes).contains(name), !store.isDirect(name) { outbound(name) }
        }
        #if os(iOS)
        .tint(.primary)
        #endif
    }

    private func outbound(_ name: String) -> some View { Text(model.store.outboundName(name)).tag(Way.to(name)) }

    private var way: Way {
        if draft.action == .reject { return draft.drop ? .drop : .reject }
        return draft.outbound.isEmpty ? .none : .to(draft.outbound)
    }

    private func choose(_ way: Way) {
        var d = draft
        switch way {
        case .none: return
        case .to(let name): (d.action, d.outbound, d.drop) = (.route, name, false)
        case .reject: (d.action, d.drop) = (.reject, false)
        case .drop: (d.action, d.drop) = (.reject, true)
        }
        // Rejecting has no outbound. Picking the original action again should clear the edit.
        if d.action == .reject, let original = model.original, original.action == .reject {
            d.outbound = original.outbound
        }
        draft = d
    }
}

/// What is seldom changed.
private struct RuleMore: View {
    let model: RulesModel
    @Binding var draft: RuleDraft
    let until: UInt64?
    let temporary: Bool
    /// It can go into the file as it is.
    let keeps: Bool
    let now: Date
    @Environment(\.editorDisclosuresOpen) private var openAll
    @State private var open: Bool?

    var body: some View {
        Section {
            InspectorMore(open: Binding(get: { open ?? openAll }, set: { open = $0 })) {
                if temporary {
                    Picker(L("有效期"), selection: $draft.lasts) {
                        Text(until.map { L("%@到期", Format.until($0, now: now)) } ?? L("不到期")).tag(RuleDraft.Lasts.asIs)
                        Divider()
                        ForEach(RerouteDraft.Duration.temporary, id: \.self) { Text(L("从现在起 %@", $0.label)).tag(RuleDraft.Lasts.more($0)) }
                        if keeps { Text(RuleText.ui("forever")).tag(RuleDraft.Lasts.always) }
                    }
                }
                Toggle(L("先解析域名"), isOn: $draft.resolve).help(L("让 IP 条件也能判断域名"))
                if !temporary { Toggle(L("停用"), isOn: $draft.disabled) }
                RuleReach(model: model)
            }

        }
    }
}

/// The latest connections that would go another way once this is saved, to look through.
struct RuleReach: View {
    let model: RulesModel
    @State private var shows = false

    var body: some View {
        if model.dirty, !model.restored, let changed = model.preview?.changed, !changed.isEmpty {
            LabeledContent(RuleText.ui("affected")) {
                Button { shows = true } label: { Text(L("%@ 条", changed.count.formatted(.number.locale(RivuletLanguage.current.locale)))).monospacedDigit().contentShape(Rectangle()) }
                    .buttonStyle(.plain)
                    .popover(isPresented: $shows, arrowEdge: .leading) { list(changed) }
            }
        }
    }

    private func list(_ changed: [RouteChange]) -> some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 10) {
                ForEach(changed, id: \.flow) { change in RouteChangeRow(change: change, store: model.store) }
            }
            .padding(16)
        }
        #if os(macOS)
        .frame(width: 340).frame(maxHeight: 320)
        #else
        .presentationDetents([.medium, .large]).presentationDragIndicator(.visible)
        #endif
    }
}

/// How often it matched, when last, and the latest connections that did.
private struct RuleHits: View {
    let model: RulesModel
    let origin: RuleOrigin
    let recent: [FlowRow]

    var body: some View {
        let hit = model.hit(origin)
        Section(header: EditorHeading(L("命中"))) {
            LabeledContent(L("次数")) { Text((hit?.hits ?? 0).formatted(.number.locale(RivuletLanguage.current.locale))).monospacedDigit() }
            LabeledContent(L("上次")) { Text(hit?.lastHitMs.map { Format.ago($0, now: model.now) } ?? L("没命中过")).monospacedDigit() }
            ForEach(recent, id: \.id) { row in
                Button { show(row) } label: {
                    LabeledContent {
                        Text(Format.ago(row.endedMs ?? row.startedMs, now: model.now)).monospacedDigit()
                    } label: {
                        Text(row.host).lineLimit(1).truncationMode(.middle)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain).help(L("在洞察里看"))
            }
        }
    }

    /// The connections of this rule to the same place, where connections are looked into.
    private func show(_ row: FlowRow) {
        guard let window = model.store.window else { return }
        let rule = LinkPoint(.rule(row.generation, row.reason), RuleText.title(origin.rule, index: origin.index))
        let site = row.registrable.map { LinkPoint(.site($0), $0) }
        window.choose([rule] + (site.map { [$0] } ?? []))
    }
}

// MARK: - Saving

/// 不保存 and 保存, once something is changed; for a moment that it is as it was.
private struct RuleBar: View {
    @Bindable var model: RulesModel
    let edit: RuleEditing

    var body: some View {
        let e = model.editing?.id == edit.id ? model.editing ?? edit : edit
        let live = model.editing?.id == edit.id
        #if os(iOS)
        let temporary = model.store.runs && model.shown?.overlay == nil
        let writes = !temporary || model.writes && (model.change(e)?.write != nil || e.isNew)
        let incomplete = e.isNew && (!model.addable || e.draft.action == .route && e.draft.outbound.isEmpty)
        RuleActions(shows: e.isNew || live && model.dirty, ready: model.savable(e),
                    title: writes ? (e.isNew ? L("添加") : L("保存")) : Self.hour,
                    save: { model.save(writes ? .init(.write) : .init(.temporary)) },
                    discard: model.dirty ? { model.discard() } : nil,
                    apply: temporary && e.draft.comment == (model.original?.comment ?? "") ? { model.save(.init(.temporary, $0)) } : nil,
                    message: model.commitError ?? model.previewError ?? (incomplete ? nil : model.problem(e)),
                    restored: model.restored)
        #else
        SlidingBar(shows: e.isNew || live && (model.dirty || model.restored)) {
            let busy = model.saving || model.committing
            InspectorBar { status(e, busy: busy) } buttons: {
                if busy { ProgressView().controlSize(.small) }
                if !model.restored {
                    if !e.isNew { Button(L("不保存")) { model.discard() }.disabled(busy) }
                    save(e).disabled(busy)
                }
            }
        }
        #endif
    }

    #if os(macOS)
    @ViewBuilder private func save(_ e: RuleEditing) -> some View {
        let ready = model.savable(e)
        if !model.store.runs || model.shown?.overlay != nil {
            // Neither has another way to be saved.
            Button(e.isNew ? L("添加") : L("保存")) { model.save(.init(.write)) }
                .fixedSize().buttonStyle(.borderedProminent).disabled(!ready)
        } else if model.writes, model.change(e).map({ $0.write != nil }) ?? true {
            SaveMenu(title: e.isNew ? L("添加") : L("保存"), ready: ready) { model.save(.init(.write)) } apply: { model.save(.init(.temporary, $0)) }
        } else {
            Menu(Self.hour) {
                ForEach(RerouteDraft.Duration.temporary.filter { $0 != .hour }, id: \.self) { d in Button(L("临时 %@", d.label)) { model.save(.init(.temporary, d)) } }
            } primaryAction: { model.save(.init(.temporary, .hour)) }
                .fixedSize().buttonStyle(.borderedProminent).disabled(!ready)
        }
    }

    #endif

    static let hour = L("临时 %@", RerouteDraft.Duration.hour.label)

    @ViewBuilder private func status(_ e: RuleEditing, busy: Bool) -> some View {
        // Nothing is wrong with a new rule that is not finished yet.
        let problem = e.isNew && (!model.addable || e.draft.action == .route && e.draft.outbound.isEmpty) ? nil : model.problem(e)
        if model.restored {
            Text(L("已还原")).foregroundStyle(.secondary)
        } else if busy {
            EmptyView()
        } else if let error = model.commitError ?? model.previewError {
            Text(error).foregroundStyle(Theme.danger).help(error)
        } else if let problem {
            Text(problem).foregroundStyle(.secondary)
        }
    }
}

/// What becomes of the changes when something else is asked for: asked once.
package struct RuleLeaving: ViewModifier {
    package init(model: RulesModel) { self.model = model }

    @Bindable var model: RulesModel

    package func body(content: Content) -> some View {
        let set = model.setEditor
        let note = model.noting?.changed == true ? model.noting : nil
        let new = note == nil && (set.map { $0.name == nil } ?? (model.editing?.isNew == true))
        let writes = note != nil || set != nil || !model.store.runs || model.shown?.overlay != nil || (!model.store.followed && model.editing.map(model.writable) == true)
        let savable = note != nil || set.map { $0.changed && $0.problem == nil && !$0.busy } ?? (model.editing.map(model.savable) == true)
        let name = set?.name ?? model.shown.map { RuleText.title($0.rule) } ?? ""
        let prompt = if let note {
            RuleText.ui(note.was.isEmpty ? "new_note_prompt" : "note_prompt")
        } else if new {
            RuleText.ui(set == nil ? "rule_prompt" : "set_prompt")
        } else {
            RuleText.ui("changed", ["name": name])
        }
        content
            // The buttons say what goes on; that the question went away says nothing.
            .ruleQuestion(prompt,
                                isPresented: Binding(get: { model.leaving != nil && !model.saving && !model.notingBusy && model.confirmingAll == nil }, set: { _ in })) {
                if savable {
                    Button(writes ? new ? L("添加") : L("保存") : RuleBar.hour) {
                        if note != nil { model.saveNote() } else if set != nil { model.saveSet() } else { model.save(writes ? .init(.write) : .init(.temporary, .hour)) }
                    }
                }
                Button(new ? L("不添加") : L("不保存"), role: .destructive) { model.discardAndLeave() }
                Button(L("继续编辑"), role: .cancel) { model.stay() }
            }
            .confirmationDialog(RuleText.ui("all_prompt"), isPresented: Binding(get: { model.confirmingAll != nil }, set: { _ in }),
                                titleVisibility: .visible, presenting: model.confirmingAll) { how in
                Button(L("继续")) { model.confirmingAll = nil; model.save(how, sure: true) }
                Button(L("取消"), role: .cancel) { model.confirmingAll = nil; model.stay() }
            }
    }
}

private extension View {
    /// A phone can present confirmation dialogs as popovers with the cancel action omitted.
    /// Keep all three choices visible even when the question came from a navigation button.
    func ruleQuestion<A: View>(_ title: String, isPresented: Binding<Bool>, @ViewBuilder actions: () -> A) -> some View {
        #if os(iOS)
        alert(title, isPresented: isPresented, actions: actions)
        #else
        confirmationDialog(title, isPresented: isPresented, titleVisibility: .visible, actions: actions)
        #endif
    }
}

#if os(iOS)
/// A multiline field can grow behind the keyboard's suggestions after Form has
/// already scrolled to the first line. Reveal the row again when its height changes.
package struct TypingRow: UIViewRepresentable {
    package init() {}
    package func makeUIView(context: Context) -> Anchor { Anchor() }
    package func updateUIView(_ view: Anchor, context: Context) {}

    package final class Anchor: UIView {
        package override func didMoveToWindow() {
            super.didMoveToWindow()
            NotificationCenter.default.removeObserver(self)
            if window != nil {
                NotificationCenter.default.addObserver(self, selector: #selector(reveal), name: UIResponder.keyboardDidShowNotification, object: nil)
            }
        }

        package override func layoutSubviews() {
            super.layoutSubviews()
            DispatchQueue.main.async { [weak self] in self?.reveal() }
        }

        @objc private func reveal() {
            var parent = superview
            while let view = parent {
                if let scroll = view as? UIScrollView {
                    scroll.scrollRectToVisible(convert(bounds, to: scroll).insetBy(dx: 0, dy: -12), animated: false)
                    return
                }
                parent = view.superview
            }
        }
    }
}

/// Above the keyboard and tab bar. The main button always says what a tap will do.
package struct RuleActions: View {
    let shows: Bool
    let ready: Bool
    let title: String
    let save: () -> Void
    let discard: (() -> Void)?
    let apply: ((RerouteDraft.Duration) -> Void)?
    let message: String?
    let restored: Bool
    @Environment(\.dynamicTypeSize) private var size
    @Environment(\.verticalSizeClass) private var height

    package init(shows: Bool, ready: Bool, title: String = L("保存"), save: @escaping () -> Void,
                 discard: (() -> Void)? = nil, apply: ((RerouteDraft.Duration) -> Void)? = nil,
                 message: String? = nil, restored: Bool = false) {
        self.shows = shows
        self.ready = ready
        self.title = title
        self.save = save
        self.discard = discard
        self.apply = apply
        self.message = message
        self.restored = restored
    }

    package var body: some View {
        // With a landscape keyboard the inset can consume the entire typing area.
        if height == .compact {
            Color.clear.frame(height: 0).toolbar {
                if restored {
                    ToolbarItem(placement: .topBarTrailing) { Text(L("已还原")).foregroundStyle(.secondary) }
                } else if shows {
                    if let message {
                        ToolbarItem(placement: .principal) {
                            Text(message).font(.footnote).foregroundStyle(.secondary).lineLimit(2)
                        }
                    }
                    ToolbarItemGroup(placement: .topBarTrailing) {
                        if let discard { Button(L("不保存"), action: discard) }
                        duration
                        Button(title, action: save).buttonStyle(.glassProminent).disabled(!ready)
                    }
                }
            }
        } else {
            bottomBar
        }
    }

    @ViewBuilder private var duration: some View {
        if let apply {
            Menu {
                ForEach(RerouteDraft.Duration.temporary, id: \.self) { d in
                    Button(L("临时应用 %@", d.label)) { apply(d) }
                }
            } label: {
                Image(systemName: "clock").frame(minWidth: 24, minHeight: 24)
            }
            .accessibilityLabel(L("有效期")).buttonStyle(.glass).disabled(!ready)
        }
    }

    private var bottomBar: some View {
        SlidingBar(shows: shows || restored) {
            VStack(spacing: 6) {
                if restored {
                    Text(L("已还原")).foregroundStyle(.secondary).frame(minHeight: 44)
                } else {
                    if let message { Text(message).font(.footnote).foregroundStyle(.secondary).lineLimit(3) }
                    HStack(spacing: 10) {
                        if let discard { Button(L("不保存"), action: discard).buttonStyle(.glass) }
                        Spacer(minLength: 0)
                        duration
                        Button(title, action: save).buttonStyle(.glassProminent).disabled(!ready)
                    }
                    .controlSize(size.isAccessibilitySize ? .regular : .large)
                    .dynamicTypeSize(...DynamicTypeSize.xxLarge)
                }
            }
            .padding(.horizontal, 16).padding(.vertical, 8)
            .background(.bar)
        }
    }
}
#endif
