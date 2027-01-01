import RivuletControl
import SwiftUI

/// Keep the contents in place while the opposite column changes from history to a file comparison.
struct ProfileOverview: View {
    let model: ConfigModel
    let name: String?
    let openPage: (ConfigTarget) -> Void
    let showText: () -> Void
    let stopFollowing: (String) -> Void

    @State private var showAllHistory = false
    @State private var review: RevisionReview?
    @State private var read: (key: ProfileComparison, value: ProfileDifference?)?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var inUse: Bool { name == nil || name == model.currentProfile }
    /// A kernel answers, or is being asked for the first time.
    private var reading: Bool { model.store.status.isOpen || model.store.status == .connecting }
    private var profile: ProfileInfo? { model.profiles.first { name.map($0.name.elementsEqual) ?? $0.current } }

    var body: some View {
        ScrollViewReader { scroll in
            overview
                .task(id: historyTarget) {
                    guard let focus = historyTarget else { return }
                    showAllHistory = true
                    await Task.yield()
                    guard !Task.isCancelled else { return }
                    if let target = focus.entry { scroll.scrollTo(target.generation, anchor: .center) }
                    else { scroll.scrollTo("history", anchor: .top) }
                }
        }
    }

    private var historyTarget: ConfigModel.HistoryFocus? {
        guard inUse || read?.key == model.comparison && model.other != nil else { return nil }
        return model.historyFocus
    }

    private var overview: some View {
        let key = model.comparison
        return GeometryReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    if model.kept != nil || inUse && model.generation == nil && !reading {
                        let closed = model.kept.flatMap { kept in (name ?? model.currentProfile).map(kept.closed.contains) } == true
                        VStack(spacing: 6) {
                            if closed { Text(L("只有管理员能读这份配置的文件")).foregroundStyle(Theme.t2) }
                            Text(L("启动后可查看内容")).foregroundStyle(Theme.t3)
                        }
                        .frame(maxWidth: .infinity).padding(.vertical, 50)
                    } else if inUse, model.generation == nil {
                        // Nothing was read yet, which is not a configuration with nothing in it.
                        ProgressView().controlSize(.small).frame(maxWidth: .infinity).padding(.vertical, 50)
                    } else if inUse {
                        if model.needsFile { HomeCard { FileRecovery(model: model) } }
                        if let follow = model.store.follow {
                            FollowCard(store: model.store, status: follow, open: { model.store.window?.open(addition: $0) }) {
                                stopFollowing(follow.name)
                            }
                        }
                        if let managed = model.store.managed {
                            ProviderCard(store: model.store, status: managed)
                        }
                        if model.store.follow == nil, SourcesCard.shows(model.effective, managed: model.store.managed) {
                            HomeCard { SourcesCard(store: model.store, generation: model.generation, profile: profile, open: openPage) }
                        }
                        columns(proxy.size.width, config: model.effective, difference: nil)
                    } else if let read, read.key == key {
                        if let other = model.other, let config = other.configuration {
                            if let managed = other.managed { ProviderCard(store: other, status: managed) }
                            if SourcesCard.shows(config, managed: other.managed) {
                                HomeCard { SourcesCard(store: other, generation: other.configurationGeneration, profile: profile, open: openPage) }.id(name)
                            }
                            columns(proxy.size.width, config: config, difference: read.value)
                        } else if let reason = model.other?.unread {
                            ContentUnavailableView {
                                Label(L("无法读取配置内容"), systemImage: "doc.badge.ellipsis")
                            } description: {
                                Text(reason).textSelection(.enabled)
                            } actions: {
                                Button(TextTable.text(.button, "retry_managed")) { model.readAgain() }
                                Button(L("查看原文"), action: showText)
                            }
                        } else {
                            ProgressView().controlSize(.small).frame(maxWidth: .infinity).padding(.vertical, 50)
                        }
                    } else {
                        ProgressView().controlSize(.small).frame(maxWidth: .infinity).padding(.vertical, 50)
                    }
                }
                .padding(.horizontal, 20).padding(.bottom, 20).padding(.top, 1)
            }
        }
        .task(id: key) {
            guard let key else { read = nil; return }
            let value = await key.read()
            if !Task.isCancelled { read = (key, value) }
        }
        .sheet(item: $review) { changes in
            RevisionSheet(model: model, review: changes)
        }
        .onChange(of: model.versions) { review = nil }
        .onChange(of: model.currentProfile) { review = nil }
    }

    private func columns(_ width: CGFloat, config: JSONValue, difference: ProfileDifference?) -> some View {
        let wide = width >= 716
        let layout = wide ? AnyLayout(HStackLayout(alignment: .top, spacing: 20))
                          : AnyLayout(VStackLayout(alignment: .leading, spacing: 18))
        return layout {
            VStack(alignment: .leading, spacing: 14) {
                HomeCard {
                    HStack(spacing: 8) {
                        Text(L("配置内容")).font(.headline)
                        Spacer(minLength: 4)
                        if !inUse { Button(L("查看原文"), action: showText).buttonStyle(.borderless) }
                    }.frame(height: 20)
                    if !inUse, let source = model.profiles.first(where: { $0.name == name })?.follows {
                        Label(DeviceLinks.source(source, as: name ?? ""), object: .followedConfig)
                            .font(.callout).foregroundStyle(Theme.t2).lineLimit(1).truncationMode(.middle)
                    }
                    Divider()
                    ConfigContentsGrid(model: model, config: config, inUse: inUse, pages: true, open: openPage, showText: showText)
                        .padding(.vertical, -7)
                }
                .fixedSize(horizontal: false, vertical: true)
                if inUse && !model.overlays.isEmpty {
                    HomeCard(title: TextTable.text(.word, "state_store.overlays")) {
                        ForEach(model.overlays, id: \.id) { item in
                            OverlayRow(overlay: item, store: model.store) { model.revoke(item) }
                        }
                    }
                }
            }
            .frame(width: wide ? min(550, (width - 60) * 0.51) : nil, alignment: .topLeading)
            VStack(alignment: .leading, spacing: 16) {
                if !inUse {
                    VStack(alignment: .leading, spacing: 16) {
                        comparison(difference)
                        if !versions.isEmpty { Color.clear.frame(height: 6) }
                    }.transition(.opacity)
                }
                if inUse || !versions.isEmpty { history }
            }
            .frame(maxWidth: .infinity, alignment: .topLeading)
            .animation(reduceMotion ? nil : .smooth(duration: 0.24), value: inUse)
            .padding(.horizontal, wide ? 6 : 12).padding(.top, wide ? 16 : 0)
        }
    }

    private var versions: [HistoryEntry] { model.historyRows }

    @ViewBuilder private var history: some View {
        let entries = versions, newest = model.versions.current
        HStack {
            Text(L("版本记录")).font(.headline)
            Spacer()
            if entries.count > 4 {
                Button(showAllHistory ? L("收起") : L("全部 %@ 条", min(entries.count, 30))) {
                    withAnimation(reduceMotion ? nil : .smooth(duration: 0.2)) { showAllHistory.toggle() }
                }
                .buttonStyle(.borderless).font(.system(size: 12))
            }
        }.frame(height: 20).id("history")
        if entries.isEmpty {
            Text(model.generation == nil ? "" : L("暂无版本记录")).font(.callout).foregroundStyle(Theme.t3)
        } else {
            let visible = entries.prefix(model.historyLimit(expanded: showAllHistory))
            VStack(alignment: .leading, spacing: 0) {
                ForEach(visible, id: \.generation) { entry in
                    let generation = entry.generation
                    let file = model.versions.entries.contains(entry)
                    let current = file && generation == newest
                    HStack(alignment: .top, spacing: 12) {
                        VStack(spacing: 3) {
                            Circle().fill(current ? Theme.accent : Theme.t4)
                                .frame(width: 7, height: 7).padding(3)
                                .background(current ? Theme.accent.opacity(0.13) : .clear, in: Circle())
                            if generation != visible.last?.generation {
                                Rectangle().fill(Theme.t4.opacity(0.32)).frame(width: 1)
                            }
                        }
                        .padding(.top, 2)
                        HistoryRow(entry: entry, current: current, store: model.store, comparable: file) {
                            review = RevisionReview(model: model, entry: entry)
                        }
                            .padding(.bottom, 20)
                            .disabled(model.busy || model.keepDraft || model.refreshFailed || !model.store.status.isOpen)
                    }
                    .fixedSize(horizontal: false, vertical: true)
                    .background {
                        if model.focusedHistory?.generation == generation {
                            RoundedRectangle(cornerRadius: 8).fill(Theme.accent.opacity(0.1))
                                .padding(.horizontal, -10).padding(.top, -8).padding(.bottom, 6)
                        }
                    }
                    .id(generation)
                }
            }
        }
    }

    @ViewBuilder private func comparison(_ delta: ProfileDifference?) -> some View {
        Text(L("配置差异")).font(.headline).frame(height: 20)
        HStack(spacing: 10) {
            Text(model.currentProfile ?? L("当前配置")).foregroundStyle(Theme.t3)
            Image(systemName: "arrow.right").foregroundStyle(Theme.t4)
            Text(name ?? "—").foregroundStyle(Theme.t1)
        }
        .lineLimit(1).truncationMode(.middle)
        DifferenceRows(delta: delta)
        if !model.overlays.isEmpty {
            Label(L("切换后清除 %@ 项临时修改", model.overlays.count), systemImage: "clock.arrow.circlepath")
                .font(.callout).foregroundStyle(Theme.temporary)
        }
    }
}

extension ProfileDifference.Section {
    var title: String {
        switch self {
        case .nodes: L("节点列表标题")
        case .groups: L("组列表")
        case .rules: TextTable.text(.word, "mode.rule")
        case .ruleSets: TextTable.text(.objectKind, "rule_set")
        case .subscriptions: L("节点来源")
        case .endpoints: TextTable.text(.objectKind, "endpoint")
        case .dns: "DNS"
        case .final: L("默认去向")
        case .managed: L("订阅地址")
        case .other: L("其他设置")
        }
    }
}

private extension ProfileDifference.Change {
    var title: String { id.title }
}

/// Only compare effective declarations. Do not put endpoint secrets, URLs,
/// rule bodies or device identities into the history sheet.
public struct RevisionReview: Identifiable {
    public let id: UInt64
    let base: UInt64?
    let source: String
    /// Asked for a version of it by its name, as the list was.
    let connection: any KernelConnection
    let date: UInt64
    /// The one it is a version of, when that is not in use.
    let profile: String?
    /// What the configuration held when it was opened.
    let current: JSONValue
    let layers: String

    @MainActor public init(model: ConfigModel, entry: HistoryEntry) {
        id = entry.generation
        base = model.versions.current
        profile = model.viewing
        connection = model.versionsConnection
        source = ConfigText.source(entry.source)
        date = entry.appliedAtMs
        current = model.viewing == nil ? model.effective : model.other?.configuration ?? .null
        let version = ConfigText.version(entry)
        layers = version.title == source ? [version.title, version.detail].compactMap { $0 }.joined(separator: L("，")) : version.title
    }
}

public struct RevisionSheet: View {
    let model: ConfigModel
    let review: RevisionReview
    @State private var compared: Compared?
    @State private var rollback: UInt64?
    @Environment(\.dismiss) private var dismiss

    struct Compared: Equatable { var delta: ProfileDifference? }

    public init(model: ConfigModel, review: RevisionReview) {
        self.model = model
        self.review = review
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 12) {
                Image(systemName: "clock.arrow.circlepath").font(.title).foregroundStyle(Color.accentColor)
                VStack(alignment: .leading, spacing: 4) {
                    Text(review.source).font(.title3.weight(.semibold))
                    Text("\(Format.ago(review.date, now: Date())) · \(Date(timeIntervalSince1970: Double(review.date) / 1000).formatted(Date.FormatStyle(date: .abbreviated, time: .shortened, locale: RivuletLanguage.current.locale)))")
                        .font(.callout).foregroundStyle(.secondary)
                }
            }.padding(22)
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    Text(review.profile == nil ? L("与当前运行配置的差异") : L("与现在内容的差异")).font(.headline)
                    if let compared {
                        DifferenceRows(delta: compared.delta)
                    } else {
                        ProgressView().controlSize(.small).frame(maxWidth: .infinity)
                    }
                    Divider()
                    Text(L("当时的更改")).font(.headline)
                    Text(review.layers).foregroundStyle(.secondary).textSelection(.enabled)
                    if let error = model.actionError { Text(error).foregroundStyle(Theme.danger) }
                }
                .frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 22).padding(.bottom, 16)
            }
            Divider()
            HStack {
                Spacer()
                Button(L("关闭")) { dismiss() }.keyboardShortcut(.cancelAction)
                Button(L("回退…")) { rollback = review.id }
                    .disabled(model.busy || model.keepDraft || model.refreshFailed || model.versions.current != review.base || review.base == nil
                        || model.viewing != review.profile || !model.versions.returns || compared?.delta?.changes.isEmpty == true)
            }.padding(18)
        }
        .frame(width: 524, height: 410)
        .rollbackConfirmation($rollback, model: model)
        .task(id: review.id) {
            let version = try? await review.connection.call(Methods.configGet, generation: review.id)
            guard !Task.isCancelled else { return }
            compared = Compared(delta: version.flatMap { ProfileDifference(from: review.current, to: $0.config, versions: true) })
        }
    }
}

private struct DifferenceRows: View {
    let delta: ProfileDifference?
    var body: some View {
        if let delta {
            if delta.changes.isEmpty {
                Label(L("配置内容相同"), systemImage: "equal.circle").foregroundStyle(Theme.t2)
            } else {
                VStack(spacing: 0) {
                    ForEach(delta.changes) { change in
                        Divider()
                        HStack(alignment: .firstTextBaseline, spacing: 8) {
                            Text(change.title).fixedSize()
                            Spacer(minLength: 0)
                            Text(change.lines().joined(separator: "\n")).foregroundStyle(Theme.t2).multilineTextAlignment(.trailing).lineSpacing(3)
                                .fixedSize(horizontal: false, vertical: true)
                                .help(change.lines(all: true).joined(separator: "\n"))
                        }
                        .font(.system(size: 13)).padding(.vertical, 11)
                    }
                }
            }
        } else {
            Label(L("暂时无法对比"), systemImage: "doc.badge.ellipsis").foregroundStyle(Theme.t3)
        }
    }
}
