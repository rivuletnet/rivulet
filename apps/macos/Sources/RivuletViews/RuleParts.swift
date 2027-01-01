import RivuletControl
import RivuletKit
import SwiftUI

// Pieces of the rules page both apps show.


/// Where the searched destination goes and which rule sets contain it.
public struct RuleQueryCard: View {
    let model: RulesModel
    #if os(macOS)
    let locate: () -> Void
    @State private var showTrace = false

    public init(model: RulesModel, locate: @escaping () -> Void) {
        self.model = model
        self.locate = locate
    }

    public var body: some View {
        HStack(spacing: 10) {
            if let error = model.queryError {
                Label(error, systemImage: "exclamationmark.triangle").foregroundStyle(Theme.danger)
                    .lineLimit(2).help(error)
            } else if let e = model.explanation {
                VStack(alignment: .leading, spacing: 5) {
                    HStack(spacing: 7) {
                        Text(model.destination ?? e.destination).foregroundStyle(.secondary)
                        if let row = e.matched {
                            step
                            if row.index != nil || e.usedDefault {
                                Button(action: locate) {
                                    HStack(spacing: 4) {
                                        Image(systemName: "scope")
                                        Text(row.name)
                                    }
                                }
                                .buttonStyle(.plain).foregroundStyle(Color.accentColor)
                                .help(L("定位到%@", row.name)).accessibilityLabel(L("定位到%@", row.name))
                            } else {
                                Text(row.name)
                            }
                        }
                        if let outcome = outcome(e) {
                            step
                            Text(outcome).fontWeight(.medium).layoutPriority(1).help(outcome)
                        }
                    }
                    .lineLimit(1).truncationMode(.middle)
                    if model.verifySince != nil {
                        HStack(spacing: 6) {
                            Button(model.verifying ? L("核对中…") : L("核对新连接")) { Task { await model.verifyResponse() } }
                                .buttonStyle(.link).disabled(model.verifying)
                                .help(L("重新访问后，从近期连接中查找保存后收到的应用响应"))
                            Text(model.observedRoute ?? L("等待重新访问")).lineLimit(1).truncationMode(.middle).foregroundStyle(.secondary)
                        }.font(.callout)
                    } else if let reason = e.reason {
                        Text(reason).font(.callout).foregroundStyle(.secondary).lineLimit(1).help(reason)
                    }
                }
                Spacer(minLength: 0)
                resolveButton.controlSize(.small).fixedSize()
                Button(L("改走…")) { model.addDestination() }
                    .controlSize(.small).fixedSize()
                Button(L("判定过程")) { showTrace.toggle() }
                    .controlSize(.small).fixedSize()
                    .popover(isPresented: $showTrace, arrowEdge: .bottom) { trace(e) }
            } else {
                ProgressView().controlSize(.small)
                Text(L("查询中…")).foregroundStyle(.secondary)
            }
        }
        .frame(maxWidth: .infinity, minHeight: 38, alignment: .leading)
        .padding(.horizontal, 20).padding(.vertical, 10)
        .background(Color.accentColor.opacity(0.045))
        .onChange(of: model.destination) { _, _ in showTrace = false }
    }

    private var step: some View {
        Image(systemName: "chevron.right").font(.system(size: 9, weight: .semibold))
            .foregroundStyle(.tertiary).accessibilityHidden(true)
    }

    package func trace(_ e: Explanation) -> some View {
        Self.trace(e, title: model.destination ?? e.destination, sets: sets)
    }
    #else
    let locate: () -> Void
    @State private var showTrace = false

    public init(model: RulesModel, locate: @escaping () -> Void) {
        self.model = model
        self.locate = locate
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(model.destination ?? "").font(.subheadline).foregroundStyle(.secondary)
                .lineLimit(2).truncationMode(.middle)
            if let error = model.queryError {
                Label(error, systemImage: "exclamationmark.triangle").foregroundStyle(Theme.danger)
            } else if let e = model.explanation {
                if let outcome = outcome(e) {
                    Text(outcome).font(.headline).fixedSize(horizontal: false, vertical: true)
                }
                if let row = e.matched {
                    if row.index != nil || e.usedDefault {
                        Button(action: locate) { Label(row.name, systemImage: "scope") }
                            .labelStyle(.titleAndIcon).accessibilityLabel(L("定位到%@", row.name))
                    } else {
                        Text(row.name)
                    }
                }
                if model.verifySince != nil {
                    HStack(spacing: 8) {
                        Button(model.verifying ? L("核对中…") : L("核对新连接")) { Task { await model.verifyResponse() } }
                            .disabled(model.verifying)
                        Text(model.observedRoute ?? L("等待重新访问")).foregroundStyle(.secondary)
                    }
                    .font(.subheadline)
                } else if let reason = e.reason {
                    Text(reason).font(.subheadline).foregroundStyle(.secondary)
                }
                HStack(spacing: 10) {
                    resolveButton
                    Button(L("改走…")) { model.addDestination() }
                    Button(L("判定过程")) { showTrace = true }
                }
                .buttonStyle(.bordered).font(.subheadline).padding(.top, 2)
            } else {
                HStack(spacing: 8) {
                    ProgressView()
                    Text(L("查询中…")).foregroundStyle(.secondary)
                }
            }
        }
        // Each button of the row takes its own taps.
        .buttonStyle(.borderless)
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.vertical, 4)
        .onChange(of: model.destination) { _, _ in showTrace = false }
        .sheet(isPresented: $showTrace) {
            if let e = model.explanation { RuleTraceSheet(explanation: e, title: model.destination ?? e.destination, sets: sets) }
        }
    }
    #endif

    @ViewBuilder private var resolveButton: some View {
        if model.needsResolution {
            Button(TextTable.text(.stage, "resolve")) { model.resolveSearch() }
        }
    }

    private func outcome(_ explanation: Explanation) -> String? {
        switch explanation.verdict {
        case .route(let outbound, let chain):
            let groups = chain.last == outbound ? chain.dropLast() : chain[...]
            let node = model.store.outboundName(outbound)
            return (groups + [node]).joined(separator: " → ")
        case .reject(let drop): return drop ? L("丢弃") : L("拦截")
        case .pending(let need): return need == "resolve" ? L("待解析域名") : L("待识别域名")
        case .error(let message): return message
        case nil: return explanation.matched == nil ? L("无结论") : nil
        }
    }

    /// Every rule tried in order and what became of it.
    package static func trace(_ e: Explanation, title: String, sets: String? = nil) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(title).font(.headline).lineLimit(2).truncationMode(.middle)
            Divider()
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 12) {
                    ForEach(e.rows.indices, id: \.self) { i in
                        let row = e.rows[i]
                        HStack(alignment: .firstTextBaseline, spacing: 10) {
                            Text(row.index.map { String($0 + 1) } ?? "–")
                                .monospacedDigit().foregroundStyle(.secondary).frame(minWidth: 20, alignment: .trailing)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(row.name).fontWeight(.medium)
                                Text(row.why).font(.callout).foregroundStyle(.secondary)
                            }
                            Spacer(minLength: 0)
                            Group {
                                switch row.result {
                                case .matched: Text(L("命中")).foregroundStyle(Color.accentColor)
                                case .missed: Text(L("未命中"))
                                case .pending: Text(L("待判断"))
                                case .skipped: Text(L("跳过"))
                                }
                            }
                            .font(.callout).foregroundStyle(.secondary).fixedSize()
                        }
                        .accessibilityElement(children: .combine)
                    }
                    if let sets {
                        Divider()
                        Text(sets).font(.callout).foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
                    }
                }
            }
            #if os(macOS)
            .frame(maxHeight: 320)
            #endif
            .fixedSize(horizontal: false, vertical: true)
        }
        .padding(16)
        #if os(macOS)
        .frame(width: 360)
        #endif
    }

    private var sets: String {
        guard let m = model.inSets else { return model.explanation == nil ? " " : L("规则集：查询失败") }
        var parts: [String] = []
        if m.matches.isEmpty {
            parts.append(L("规则集：无"))
        } else {
            let byTag = Dictionary(grouping: m.matches, by: \.name)
            parts.append(
                L("规则集：") + byTag.keys.sorted().map { tag in
                    let hits = byTag[tag]!.map { h in "\(RuleText.fields.first { $0.key == h.field }?.label ?? h.field) \(h.value)" }
                    return L("%@（%@）", tag, hits.joined(separator: L("、")))
                }.joined(separator: L("、")))
        }
        if let un = m.unavailable, !un.isEmpty {
            parts.append(L("无法查询：") + un.map { L("%@（%@）", $0.name, $0.reasonText) }.joined(separator: L("、")))
        }
        return parts.joined(separator: L("；"))
    }
}

#if os(iOS)
/// The rules a phone's lookup tried, over the page that asked.
package struct RuleTraceSheet: View {
    let explanation: Explanation
    let title: String
    let sets: String?
    @Environment(\.dismiss) private var dismiss

    package init(explanation: Explanation, title: String, sets: String? = nil) {
        self.explanation = explanation
        self.title = title
        self.sets = sets
    }

    package var body: some View {
        NavigationStack {
            ScrollView { RuleQueryCard.trace(explanation, title: title, sets: sets) }
                .navigationTitle(L("判定过程")).navigationBarTitleDisplayMode(.inline)
                .toolbar { ToolbarItem(placement: .confirmationAction) { Button(L("完成")) { dismiss() } } }
        }
        .presentationDetents([.medium, .large])
    }
}
#endif

public struct NumberBadge: View {
    let number: Int
    var tint: Color?

    public init(number: Int, tint: Color? = nil) {
        self.number = number
        self.tint = tint
    }

    public var body: some View {
        Text("\(number)")
            .font(.caption.weight(.medium).monospacedDigit())
            .foregroundStyle(tint == nil ? Color.secondary : Theme.onAccent)
            .frame(minWidth: 26, minHeight: 22)
            .padding(.horizontal, 2)
            .background(tint ?? Color.secondary.opacity(0.14), in: RoundedRectangle(cornerRadius: 6, style: .continuous))
    }
}

/// What the kernel found about a rule, in the rule's form.
public struct FindingLabel: View {
    let finding: RuleFinding

    public init(finding: RuleFinding) { self.finding = finding }

    public var body: some View {
        let never = RuleText.neverMatches(finding)
        Label(RuleText.finding(finding), systemImage: never ? "exclamationmark.triangle" : "info.circle")
            .foregroundStyle(never ? Theme.reject : .secondary)
    }
}

/// Disabled, temporary with its countdown, or what was found about it, as symbols.
public struct StatusBadges: View {
    @Environment(\.dynamicTypeSize) private var size
    let origin: RuleOrigin
    let finding: RuleFinding?
    let now: Date

    public init(origin: RuleOrigin, finding: RuleFinding?, now: Date) {
        self.origin = origin
        self.finding = finding
        self.now = now
    }

    public var body: some View {
        HStack(spacing: 6) {
            if let o = origin.overlay {
                let duration = o.expiresAtMs.map { Format.remaining($0, now: now) }
                let full = duration.map { $0 + L("后到期") } ?? L("临时")
                HStack(spacing: 3) {
                    Image(systemName: "timer")
                    Text(duration ?? L("临时"))
                }
                .foregroundStyle(Theme.temporary)
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(full).help(full)
                .fixedSize(horizontal: !size.isAccessibilitySize, vertical: true)
            }
            if origin.disabled {
                Image(systemName: "pause.circle").foregroundStyle(.secondary).help(L("已停用")).accessibilityLabel(L("已停用"))
            }
            if let f = finding {
                Image(systemName: RuleText.neverMatches(f) ? "exclamationmark.triangle.fill" : "info.circle")
                    .foregroundStyle(RuleText.neverMatches(f) ? Theme.reject : .secondary)
                    .help(RuleText.finding(f))
                    .accessibilityLabel(RuleText.finding(f))
            }
        }
        .font(.caption)
    }
}

extension RuleSetText {
    package static func updated(_ r: RuleSetStatus, now: Date) -> String {
        cachedDownload(r.code, updated: r.updatedAtMs, now: now) ?? r.updatedAtMs.map { L("%@更新", Format.ago($0, now: now)) } ?? L("等待第一次下载")
    }
}

extension RuleSetStatus: Identifiable {
    public var id: String { name }
}

extension RuleText {
    /// The rule as indented JSON, for copying.
    public static func pretty(_ v: JSONValue) -> String {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .prettyPrinted, .withoutEscapingSlashes]
        return (try? encoder.encode(v)).flatMap { String(data: $0, encoding: .utf8) } ?? ""
    }

    /// Whether what was found means the rule never matches; the other findings only say that
    /// it matches less than it may look.
    public static func neverMatches(_ f: RuleFinding) -> Bool { f.level != .hint }

    /// `被第 2 条「example sites」挡住`.
    public static func finding(_ f: RuleFinding) -> String {
        guard neverMatches(f) else { return L("只对直接用 IP 访问的连接有效") }
        guard let by = f.shadowedBy else { return L("不会命中") }
        return L("被第 %@ 条%@挡住", by + 1, f.shadowedByName.map { L("「%@」", $0) } ?? "")
    }
}

/// Where a rule sends connections, worded as on the connections page: `直连` in green,
/// `拦截` in orange, a group with its node (`proxy → snell`), or a node.
public struct RouteWords: View {
    let model: RulesModel
    let outbound: String?
    let reject: Bool
    var drop = false
    /// Without the node a group has chosen.
    var brief = false
    @Environment(\.dynamicTypeSize) private var typeSize

    public init(model: RulesModel, outbound: String?, reject: Bool, drop: Bool = false, brief: Bool = false) {
        self.model = model
        self.outbound = outbound
        self.reject = reject
        self.drop = drop
        self.brief = brief
    }

    public var body: some View {
        let store = model.store
        let text: String
        let color: Color
        if reject {
            text = drop ? L("丢弃") : L("拦截")
            color = Theme.reject
        } else if let outbound, store.isDirect(outbound) {
            text = store.outboundName(outbound)
            color = Theme.ok
        } else if !brief, let outbound, let node = store.selected(outbound) {
            text = "\(outbound) → \(store.outboundName(node))"
            color = Theme.t1
        } else {
            text = outbound.map(store.outboundName) ?? "—"
            color = Theme.t1
        }
        return Text(text).font(.overview(13, .subheadline)).foregroundStyle(color).lineLimit(typeSize > .xLarge ? 2 : 1).truncationMode(.middle)
    }
}

/// Matches: the count, a short bar against the busiest rule, and when last. A rule that never
/// matched says only that.
public struct HitFigure: View {
    let hits: UInt64?
    let last: UInt64?
    let top: UInt64
    let now: Date
    /// As large with one word in it as with all, so that rows and the columns beside it are too.
    let full: Bool

    #if os(iOS)
    @ScaledMetric(relativeTo: .subheadline) private var digits = 46
    #else
    private let digits = 40.0
    #endif

    public init(hits: UInt64?, last: UInt64?, top: UInt64, now: Date, full: Bool = true) {
        self.hits = hits
        self.last = last
        self.top = top
        self.now = now
        self.full = full
    }

    public var body: some View {
        Group {
            if last != nil || hits ?? 0 > 0 { figures }
            else if full { figures.hidden().overlay(alignment: .trailing) { word } }
            else { word }
        }
        #if os(macOS)
        .frame(width: 100, alignment: .trailing)
        #else
        .fixedSize()
        #endif
    }

    @ViewBuilder private var word: some View {
        if hits == nil { Text("—").font(.overview(13, .subheadline)) } else { when }
    }

    private var when: some View {
        Text(last.map { Format.ago($0, now: now) } ?? L("没命中过")).font(.overview(11, .caption)).foregroundStyle(Theme.t4)
    }

    private var figures: some View {
        VStack(alignment: .trailing, spacing: 3) {
            HStack(spacing: 6) {
                bar
                Text(hits?.formatted(.number.locale(RivuletLanguage.current.locale)) ?? "—").font(.overview(13, .subheadline).monospacedDigit())
                    #if os(iOS)
                    .lineLimit(1).minimumScaleFactor(0.72).frame(width: digits, alignment: .trailing)
                    #else
                    .frame(minWidth: digits, alignment: .trailing)
                    #endif
            }
            when
        }
    }

    /// From the left. The least is still longer than it is high, and more is always longer.
    private var bar: some View {
        let width = 40.0, least = 7.0, hits = Double(hits ?? 0)
        return Capsule().fill(Theme.fill).frame(width: width, height: 4).overlay(alignment: .leading) {
            Capsule().fill(Theme.accent.opacity(0.7)).frame(width: hits == 0 ? 0 : least + (width - least) * min(1, hits / Double(max(top, 1))))
        }
    }
}

extension Text {
    /// What an author wrote, its commands in the letters of code.
    public init(note: String, font: Font, code: Font) {
        self.init(RuleLayout.words(note).reduce(into: AttributedString()) { all, piece in
            var part = AttributedString(piece.text)
            part.font = piece.code ? code : font
            all += part
        })
    }
}
