import RivuletControl
import SwiftUI

/// The selected profile is a preview until the user explicitly switches to it.
struct ConfigPage: View {
    @Bindable var model: ConfigModel
    /// The app's settings, for the control socket.
    var settings: AppSettings?
    var sharing = Sharing()
    let beginImport: () -> Void
    var openPage: (ConfigTarget) -> Void = { _ in }
    @State private var tab = Tab.overview
    @State private var naming: ProfileNaming?
    @State private var deleting: String?
    @State private var stopping: String?
    @State private var giving: ShareModel?

    enum Tab: Hashable { case overview, text }

    var body: some View {
        let current = model.currentProfile
        let shown = tab == .text ? model.editorProfile : model.viewing ?? current
        VStack(spacing: 0) {
            if let name = model.requested {
                ProfileReadStatus(model: model, name: name)
            } else {
                if model.profiles.count > 1 { ProfileStrip(model: model, chosen: shown).padding(.top, 14) }
                ProfileHeader(model: model, settings: settings, name: shown, beginImport: beginImport, tab: $tab, naming: $naming, deleting: $deleting, stopping: $stopping) {
                    giving = model.given.map { ShareModel($0, sharing: sharing) }
                }
                switch tab {
                case .overview:
                    ProfileOverview(model: model, name: shown, openPage: openPage, showText: { tab = .text }, stopFollowing: { stopping = $0 })
                        .id(shown)
                case .text:
                    Divider()
                    EditorPane(model: model).id(model.editorProfile)
                }
            }
        }
        .frame(minWidth: 460, maxWidth: .infinity, maxHeight: .infinity)
        .onAppear { if model.keepDraft { tab = .text } }
        .onChange(of: model.historyFocus) { if model.historyFocus != nil { tab = .overview } }
        .onChange(of: model.viewing) { _, selection in
            if selection != nil && !model.keepDraft { tab = .overview }
        }
        .confirmationDialog(L("放弃未保存的草稿？"), isPresented: $model.confirmDiscard, titleVisibility: .visible) {
            Button(L("放弃草稿并继续"), role: .destructive) { model.discardAndContinue() }
            Button(L("取消"), role: .cancel) { tab = .text }
        }
        .sheet(item: $giving) { SharePage(model: $0) }
        .sheet(item: $naming) { n in ProfileNameSheet(model: model, naming: n) { naming = nil } }
        .confirmationDialog(
            L("删除配置「%@」？", deleting ?? ""), isPresented: Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } }),
            presenting: deleting
        ) { name in
            Button(L("删除"), role: .destructive) {
                model.deleteProfile(name)
            }
            Button(L("取消"), role: .cancel) {}
        } message: { name in
            let followed = DeviceLinks.followed(by: DeviceLinks.followers(of: name, in: model.store.links))
            Text([L("这份配置的文件会被删除。"), followed].compactMap { $0 }.joined(separator: "\n"))
        }
        .confirmationDialog(
            L("停止跟随，留下「%@」？", stopping ?? ""), isPresented: Binding(get: { stopping != nil }, set: { if !$0 { stopping = nil } }),
            titleVisibility: .visible, presenting: stopping
        ) { name in
            Button(L("停止跟随")) { model.store.stopFollowing(name) }
            Button(L("取消"), role: .cancel) {}
        }
        .overlay(alignment: .bottom) {
            if let e = model.actionError ?? model.other?.actionError, model.requested == nil {
                Label(e, systemImage: "xmark.octagon.fill")
                    .foregroundStyle(Theme.danger)
                    .padding(10)
                    .workspaceGlass(Capsule())
                    .padding(16)
            }
        }
    }
}

private struct ProfileHeader: View {
    let model: ConfigModel
    let settings: AppSettings?
    let name: String?
    let beginImport: () -> Void
    @Binding var tab: ConfigPage.Tab
    @Binding var naming: ProfileNaming?
    @Binding var deleting: String?
    @Binding var stopping: String?
    let share: () -> Void
    @State private var locating = false

    private var inUse: Bool { name == nil || name == model.currentProfile }
    /// The button is there: to be used, or telling how it went.
    private var asks: Bool {
        name.map { name in !inUse && model.profiles.contains { $0.name == name } || model.switching == name || model.switched == name } == true
    }
    /// Another one chosen is there at once.
    private struct Use: Equatable {
        var name: String?
        var inUse, asks: Bool
    }
    private var followed: String? { DeviceLinks.followed(by: DeviceLinks.followers(of: name ?? model.currentProfile, in: model.store.links)) }
    /// The configurations are the kernel's: without it none can be read, chosen, added or renamed.
    private var offline: Bool { !model.store.status.isOpen }

    var body: some View {
        HStack(spacing: 12) {
            // The strip above names it.
            let named = model.profiles.count > 1
            if !named {
                GlyphView(ProfileWords.object(model.profiles.first { $0.name == name }))
                    .font(.system(size: 24, weight: .medium)).foregroundStyle(Theme.accent)
                    .frame(width: 30).accessibilityHidden(true)
            }
            VStack(alignment: .leading, spacing: 3) {
                if !named {
                    Text(name ?? L("当前配置")).font(.system(size: 18, weight: .semibold))
                        .lineLimit(1).truncationMode(.middle).help(name ?? L("本机配置"))
                }
                HStack(spacing: 6) {
                    // The one fades into the other when it is put to use.
                    ZStack(alignment: .leading) {
                        if inUse {
                            HStack(spacing: 6) {
                                if model.store.status.isOpen && !model.refreshFailed { Dot(color: Theme.ok) }
                                if model.generation != nil { Text(L("使用中")) }
                            }.transition(.opacity)
                        } else {
                            Text(TextTable.text(.message, "profile_unused")).transition(.opacity)
                        }
                    }
                    if let followed, !offline { Text("·  \(followed)") }
                }
                .font(.system(size: named ? 13 : 12)).foregroundStyle(named ? Theme.t2 : Theme.t3).lineLimit(1).truncationMode(.middle)
            }
            .accessibilityElement(children: .combine)
            Spacer(minLength: 0)
            if let name, asks {
                let using = model.switching == name, used = model.switched == name
                UseButton(using: using, used: used) { model.switchProfile(name) }
                    .buttonStyle(.borderedProminent)
                    .disabled(!using && !used && (model.works || model.refreshFailed || offline))
                    .transition(.opacity)
            }
            if model.kept == nil {
                WorkspaceSegments(title: L("显示"), options: [.overview, .text], selection: $tab) { item, _ in
                    Text(item == .text ? L("原文") : L("概览")).frame(width: 54, height: 28)
                }
            }
            HStack(spacing: 2) {
                // It tells of the one in use only, and keeps its place: nothing beside it moves.
                Button { locating.toggle() } label: { symbol("info.circle") }
                    .buttonStyle(OverviewButtonStyle(presented: locating, horizontalInset: 0))
                    .help(L("配置文件与控制连接")).accessibilityLabel(L("配置文件与控制连接"))
                    .popover(isPresented: $locating, arrowEdge: .bottom) {
                        ProfileLocation(model: model, settings: settings).frame(width: 404).padding(18)
                    }
                    .disabled(!inUse)
                Menu {
                    Button(L("导入…"), action: beginImport)
                    Button(TextTable.text(.message, "guide_follow") + "…") { model.store.window?.join(follows: true) }
                    Button(L("空白配置…")) { naming = .blank }
                } label: { symbol("plus") }
                .menuStyle(.button).buttonStyle(OverviewButtonStyle(horizontalInset: 0)).menuIndicator(.hidden)
                .disabled(model.profiles.isEmpty || model.works || offline)
                .help(model.profiles.isEmpty ? L("更新后可以保存多份配置") : L("新建配置"))
                .accessibilityLabel(L("新建配置"))
                if let name, let profile = model.profiles.first(where: { $0.name == name }) {
                    Menu {
                        Button(L("分享…"), action: share).disabled(model.given == nil)
                        Button(L("复制…")) { naming = .copy(name) }
                        Button(L("改名…")) { naming = .rename(name) }
                        if profile.follows != nil { Button(L("停止跟随…")) { stopping = name }.disabled(model.store.followBusy) }
                        Divider()
                        Button(role: .destructive) { deleting = name } label: {
                            Text(L("删除…"))
                            if inUse { Text(L("正在使用")) }
                        }.disabled(inUse)
                    } label: { symbol("ellipsis.circle") }
                    .menuStyle(.button).buttonStyle(OverviewButtonStyle(horizontalInset: 0)).menuIndicator(.hidden)
                    .disabled(model.works || offline)
                    .help(L("配置操作")).accessibilityLabel(L("配置操作"))
                }
            }
            .workspaceControlBar()
        }
        .padding(.horizontal, 24).padding(.vertical, model.profiles.count > 1 ? 13 : 17)
        .animation(.smooth(duration: 0.24), value: Use(name: name, inUse: inUse, asks: asks))
    }

    private func symbol(_ name: String) -> some View {
        Image(systemName: name).font(.system(size: 15, weight: .medium))
            .foregroundStyle(Theme.t2).frame(width: 29, height: 28).contentShape(Rectangle())
    }

}

/// Every configuration there is, once there is more than one: which is in use, and whether
/// it follows a subscription or a device or is the user's own.
private struct ProfileStrip: View {
    let model: ConfigModel
    let chosen: String?

    var body: some View {
        ScrollViewReader { reader in
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    ForEach(model.profiles, id: \.name) { tile($0).id($0.name) }
                }
                .padding(.horizontal, 20).padding(.vertical, 2)
            }
            .onChange(of: chosen, initial: true) { _, name in if let name { reader.scrollTo(name) } }
        }
        .disabled(model.saving || !model.store.status.isOpen && model.kept == nil)
    }

    private func tile(_ profile: ProfileInfo) -> some View {
        let on = profile.name == chosen
        let shape = RoundedRectangle(cornerRadius: 11, style: .continuous)
        return Button { model.view(profile.name) } label: {
            HStack(spacing: 10) {
                GlyphView(ProfileWords.object(profile)).font(.system(size: 15, weight: .medium))
                    .foregroundStyle(on ? Theme.accent : Theme.t3).frame(width: 20)
                VStack(alignment: .leading, spacing: 2) {
                    Text(profile.name).font(.system(size: 13, weight: on ? .semibold : .medium)).foregroundStyle(Theme.t1)
                        .lineLimit(1).truncationMode(.middle)
                    Text(ProfileWords.detail(profile, closed: model.kept?.closed.contains(profile.name) == true, follow: model.store.follow) { DeviceLinks.source($0, as: profile.name) }).font(.system(size: 11.5)).foregroundStyle(Theme.t3).lineLimit(1)
                }
                Spacer(minLength: 6)
                if profile.current {
                    Image(systemName: "checkmark.circle.fill").foregroundStyle(Theme.ok).help(L("使用中")).accessibilityLabel(L("使用中"))
                        .transition(.opacity)
                }
            }
            .padding(.horizontal, 12).frame(width: 208, height: 50)
            .background(on ? Theme.raised : Theme.raised.opacity(0.35), in: shape)
            .overlay(shape.strokeBorder(on ? Theme.accent.opacity(0.55) : Theme.line, lineWidth: on ? 1.2 : 0.5))
            .animation(.smooth(duration: 0.24), value: profile.current)
            .contentShape(shape)
        }
        .buttonStyle(.plain).help(profile.name)
        .accessibilityAddTraits(on ? .isSelected : [])
    }
}

/// Where the configuration in use is: its file, and the control socket the app reaches the
/// kernel by.
private struct ProfileLocation: View {
    let model: ConfigModel
    let settings: AppSettings?
    @State private var socket = ""

    var body: some View {
        let store = model.store
        Group {
            Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: 14, verticalSpacing: 10) {
                GridRow {
                    Text(L("配置文件")).foregroundStyle(Theme.t3)
                    HStack(spacing: 8) {
                        Text(model.path ?? "—").textSelection(.enabled).lineLimit(1).truncationMode(.middle).help(model.path ?? "—")
                        if model.path != nil {
                            Button { model.revealInFinder() } label: { Image(systemName: "folder") }
                                .buttonStyle(.borderless)
                                .help(L("在访达中显示"))
                        }
                    }
                }
                if let settings {
                    GridRow {
                        Text(L("控制 socket")).foregroundStyle(Theme.t3)
                        VStack(alignment: .leading, spacing: 6) {
                            HStack(spacing: 8) {
                                TextField(L("控制 socket"), text: $socket, prompt: Text(L("自动")))
                                    .labelsHidden()
                                    .textFieldStyle(.roundedBorder)
                                    .frame(maxWidth: 360)
                                    .onSubmit { apply(settings) }
                                    .help(settings.socketPath.isEmpty ? AppSettings.socketCandidates().joined(separator: "\n") : settings.socketPath)
                                if socket != settings.socketPath { Button(L("应用设置")) { apply(settings) } }
                            }
                            HStack(spacing: 6) {
                                Dot(color: StatusText.color(store.status))
                                Text(StatusText.line(store)).lineLimit(1).truncationMode(.middle).foregroundStyle(Theme.t3)
                            }
                        }
                    }
                }
            }
            .font(.system(size: 12.5))
        }
        .onAppear { socket = settings?.socketPath ?? "" }
    }

    private func apply(_ settings: AppSettings) {
        let trimmed = socket.trimmingCharacters(in: .whitespaces)
        socket = trimmed
        guard trimmed != settings.socketPath else { return }
        settings.socketPath = trimmed
        model.store.reconnect()
    }
}

/// The text of the chosen configuration with its status line.
public struct EditorPane: View {
    @Bindable var model: ConfigModel
    public init(model: ConfigModel) { self.model = model }
    @State private var jump: Int?

    @State private var findRequest = 0
    @State private var line = ""
    @State private var locating = false
    @FocusState private var lineFocused: Bool

    public var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 12) {
                Label("JSONC", systemImage: "curlybraces").fontWeight(.medium)
                if model.readOnly || model.followedText != nil {
                    Label(L("只读"), systemImage: "lock")
                } else if model.dirty {
                    Label(L("未保存"), systemImage: "circle.fill").foregroundStyle(Theme.temporary)
                }
                if model.draft.utf8.count > 512 * 1024 { Text(L("大文件 · 纯文本")) }
                Spacer()
                Button { locating = true; line = "" } label: {
                    Label(L("跳到行…"), systemImage: "number")
                }
                .keyboardShortcut("l", modifiers: .command)
                .popover(isPresented: $locating) {
                    HStack {
                        TextField(L("行号"), text: $line).focused($lineFocused).frame(width: 92)
                            .onSubmit { go() }
                        Button(L("前往"), action: go).disabled((Int(line) ?? 0) < 1)
                    }.padding(14).onAppear { lineFocused = true }
                }
                Button { findRequest += 1 } label: {
                    Label(L("查找"), systemImage: "magnifyingglass")
                }.keyboardShortcut("f", modifiers: .command)
            }
            .buttonStyle(.borderless).font(.callout).foregroundStyle(Theme.t2)
            .padding(.horizontal, 16).padding(.vertical, 9)
            Divider()
            if let whole = model.followedText {
                CodeEditor(text: .constant(whole), editable: false, findRequest: findRequest, jump: $jump)
            } else {
                CodeEditor(text: $model.draft, editable: !model.readOnly, findRequest: findRequest, jump: $jump)
                EditorStatus(model: model, jump: $jump)
            }
        }
        .background(Color(nsColor: .textBackgroundColor))
    }

    private func go() {
        guard let number = Int(line), number > 0 else { return }
        locating = false
        jump = number
    }
}

/// Names a new configuration, or renames.
struct ProfileNameSheet: View {
    let model: ConfigModel
    let naming: ProfileNaming
    let close: () -> Void
    @State private var name = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(title).font(.headline)
            Form {
                TextField(L("名字"), text: $name, prompt: Text(L("比如 日常、机场A")))
            }
            .formStyle(.columns)
            HStack {
                Text(L("名字不能含 / \\ :，不能以点开头")).font(.system(size: 11)).foregroundStyle(.secondary)
                Spacer()
                Button(L("取消"), action: close).keyboardShortcut(.cancelAction)
                Button(L("好"), action: done).keyboardShortcut(.defaultAction).disabled(!valid)
            }
        }
        .padding(20)
        .frame(width: 420)
        .onAppear {
            switch naming {
            case .rename(let old): name = old
            case .copy(let from): name = ImportPlan.profileName(from + L(" 副本"), taken: Set(model.profiles.map(\.name)))
            default: break
            }
        }
    }

    private var title: String {
        switch naming {
        case .blank: L("新建空白配置")
        case .copy(let from): L("复制「%@」", from)
        case .rename(let old): L("给「%@」改名", old)
        }
    }

    private var trimmed: String { name.trimmingCharacters(in: .whitespaces) }
    private var valid: Bool {
        !trimmed.isEmpty && trimmed != "默认" && !trimmed.hasPrefix(".") && trimmed.utf8.count <= 100
            && !trimmed.contains(where: { "/\\:".contains($0) }) && trimmed.rangeOfCharacter(from: .controlCharacters) == nil
    }

    private func done() {
        switch naming {
        case .blank: model.createBlankProfile(trimmed)
        case .copy(let from): model.createProfile(trimmed, from: from)
        case .rename(let old): model.renameProfile(old, to: trimmed)
        }
        close()
    }
}
