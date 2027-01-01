import RivuletControl
import RivuletKit
import SwiftUI

/// Why a destination does or does not work (`diagnose.run`): a target and the transport
/// above, the answer in one line and where the time went below, then the five steps behind it
/// (接管, DNS, 路由, 试连, 事件), each with its key value and time, and the timeline.
public struct DiagnosePage: View {
    @Bindable var model: DiagnoseModel
    @State private var stepped = false

    public init(model: DiagnoseModel) {
        self.model = model
    }

    public var body: some View {
        VStack(spacing: 0) {
            DiagnoseBar(model: model)
            Divider()
            if let d = model.result {
                WorkspaceForm {
                    #if os(iOS)
                    if let e = model.error {
                        Label(e, systemImage: "xmark.octagon.fill").foregroundStyle(Theme.danger)
                    }
                    #endif
                    Section {
                        if let verdict = model.verdict { VerdictView(store: model.store, verdict: verdict) }
                    } header: {
                        HStack(spacing: 8) {
                            Text(d.target).textSelection(.enabled)
                            Text(d.network == .udp ? "UDP" : "TCP").foregroundStyle(.secondary)
                            Spacer()
                        }
                    }
                    Section {
                        RowDisclosure(isExpanded: $stepped) {
                            ForEach(model.rows) { row in
                                DiagnoseRowView(row: row)
                            }
                        } label: {
                            Text(L("明细"))
                        }
                    }
                    if stepped { TimelineSection(model: model) }
                }
                // One that failed opens with the step that did.
                .onChange(of: model.ranAt, initial: true) { stepped = model.verdict?.state == .failed }
                .disabled(model.running)
                .opacity(model.running ? 0.5 : 1)
            } else {
                ContentUnavailableView {
                    Label(model.running ? L("诊断中") : L("诊断"), glyph: model.running ? "hourglass" : Page.diagnose.glyph)
                } description: {
                    if let e = model.error { Text(e) } else if !model.running { Text(L("输入网站或 IP，看它走哪里、通不通、慢在哪一步")) }
                }
                .frame(maxHeight: .infinity)
            }
        }
    }
}

/// Whether the destination opens and what took the time, above the parts of the way.
private struct VerdictView: View {
    let store: KernelStore
    let verdict: DiagnoseVerdict

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .firstTextBaseline, spacing: 10) {
                StepStateIcon(state: verdict.state)
                Text(verdict.text).font(.headline).monospacedDigit().fixedSize(horizontal: false, vertical: true)
            }
            if let way = verdict.way {
                LabeledContent(L("出口")) { Text(store.outboundName(way.outbound)).textSelection(.enabled) }
                if let parts = way.segments, parts.count > 1 { WayTimes(way: way, slowIn: nil) }
            }
        }
        .padding(.vertical, 4)
    }
}

/// The target, `TCP | UDP` and 运行.
struct DiagnoseBar: View {
    @Bindable var model: DiagnoseModel
    @Environment(\.dynamicTypeSize) private var typeSize
    @FocusState private var typing: Bool

    var body: some View {
        let layout = typeSize.isAccessibilitySize ? AnyLayout(VStackLayout(alignment: .leading, spacing: 10)) : AnyLayout(HStackLayout(spacing: 10))
        layout {
            TextField(L("目标"), text: $model.target, prompt: Text("example.com:443"))
                #if os(iOS)
                .padding(.horizontal, 12).padding(.vertical, 7)
                .background(Theme.fill, in: Capsule())
                .keyboardType(.URL)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .submitLabel(.go)
                #else
                .textFieldStyle(.roundedBorder)
                .frame(minWidth: 200, maxWidth: 420)
                #endif
                .focused($typing)
                .onSubmit { if model.canRun { model.run() } }
            Picker(TextTable.text(.objectKind, "network"), selection: $model.network) {
                Text("TCP").tag(DiagnoseNetwork.tcp)
                Text("UDP").tag(DiagnoseNetwork.udp)
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .fixedSize()
            Button {
                #if os(iOS)
                // The answer shows where the keyboard is.
                typing = false
                #endif
                model.run()
            } label: {
                if model.running {
                    ProgressView().controlSize(.small).frame(width: 36)
                } else {
                    Text(L("运行")).frame(minWidth: 36)
                }
            }
            .buttonStyle(.borderedProminent)
            .keyboardShortcut(.return, modifiers: .command)
            .disabled(!model.canRun)
            // A phone has no room beside the field; a failed run shows where the result was.
            #if os(macOS)
            Spacer()
            if model.result != nil, let e = model.error {
                Label(e, systemImage: "xmark.octagon.fill").foregroundStyle(Theme.danger).lineLimit(1)
            }
            #endif
        }
        #if os(macOS)
        .padding(.horizontal, 20).padding(.vertical, 12)
        #else
        .padding(.horizontal, 16).padding(.vertical, 10)
        #endif
    }
}

/// One step: state, name, key value, time; the details when expanded.
struct DiagnoseRowView: View {
    let row: DiagnoseRow
    @State private var expanded: Bool

    init(row: DiagnoseRow) {
        self.row = row
        // A failed step opens with its cause.
        _expanded = State(initialValue: row.state == .failed)
    }

    var body: some View {
        if row.details.isEmpty {
            // Nothing to expand: the line alone. The Mac's disclosure arrow leads the others.
            #if os(macOS)
            label.padding(.leading, 12)
            #else
            label
            #endif
        } else {
            disclosure
        }
    }

    private var disclosure: some View {
        RowDisclosure(isExpanded: $expanded) {
            Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: 12, verticalSpacing: 6) {
                ForEach(row.details) { d in
                    GridRow {
                        Text(d.label).foregroundStyle(.secondary).gridColumnAlignment(.trailing)
                        Text(d.value).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading).help(d.help ?? "")
                    }
                }
            }
            .font(.callout.monospacedDigit())
            .padding(.leading, 30).padding(.vertical, 4)
        } label: {
            label
        }
    }

    private var label: some View {
        #if os(iOS)
        // What a step found has a line of its own, and more when it needs them.
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            StepStateIcon(state: row.state)
            VStack(alignment: .leading, spacing: 3) {
                HStack {
                    Text(row.step.title).fontWeight(.medium)
                    Spacer(minLength: 12)
                    elapsed
                }
                if !row.value.isEmpty { value.font(.subheadline).fixedSize(horizontal: false, vertical: true) }
            }
        }
        #else
        HStack(spacing: 10) {
            StepStateIcon(state: row.state)
            Text(row.step.title).fontWeight(.medium).frame(width: 40, alignment: .leading)
            value.lineLimit(1).truncationMode(.middle)
            Spacer(minLength: 12)
            elapsed
        }
        #endif
    }

    private var value: some View {
        Text(row.value).monospacedDigit().foregroundStyle(row.state == .failed ? Theme.danger : .secondary)
    }

    @ViewBuilder private var elapsed: some View {
        if row.step != .events && row.state != .skipped {
            Text(row.elapsed).monospacedDigit().foregroundStyle(.secondary)
        }
    }
}

struct StepStateIcon: View {
    let state: DiagnoseRow.State

    var body: some View {
        let (symbol, color): (String, Color) =
            switch state {
            case .ok: ("checkmark.circle.fill", Theme.ok)
            case .warning: ("exclamationmark.triangle.fill", Theme.temporary)
            case .failed: ("xmark.octagon.fill", Theme.danger)
            case .skipped: ("minus.circle", Theme.t4)
            }
        Image(systemName: symbol).foregroundStyle(color).frame(width: 18)
            .accessibilityLabel(state == .ok ? L("通过") : state == .failed ? L("失败") : state == .skipped ? L("跳过") : L("注意"))
    }
}

/// Related events, newest first, filtered by what they are about.
struct TimelineSection: View {
    @Bindable var model: DiagnoseModel

    var body: some View {
        // Nothing to show when nothing happened and nothing is filtered.
        if !model.events.isEmpty || !model.eventFilter.isEmpty { section }
    }

    private var section: some View {
        Section {
            let events = model.events
            if events.isEmpty {
                Text(L("没有符合的事件")).foregroundStyle(.secondary)
            }
            ForEach(Array(events.enumerated()), id: \.offset) { _, e in
                HStack(alignment: .firstTextBaseline, spacing: 10) {
                    Text(Format.clock(e.atMs)).monospacedDigit().foregroundStyle(.secondary)
                    TokenLine(tokens: [DiagnoseEventGroup.label(e.kind)])
                        .frame(width: 72, alignment: .leading)
                    let line = DiagnoseEventGroup.message(e)
                    Text(line).lineLimit(2).textSelection(.enabled)
                        .help(line == e.message ? "" : e.message)
                    Spacer(minLength: 0)
                }
                .foregroundStyle(e.kind == .componentError || e.kind == .dnsFailed ? Theme.danger : .primary)
            }
        } header: {
            #if os(iOS)
            VStack(alignment: .leading, spacing: 6) {
                Text(TextTable.text(.word, "state_store.timeline"))
                FlowLayout(spacing: 6, lineSpacing: 6) { filters }
                    .textCase(nil)
            }
            #else
            HStack {
                Text(TextTable.text(.word, "state_store.timeline"))
                Spacer()
                filters
            }
            #endif
        }
    }

    @ViewBuilder private var filters: some View {
        ForEach(model.eventGroups, id: \.self) { g in
            Toggle(
                g.title,
                isOn: Binding(
                    get: { model.eventFilter.contains(g) },
                    set: { if $0 { model.eventFilter.insert(g) } else { model.eventFilter.remove(g) } }))
            .toggleStyle(.button)
            .controlSize(.small)
        }
    }
}
