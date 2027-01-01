import RivuletControl
import RivuletKit
import SwiftUI

/// What a new-configuration sheet is for.
public enum ProfileNaming: Identifiable {
    case blank, copy(String), rename(String)
    public var id: String {
        switch self {
        case .blank: "blank"
        case .copy(let n): "copy:" + n
        case .rename(let n): "rename:" + n
        }
    }
}

/// A failed read must never leave an editable buffer under another title.
public struct ProfileReadStatus: View {
    let model: ConfigModel
    let name: String

    public init(model: ConfigModel, name: String) {
        self.model = model
        self.name = name
    }

    public var body: some View {
        VStack(spacing: 12) {
            if model.failedRead {
                Text(L("无法打开「%@」", name))
                Text(model.actionError ?? "").foregroundStyle(.secondary)
                Button(TextTable.text(.button, "retry_managed")) { model.view(name) }
            } else {
                ProgressView(L("正在读取「%@」", name))
            }
            Button(L("取消")) { model.cancelRead() }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

/// Under the editor: the file changed elsewhere and not applied (the editor shows what the
/// kernel loaded) with 应用; read-only and why; else, once the text changed, what the
/// kernel says of it (problems with their lines, which jump there; or what saving would
/// change), with 还原 and 保存.
public struct EditorStatus: View {
    let model: ConfigModel
    @Binding var jump: Int?
    @State private var reloading = false
    @State private var reverting = false
    @State private var confirmingSave = false

    public init(model: ConfigModel, jump: Binding<Int?>) {
        self.model = model
        _jump = jump
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Divider()
            #if os(macOS)
            // The phone's page says so under its title.
            if let name = model.viewing, model.conflict == nil {
                Label(L("「%@」没在使用，保存只改它的文件", name), systemImage: "info.circle")
                    .font(.system(size: 12)).foregroundStyle(.secondary)
                    .padding(.horizontal, 14).padding(.top, 9)
            }
            #endif
            if !model.refreshFailed && model.viewing == nil && model.needsFile && !model.keepDraft {
                FileRecovery(model: model).padding(.horizontal, 14).padding(.vertical, 9)
            }
            if let issue = model.conflict ?? model.saveError ?? (model.refreshFailed ? L("未能读取最新配置，已暂停编辑。") : nil) {
                VStack(alignment: .leading, spacing: 8) {
                    Text(issue).font(.footnote).foregroundStyle(Theme.danger)
                    HStack {
                        if model.keepDraft {
                            Button(L("复制草稿")) {
                                #if os(macOS)
                                NSPasteboard.general.clearContents()
                                NSPasteboard.general.setString(model.draft, forType: .string)
                                #else
                                UIPasteboard.general.setItems(
                                    [["public.utf8-plain-text": model.draft]],
                                    options: [.localOnly: true, .expirationDate: Date().addingTimeInterval(120)])
                                #endif
                            }
                            Button(L("重新载入…")) { reloading = true }.disabled(model.saving)
                        }
                        if model.refreshFailed {
                            Button(L("重试读取")) { model.retryRefresh() }
                        } else if model.conflict == nil {
                            Button(L("重试保存"), action: requestSave).disabled(model.checking || model.saving)
                        }
                    }
                }
                .padding(12)
                .confirmationDialog(L("放弃草稿并重新载入？"), isPresented: $reloading, titleVisibility: .visible) {
                    Button(L("放弃草稿"), role: .destructive) { model.revertDraft() }
                }
            } else if model.readOnly && !model.runningFromMemory {
                HStack {
                    if model.store.isManaged {
                        Label(L("跟着订阅更新"), object: .subscription)
                        Spacer(minLength: 8)
                        Button(TextTable.text(.message, "customize")) { model.store.requestTakeover() }.disabled(model.store.managedBusy)
                    } else {
                        Label(Self.fixed, systemImage: "lock")
                        Spacer(minLength: 0)
                    }
                }
                .font(.system(size: 12)).foregroundStyle(.secondary)
                .padding(.horizontal, 14).padding(.vertical, 9)
            } else if model.dirty {
                if !model.draftProblems.isEmpty {
                    ScrollView {
                        VStack(alignment: .leading, spacing: 4) {
                            ForEach(model.draftProblems) { p in
                                Button {
                                    jump = p.line
                                } label: {
                                    HStack(alignment: .firstTextBaseline, spacing: 6) {
                                        Image(systemName: "xmark.octagon.fill").foregroundStyle(Theme.danger)
                                        if let line = p.line {
                                            Text(TextTable.text(.word, "line", ["line": String(line)])).monospacedDigit().foregroundStyle(Theme.t3)
                                        }
                                        Text(p.message).foregroundStyle(Theme.t1).lineLimit(2)
                                        Spacer(minLength: 0)
                                    }
                                    .contentShape(Rectangle())
                                }
                                .buttonStyle(.plain)
                                .help(p.help ?? "")
                                .disabled(p.line == nil)
                            }
                        }
                        .font(.system(size: 12))
                        .padding(.horizontal, 14).padding(.top, 8)
                    }
                    // As tall as its lines: a phone's keyboard leaves little for the text.
                    .frame(maxHeight: 110).fixedSize(horizontal: false, vertical: true)
                }
                HStack(spacing: 8) {
                    summary.font(.system(size: 12)).lineLimit(1)
                    Spacer(minLength: 8)
                    if model.saving { ProgressView().controlSize(.small) }
                    Button(L("还原")) { reverting = true }.disabled(model.saving)
                        .confirmationDialog(L("放弃未保存的原文更改？"), isPresented: $reverting, titleVisibility: .visible) {
                            Button(L("放弃更改"), role: .destructive) { model.revertDraft() }
                            Button(L("继续编辑"), role: .cancel) {}
                        }
                    Button(L("保存"), action: requestSave)
                        .buttonStyle(.borderedProminent)
                        .keyboardShortcut("s", modifiers: .command)
                        .disabled(model.checking || !model.draftProblems.isEmpty || model.saving)
                }
                .padding(.horizontal, 14).padding(.vertical, 9)
            }
        }
        .background(.bar)
        .confirmationDialog(L("保存会使 %@ 项临时修改失效", model.draftPlan?.invalidated.count ?? 0),
                            isPresented: $confirmingSave, titleVisibility: .visible) {
            Button(L("继续保存"), role: .destructive) { model.saveDraft() }
            Button(L("取消"), role: .cancel) {}
        }
    }

    #if os(macOS)
    private static let fixed = L("Rivulet 不是从配置文件启动的，这里只能看")
    #else
    private static let fixed = L("这份配置只能看")
    #endif

    private func requestSave() {
        if model.draftPlan?.invalidated.isEmpty == false { confirmingSave = true }
        else { model.saveDraft() }
    }

    @ViewBuilder private var summary: some View {
        if model.checking {
            HStack(spacing: 6) {
                ProgressView().controlSize(.mini)
                Text(L("检查中…")).foregroundStyle(.secondary)
            }
        } else if !model.draftProblems.isEmpty {
            Text(L("%@ 处问题，改好才能保存", model.draftProblems.count)).foregroundStyle(Theme.danger)
        } else if let p = model.draftPlan {
            let warnings = p.findings.count
            Text(
                [ConfigText.changes(p.diff), p.affectedFlows > 0 ? L("影响 %@ 条连接", p.affectedFlows) : nil,
                 warnings > 0 ? L("%@ 条规则提示", warnings) : nil].compactMap { $0 }.joined(separator: " · ")
            )
            .foregroundStyle(.secondary)
            .help(p.findings.map(\.message).joined(separator: "\n"))
        }
    }
}

public struct OverlayRow: View {
    let overlay: Overlay
    let store: KernelStore
    let revoke: () -> Void

    public init(overlay: Overlay, store: KernelStore, revoke: @escaping () -> Void) {
        self.overlay = overlay
        self.store = store
        self.revoke = revoke
    }

    public var body: some View {
        HStack(spacing: 10) {
            Image(systemName: "timer").foregroundStyle(Theme.temporary)
            VStack(alignment: .leading, spacing: 2) {
                Text(overlay.note ?? L("第 %@ 条临时修改", overlay.id)).lineLimit(1)
                Text(detail).font(.caption).foregroundStyle(.secondary)
            }
            Spacer()
            Button(L("撤销"), action: revoke)
        }
    }

    private var detail: String {
        let now = Date()
        var parts = [Format.ago(overlay.createdAtMs, now: now)]
        if let who = store.actorLabel(overlay.actor, account: overlay.account) { parts.append(who) }
        if let account = overlay.account, !account.isEmpty { parts.append(L("账户：%@", account)) }
        parts.append(overlay.expiresAtMs.map { L("%@到期", Format.until($0, now: now)) } ?? L("直到撤销"))
        return parts.joined(separator: " · ")
    }
}

/// One version: when, how it came about, and what it changed.
public struct HistoryRow: View {
    let entry: HistoryEntry
    let current: Bool
    let store: KernelStore
    let rollback: () -> Void

    /// `current`: the one its configuration has, whether that is in use or not.
    private let comparable: Bool

    public init(entry: HistoryEntry, current: Bool, store: KernelStore, comparable: Bool = true, rollback: @escaping () -> Void) {
        self.comparable = comparable
        self.entry = entry
        self.current = current
        self.store = store
        self.rollback = rollback
    }

    public var body: some View {
        #if os(macOS)
        HStack(alignment: .top, spacing: 8) {
            VStack(alignment: .leading, spacing: 5) {
                Text(Format.ago(entry.appliedAtMs, now: Date())).font(.system(size: 12))
                    .foregroundStyle(Theme.t3).lineLimit(1).help(Format.clock(entry.appliedAtMs))
                let version = ConfigText.version(entry)
                Text(version.title).font(.system(size: 13)).foregroundStyle(Theme.t1)
                    .lineLimit(2).help(version.title)
                let byline = [version.detail, actor.flatMap { $0 == ConfigText.source(entry.source) ? nil : $0 }].compactMap { $0 }.joined(separator: " · ")
                if !byline.isEmpty {
                    Text(byline).font(.system(size: 11.5)).foregroundStyle(Theme.t3).lineLimit(1).help(byline)
                }
            }
            Spacer(minLength: 0)
            if current {
                mark
            } else if comparable {
                Button(L("比较…"), action: rollback)
                    .buttonStyle(.borderless).font(.system(size: 12))
                    .help(L("先比较差异，再选择是否回退")).accessibilityLabel(L("与%@的版本比较", Format.ago(entry.appliedAtMs, now: Date())))
            }
        }
        #else
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Text(Format.ago(entry.appliedAtMs, now: Date()))
                .font(.system(size: 12).monospacedDigit()).foregroundStyle(Theme.t3)
                .frame(width: 72, alignment: .leading)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(ConfigText.source(entry.source)).font(.system(size: 13, weight: .medium))
                    if let who = actor, who != ConfigText.source(entry.source) {
                        Text(who).font(.system(size: 12)).foregroundStyle(.secondary)
                    }
                }
                // The source is above already. A phone has no tooltip: two lines instead.
                let version = ConfigText.version(entry)
                if let changes = version.title == ConfigText.source(entry.source) ? version.detail : version.title {
                    Text(changes).font(.system(size: 12)).foregroundStyle(.secondary).lineLimit(HomeMetrics.compact ? 2 : 1).help(changes)
                }
            }
            Spacer()
            if current {
                mark
            }
        }
        .contentShape(Rectangle())
        #endif
    }

    private var mark: some View {
        Text(L("当前")).font(.system(size: 12, weight: .medium)).foregroundStyle(Theme.accentText)
    }

    /// Who made it, when that is a person or the app; the kernel's own names (`startup`) say
    /// nothing the source does not.
    private var actor: String? {
        guard entry.actor != "startup" else { return nil }
        guard let who = store.actorLabel(entry.actor, entry.source, account: entry.account) else { return nil }
        if let account = entry.account, !account.isEmpty { return L("%@ · 账户：%@", who, account) }
        return who
    }
}

/// The provider's state in words and figures: `Clash · 更新于 2 小时前`, or waiting for
/// the first download, or the last check's failure.
public enum ManagedText {
    public static func updated(_ m: ManagedStatus, now: Date) -> String {
        var parts: [String] = []
        if let f = Ownership.format(m.format) { parts.append(f) }
        if let u = m.currentMs { parts.append(L("更新于 %@", Format.ago(u, now: now))) }
        if let every = m.updateIntervalMs { parts.append(L("每 %@检查", Format.interval(every))) }
        return parts.isEmpty ? "—" : parts.joined(separator: " · ")
    }

    public static func failure(_ f: ManagedFailure, now: Date) -> String {
        L("更新失败：%@ · %@重试", RuleSetText.category(f.category), Format.until(f.nextAttemptMs, now: now))
    }
}

/// The subscriptions a configuration of the user's own takes its nodes from, where ``ManagedSection``
/// is for one that follows a provider: a row and its 更新 for each.
public struct SourcesCard: View {
    @State private var asking = false
    let store: KernelStore
    let generation: UInt64?
    let profile: ProfileInfo?
    let open: (ConfigTarget) -> Void
    private var sources: ConfigSources { store.sources }

    /// `generation` changes with what the configuration holds. One that followed a provider
    /// (`profile.provider`) can follow it again from here.
    public init(store: KernelStore, generation: UInt64?, profile: ProfileInfo?, open: @escaping (ConfigTarget) -> Void) {
        self.store = store
        self.generation = generation
        self.profile = profile
        self.open = open
    }

    public var body: some View {
        TimelineView(.everyMinute) { time in
            SourceRows {
                VStack(alignment: .leading, spacing: 14) {
                    if sources.list.isEmpty {
                        SourceRow(name: " ", read: nil, info: nil, failure: nil) { UpdateButton(updating: false, failed: false) {}.disabled(true) }
                    }
                    ForEach(sources.list, id: \.name) { source in
                        if source.name != sources.list.first?.name { Divider() }
                        row(source, now: max(time.date, Date()))
                    }
                    if sources.list.count > 1, followsAgain {
                        Divider()
                        HStack { Spacer(); followAgain }
                    }
                }
            }
        }
        .handBackConfirmation($asking, store: store)
        .task(id: generation) { await sources.load() }
    }

    private func row(_ source: SubscriptionStatus, now: Date) -> some View {
        let failure = sources.failure(source)
        let correct = failure != nil && RuleSetText.blamesAddress(source.code) && store.editable(source.name)
        return SourceRow(
            name: source.name, read: source.currentMs.map { L("%@更新", Format.ago($0, now: now)) }, info: source.userinfo,
            failure: failure.map { .init($0.text, help: $0.help) }, note: cachedDownload(source.code, updated: source.updatedMs, now: now), correct: correct ? { open(.sourceSettings(source.name)) } : nil
        ) {
            UpdateButton(updating: sources.updating.contains(source.name), failed: failure != nil || source.usingCache) { sources.update(source.name) }
            if sources.list.count == 1, followsAgain { followAgain }
        }
    }

    private var followsAgain: Bool {
        #if os(macOS)
        profile?.provider != nil
        #else
        false
        #endif
    }

    private var followAgain: some View {
        Button(TextTable.text(.message, "follow_again")) { asking = true }.disabled(store.managedBusy)
    }

    /// Whether `config` has any to show.
    public static func shows(_ config: JSONValue, managed: ManagedStatus?) -> Bool {
        managed == nil && (config["subscriptions"]?.arrayValue ?? []).contains { $0["type"]?.stringValue == "remote" }
    }
}

/// The subscription a configuration follows as a whole. What is not read yet leaves its place.
package struct ManagedRow<Actions: View>: View {
    let name: String
    let status: ManagedStatus?
    @ViewBuilder let actions: Actions

    package init(name: String, status: ManagedStatus?, @ViewBuilder actions: () -> Actions) {
        (self.name, self.status) = (name, status)
        self.actions = actions()
    }

    package var body: some View {
        TimelineView(.everyMinute) { time in
            let now = max(time.date, Date())
            SourceRows {
                SourceRow(name: status.map(ConfigText.provider) ?? name, read: read(now), info: status?.userinfo,
                          failure: status?.usingCache == true ? nil : status?.failure.map { .init(L("更新失败：%@", RuleSetText.category($0.category)), help: ManagedText.failure($0, now: now)) },
                          note: cachedDownload(status?.failure?.code, updated: status?.updatedAtMs, now: now)) { actions }
            }
            .help(status.map { $0.pending == nil ? ManagedText.updated($0, now: now) : "" } ?? "")
        }
    }

    private func read(_ now: Date) -> String? {
        if status?.pending != nil { return TextTable.text(.reason, "managed.pending") }
        return status?.currentMs.map { L("%@更新", Format.ago($0, now: now)) }
    }
}

/// The iPhone's card of it, with 更新.
public struct ManagedSection: View {
    let store: KernelStore?
    let source: String
    let status: ManagedStatus?

    public init(store: KernelStore?, source: String, status: ManagedStatus?) {
        self.store = store
        self.source = source
        self.status = status
    }

    public var body: some View {
        Section {
            ManagedRow(name: Ownership.host(source), status: status) {
                UpdateButton(updating: store?.managedBusy == true, failed: status?.failure != nil) { store?.updateManaged() }.disabled(status == nil)
            }
            .padding(.vertical, 4)
        }
    }
}

/// A single object opens directly. For several objects the menu names the
/// destination first, so no implicit first group or unrelated endpoint wins.
public struct ConfigContentsGrid: View {
    let model: ConfigModel
    let config: JSONValue
    let inUse: Bool
    /// Whether the pages open on a configuration that is not in use too; without them its
    /// text is shown.
    let pages: Bool
    let open: (ConfigTarget) -> Void
    let showText: () -> Void
    @Environment(\.dynamicTypeSize) private var typeSize

    public init(model: ConfigModel, config: JSONValue, inUse: Bool, pages: Bool = false, open: @escaping (ConfigTarget) -> Void,
                showText: @escaping () -> Void) {
        self.model = model
        self.config = config
        self.inUse = inUse
        self.pages = pages
        self.open = open
        self.showText = showText
    }

    public var body: some View {
        let store = inUse ? model.store : model.other ?? model.store
        let c = ConfigText.contents(config, catalog: model.store.catalog) { store.runtime?.subscriptions?[$0]?.count ?? store.members($0).count }
        let sources = (config["subscriptions"]?.arrayValue ?? []).compactMap(Profile.name)
        let provider = store.provider?.name
        let groups = Profile.groups(config)
        let endpoints = Profile.endpoints(config)
        let generation = model.generation
        let navigate: (ConfigTarget) -> Void = { target in
            guard inUse == (model.viewing == nil), model.requested == nil, !model.refreshFailed,
                  model.generation == generation else { return }
            open(target)
        }
        #if os(macOS)
        VStack(spacing: 0) { entries(c, provider, sources, groups, endpoints, navigate) }
        #else
        entries(c, provider, sources, groups, endpoints, navigate)
        #endif
    }

    @ViewBuilder private func entries(_ c: ConfigText.Contents, _ provider: String?, _ sources: [String], _ groups: [JSONValue],
                                      _ endpoints: [JSONValue], _ navigate: @escaping (ConfigTarget) -> Void) -> some View {
        tile(.subscription, L("节点来源"), c.sources + (provider == nil ? 0 : 1), (provider.map { [$0] } ?? []) + sources, open: navigate) {
            .members($0 == provider ? .provider : .source($0))
        }
        tile(.node, TextTable.text(.objectKind, "node"), c.nodes, [L("全部节点")], open: navigate) { _ in .members(.all) }
        tile(.group, L("组"), c.groups, groups.compactMap(Profile.name), open: navigate) { .members(.group($0)) }
        tile(.rule, TextTable.text(.word, "mode.rule"), c.rules, [TextTable.text(.word, "mode.rule")], open: navigate) { _ in .rules(.rules) }
        tile(.ruleSet, TextTable.text(.objectKind, "rule_set"), c.ruleSets, [TextTable.text(.objectKind, "rule_set")], open: navigate) { _ in .rules(.ruleSets) }
        tile(.dns, L("DNS 服务器"), c.dnsServers, [], open: navigate) { _ in nil }
        tile(.endpoint, TextTable.text(.objectKind, "endpoint"), c.endpoints, endpoints.compactMap(Profile.name), open: navigate) { .endpoint($0) }
    }

    private func tile(_ object: AppObject, _ label: String, _ n: Int, _ names: [String], open: @escaping (ConfigTarget) -> Void,
                      target: @escaping (String) -> ConfigTarget?) -> some View {
        // An endpoint's page shows it running, and the DNS servers have none.
        let opens = inUse || (pages && names.first.map { if case .endpoint? = target($0) { false } else { true } } == true)
        let content = HStack(spacing: 10) {
            GlyphView(object).font(.system(size: 15)).foregroundStyle(n == 0 ? Theme.t4 : Theme.accentText)
                .frame(width: 22)
            Text(label).font(.overview(13, .body)).foregroundStyle(Theme.t1).fixedSize(horizontal: !typeSize.isAccessibilitySize, vertical: true)
            Spacer(minLength: 0)
            if n > 0, !typeSize.isAccessibilitySize, let first = names.first, let destination = target(first) {
                switch destination {
                case .members(.source), .members(.provider), .members(.group), .endpoint:
                    Text(names.prefix(2).joined(separator: L("、")) + (names.count > 2 ? "…" : ""))
                        .font(.overview(12, .subheadline)).foregroundStyle(Theme.t3).lineLimit(1)
                default: EmptyView()
                }
            }
            Text("\(n)").font(.overview(13, .body).monospacedDigit()).foregroundStyle(n == 0 ? Theme.t4 : Theme.t2)
                .frame(minWidth: 20, alignment: .trailing).fixedSize()
            Image(systemName: opens && names.count > 1 ? "chevron.up.chevron.down" : "chevron.right")
                .font(.overview(10, .caption, weight: .medium)).foregroundStyle(Theme.t4)
                .frame(width: 10).opacity(opens && names.isEmpty ? 0 : 1)
        }
        #if os(macOS)
        .frame(height: 42)
        #else
        .frame(minHeight: 32)
        #endif
        .contentShape(Rectangle())
        return Group {
            if !opens {
                Button(action: showText) { content }.buttonStyle(.plain).accessibilityHint(L("查看原文"))
            } else if names.count > 1 {
                Menu {
                    ForEach(names, id: \.self) { name in
                        if let t = target(name) { Button(name) { open(t) } }
                    }
                } label: { content }
                #if os(macOS)
                .menuStyle(.button).menuIndicator(.hidden)
                #endif
                .buttonStyle(.plain)
            } else if let name = names.first, let t = target(name) {
                Button { open(t) } label: { content }.buttonStyle(.plain).accessibilityHint(L("打开%@", label))
            } else {
                content
            }
        }
    }
}

/// Shared by the overview and raw text so a rollback always has a way back.
public struct FileRecovery: View {
    let model: ConfigModel

    public init(model: ConfigModel) { self.model = model }

    public var body: some View {
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 4) {
                Label(model.fileNotice, systemImage: "doc.badge.ellipsis").font(.callout.weight(.semibold))
                Group {
                    if let e = model.outsidePlanError {
                        Text(e).foregroundStyle(Theme.danger)
                    } else if let p = model.outsidePlan {
                        Text("\(ConfigText.changes(p.diff))\(p.affectedFlows > 0 ? L(" · 影响 %@ 条连接", p.affectedFlows) : "")")
                    } else {
                        Text(L("检查中…"))
                    }
                    if model.keepDraft { Text(L("请先处理原文草稿。")) }
                }
                .font(.footnote).foregroundStyle(.secondary)
            }
            Spacer(minLength: 4)
            if model.outsidePlanError != nil || model.refreshFailed {
                Button(L("重试读取")) { model.retryRefresh() }
            } else {
                Button(model.runningFromMemory ? L("重新应用文件") : L("应用文件")) { model.applyOutside() }
                    .buttonStyle(.borderedProminent)
                    .disabled(model.busy || model.outsidePlan == nil || model.keepDraft)
            }
        }
    }
}

extension View {
    /// `version` of the configuration on show. Its number is not said: the generations of what
    /// runs are counted apart.
    public func rollbackConfirmation(_ version: Binding<UInt64?>, model: ConfigModel) -> some View {
        // An alert: a dialog would hang from the page on an iPhone, away from the version asked about.
        alert(L("回到这一版？"), isPresented: Binding(
            get: { version.wrappedValue != nil }, set: { if !$0 { version.wrappedValue = nil } }),
            presenting: version.wrappedValue
        ) { value in
            Button(L("回退")) { model.rollback(to: value) }
            Button(L("取消"), role: .cancel) {}
        } message: { _ in
            Text(model.viewing.map { L("只改回「%@」，正在使用的不变。", $0) } ?? L("配置文件一起改回这一版。"))
        }
        .onChange(of: model.versions) { version.wrappedValue = nil }
    }
}
