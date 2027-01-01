import RivuletControl
import SwiftUI

/// The devices paired with this Mac: how each stands, what it follows here or this Mac there,
/// and which way one can look at the other.
struct PairedDevices: View {
    let store: KernelStore
    @State private var devices: DevicesModel
    @State private var pairing: PairingModel?
    @State private var renaming: LinkedDevice?
    @State private var removing: LinkedDevice?
    @State private var draft = ""

    init(store: KernelStore, pairing: PairingModel? = nil) {
        self.store = store
        _devices = State(initialValue: DevicesModel(calls: LinkCalls(computer: store)))
        _pairing = State(initialValue: pairing)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Text(L("设备")).font(.headline)
                Spacer()
                if devices.busy { ProgressView().controlSize(.mini) }
                Menu {
                    Button(TextTable.text(.message, "link_show_code"), systemImage: "qrcode") { pairing = PairingModel(store: store) }
                    Button(TextTable.text(.message, "link_enter_code"), systemImage: "keyboard") { store.window?.join(follows: false) }
                } label: {
                    Text(TextTable.text(.message, "link_add")).font(.system(size: 13)).foregroundStyle(Theme.accentText)
                }
                .menuStyle(.button).menuIndicator(.hidden).buttonStyle(OverviewButtonStyle()).fixedSize()
            }
            .frame(height: 36)
            if let problem = devices.refusal ?? devices.error ?? store.links?.listener?.problem.map({ Obstacle($0.text) }) {
                ProblemLine(problem).font(.callout).padding(.bottom, 8)
            }
            if let links = store.links {
                TimelineView(.everyMinute) { time in
                    VStack(spacing: 0) {
                        ForEach(LinkPeer.all(in: links)) { peer in
                            Divider()
                            row(peer, in: links, now: max(time.date, Date()))
                        }
                    }
                }
            }
        }
        .task { if store.status.isOpen { await devices.load() } }
        .disabled(devices.busy || !store.status.isOpen)
        .padding(.horizontal, 16).padding(.vertical, 9)
        // A sheet's content is not told that it goes away, so closing it is what takes the code back.
        .sheet(item: Binding(get: { pairing }, set: { if $0 == nil { pairing?.close() }; pairing = $0 })) { PairingSheet(model: $0) }
        .alert(L("改名"), isPresented: Binding(get: { renaming != nil }, set: { if !$0 { renaming = nil } }), presenting: renaming) { device in
            TextField(device.name, text: $draft)
            Button(L("好")) { devices.rename(device.id, draft) }
            Button(L("取消"), role: .cancel) {}
        }
        .confirmationDialog(
            TextTable.text(.message, "link_remove", ["device": removing?.name ?? ""]),
            isPresented: Binding(get: { removing != nil }, set: { if !$0 { removing = nil } }), titleVisibility: .visible, presenting: removing
        ) { device in
            Button(L("移除"), role: .destructive) { devices.remove(device.id) }
            Button(L("取消"), role: .cancel) {}
        } message: { _ in
            Text(TextTable.text(.message, "link_remove/body"))
        }
    }

    private func row(_ peer: LinkPeer, in links: RivuletControl.LinkStatus, now: Date) -> some View {
        let device = peer.device
        // The devices dial this Mac: with its kernel gone, how they stand is not known.
        let known = store.status.isOpen
        let access = known ? DeviceLinks.access(device) : nil
        let open = known ? devices.allowance(device) : nil
        let viewing = known && DeviceLinks.viewing(store.attention).contains(peer.id)
        // Until the other device is asked only the configuration in use is known to follow it.
        let following = store.follow.flatMap { $0.source.device == peer.id ? $0.source.profile : nil }
        let plain = peer.guest?.follows == nil && access == nil && open == nil && following == nil
        return HStack(spacing: 10) {
            Image(systemName: DeviceLinks.symbol(device.platform)).font(.system(size: 15)).foregroundStyle(Theme.t2)
                .frame(width: 20).accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(device.name).font(.system(size: 13)).lineLimit(1).truncationMode(.middle).help(device.name)
                    Spacer(minLength: 4)
                    if known { state(device, viewing: viewing, now: now) }
                }
                if !plain {
                    VStack(alignment: .leading, spacing: 3) {
                        if let following {
                            Label(TextTable.text(.message, "link_follows", ["profile": following]), object: .followedConfig)
                                .lineLimit(1).truncationMode(.middle).help(following)
                        }
                        if let name = peer.guest?.follows {
                            Label(name, object: .config).lineLimit(1).truncationMode(.middle).help(name)
                        }
                        if open != nil || access != nil {
                            HStack(spacing: 12) {
                                if let open {
                                    Label(open, systemImage: "lock.open").foregroundStyle(Theme.temporary)
                                }
                                if let access { Label(access, object: .looking) }
                            }
                            .fixedSize()
                        }
                    }
                    .labelStyle(Fact()).font(.system(size: 12)).foregroundStyle(Theme.t3)
                }
            }
            if access != nil { CopyCommand(command: command(device, in: links)) }
            Menu {
                if let host = peer.host, host.state != .removed {
                    Button(L("跟随配置…")) { store.window?.follow(from: host) }
                }
                if device.state != .removed {
                    Toggle(DevicesModel.Permission.look.title, isOn: devices.switched(.look, device))
                    if let guest = peer.guest, guest.state != .removed {
                        Toggle(DevicesModel.Permission.follow.title, isOn: devices.switched(.follow, guest))
                    }
                    Divider()
                }
                Button(L("改名…")) {
                    draft = device.name
                    renaming = device
                }
                Divider()
                Button(L("移除…"), role: .destructive) { removing = device }
            } label: {
                Image(systemName: "ellipsis.circle").font(.system(size: 15))
                    .frame(width: 24, height: 24).contentShape(Rectangle())
            }
            .menuStyle(.button).menuIndicator(.hidden).buttonStyle(OverviewButtonStyle(horizontalInset: 0))
            .help(L("管理 %@", device.name)).accessibilityLabel(L("管理 %@", device.name))
        }
        .padding(.vertical, plain ? 0 : 7).frame(minHeight: plain ? 38 : 50)
    }

    private func state(_ device: LinkedDevice, viewing: Bool, now: Date) -> some View {
        HStack(spacing: 6) {
            if viewing {
                Dot(color: Theme.accentText)
                Text(TextTable.text(.message, "link_viewing")).fontWeight(.medium).foregroundStyle(Theme.accentText)
            } else {
                switch DeviceLinks.tone(device.state) {
                case .connected: Dot(color: Theme.ok)
                case .refused: Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(Theme.reject)
                case .idle, .away: EmptyView()
                }
                Text(DeviceLinks.state(device, now: now)).foregroundStyle(Theme.t3)
            }
        }
        .font(.system(size: 12)).fixedSize()
    }

    /// `rivulet`, or the kernel itself while no terminal finds that command.
    private func command(_ device: LinkedDevice, in links: RivuletControl.LinkStatus) -> String {
        if let link = store.service?.command, link.state == .off, link.other == nil {
            return DeviceLinks.command(device, in: links, program: link.places.kernel)
        }
        return DeviceLinks.command(device, in: links)
    }

    /// The icon as near its words as in a sentence.
    private struct Fact: LabelStyle {
        func makeBody(configuration: Configuration) -> some View {
            HStack(spacing: 4) {
                configuration.icon.font(.system(size: 11))
                configuration.title
            }
        }
    }
}

private struct CopyCommand: View {
    let command: String
    @State private var copied = false

    var body: some View {
        Button {
            copy([command])
            copied = true
        } label: {
            Image(systemName: copied ? "checkmark" : "apple.terminal").font(.system(size: 14))
                .foregroundStyle(copied ? Theme.ok : Theme.t2)
                .frame(width: 24, height: 24).contentShape(Rectangle())
        }
        .buttonStyle(OverviewButtonStyle(horizontalInset: 0))
        .help(command).accessibilityLabel(TextTable.text(.message, "link_copy_command"))
        .task(id: copied) {
            guard copied else { return }
            try? await Task.sleep(for: .seconds(1.4))
            if !Task.isCancelled { copied = false }
        }
    }
}
