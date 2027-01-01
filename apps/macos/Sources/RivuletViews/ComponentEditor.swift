import RivuletControl
import RivuletKit
import SwiftUI

/// The nodes page's inspector: edits a node or group with fields generated from the
/// configuration schema, says what the change does, and saves it into the file or for a
/// while.
public struct ComponentEditor: View {
    @Bindable var model: NodesModel
    /// Deletes the component being edited (the page asks first); no button without it.
    var delete: ((String) -> Void)?
    /// Closes the editor; a button in the header and Esc. None where the platform closes it.
    var close: (() -> Void)?

    @State private var moreOpen: Bool?
    @Environment(\.editorDisclosuresOpen) private var openAll

    public init(model: NodesModel, delete: ((String) -> Void)? = nil, close: (() -> Void)? = nil) {
        self.model = model
        self.delete = delete
        self.close = close
    }

    /// The edit in the model, so the plan follows every change. Bound to one edit: a field
    /// of another component, ending its editing as the inspector moves on, writes nothing.
    private func binding(_ e: ComponentEditing) -> Binding<ComponentEditing> {
        let id = e.id
        return Binding(
            get: { model.editing?.id == id ? model.editing! : e },
            set: { new in
                guard model.editing?.id == id else { return }
                let changed = new.value != model.editing?.value || new.memberOf != model.editing?.memberOf
                model.editing = new
                if changed { model.schedulePlan() }
            })
    }

    public var body: some View {
        let e = model.editing ?? ComponentEditing(original: nil, kind: .node, value: [:], memberOf: [:], baseline: "")
        let editing = binding(e)
        let field = { (name: String) -> Binding<JSONValue?> in
            Binding(get: { editing.wrappedValue.value[name] }, set: { editing.wrappedValue.value[name] = $0 })
        }
        let catalog = model.catalog
        let spec = catalog.spec(e.type)
        Group {
            Inspector(busy: model.committing) {
                if e.original == nil && spec?.kind != .endpoint {
                    Section {
                        Picker(L("类型"), selection: Binding(get: { e.type }, set: { model.setType($0) })) {
                            ForEach(model.nodeTypes, id: \.type) { Text($0.title).tag($0.type) }
                            if spec == nil { Text(e.type).tag(e.type) }
                        }
                    }
                }
                if let spec {
                    Section(header: EditorHeading(L("连接"))) {
                        ForEach(spec.primary) { f in
                            SchemaFieldRow(catalog: catalog, field: f, value: field(f.name), referable: model.referable(except: e.name))
                        }
                    }
                    if !spec.more.isEmpty {
                        Section {
                            InspectorMore(open: Binding(get: { moreOpen ?? openAll }, set: { moreOpen = $0 })) {
                                ForEach(spec.more) { f in
                                    SchemaFieldRow(catalog: catalog, field: f, value: field(f.name), referable: model.referable(except: e.name))
                                }
                            }
                        }
                    }
                    // And any the followed device has no more, to take it out of.
                    let groups = model.groupTags + e.memberOf.keys.filter { !model.groupTags.contains($0) }.sorted()
                    if !groups.isEmpty {
                        Section(header: EditorHeading(L("在这些组里"))) {
                            ForEach(groups, id: \.self) { g in
                                Toggle(g, isOn: Binding(
                                    get: { e.memberOf[g] ?? false }, set: { editing.wrappedValue.memberOf[g] = $0 }))
                                .help(g)
                            }
                        }
                    }
                }
                if let tag = e.original, let delete {
                    Section {
                        Button(L("删除这个节点…"), role: .destructive) { delete(tag) }
                    }
                }
            } header: {
                EditorHeader(model: model, editing: editing, close: close)
            } bar: {
                // Only once something changed (or cannot be saved, and why).
                SaveBar(model: model, editing: editing)
            }
        }
        // Fields keep their own text; another component starts them afresh.
        .id(e.id)
    }
}


/// What is being edited: its name (edited in place), what it is, its latency and the
/// stages of the last test as one bar.
struct EditorHeader: View {
    let model: NodesModel
    @Binding var editing: ComponentEditing
    var close: (() -> Void)?

    var body: some View {
        let store = model.store
        let role = model.catalog.spec(editing.type)?.role
        let tag = editing.original
        let measured = tag.flatMap { model.withoutEffect($0) ? nil : $0 }
        Group {
            VStack(alignment: .leading, spacing: 10) {
                InspectorTitle(close: close) {
                    NameField(name: Binding(get: { editing.name }, set: { editing.value["name"] = .string($0) }),
                              prompt: role == .group ? L("新选择组") : L("新节点"), startEditing: editing.original == nil)
                } note: {
                    Text(model.catalog.label(editing.type)).font(.editorNote).foregroundStyle(.secondary)
                    if let d = model.catalog.spec(editing.type)?.description, !d.isEmpty {
                        HelpTip(d.replacingOccurrences(of: "`", with: "")).controlSize(.small)
                    }
                    if let tag, store.runs, !model.inFile(tag) {
                        Label(L("临时"), systemImage: "timer").font(.editorNote).foregroundStyle(Theme.temporary)
                            .help(L("不在配置文件里"))
                    }
                } beside: {
                    if let tag = measured, store.runs, role != .group, role != .block {
                        LatencyLabel(
                            result: store.measured(tag), testing: store.isTesting(tag),
                            onTest: store.status.isOpen ? { store.test([tag]) } : nil, compact: true)
                    }
                }
                if let tag = measured, role != .group, role != .block, let r = store.measured(tag), let s = r.segments {
                    StageBar(segments: LatencyText.segments(s))
                        .help(LatencyText.detail(r, now: Date()))
                }
            }
            .padding(.vertical, 2)
        }
    }
}

extension StageBar {
    func legend(_ shown: [(offset: Int, element: (label: String, ms: UInt64, us: UInt64?))], units: Bool) -> some View {
        HStack(spacing: units ? 12 : 9) {
            ForEach(shown, id: \.offset) { i, s in
                HStack(spacing: 4) {
                    RoundedRectangle(cornerRadius: 2).fill(Self.colors[i % Self.colors.count]).frame(width: 7, height: 7)
                    Text("\(s.label) \(s.us == nil ? "\(s.ms)" : Format.msFigure(us: s.us, ms: s.ms))\(units ? " " + Format.msUnit : "")")
                        .font(.editorNote.monospacedDigit()).foregroundStyle(.secondary)
                }
                .fixedSize()
            }
            if !units { Text(Format.msUnit).font(.editorNote).foregroundStyle(.tertiary).fixedSize() }
        }
        // One line that has to fit under the bar.
        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
    }
}

/// The name in the header: plain text until clicked (so opening the editor selects
/// nothing), then a field; a new component starts as a field.
struct NameField: View {
    @Binding var name: String
    let prompt: String
    var startEditing = false
    @State private var editing = false
    @FocusState private var focused: Bool

    var body: some View {
        Group {
            if editing || startEditing || name.isEmpty {
                TextField(L("名字"), text: $name, prompt: Text(prompt))
                    .textFieldStyle(.plain)
                    .labelsHidden()
                    .focused($focused)
                    .autocorrectionDisabled()
                    .onSubmit { editing = false }
                    .onChange(of: focused) { _, now in if !now { editing = false } }
            } else {
                Text(name).lineLimit(1).truncationMode(.middle)
                    .contentShape(Rectangle())
                    .onTapGesture {
                        editing = true
                        focused = true
                    }
                    .help(L("点击改名"))
            }
        }
        .font(.editorName)
    }
}

/// The editors' own sizes. The Mac has one text size; the phone's styles of the same size
/// follow the reader's.
extension Font {
    #if os(iOS)
    package static let editorName = Font.headline
    package static let editorNote = Font.caption2
    package static let editorBar = Font.caption
    #else
    package static let editorName = Font.system(size: 17, weight: .semibold)
    package static let editorNote = Font.system(size: 11)
    package static let editorBar = Font.system(size: 12)
    #endif
}

/// A section title in the editor: small and quiet, the fields are what matter.
package struct EditorHeading: View {
    let text: String
    package init(_ text: String) { self.text = text }

    package var body: some View {
        Text(text).font(.editorNote.weight(.semibold)).foregroundStyle(Theme.t4)
    }
}

/// A test's stages as one bar, a fixed colour per stage, and a legend under it. Stages
/// that took no time are left out.
struct StageBar: View {
    let segments: [(label: String, ms: UInt64, us: UInt64?)]

    /// One hue in steps, so the bar does not compete with the latency's state colour.
    static let colors: [Color] = [Theme.accent.opacity(0.3), Theme.accent.opacity(0.5), Theme.accent.opacity(0.75), Theme.accent]

    var body: some View {
        let shown = Array(segments.enumerated()).filter { ($0.element.us ?? $0.element.ms * 1000) > 0 }
        let total = Double(shown.reduce(0) { $0 + ($1.element.us ?? $1.element.ms * 1000) })
        if total > 0 {
            VStack(alignment: .leading, spacing: 6) {
                GeometryReader { geo in
                    HStack(spacing: 2) {
                        ForEach(shown, id: \.offset) { i, s in
                            Capsule().fill(Self.colors[i % Self.colors.count])
                                .frame(width: max(4, (geo.size.width - CGFloat(shown.count - 1) * 2) * Double(s.us ?? s.ms * 1000) / total))
                        }
                    }
                }
                .frame(height: 6)
                // Each figure whole; the unit once at the end when room is short.
                ViewThatFits(in: .horizontal) {
                    legend(shown, units: true)
                    legend(shown, units: false)
                }
            }
        }
    }
}

/// A labelled field of a form: the field carries its label on macOS; on iOS the label sits
/// in front and the text after it, as in Settings.
struct FieldRow<Field: View>: View {
    let label: Text
    @ViewBuilder var field: Field

    var body: some View {
        #if os(iOS)
        LabeledContent {
            field.multilineTextAlignment(.trailing)
        } label: {
            label
        }
        #else
        field
        #endif
    }
}

extension Binding where Value == JSONValue? {
    /// Editing a single nested setting must preserve unexposed keys.
    func member(_ name: String) -> Binding<JSONValue?> {
        Binding(
            get: { wrappedValue?[name] },
            set: { new in
                var object: [String: JSONValue] = if case .object(let current)? = wrappedValue { current } else { [:] }
                object[name] = new
                wrappedValue = object.isEmpty ? nil : .object(object)
            })
    }
}

/// One field, edited the way its schema says: a choice, a switch, a number, text, a masked
/// secret, a list, another outbound, nested settings, or JSON.
struct SchemaFieldRow: View {
    let catalog: Catalog
    let field: Catalog.Field
    @Binding var value: JSONValue?
    var referable: [String] = []
    /// Shown when empty instead of the schema's default.
    var placeholder: String?
    @State private var jsonText = ""
    @State private var listText = ""
    @State private var jsonError: String?
    @State private var open: Bool?
    @Environment(\.editorDisclosuresOpen) private var openAll

    var body: some View {
        content(catalog.input(field))
            .help(field.description.replacingOccurrences(of: "`", with: ""))
    }

    private var label: Text { Text(field.title + (field.required ? " *" : "")) }

    @ViewBuilder
    private func content(_ input: FieldInput) -> some View {
        switch input {
        case .nested(let sub): nested(sub)
        case .bool: toggle
        case .select(let choices): select(choices)
        case .reference: reference
        case .int: number
        case .secret: secret
        case .list: list
        case .numbers: numbers
        case .string:
            FieldRow(label: label) {
                TextField(text: text, prompt: Text(defaultHint ?? (field.name == "server" ? "example.com" : ""))) { label }
                    .autocorrectionDisabled()
                    #if os(iOS)
                    .textInputAutocapitalization(.never)
                    #endif
            }
        case .json: json
        }
    }

    private func nested(_ sub: [Catalog.Field]) -> some View {
        InspectorMore(field.title, open: Binding(get: { open ?? openAll }, set: { open = $0 })) {
            ForEach(sub) { f in
                SchemaFieldRow(catalog: catalog, field: f, value: $value.member(f.name), referable: referable)
                    #if os(macOS)
                    .padding(.leading, 15)
                    #endif
            }
        }
    }

    private var toggle: some View {
        Toggle(isOn: Binding(
            get: { value.map { $0 == .bool(true) } ?? (catalog.defaultValue(field) == .bool(true)) },
            set: { value = .bool($0) })
        ) { label }
    }

    private struct Choice: Identifiable {
        let id: String
        let title: String
    }

    private func select(_ choices: [JSONValue]) -> some View {
        let options: [Choice] = choices.map {
            Choice(id: RuleText.canonical($0), title: catalog.choiceTitle(field, $0) ?? NodeDetail.text($0))
        }
        let selection: Binding<String> = Binding(
            get: { value.map(RuleText.canonical) ?? "" },
            set: { key in value = choices.first { RuleText.canonical($0) == key } })
        let none: String? = !field.required || value == nil ? (defaultHint ?? (field.required ? L("选择…") : L("不设置"))) : nil
        return Picker(selection: selection) {
            if let none { Text(none).tag("") }
            ForEach(options) { o in Text(o.title).tag(o.id) }
        } label: {
            label
        }
    }

    private var reference: some View {
        Picker(selection: Binding(get: { value?.stringValue ?? "" }, set: { value = $0.isEmpty ? nil : .string($0) })) {
            Text(L("无")).tag("")
            ForEach(referable, id: \.self) { Text($0).tag($0) }
            if let v = value?.stringValue, !v.isEmpty, !referable.contains(v) { Text(v).tag(v) }
        } label: { label }
    }

    private var number: some View {
        FieldRow(label: label) {
            TextField(text: Binding(
                get: { value.map(RuleText.text) ?? "" },
                set: { t in
                    let s = t.trimmingCharacters(in: .whitespaces)
                    value = s.isEmpty ? nil : Int(s).map { .number(Double($0)) } ?? .string(s)
                }), prompt: Text(defaultHint ?? "")
            ) { label }
            .monospacedDigit()
            #if os(iOS)
            .keyboardType(.numberPad)
            #endif
        }
    }

    private var secret: some View {
        FieldRow(label: label) {
            SecretField(label, text: text, prompt: Text(placeholder ?? (field.required ? L("必填") : "")))
        }
    }

    private var list: some View {
        separated(prompt: L("用逗号分开"), parse: FieldInput.items, text: FieldInput.itemsText)
    }

    private var numbers: some View {
        separated(prompt: L("用逗号分开，如 0, 0, 0"), parse: FieldInput.numbers, text: FieldInput.numbersText).monospacedDigit()
    }

    /// The text as typed: a trailing comma stays while the value already has the items
    /// before it; the text follows the value only when the value changes elsewhere.
    private func separated(
        prompt: String, parse: @escaping (String) -> JSONValue?, text: @escaping (JSONValue?) -> String
    ) -> some View {
        FieldRow(label: label) {
            TextField(text: $listText, prompt: Text(prompt)) { label }
                .autocorrectionDisabled()
                #if os(iOS)
                .textInputAutocapitalization(.never)
                #endif
                .onChange(of: listText) { _, t in
                    let v = parse(t)
                    if v != value { value = v }
                }
                .onChange(of: value, initial: true) { _, v in
                    if parse(listText) != v { listText = text(v) }
                }
        }
    }

    private var json: some View {
        VStack(alignment: .leading, spacing: 4) {
            TextField(text: $jsonText, prompt: Text("JSON"), axis: .vertical) { label }
                .monospaced()
                .onSubmit(parseJSON)
                .onChange(of: jsonText) { parseJSON() }
            if let jsonError { Text(jsonError).font(.caption).foregroundStyle(Theme.danger) }
        }
        .onAppear { jsonText = value.map(RuleText.canonical) ?? "" }
    }

    /// Text that removes the field when emptied (unless it is required).
    private var text: Binding<String> {
        Binding(
            get: { value?.stringValue ?? "" },
            set: { t in value = t.isEmpty && !field.required ? nil : .string(t) })
    }

    private var defaultHint: String? {
        if let placeholder { return placeholder }
        return catalog.defaultValue(field).flatMap {
            if case .object = $0 { nil } else { L("默认 %@", catalog.choiceTitle(field, $0) ?? NodeDetail.text($0)) }
        }
    }

    private func parseJSON() {
        let t = jsonText.trimmingCharacters(in: .whitespacesAndNewlines)
        if t.isEmpty {
            value = nil
            jsonError = nil
            return
        }
        if let v = try? JSONDecoder().decode(JSONValue.self, from: Data(t.utf8)) {
            value = v
            jsonError = nil
        } else {
            jsonError = L("不是有效的 JSON")
        }
    }
}

/// At the bottom, only once something changed: what the change does (or why it cannot be
/// saved), 还原, and 保存 — into the file, or for a while from its menu. A component the
/// file does not have can only be applied for a while.
struct SaveBar: View {
    let model: NodesModel
    @Binding var editing: ComponentEditing

    var body: some View {
        let changed = model.change(editing) != nil
        let problem = model.problem(editing)
        if changed || model.commitError != nil {
            let writable = model.writable(editing)
            let ready = problem == nil && model.planError == nil && !model.committing
            InspectorBar { status(problem) } buttons: {
                if model.committing { ProgressView().controlSize(.small) }
                Button(L("还原")) { model.revert() }.disabled(model.committing)
                if writable, !model.store.runs || editing.original.map(model.withoutEffect) == true {
                    Button(L("保存")) { model.commit(.write) }
                        .fixedSize()
                        .buttonStyle(.borderedProminent)
                        .disabled(!ready)
                } else if writable {
                    SaveMenu(ready: ready) { model.commit(.write) } apply: { apply(for: $0) }
                } else {
                    Menu {
                        ForEach(RerouteDraft.Duration.temporary, id: \.self) { d in
                            Button(d.label) { apply(for: d) }
                        }
                    } label: {
                        Text(L("临时应用"))
                    }
                    .fixedSize()
                    .disabled(!ready)
                    .help(readOnly ?? "")
                }
            }
        }
    }

    private func apply(for duration: RerouteDraft.Duration) {
        editing.duration = duration
        model.commit(.temporary)
    }

    @ViewBuilder
    private func status(_ problem: String?) -> some View {
        if let error = model.commitError {
            Label(error, systemImage: "xmark.octagon.fill").foregroundStyle(Theme.danger)
        } else if let problem {
            Label(problem, systemImage: "exclamationmark.circle").foregroundStyle(.secondary)
        } else if let error = model.planError {
            Label(error, systemImage: "xmark.octagon.fill").foregroundStyle(Theme.danger)
        } else if let p = model.plan {
            Text(Self.summary(p, editing: editing.original)).foregroundStyle(.secondary)
        } else {
            HStack(spacing: 6) {
                ProgressView().controlSize(.mini)
                Text(L("检查中…")).foregroundStyle(.secondary)
            }
        }
    }

    /// Why only a temporary change is possible, in a few words.
    private var readOnly: String? {
        if !model.fromFile { return L("Rivulet 不是从配置文件启动的") }
        if let tag = editing.original, !model.inFile(tag) { return L("不在配置文件里") }
        return nil
    }

    /// `新增 hk-2 · 修改 proxy · 影响 3 条连接`. The component being edited is not named:
    /// changing it is what the bar is for.
    static func summary(_ p: RivuletControl.Preview, editing: String? = nil) -> String {
        var by: [String: [String]] = [:]
        var changesEdited = false
        for c in p.diff.components {
            let verb: String
            switch c.change {
            case .added: verb = TextTable.text(.reason, "component.added")
            case .removed: verb = L("去掉")
            default: verb = L("修改")
            }
            if verb == L("修改") && c.name == editing {
                changesEdited = true
                continue
            }
            by[verb, default: []].append(c.name)
        }
        var parts = [TextTable.text(.reason, "component.added"), L("修改"), L("去掉")].compactMap { v in by[v].map { "\(v) \($0.joined(separator: L("、")))" } }
        if parts.isEmpty && p.affectedFlows == 0 { parts.append(changesEdited ? L("不影响现有连接") : L("无实质变化")) }
        if p.affectedFlows > 0 { parts.append(L("影响 %@ 条连接", p.affectedFlows)) }
        return parts.joined(separator: " · ")
    }
}

extension EnvironmentValues {
    /// An editor opens scrolled to its save buttons; for screenshots.
    @Entry public var editorStartsAtBottom = false
}

extension EnvironmentValues {
    /// Opens the editor's folded sections at first, for the screenshot tool.
    @Entry public var editorDisclosuresOpen = false
}
