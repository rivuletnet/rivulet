import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI

/// A group being made or changed: its name and strategy, its members in order with the one
/// it starts on, and what it takes from each subscription. Nothing applies until saved.
struct GroupEditor: View {
    let model: NodesModel
    let delete: (String) -> Void
    private let initial: GroupRevision
    private let editID: UUID
    @State private var draft: GroupRevision
    @State private var choosing: Bool
    @State private var library = LibraryFilter()
    /// The source whose filter is open.
    @State private var filtering: GroupSource.ID?
    @State private var validating = false
    @State private var largeSave: RuleEditing.Mode?
    @Environment(\.dynamicTypeSize) private var typeSize

    /// `opened`: the edit before its changes, when it comes back with some.
    init(model: NodesModel, edit: ComponentEditing, opened: ComponentEditing?, delete: @escaping (String) -> Void) {
        self.model = model
        self.delete = delete
        editID = edit.id
        initial = GroupRevision(opened.flatMap { $0.id == edit.id ? $0 : nil } ?? edit)
        _draft = State(initialValue: GroupRevision(edit))
        _choosing = State(initialValue: Screenshot.value("groupLibrary") == "YES")
    }

    private var changed: Bool { draft != initial || initial.original == nil }
    private var busy: Bool { validating || model.committing }
    private var problem: String? {
        guard let edit = model.editing, edit.id == editID else { return nil }
        return model.problem(draft.updating(edit))
    }

    var body: some View {
        let included = draft.included(in: model.store)
        let references = initial.references(in: model.effective)
        List {
            Section {
                LabeledContent(phoneText("Name")) {
                    TextField(phoneText("Name"), text: $draft.name, prompt: Text(phoneText("Group name")))
                        .multilineTextAlignment(.trailing).textInputAutocapitalization(.never).autocorrectionDisabled()
                }
                Picker(phoneText("Strategy"), selection: $draft.kind) {
                    ForEach(GroupKind.knownCases, id: \.self) { Text($0.strategyName).tag($0) }
                    if case .unknown = draft.kind { Text(draft.kind.strategyName).tag(draft.kind) }
                }
                Picker(phoneText("Existing connections on switch"), selection: $draft.policy) {
                    Text(draft.manual ? phoneText("Default · Disconnect") : phoneText("Default · Keep")).tag("")
                    Text(phoneText("Disconnect")).tag("disconnect")
                    Text(phoneText("Keep")).tag("preserve")
                    Text(phoneText("Let finish")).tag("drain")
                }
                if !draft.manual {
                    figure(phoneText("Probe interval")) { TextField(phoneText("Probe interval"), text: $draft.interval) }
                    if draft.kind == .urltest {
                        figure(phoneText("Switch threshold (ms)")) {
                            TextField(phoneText("Switch threshold"), value: $draft.tolerance, format: .number).keyboardType(.numberPad)
                        }
                    }
                    figure(phoneText("Pause probes after inactivity")) { TextField(phoneText("Pause probes after inactivity"), text: $draft.idle) }
                }
                if !references.isEmpty {
                    DisclosureGroup {
                        ForEach(references, id: \.self) { Text($0).foregroundStyle(Theme.t2) }
                    } label: {
                        LabeledContent(draft.renamed ? phoneText("Update references too") : phoneText("References"), value: phoneText("\(references.count) references"))
                    }
                }
            }
            .listRowBackground(WorkspaceRow())
            Section {
                ForEach(draft.rows) { row in
                    switch row {
                    case .member(let tag): member(tag)
                    case .source(let source): self.source(source, taken: included[source.id] ?? [])
                    }
                }
                .onMove { draft.move(fromOffsets: $0, toOffset: $1) }
                .onDelete { offsets in
                    for row in offsets.map({ draft.rows[$0] }) {
                        switch row {
                        case .member(let tag): draft.remove(tag)
                        case .source(let source): draft.remove(source)
                        }
                    }
                }
                Button(phoneText("Add member"), systemImage: "plus.circle.fill") {
                    library = LibraryFilter()
                    choosing = true
                }
                .foregroundStyle(Theme.accentText)
            } header: {
                HStack {
                    Text(phoneText("Members (\(draft.rows.count))"))
                    Spacer()
                    if draft.manual && !draft.members.isEmpty { Text(phoneText("Default")).padding(.trailing, 44) }
                }
            }
            .listRowBackground(WorkspaceRow())
            if let tag = initial.original {
                Section { Button(phoneText("Delete group…"), role: .destructive) { delete(tag) } }
                    .listRowBackground(WorkspaceRow())
            }
        }
        // Members move and go by their own handles; nothing else here is edited in place.
        .environment(\.editMode, .constant(.active))
        .scrollContentBackground(.hidden)
        .disabled(busy)
        .safeAreaInset(edge: .bottom, spacing: 0) { status }
        .navigationTitle(initial.original == nil ? phoneText("New group") : phoneText("Edit group"))
        .navigationBarBackButtonHidden(changed)
        .toolbar {
            if changed {
                ToolbarItem(placement: .cancellationAction) {
                    CancelButton(asks: draft != initial, discard: close).disabled(busy)
                }
                ToolbarItem(placement: .confirmationAction) {
                    let writable = model.fromFile && initial.original.map(model.inFile) ?? true
                    EditorSave(title: phoneText("Save"), writable: writable, temporary: model.store.runs, enabled: !busy && problem == nil, busy: busy) { mode, duration in
                        if let duration { model.editing?.duration = duration }
                        save(mode)
                    }
                }
            }
        }
        .sheet(isPresented: $choosing) {
            MemberLibrary(model: model, draft: $draft, filter: $library, included: included)
        }
        .sheet(isPresented: Binding(get: { filtering != nil }, set: { if !$0 { filtering = nil } })) {
            if let source = draft.sources.first(where: { $0.id == filtering }) {
                NavigationStack {
                    List { SourceFilters(model: model, draft: $draft, source: source) }
                        .navigationTitle(phoneText("Filter nodes")).navigationBarTitleDisplayMode(.inline)
                        .toolbar { ToolbarItem(placement: .confirmationAction) { Button(phoneText("Done")) { filtering = nil } } }
                }
                .presentationDetents([.medium, .large])
            }
        }
        .confirmLargePreview($largeSave) { save($0, confirmed: true) }
        .onChange(of: draft) { _, value in
            guard let edit = model.editing, edit.id == editID else { return }
            let updated = value.updating(edit)
            guard updated.value != edit.value else { return }
            model.editing = updated
            model.schedulePlan()
        }
    }

    private func figure(_ title: String, @ViewBuilder field: () -> some View) -> some View {
        LabeledContent(title) { field().multilineTextAlignment(.trailing).frame(maxWidth: 110) }
    }

    /// What the group takes of a subscription: the row picks its nodes, the button beside it
    /// filters them by name.
    private func source(_ source: GroupSource, taken: [String]) -> some View {
        HStack(spacing: 10) {
            Button {
                library = LibraryFilter(scope: .subscription(source.name))
                choosing = true
            } label: {
                VStack(alignment: .leading, spacing: 2) {
                    Text(source.name).foregroundStyle(Theme.t1).truncationMode(.middle)
                    Text(TextTable.text(.objectKind, "subscription") + " · \(taken.count) / \(model.store.members(source.name).count)")
                        .font(.footnote.monospacedDigit()).foregroundStyle(Theme.t3)
                }
                .lineLimit(1).frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            Button { filtering = source.id } label: {
                Image(systemName: "line.3.horizontal.decrease.circle").font(.title3)
                    .foregroundStyle(source.include.isEmpty && source.exclude.isEmpty ? Color.secondary.opacity(0.7) : Theme.accentText)
                    .frame(width: 34, height: 34).contentShape(Rectangle())
            }
            .buttonStyle(.plain).accessibilityLabel(phoneText("Filter nodes, ") + source.name)
        }
    }

    private func member(_ tag: String) -> some View {
        let store = model.store
        let name = NodeName.short(tag, sources: store.summary.subscriptions)
        let current = initial.original.flatMap(store.selected) == tag
        return HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(name).truncationMode(.middle)
                    if current { Text(phoneText("Active")).font(.caption).foregroundStyle(Theme.accentText).fixedSize() }
                }
                HStack(spacing: 8) {
                    Text(store.summary.subscriptions.contains(tag) ? phoneText("Subscription group") : NodePresentation.subtitle(tag, in: store))
                        .font(.footnote).foregroundStyle(Theme.t3).truncationMode(.middle)
                    if store.runs, store.role(tag) != .block { NodeLatency(result: store.latency(tag)).fixedSize() }
                }
            }
            .lineLimit(typeSize.isAccessibilitySize ? 2 : 1)
            Spacer(minLength: 0)
            if draft.manual {
                let chosen = draft.initial == tag
                Button { draft.preferred = tag } label: {
                    Image(systemName: chosen ? "checkmark.circle.fill" : "circle").font(.title3)
                        .foregroundStyle(chosen ? Color.accentColor : Color.secondary.opacity(0.46))
                        .frame(width: 34, height: 34).contentShape(Rectangle())
                }
                .buttonStyle(.plain).accessibilityLabel(phoneText("Set as default member, ") + name)
                .accessibilityAddTraits(chosen ? .isSelected : [])
            }
        }
    }

    @ViewBuilder private var status: some View {
        let empty = initial.original == nil && draft.rows.isEmpty
        let error = model.commitError ?? (empty ? nil : problem) ?? (model.previewTooLarge ? nil : model.planError)
        if changed, let error {
            ErrorLine(text: error).frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 20).padding(.vertical, 10).background(.bar)
        } else if changed, let flows = model.plan?.affectedFlows, flows > 0 {
            Text(phoneText("Connections affected: \(flows)")).font(.subheadline.monospacedDigit()).foregroundStyle(Theme.t2)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 20).padding(.vertical, 10).background(.bar)
        }
    }

    private func close() {
        model.editing = nil
        model.selection = nil
    }

    private func save(_ mode: RuleEditing.Mode, confirmed: Bool = false) {
        guard !busy, problem == nil, let edit = model.editing, edit.id == editID else { return }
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
            guard draft.value == .object(request.value), problem == nil else { return }
            model.commit(mode, returnToGroup: true)
        }
    }
}

/// Everything a group can take, by where it comes from.
private struct MemberLibrary: View {
    let model: NodesModel
    @Binding var draft: GroupRevision
    @Binding var filter: LibraryFilter
    let included: [GroupSource.ID: [String]]
    @State private var index = LibraryIndex()
    @State private var issue: String?
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        let shown = index.matches(filter)
        NavigationStack {
            List {
                ForEach(shown) { section($0) }
            }
            .listStyle(.plain)
            .overlay {
                if shown.isEmpty {
                    Text(filter.query.isEmpty ? phoneText("No available members") : phoneText("No matching members")).foregroundStyle(.secondary)
                }
            }
            .safeAreaInset(edge: .bottom, spacing: 0) {
                if let issue {
                    ErrorLine(text: issue).frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, 20).padding(.vertical, 10).background(.bar)
                }
            }
            .pageSearch($filter.query, prompt: phoneText("Search by name or protocol"), pushed: true)
            .navigationTitle(phoneText("Member library")).navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarLeading) {
                    Menu {
                        Picker(phoneText("Source"), selection: $filter.scope) {
                            Text(phoneText("All sources")).tag(LibraryFilter.Scope?.none)
                            ForEach(index.sections) { Text($0.id.title + "  \($0.entries.count)").tag(Optional($0.id)) }
                        }
                    } label: { MenuWords(text: filter.scope?.title ?? phoneText("All sources")) }
                }
                ToolbarItem(placement: .confirmationAction) { Button(phoneText("Done")) { dismiss() } }
            }
        }
        .onChange(of: filter) { issue = nil }
        .onChange(of: model.effective, initial: true) { refresh() }
        .onChange(of: model.store.runtime?.groups.mapValues(\.members)) { refresh() }
        .onChange(of: model.store.runtime?.subscriptions) { refresh() }
    }

    private func refresh() {
        index = LibraryIndex(model, draft: draft)
        if let scope = filter.scope, !index.sections.contains(where: { $0.id == scope }) { filter.scope = nil }
    }

    private func section(_ group: LibraryIndex.Section) -> some View {
        let selected: Set<String> = if case .subscription(let name) = group.id { included.taken(of: name) } else { Set(draft.members) }
        let count = group.entries.count { selected.contains($0.name) }
        let all = count == group.entries.count
        return Section {
            ForEach(group.entries) { item in
                let on = selected.contains(item.name)
                Button { choose([item.name], in: group.id, selected: !on) } label: {
                    HStack(spacing: 12) {
                        Image(systemName: on ? "checkmark.circle.fill" : "circle").font(.title3)
                            .foregroundStyle(on ? Color.accentColor : Color.secondary.opacity(0.46))
                        Text(item.name).foregroundStyle(Theme.t1).frame(maxWidth: .infinity, alignment: .leading)
                        Text(item.searchDetail).font(.footnote).foregroundStyle(Theme.t3)
                        if model.store.runs, let latency = model.store.latency(item.id) { NodeLatency(result: latency).frame(minWidth: 56, alignment: .trailing) }
                    }
                    .lineLimit(1).truncationMode(.middle).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityAddTraits(on ? .isSelected : [])
            }
        } header: {
            HStack(spacing: 6) {
                Text(group.id.title)
                Text("\(count)/\(group.entries.count)").monospacedDigit().foregroundStyle(Theme.t3)
                Spacer(minLength: 0)
                if group.entries.count > 1 {
                    Button(all ? phoneText("Deselect all") : filter.query.isEmpty ? phoneText("Select all") : phoneText("Select all matches")) {
                        choose(group.entries.map(\.name), in: group.id, selected: !all)
                    }
                    .foregroundStyle(Theme.accentText)
                }
            }
            .font(.subheadline)
        }
    }

    private func choose(_ names: [String], in scope: LibraryFilter.Scope, selected: Bool) {
        issue = index.choose(names, in: scope, selected: selected, draft: &draft)
    }
}
