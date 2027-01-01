import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI
import UIKit

/// The rules page, as on the Mac: rules and rule sets as two tabs. The search field
/// filters, and a domain or address in it shows where that goes.
struct RulesView: View {
    let app: AppModel

    var body: some View {
        NavigationStack {
            Group {
                if let model = app.window.keptRules, model.loaded {
                    RulesContent(model: model)
                        .keepsSearch(Bindable(model).search, in: app.keptSearch(.rules))
                } else {
                    ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity).workspacePage()
                        .navigationTitle(TextTable.text(.word, "mode.rule")).navigationBarTitleDisplayMode(.inline)
                }
            }
        }
    }
}

/// Of the configuration in use, or over another's page one of the two alone.
struct RulesContent: View {
    @Bindable var model: RulesModel
    @State private var revealMatch = 0

    var body: some View {
        Group {
            switch model.tab {
            case .rules: RulesList(model: model, revealMatch: revealMatch)
            case .ruleSets: RuleSetsList(model: model, locate: locate)
            }
        }
        .disabled(model.undoing)
        .workspacePage()
        .contentMargins(.top, 12, for: .scrollContent)
        .navigationTitle(model.store.profile == nil ? TextTable.text(.word, "mode.rule") : model.tab.label)
        .navigationBarTitleDisplayMode(.inline)
        .unusedProfile(model.store)
        .pageSearch($model.search, prompt: model.store.runs ? phoneText("Filter or look up a domain or IP") : phoneText("Filter"), pushed: true)
        .onSubmit(of: .search) { model.resolveSearch() }
        .toolbar {
            if model.store.profile == nil { ToolbarItem(placement: .principal) {
                Picker(phoneText("View"), selection: $model.tab) {
                    ForEach(RulesModel.Tab.allCases, id: \.self) { tab in
                        Text("\(tab.label) \(tab == .rules ? model.list.count : model.ruleSets.count)").tag(tab)
                    }
                }
                .pickerStyle(.segmented)
                .fixedSize()
            } }
            switch model.tab {
            case .rules:
                if model.writes || model.store.runs {
                    ToolbarItem(placement: .primaryAction) {
                        Button(phoneText("Add rule"), systemImage: "plus") { model.add() }
                    }
                }
            case .ruleSets:
                if model.store.runs {
                    ToolbarItem(placement: .topBarLeading) {
                        Button(phoneText("Update all"), systemImage: "arrow.clockwise") { model.update(nil) }
                            .disabled(!model.updating.isEmpty || !model.ruleSets.contains { $0.type == .remote })
                    }
                }
                if model.writes {
                    ToolbarItem(placement: .primaryAction) {
                        Button(phoneText("Add rule set"), systemImage: "plus") { model.openSet(nil) }
                    }
                }
            }
        }
        .navigationDestination(isPresented: Binding(
            get: { model.store.profile == nil && model.inspecting }, set: { if !$0 { model.close() } })
        ) {
            RuleEditor(model: model)
        }
        .onAppear {
            if Screenshot.ruleSets { model.tab = .ruleSets }
            if let q = Screenshot.ruleQuery, model.search.isEmpty { model.search = q }
        }
        .task(id: model.ruleSets.isEmpty) {
            if let name = Screenshot.value("editRuleSet"), model.setEditor == nil, !model.ruleSets.isEmpty {
                model.openSet(name)
            }
        }
    }

    private func locate() {
        model.tab = .rules
        revealMatch &+= 1
    }
}

// MARK: - Rules

private struct RulesList: View {
    @Bindable var model: RulesModel
    let revealMatch: Int
    @State private var reveals = 0
    @State private var deleting: RuleOrigin?
    @Environment(\.accessibilityReduceMotion) private var reduced

    var body: some View {
        let visible = model.visible
        let whole = visible.count == model.list.count
        let shown = whole ? [] : Set(visible.map(\.index))
        let rows = whole ? model.layout.rows : model.layout.rows.filter { $0.line.rule.map(shown.contains) == true }
        var edges: [String: VerticalEdge.Set] {
            var result = [String: VerticalEdge.Set]()
            for i in rows.indices where rows[i].line.rule == nil {
                if i > 0 { result[rows[i - 1].id, default: []].insert(.bottom) }
                let next = i + 1 < rows.count ? rows[i + 1].id : Self.final
                result[next, default: []].insert(.top)
            }
            return result
        }
        let matched = model.matchedIndex
        let moves = whole && model.writes && model.still
        ScrollViewReader { scroller in
            List {
                if model.destination != nil {
                    Section { RuleQueryCard(model: model) { reveals &+= 1 } }
                        .listRowBackground(WorkspaceRow())
                }
                Section {
                    // A fixed view per line. List can then seek without building every rule.
                    ForEach(rows) { row in
                        RuleLine(model: model, row: row, matched: matched, moves: moves, deleting: $deleting)
                            .moveDisabled(!moves || row.line.rule.flatMap { model.list[safe: $0]?.fileIndex } == nil)
                    }
                    .onMove { offsets, target in
                        guard moves, rows == model.layout.rows,
                              let offset = offsets.first, let index = rows[safe: offset]?.line.rule,
                              let place = model.layout.place(of: index, droppedAt: target) else { return }
                        model.move(from: index, to: place)
                    }
                    if rows.isEmpty && !model.list.isEmpty {
                        Group {
                            Text(phoneText("No matching rules")).foregroundStyle(.secondary)
                            Button(phoneText("Clear filters")) { model.search = "" }
                        }
                        .listRowBackground(WorkspaceRow())
                    } else {
                        FinalRow(model: model, matched: model.explanation?.usedDefault == true, id: Self.final)
                            .id(Self.final)
                    }
                }
            }
            .listStyle(.insetGrouped)
            .environment(\.ruleEdges, edges)
            .environment(\.defaultMinListRowHeight, 0)
            .onChange(of: revealMatch + reveals, initial: revealMatch > 0) { _, _ in
                withAnimation(reduced ? nil : .snappy) {
                    if let matched, let id = model.layout.row(matched) { scroller.scrollTo(id, anchor: .center) }
                    else if model.explanation?.usedDefault == true { scroller.scrollTo(Self.final, anchor: .bottom) }
                }
            }
            .task(id: rows.count) {
                guard Screenshot.atBottom("rules"), !rows.isEmpty else { return }
                try? await Task.sleep(for: .milliseconds(500))
                scroller.scrollTo(Self.final, anchor: .bottom)
            }
        }
        .modifier(RuleRemoval(model: model, deleting: $deleting))
    }

    private static let final = "final"
}

private struct RuleLine: View {
    let model: RulesModel
    let row: RuleLayout.Row
    let matched: Int?
    let moves: Bool
    @Binding var deleting: RuleOrigin?

    var body: some View {
        switch row.line {
        case .seam(let seam):
            VStack(alignment: .leading, spacing: 0) {
                // Close to its own rules, and away from the others.
                if let text = seam.below { note(text, .below, seam.at).padding(.bottom, seam.above == nil ? 18 : 0) }
                if seam.spaced, seam.above == nil, seam.below == nil {
                    Color.clear.frame(height: 18).contentShape(Rectangle())
                        .contextMenu {
                            if model.notable(.above, at: seam.at) {
                                Button(RuleText.ui("add_note")) { model.note(.above, at: seam.at) }
                            }
                        }
                }
                if let text = seam.above { note(text, .above, seam.at) }
            }
            .listRowInsets(EdgeInsets(top: 0, leading: 20, bottom: 0, trailing: 20))
            .listRowBackground(Color.clear)
            .listRowSeparator(.hidden)
        case .rule(let i):
            if let o = model.list[safe: i] {
                Button { model.open(i) } label: {
                    RuleRow(model: model, origin: o, matched: i == matched).contentShape(Rectangle())
                }
                .tint(.primary)
                .contextMenu { menu(o) }
                .listRowBackground(MatchedRow(id: row.id, matched: i == matched))
                .listRowSeparator(.hidden)
                .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                    if o.overlay != nil {
                        Button(phoneText("Undo"), systemImage: "arrow.uturn.backward") { model.end(o) }
                            .tint(Theme.temporary)
                    } else if model.writes {
                        // A destructive swipe removes the cell before the confirmation can be answered.
                        Button(phoneText("Delete"), systemImage: "trash") { deleting = o }
                            .tint(Theme.danger)
                    }
                }
            }
        }
    }

    private func note(_ text: String, _ side: RuleNoting.Side, _ at: Int) -> some View {
        let editable = model.notable(side, at: at)
        return Text(note: RuleLayout.line(text) ?? "", font: .footnote, code: .system(.footnote, design: .monospaced))
            .foregroundStyle(Theme.t3).lineLimit(2)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.top, side == .below ? 6 : at == 0 ? 8 : 18).padding(.bottom, side == .above ? 6 : 0)
            .contentShape(Rectangle())
            .accessibilityLabel(text)
            .contextMenu {
                if editable { Button(RuleText.ui("edit_note")) { model.note(side, at: at) } }
                Button(phoneText("Copy")) { UIPasteboard.general.string = text }
            }
    }

    @ViewBuilder private func menu(_ o: RuleOrigin) -> some View {
        if model.notable(o.index) {
            Button(o.disabled ? phoneText("Enable") : phoneText("Disable")) { model.setEnabled(o, o.disabled, told: true) }
            if model.notable(over: [o]) {
                Button(model.titled([o]) ? RuleText.ui("edit_note") : RuleText.ui("note_above")) { model.note(over: [o]) }
            }
            if moves {
                Button(phoneText("Move up")) { model.move(from: o.index, to: .init(at: o.index - 1, under: false)) }.disabled(o.index == 0)
                Button(phoneText("Move down")) { model.move(from: o.index, to: .init(at: o.index + 1, under: true)) }.disabled(o.index >= model.list.count - 1)
            }
        }
        if model.writes || model.store.runs { Button(phoneText("Insert rule below")) { model.add(at: o.index + 1, under: true) } }
        Button(phoneText("Copy rule")) { UIPasteboard.general.string = RuleText.pretty(o.rule) }
        Divider()
        if o.overlay != nil { Button(phoneText("Undo temporary rule")) { model.end(o) } }
        else if model.writes { Button(phoneText("Delete…"), role: .destructive) { deleting = o } }
    }
}

// UIKit retains cell decorations while dragging. Keep each rule's identity and
// let the background read both corners and the divider from the current gaps.
private extension EnvironmentValues {
    @Entry var ruleEdges: [String: VerticalEdge.Set] = [:]
}

private struct MatchedRow: View {
    @Environment(\.ruleEdges) private var edges
    let id: String
    let matched: Bool
    var final = false
    @ScaledMetric(relativeTo: .subheadline) private var lead = EntryLead.width

    var body: some View {
        let sides = edges[id, default: []]
        let upper: CGFloat = sides.contains(.top) ? 30 : 0
        let lower: CGFloat = sides.contains(.bottom) ? 30 : 0
        WorkspaceRow().overlay { if matched { Color.accentColor.opacity(0.16) } }
            .overlay(alignment: .bottom) {
                if !final && lower == 0 { Divider().padding(.leading, 20 + lead + EntryLead.gap).padding(.trailing, 20) }
            }
            .clipShape(.rect(topLeadingRadius: upper, bottomLeadingRadius: lower, bottomTrailingRadius: lower, topTrailingRadius: upper))
    }
}

/// One rule, as on the Mac: number, name and its marks, the conditions in words and where
/// it goes; beside them the hits with a bar against the busiest rule.
private struct RuleRow: View {
    let model: RulesModel
    let origin: RuleOrigin
    let matched: Bool
    @Environment(\.dynamicTypeSize) private var size

    var body: some View {
        let o = origin
        let hit = model.hit(o)
        EntryRow(hits: model.store.runs ? HitFigure(hits: hit?.hits, last: hit?.lastHitMs, top: model.topHits, now: model.now, full: !size.isAccessibilitySize) : nil) {
            Text("\(o.index + 1)").monospacedDigit().fontWeight(matched ? .bold : .regular)
                .lineLimit(1).minimumScaleFactor(0.7)
                .foregroundStyle(matched ? Color.accentColor : .secondary)
                .accessibilityLabel(matched ? phoneText("Matched rule \(o.index + 1)") : phoneText("Rule \(o.index + 1)"))
        } words: {
            let route = RouteWords(model: model, outbound: o.rule["to"]?.stringValue, reject: RuleText.isReject(o.rule),
                                   drop: o.rule["method"]?.stringValue == "drop", brief: true)
            let title = Text(RuleText.title(o.rule)).fontWeight(matched ? .semibold : .regular)
                .lineLimit(1).truncationMode(.tail).frame(maxWidth: .infinity, alignment: .leading)
            ViewThatFits(in: .horizontal) {
                if !size.isAccessibilitySize {
                    HStack(spacing: 6) {
                        title
                        route.fixedSize()
                    }
                }
                VStack(alignment: .leading, spacing: 4) {
                    title
                    if !size.isAccessibilitySize { route }
                }
            }
            let note = model.layout.beside(o.index)
            let second = RuleText.second(o.rule, comment: note, sets: model.ruleSets)
            let marked = o.overlay != nil || o.disabled || model.shadowed[o.index] != nil
            if second != nil || marked {
                let layout = size.isAccessibilitySize ? AnyLayout(VStackLayout(alignment: .leading)) : AnyLayout(HStackLayout(spacing: 4))
                layout {
                    if let second {
                        (o.name == nil && note != nil ? Text(note: second, font: .footnote, code: .system(.footnote, design: .monospaced)) : Text(second).font(.footnote))
                            .foregroundStyle(Theme.t3).lineLimit(1)
                    }
                    if marked { StatusBadges(origin: o, finding: model.shadowed[o.index], now: model.now) }
                }
            }
            if size.isAccessibilitySize { route }
        }
        .opacity(o.disabled ? 0.45 : 1)
    }
}

/// The rest go to `route.final`: the default.
private struct FinalRow: View {
    let model: RulesModel
    let matched: Bool
    let id: String
    @Environment(\.dynamicTypeSize) private var size

    var body: some View {
        EntryRow(hits: model.store.runs ? HitFigure(hits: model.hits?.final.hits, last: model.hits?.final.lastHitMs, top: model.topHits, now: model.now, full: !size.isAccessibilitySize) : nil) {
            Image(systemName: "arrow.turn.down.right").foregroundStyle(matched ? Color.accentColor : .secondary)
        } words: {
            Text(phoneText("Default")).fontWeight(.semibold)
            if let f = model.final { RouteWords(model: model, outbound: f, reject: false) }
        }
        .listRowBackground(MatchedRow(id: id, matched: matched, final: true))
        .listRowSeparator(.hidden)
    }
}

/// Before the words of a rule: its number, as wide in all of them, and where dividers begin after it.
private enum EntryLead {
    static let width: CGFloat = 22, gap: CGFloat = 10
}

/// The figures go under the words where large type leaves no room beside them.
private struct EntryRow<Lead: View, Words: View>: View {
    /// None of a configuration that is not in use.
    let hits: HitFigure?
    @ViewBuilder let lead: Lead
    @ViewBuilder let words: Words
    @Environment(\.dynamicTypeSize) private var typeSize
    @ScaledMetric(relativeTo: .subheadline) private var leadWidth = EntryLead.width

    var body: some View {
        HStack(spacing: EntryLead.gap) {
            lead.font(.subheadline).frame(minWidth: leadWidth, alignment: .trailing)
            VStack(alignment: .leading, spacing: 4) {
                words
                if let hits, typeSize.isAccessibilitySize { hits }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if let hits, !typeSize.isAccessibilitySize { hits }
        }
        .padding(.vertical, 2)
    }
}

// MARK: - Rule sets

private struct RuleSetsList: View {
    @Bindable var model: RulesModel
    let locate: () -> Void

    var body: some View {
        let q = model.destination == nil ? model.search.trimmingCharacters(in: .whitespaces).lowercased() : ""
        let rows = q.isEmpty ? model.ruleSets : model.ruleSets.filter { $0.name.lowercased().contains(q) }
        List {
            if model.destination != nil {
                Section { RuleQueryCard(model: model, locate: locate) }
                    .listRowBackground(WorkspaceRow())
            }
            Section {
                if rows.isEmpty, model.setsLoaded {
                    if model.ruleSets.isEmpty {
                        Text(phoneText("No rule sets")).foregroundStyle(.secondary)
                    } else {
                        Text(phoneText("No matching rule sets")).foregroundStyle(.secondary)
                        Button(phoneText("Clear filters")) { model.search = "" }
                    }
                }
                ForEach(rows) { r in
                    Button { model.openSet(r.name) } label: { RuleSetRow(model: model, status: r) }
                        .tint(.primary).contextMenu { menu(r) }
                        .swipeActions(edge: .trailing) {
                            if r.type == .remote, model.store.runs {
                                Button(phoneText("Update"), systemImage: "arrow.clockwise") { model.update([r.name]) }
                                    .tint(Theme.accent)
                                    .disabled(model.updating.contains(r.name))
                            }
                        }
                }
            }
            .listRowBackground(WorkspaceRow())
        }
        .listStyle(.insetGrouped)
    }

    @ViewBuilder
    private func menu(_ r: RuleSetStatus) -> some View {
        if r.type == .remote, model.store.runs {
            Button(phoneText("Update now"), systemImage: "arrow.clockwise") { model.update([r.name]) }
                .disabled(model.updating.contains(r.name))
        }
        Button(phoneText("Copy source"), systemImage: "doc.on.doc") { UIPasteboard.general.string = r.source }
        if let e = r.error {
            Button(phoneText("Copy error details"), systemImage: "exclamationmark.triangle") {
                UIPasteboard.general.string = "\(r.name): \(e)"
            }
        }
    }
}

private struct RuleSetRow: View {
    let model: RulesModel
    let status: RuleSetStatus
    @Environment(\.dynamicTypeSize) private var size

    var body: some View {
        let r = status
        let layout = size.isAccessibilitySize ? AnyLayout(VStackLayout(alignment: .leading)) : AnyLayout(HStackLayout(spacing: 10))
        layout {
            VStack(alignment: .leading, spacing: 3) {
                Text(r.name).lineLimit(1).truncationMode(.middle)
                Text(RuleSetText.line(r)).font(.footnote).foregroundStyle(Theme.t3)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if model.store.runs {
                let v = RuleSetText.view(r, now: model.now, errorKind: model.failureKinds[r.name])
                if model.updating.contains(r.name) {
                    ProgressView()
                } else {
                    Text(v.tone == .danger ? v.short : RuleSetText.updated(r, now: model.now))
                        .font(.footnote).foregroundStyle(v.tone == .danger ? Theme.danger : Theme.t3)
                        .multilineTextAlignment(size.isAccessibilitySize ? .leading : .trailing)
                }
            }
        }
        .padding(.vertical, 3).contentShape(Rectangle())
        .alignmentGuide(.listRowSeparatorLeading) { $0[.leading] }
    }
}
