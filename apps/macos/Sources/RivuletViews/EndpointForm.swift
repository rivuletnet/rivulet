import RivuletControl
import RivuletKit
import SwiftUI

/// An endpoint's whole set of parameters as form sections: those used most first, the
/// peers one section each (WireGuard), `extra` (the app's own settings for it), then the
/// rest under 更多. Which are the configuration's and which this device's is the
/// editor's business, not the form's.
public struct EndpointFields<Extra: View>: View {
    @Bindable var editor: EndpointEditor
    let extra: Extra
    @State private var moreOpen = false

    public init(editor: EndpointEditor, @ViewBuilder extra: () -> Extra) {
        self.editor = editor
        self.extra = extra()
    }

    private var store: KernelStore { editor.store }
    private var type: String { editor.draft.type }

    public var body: some View {
        let catalog = store.catalog
        // Of a followed configuration's endpoint, only what is this device's is set here.
        let own = editor.theirs ? DeviceShape.identityFields(type, catalog: catalog) : nil
        let layout = EndpointDraft.layout(type, ownServer: editor.ownServer, catalog: catalog)
        let referable = store.summary.components.map(\.name).filter { $0 != editor.draft.name }
        if editor.isNew {
            Section {
                FieldRow(label: Text(L("名字"))) {
                    TextField(text: $editor.draft.name, prompt: Text(ComponentNames.base(endpoint: type))) { Text(L("名字")) }
                        .autocorrectionDisabled()
                }
            }
        }
        Section {
            ForEach(fields(layout.primary, own, catalog)) { f in
                SchemaFieldRow(
                    catalog: catalog, field: f, value: value(f.name), referable: referable,
                    placeholder: editor.ownServer && f.name == "control_url" ? EndpointKind.ownServerExample : DeviceShape.placeholder(f.name))
                if f.name == "private_key" { publicKey }
            }
        }
        if EndpointDraft.hasPeers(type) { peers(catalog) }
        // The other device's rules do not name it: this is how traffic gets to it. A tailnet's
        // own addresses find Tailscale without that.
        if !editor.memberOf.isEmpty, type != EndpointKind.tailscale {
            Section(L("在这些组里")) { memberships }
        }
        extra
        let more = fields(layout.more, own, catalog)
        if !more.isEmpty {
            Section {
                InspectorMore(L("更多"), open: $moreOpen) {
                    ForEach(more) { f in
                        SchemaFieldRow(
                            catalog: catalog, field: f, value: value(f.name), referable: referable,
                            placeholder: DeviceShape.placeholder(f.name))
                    }
                    if !editor.memberOf.isEmpty, type == EndpointKind.tailscale {
                        RowDisclosure(L("在这些组里")) { memberships }
                    }
                }
            }
        }
    }

    private var memberships: some View {
        ForEach(groups, id: \.self) { g in
            Toggle(g, isOn: Binding(get: { editor.memberOf[g] ?? false }, set: { editor.memberOf[g] = $0 }))
        }
    }

    /// The configuration's in its order, then any the followed device has no more.
    private var groups: [String] {
        let known = store.summary.groups.filter { editor.memberOf[$0] != nil }
        return known + editor.memberOf.keys.filter { !known.contains($0) }.sorted()
    }

    private func fields(_ names: [String], _ own: [String]?, _ catalog: Catalog) -> [Catalog.Field] {
        names.filter { own?.contains($0) ?? true }.compactMap { EndpointDraft.field($0, type: type, catalog: catalog) }
    }

    private func value(_ name: String) -> Binding<JSONValue?> {
        Binding(get: { editor.draft[name] }, set: { editor.draft[name] = $0 })
    }

    /// The public key of the private key: what the other side needs.
    @ViewBuilder private var publicKey: some View {
        let key = editor.draft.device["private_key"]?.stringValue.flatMap(WireGuardKey.publicKey)
        LabeledContent(L("本机公钥")) {
            HStack(spacing: 6) {
                Text(key ?? "—").monospaced().textSelection(.enabled).lineLimit(1).truncationMode(.middle)
                    .foregroundStyle(key == nil ? .tertiary : .secondary)
                    .frame(maxWidth: 260, alignment: .trailing)
                Button(L("新密钥")) { editor.draft.device["private_key"] = .string(WireGuardKey.generate()) }
                    .controlSize(.small)
                    .help(L("换一对新的密钥；对端要换上新的公钥"))
            }
        }
    }

    // MARK: Peers

    @ViewBuilder private func peers(_ catalog: Catalog) -> some View {
        let spec = EndpointDraft.field("peers", type: type, catalog: catalog)
        let order = ["public_key", "address", "port", "allowed_ips", "persistent_keepalive_interval", "reserved"]
        let rank = { (n: String) in order.firstIndex(of: n) ?? order.count }
        let peerFields = catalog.fields(of: spec?.schema["items"] ?? .null).sorted { rank($0.name) < rank($1.name) }
        let psk = catalog.fields(of: catalog.deviceEndpointFields()["peers"]?.schema["additionalProperties"] ?? .null)
            .first { $0.name == "pre_shared_key" }
        ForEach(Array(editor.draft.peers.enumerated()), id: \.element.id) { i, peer in
            Section {
                if editor.theirs {
                    // Which peer the key is for.
                    Text(peer.value["public_key"]?.stringValue ?? "—").font(.footnote.monospaced()).foregroundStyle(.secondary)
                        .lineLimit(1).truncationMode(.middle)
                } else {
                    ForEach(peerFields) { f in
                        SchemaFieldRow(catalog: catalog, field: f, value: peerValue(peer.id, f.name))
                    }
                }
                if let psk {
                    SchemaFieldRow(catalog: catalog, field: psk, value: pskValue(peer.id))
                }
            } header: {
                HStack {
                    Text(editor.draft.peers.count > 1 ? L("对端 %@", i + 1) : L("对端"))
                    Spacer()
                    if editor.draft.peers.count > 1 && !editor.theirs {
                        Button(L("删除")) { editor.draft.peers.removeAll { $0.id == peer.id } }
                            .buttonStyle(.borderless).controlSize(.small)
                    }
                }
            }
        }
        if !editor.theirs {
            Section {
                Button {
                    editor.draft.addPeer()
                } label: {
                    Label(L("添加对端"), systemImage: "plus")
                }
                .buttonStyle(.borderless)
            }
        }
    }

    private func peerValue(_ id: Int, _ name: String) -> Binding<JSONValue?> {
        Binding(
            get: { editor.draft.peers.first { $0.id == id }?.value[name] },
            set: { v in
                guard let i = editor.draft.peers.firstIndex(where: { $0.id == id }) else { return }
                editor.draft.peers[i].value[name] = v == .null ? nil : v
            })
    }

    private func pskValue(_ id: Int) -> Binding<JSONValue?> {
        Binding(
            get: { editor.draft.peers.first { $0.id == id }?.preSharedKey },
            set: { v in
                guard let i = editor.draft.peers.firstIndex(where: { $0.id == id }) else { return }
                editor.draft.peers[i].preSharedKey = v
            })
    }
}

extension EndpointFields where Extra == EmptyView {
    public init(editor: EndpointEditor) {
        self.init(editor: editor) { EmptyView() }
    }
}
