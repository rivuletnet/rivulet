import RivuletControl
import RivuletKit
import SwiftUI

/// A new rule, in the panel's form: what it is about, then where that goes.
struct RuleAddition: View {
    @Bindable var model: RulesModel
    @Binding var draft: RuleDraft
    @FocusState private var focused: RuleAdding.What?
    @State private var open = false

    var body: some View {
        // Kept while the panel slides out.
        let adding = model.adding ?? RuleAdding()
        if adding.what == .other {
            RuleConditions(model: model, draft: $draft)
        } else {
            Section(footer: others) {
                Picker(L("条件"), selection: Binding(get: { adding.what }, set: { model.choose($0) })) {
                    ForEach(kinds(adding), id: \.self) { Text($0.label).tag($0) }
                }
                .pickerStyle(.segmented).labelsHidden().frame(maxWidth: .infinity)
                about(adding)
                    #if os(macOS)
                    // The form joins a window whose search field may already have focus.
                    .task(id: adding.what) {
                        await Task.yield()
                        guard !Task.isCancelled, model.adding?.what == adding.what else { return }
                        focused = adding.what
                    }
                    #endif
            }
            if adding.what == .site || adding.what == .app { lately(adding) }
        }
        Section {
            RoutePicker(model: model, draft: $draft)
            place(adding)
                #if os(iOS)
                .tint(.primary)
                #endif
        }
        Section {
            InspectorMore(open: $open) {
                RuleWords(draft: $draft, commented: model.writes)
                Toggle(L("先解析域名"), isOn: $draft.resolve).help(L("让 IP 条件也能判断域名"))
                RuleReach(model: model)
            }
        }
    }

    private func kinds(_ adding: RuleAdding) -> [RuleAdding.What] {
        #if os(iOS)
        // Only a kernel that actually reports apps can offer per-app routing.
        if adding.apps?.isEmpty != false { return RuleAdding.What.allCases.filter { $0 != .app } }
        #endif
        return RuleAdding.What.allCases
    }

    /// Any other condition: seldom, and for those who look for it.
    private var others: some View {
        Button(RuleText.ui("other")) { model.choose(.other) }.buttonStyle(.plain).font(.editorNote).foregroundStyle(Theme.t3)
            .frame(maxWidth: .infinity, alignment: .trailing)
    }

    @ViewBuilder private func about(_ adding: RuleAdding) -> some View {
        let typed = Binding(get: { model.adding?.typed ?? "" }, set: { model.type($0) })
        switch adding.what {
        case .site:
            #if os(iOS)
            LabeledContent(L("域名或 IP")) {
                TextField(L("域名或 IP"), text: typed, prompt: Text("example.com"))
                    .keyboardType(.URL).textInputAutocapitalization(.never).autocorrectionDisabled().multilineTextAlignment(.trailing)
            }
            #else
            TextField(L("域名或 IP"), text: typed, prompt: Text("example.com")).autocorrectionDisabled().focused($focused, equals: .site)
            #endif
        case .app:
            #if os(iOS)
            LabeledContent(L("进程名")) {
                TextField(L("进程名"), text: typed).textInputAutocapitalization(.never).autocorrectionDisabled().multilineTextAlignment(.trailing)
            }
            #else
            TextField(L("进程名"), text: typed).autocorrectionDisabled().focused($focused, equals: .app)
            #endif
        case .ruleSet:
            Picker(adding.what.label, selection: typed) {
                if adding.typed.isEmpty { Text(L("选一个")).tag("") }
                ForEach(model.ruleSets) { set in Text(set.name).tag(set.name) }
            }
            #if os(iOS)
            .accessibilityIdentifier("rule-set").tint(.primary)
            #else
            .focused($focused, equals: .ruleSet)
            #endif
        case .proto:
            Picker(adding.what.label, selection: Binding(get: { adding.typed }, set: { id in
                if let known = RuleAdding.Known.all.joined().first(where: { $0.id == id }) { model.choose(known) }
            })) {
                if adding.typed.isEmpty { Text(L("选一个")).tag("") }
                ForEach(RuleAdding.Known.all.indices, id: \.self) { i in
                    if i > 0 { Divider() }
                    ForEach(RuleAdding.Known.all[i]) { known in
                        Text(known.detail.map { "\(known.title)　\($0)" } ?? known.title).tag(known.id)
                    }
                }
            }
            #if os(iOS)
            .accessibilityIdentifier("rule-protocol").tint(.primary)
            #else
            .focused($focused, equals: .proto)
            #endif
        case .other: EmptyView()
        }
    }

    /// What was connected lately, narrowed by what is typed.
    @ViewBuilder private func lately(_ adding: RuleAdding) -> some View {
        let shown = adding.suggestions
        if !shown.isEmpty {
            Section(header: EditorHeading(L("最近连接"))) {
                ForEach(shown) { choice in
                    Button { model.choose(choice) } label: {
                        LabeledContent {
                            if let detail = choice.detail { Text(detail).lineLimit(1).truncationMode(.middle) }
                        } label: {
                            Text(choice.app.flatMap { AppIdentities.shared.identity($0)?.name } ?? choice.title).lineLimit(1).truncationMode(.middle)
                        }
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }
            }
        }
    }

    private func place(_ adding: RuleAdding) -> some View {
        let at: Int = if case .new(let at)? = model.editing?.kind { at } else { model.list.count }
        let places = Set([0, adding.natural ?? model.list.count, at, model.list.count]).sorted()
        return Picker(L("位置"), selection: Binding(get: { at }, set: { model.place(at: $0) })) {
            ForEach(places, id: \.self) { Text(model.placeText($0)).tag($0) }
        }
    }
}
