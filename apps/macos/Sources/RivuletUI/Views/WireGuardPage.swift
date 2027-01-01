import AppKit
import RivuletControl
import RivuletViews
import SwiftUI
import UniformTypeIdentifiers

struct WireGuardPage: View {
    @Bindable var model: WireGuardModel
    let stats: Stats?

    var body: some View {
        VStack(spacing: 16) {
            if let wg = model.view(stats: stats) {
                heading(wg)
                peers(wg)
            } else if model.store.configurationRead {
                ContentUnavailableView(L("没有 WireGuard 端点"), object: .wireguard)
            }
        }
        .padding(18)
        .sheet(isPresented: $model.editing) {
            if let name = model.component?.name { EndpointSheet(store: model.store, endpoint: name) }
        }
        .task(id: model.store.status.isOpen) {
            guard model.store.status.isOpen else { return }
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(3))
                if Task.isCancelled { break }
                await model.refresh()
            }
        }
    }

    @ViewBuilder private func heading(_ wg: WireGuardView) -> some View {
        if !wg.works {
            WireGuardCard(model: model, wg: wg, gear: false)
                .fixedSize(horizontal: false, vertical: true)
        } else {
            let color = wg.error != nil ? Theme.danger : wg.state == "running" ? Theme.ok : Theme.t4
            EndpointHeading(glyph: AppObject.wireguard.glyph, color: color,
                            name: wg.stateText, edit: { model.editing = true }) {
                HStack(spacing: 12) {
                    if let address = wg.addresses.first { CopyText(text: address) }
                    if let port = wg.boundPort ?? wg.listenPort {
                        Text(L("端口 %@", String(port))).help(wg.listenPort == nil ? L("自动选的，每次启动不同") : "")
                    } else {
                        Text(L("端口 自动"))
                    }
                }
            } actions: {
                VStack(alignment: .trailing, spacing: 5) {
                    PeerTraffic(received: wg.downloaded, sent: wg.uploaded)
                        .help(L("经过这个端点的流量"))
                    if let active = wg.activeFlows {
                        Text(RivuletLanguage.current.count(.connections, active)).font(.caption.monospacedDigit()).foregroundStyle(.secondary)
                    }
                }
            }
            if let error = wg.error {
                Text(error).font(.callout).foregroundStyle(Theme.danger).lineLimit(2).textSelection(.enabled)
            }
        }
    }

    private func peers(_ wg: WireGuardView) -> some View {
        let directory = wg.directory(search: model.search, scope: model.scope)
        let chosen = directory.rows.first { $0.id == model.selection }
        return EndpointDirectory(
            search: $model.search, scope: $model.scope,
            scopes: [.all, .online, .offline], counts: directory.counts,
            prompt: L("搜索端点、公钥或地址"), inspecting: chosen != nil
        ) {
            EmptyView()
        } rows: { room in
            List(selection: $model.selection) {
                ForEach(directory.rows) { peer in
                    WireGuardRow(peer: peer, room: room).tag(peer.id)
                }
            }
            .listStyle(.inset).scrollContentBackground(.hidden).alternatingRowBackgrounds(.disabled)
            .contextMenu(forSelectionType: String.self) { ids in
                let picked = directory.rows.filter { ids.contains($0.id) }
                Button(L("拷贝公钥")) { copy(picked.map(\.publicKey)) }
                Button(L("拷贝端点")) { copy(picked.compactMap(\.endpoint)) }
                    .disabled(picked.allSatisfy { $0.endpoint == nil })
            }
            .overlay {
                if directory.rows.isEmpty {
                    PeerEmptyState(empty: wg.peers.isEmpty, kind: L("对端")) {
                        model.scope = .all
                        model.search = ""
                    }
                }
            }
        } inspector: {
            if let chosen { WireGuardPeerDetail(model: model, peer: chosen).id(chosen.id) }
        }
        .onChange(of: chosen?.id) { _, id in
            if id == nil { model.selection = nil }
        }
    }
}

private struct WireGuardRow: View {
    let peer: WireGuardView.Peer
    let room: CGFloat

    var body: some View {
        let endpoint = peer.endpoint ?? L("等对端连过来")
        let allowed = peer.allowedIPs.joined(separator: ", ")
        HStack(spacing: room < 480 ? 9 : 14) {
            Image(systemName: "server.rack").font(.system(size: 16)).foregroundStyle(.secondary)
                .frame(width: 24)
            VStack(alignment: .leading, spacing: 3) {
                Text(peer.endpoint ?? WireGuardKey.short(peer.publicKey))
                    .font(.system(size: 13, weight: .medium)).help(endpoint)
                HStack(spacing: 8) {
                    if peer.endpoint != nil && room >= 480 {
                        Text(WireGuardKey.short(peer.publicKey)).monospaced().help(peer.publicKey)
                    }
                    Text(allowed).help(allowed)
                }
                .font(.system(size: 11.5).monospacedDigit()).foregroundStyle(.secondary)
            }
            .truncationMode(.middle)
            .frame(maxWidth: .infinity, alignment: .leading)
            if room >= 610 { PeerTraffic(received: peer.received, sent: peer.sent) }
            VStack(alignment: .trailing, spacing: 3) {
                HStack(spacing: 6) {
                    if let online = peer.online {
                        Dot(color: online ? Theme.ok : Theme.t4)
                        Text(online ? L("在线") : L("离线"))
                    } else {
                        Text(L("状态未知")).foregroundStyle(.secondary)
                    }
                }
                .help(L("180 秒内握过手的对端显示为在线"))
                if let ms = peer.lastHandshakeMs {
                    Text(Format.ago(ms, now: Date()) + TextTable.text(.word, "probe_stage.handshake"))
                        .foregroundStyle(.secondary).font(.system(size: 11.5))
                }
            }
            .font(.system(size: 12.5).monospacedDigit())
            .frame(maxWidth: room < 400 ? 85 : 126, alignment: .trailing)
        }
        .lineLimit(1).frame(height: 38)
    }
}

// MARK: - Form

/// An endpoint's form in a sheet: every parameter, saved where each is kept. For a new
/// WireGuard endpoint, a wg-quick file can fill it.
public struct EndpointSheet: View {
    @State private var editor: EndpointEditor
    @State private var confirmingRemoval = false
    @State private var discarding = false
    @State private var replacing = false
    let settings: AppSettings?
    var done: (String) -> Void = { _ in }
    @Environment(\.dismiss) private var dismiss

    public init(store: KernelStore, endpoint: String, settings: AppSettings? = nil) {
        _editor = State(initialValue: EndpointEditor(store: store, endpoint: endpoint))
        self.settings = settings
    }

    public init(editor: EndpointEditor, done: @escaping (String) -> Void = { _ in }) {
        _editor = State(initialValue: editor)
        settings = nil
        self.done = done
    }

    public var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 12) {
                GlyphView(editor.draft.type == EndpointKind.tailscale ? .tailscale : .wireguard)
                    .font(.system(size: 25)).foregroundStyle(Theme.accentText).frame(width: 32)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 3) {
                    Text(title).font(.system(size: 17, weight: .semibold))
                        .lineLimit(1).truncationMode(.middle).help(title)
                    if !editor.isNew {
                        Text(editor.store.catalog.label(editor.draft.type)).font(.subheadline).foregroundStyle(.secondary)
                    }
                }
                Spacer()
                if editor.isNew && EndpointKind.importsConf(editor.draft.type) {
                    Menu(L("导入")) {
                        Button(L("文件…")) {
                            if editor.hasInput { replacing = true } else { importConf() }
                        }
                        Button(L("剪贴板")) { editor.load(text: NSPasteboard.general.string(forType: .string) ?? "") }
                    }
                    .fixedSize().disabled(editor.busy)
                }
            }
            .padding(.horizontal, 22).padding(.vertical, 16)
            Divider()
            Form {
                EndpointFields(editor: editor) {
                    if EndpointKind.receivesFiles(editor.draft.type), let settings, !editor.isNew {
                        TaildropSection(settings: settings, store: editor.store)
                    }
                }
            }
            .formStyle(.grouped)
            .disabled(editor.busy)
            Divider()
            footer.padding(.horizontal, 20).padding(.vertical, 14)
        }
        .frame(width: 558, height: min(editor.isNew && editor.draft.type == EndpointKind.tailscale ? 520 : 678,
                                       max(380, (NSScreen.main?.visibleFrame.height ?? 832) - 142)))
        .interactiveDismissDisabled(editor.busy || editor.hasInput)
        .confirmationDialog(L("放弃未保存的端点设置？"), isPresented: $discarding) {
            Button(L("放弃更改"), role: .destructive) { dismiss() }
            Button(L("继续编辑"), role: .cancel) {}
        }
        .confirmationDialog(L("用配置文件替换当前输入？"), isPresented: $replacing) {
            Button(L("选择文件…")) { importConf() }
            Button(L("取消"), role: .cancel) {}
        }
        .sheet(isPresented: $confirmingRemoval) {
            if let removal = editor.removal { EndpointRemovalSheet(removal: removal) }
        }
    }

    private var title: String {
        editor.isNew ? L("添加 %@", editor.store.catalog.label(editor.draft.type)) : L("%@ 设置", editor.draft.name)
    }

    private var footer: some View {
        HStack(spacing: 10) {
            if editor.removal != nil {
                Button(L("删除端点…"), role: .destructive) { confirmingRemoval = true }
                    .buttonStyle(.plain).foregroundStyle(Theme.danger)
                    .disabled(editor.busy)
            }
            VStack(alignment: .leading, spacing: 2) {
                if let e = editor.error {
                    Label(e, systemImage: "exclamationmark.triangle").foregroundStyle(Theme.danger).lineLimit(2)
                } else if let p = editor.problem, editor.changed {
                    Text(p).foregroundStyle(.secondary)
                }
                if !editor.ignored.isEmpty {
                    Text(L("未导入 ") + editor.ignored.joined(separator: L("、"))).foregroundStyle(.secondary).lineLimit(1)
                }
            }
            .font(.caption)
            Spacer()
            if editor.busy { ProgressView().controlSize(.small) }
            Button(L("取消")) {
                if editor.hasInput { discarding = true } else { dismiss() }
            }
            .keyboardShortcut(.cancelAction).disabled(editor.busy)
            Button(editor.isNew ? L("添加") : L("保存")) {
                editor.save { name in
                    dismiss()
                    done(name)
                }
            }
            .keyboardShortcut(.defaultAction)
            .disabled(!editor.changed || editor.problem != nil || editor.busy)
        }
    }

    private func importConf() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [UTType(filenameExtension: "conf") ?? .data, .plainText]
        panel.prompt = L("导入")
        guard panel.runModal() == .OK, let url = panel.url else { return }
        do {
            editor.load(text: try String(contentsOf: url, encoding: .utf8), file: url.lastPathComponent)
        } catch {
            editor.error = L("%@ 读不出来", url.lastPathComponent)
        }
    }
}

/// Files other devices send: saved by the app as they come, and where.
struct TaildropSection: View {
    @Bindable var settings: AppSettings
    let store: KernelStore

    var body: some View {
        Section(L("收到的文件")) {
            Toggle(L("自动保存"), isOn: $settings.taildropSave)
                .onChange(of: settings.taildropSave) { _, _ in store.taildropFolderChanged() }
                .help(L("App 没在运行或不自动保存时，文件先留着：下次打开时再存，或者用 rivulet tailscale file get <目录> 取。"))
            if settings.taildropSave {
                LabeledContent(L("保存到")) {
                    HStack {
                        Text(folderName).lineLimit(1).truncationMode(.middle)
                        Button(L("选择…"), action: chooseFolder)
                    }
                }
            }
        }
        .animation(.easeOut(duration: 0.2), value: settings.taildropSave)
    }

    private var folderName: String {
        let url = settings.taildropFolder.isEmpty ? Taildrop.downloads : URL(fileURLWithPath: settings.taildropFolder)
        return FileManager.default.displayName(atPath: url.path)
    }

    private func chooseFolder() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.canCreateDirectories = true
        panel.prompt = L("选择")
        panel.directoryURL = settings.taildropFolder.isEmpty ? Taildrop.downloads : URL(fileURLWithPath: settings.taildropFolder)
        guard panel.runModal() == .OK, let url = panel.url else { return }
        settings.taildropFolder = url == Taildrop.downloads ? "" : url.path
        store.taildropFolderChanged()
    }
}
