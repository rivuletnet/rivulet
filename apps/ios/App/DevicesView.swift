import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI

/// The paired devices: how each is reached, which way one may look at the other, and which looks now.
struct DevicesView: View {
    let app: AppModel

    var body: some View {
        let model = app.devices
        let viewing = model.online ? DeviceLinks.viewing(app.store.attention) : []
        TimelineView(.periodic(from: .now, by: 15)) { time in
            List {
                Section {
                    ForEach(model.devices ?? [], id: \.id) { d in
                        NavigationLink(value: MoreStep.device(d.id)) {
                            HStack(spacing: 12) {
                                Image(systemName: DeviceLinks.symbol(d.platform)).font(.title3).foregroundStyle(Theme.t2).frame(width: 30)
                                    .accessibilityHidden(true)
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(d.name).lineLimit(1).truncationMode(.middle)
                                    if viewing.contains(d.id) {
                                        Text(TextTable.text(.message, "link_viewing")).font(.caption.weight(.medium)).foregroundStyle(Theme.accentText)
                                    } else {
                                        Text(DeviceLinks.caption(d, now: time.date)).font(.caption).foregroundStyle(.secondary)
                                    }
                                }
                                Spacer(minLength: 8)
                                VStack(alignment: .trailing, spacing: 3) {
                                    if model.allows(.look, d) {
                                        DeviceMark(DevicesModel.Permission.look.title, "lock.open").foregroundStyle(Theme.temporary)
                                    }
                                    if let access = DeviceLinks.access(d) { DeviceMark(access, AppObject.looking.glyph).foregroundStyle(.secondary) }
                                }
                            }
                        }
                    }
                    if model.devices != nil {
                        Button(phoneText("Pair…"), systemImage: "plus") { app.openPairing(follows: false) }
                    }
                }
                .listRowBackground(WorkspaceRow())
            }
            .listStyle(.insetGrouped)
        }
        .workspacePage()
        .navigationTitle(Page.devices.title)
        .navigationBarTitleDisplayMode(.inline)
        // Read again when the kernel starts or stops, and after pairing.
        .task(id: DevicesKey(online: model.online, pairing: app.joining != nil)) { await model.load() }
    }
}

/// Which way one device may look at the other.
private struct DeviceMark: View {
    let text: String
    let glyph: Glyph

    init(_ text: String, _ glyph: Glyph) {
        self.text = text
        self.glyph = glyph
    }

    var body: some View {
        HStack(spacing: 4) {
            GlyphView(glyph).imageScale(.small).accessibilityHidden(true)
            Text(text)
        }
        .font(.subheadline).fixedSize()
    }
}

struct DevicesKey: Hashable {
    let online: Bool
    let pairing: Bool
}

/// A paired device: how it is reached, what it is called, whether it may look at this one, its configurations to follow; 移除.
struct DeviceView: View {
    let app: AppModel
    let id: String
    /// Kept while the page closes after removing it.
    @State private var last: LinkedDevice?
    @State private var renaming = false
    @State private var name = ""
    @State private var removing = false

    var body: some View {
        let model = app.devices
        let device = model.device(id) ?? last
        TimelineView(.periodic(from: .now, by: 15)) { time in
            List {
                if let device {
                    Group { sections(device, now: time.date) }.listRowBackground(WorkspaceRow())
                }
            }
            .listStyle(.insetGrouped)
            // What the other device allows meanwhile.
            .refreshable {
                await model.load()
                if let device, Self.answers(device) { await model.loadProfiles(of: id) }
            }
        }
        .workspacePage()
        .navigationTitle(device?.name ?? "")
        .navigationBarTitleDisplayMode(.inline)
        .task(id: model.online) { await model.load() }
        // Here, on what stays: on the rows it would begin again whenever they change.
        .task(id: device.map { "\($0.role.rawValue) \($0.state.rawValue) \(model.online)" }) {
            if let device, Self.answers(device) { await model.loadProfiles(of: id) }
        }
        .onChange(of: model.device(id), initial: true) { _, d in
            if let d { last = d } else if model.devices != nil { app.window.shownDevice = nil }
        }
        .alert(phoneText("Rename “\(device?.name ?? "")”"), isPresented: $renaming) {
            TextField(phoneText("Name"), text: $name)
            Button(phoneText("Cancel"), role: .cancel) {}
            Button(phoneText("OK")) { model.rename(id, name) }
        }
        .confirmationDialog(TextTable.text(.message, "link_remove", ["device": device?.name ?? ""]), isPresented: $removing, titleVisibility: .visible) {
            Button(phoneText("Remove"), role: .destructive) { model.remove(id) }
            Button(phoneText("Cancel"), role: .cancel) {}
        } message: {
            Text(TextTable.text(.message, "link_remove/body"))
        }
    }

    /// Whether there may be anything to ask it: a computer that has not removed this phone.
    private static func answers(_ d: LinkedDevice) -> Bool { d.role == .host && d.state != .removed }

    @ViewBuilder
    private func sections(_ d: LinkedDevice, now: Date) -> some View {
        let model = app.devices
        Section {
            Button {
                name = d.name
                renaming = true
            } label: {
                LabeledContent(phoneText("Name")) {
                    HStack(spacing: 6) {
                        Text(d.name).lineLimit(1).truncationMode(.middle)
                        Image(systemName: "chevron.right").font(.footnote.weight(.semibold)).foregroundStyle(.tertiary)
                    }
                }
                .contentShape(Rectangle())
            }
            .tint(.primary).disabled(model.busy)
            LabeledContent(phoneText("Status"), value: DeviceLinks.state(d, now: now))
            if let problem = DeviceLinks.problem(d) { ProblemLine(problem) }
            LabeledContent(phoneText("Paired on"), value: Format.date(d.pairedAtMs))
        }
        if Self.answers(d) {
            access(d, now: now)
            // Away, it has no list: why is said above.
            if model.profiles(of: d.id) != nil || DeviceLinks.problem(d) == nil { Section(phoneText("Follow a configuration")) { profiles(d) } }
        }
        Section {
            Button(phoneText("Remove device…"), role: .destructive) { removing = true }.disabled(model.busy)
            if let error = model.error { ProblemLine(error) }
        }
    }

    /// 允许接入, and when it was last looked at.
    private func access(_ d: LinkedDevice, now: Date) -> some View {
        let model = app.devices
        let viewing = model.online && DeviceLinks.viewing(app.store.attention).contains(d.id)
        return Section {
            Toggle(DevicesModel.Permission.look.title, isOn: model.switched(.look, d))
            if let refusal = model.refusal(.look, d.id) { ProblemLine(refusal) }
            if model.allows(.look, d) {
                LabeledContent(phoneText("Last viewed")) {
                    if viewing {
                        Text(TextTable.text(.message, "link_viewing")).foregroundStyle(.primary)
                    } else {
                        Text(d.access?.viewedAtMs.map { Format.ago($0, now: now) } ?? "—")
                    }
                }
            }
        }
    }

    @ViewBuilder
    private func profiles(_ d: LinkedDevice) -> some View {
        let model = app.devices
        if let list = model.profiles(of: d.id) {
            if list.isEmpty { Text(phoneText("No configurations")).foregroundStyle(.secondary) }
            ForEach(list, id: \.name) { p in
                LinkProfileRow(profile: p, busy: model.busy, fetching: model.following == p.name) {
                    model.follow(d, p) { app.followed($0) }
                }
            }
        } else if let error = model.profilesError {
            ProblemLine(error)
        } else {
            ProgressView().frame(maxWidth: .infinity)
        }
    }
}
