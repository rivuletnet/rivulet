import RivuletControl
import RivuletKit
import SwiftUI

package struct ConditionRow: View {
    let model: RulesModel
    @Binding var row: RuleDraft.Row
    let remove: () -> Void
    /// The user wants the current Wi-Fi name and was asked for permission to read it.
    @State private var awaitsWifiName = false

    package init(model: RulesModel, row: Binding<RuleDraft.Row>, remove: @escaping () -> Void) {
        self.model = model
        _row = row
        self.remove = remove
    }

    package var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            controls
            if model.store.undecided(row.field) {
                HStack(spacing: 5) {
                    Image(systemName: "questionmark.circle")
                    Text(L("当前判断不了"))
                }
                .font(.callout).foregroundStyle(Theme.reject)
                .accessibilityElement(children: .combine)
            }
        }
        #if os(iOS)
        .alignmentGuide(.listRowSeparatorLeading) { _ in 0 }
        #endif
        .onChange(of: wifiName) { _, name in
            if awaitsWifiName, let name, row.field == "wifi_ssid" { row.add(name) }
            awaitsWifiName = false
        }
    }

    /// The current Wi-Fi's name, as the kernel knows it.
    private var wifiName: String? {
        let network = model.store.info?.network
        return network?.kind == .wifi ? network?.wifiName : nil
    }

    @ViewBuilder private var controls: some View {
        let field = RuleText.fieldIndex[row.field].map { RuleText.fields[$0] }
        LabeledContent {
            HStack(spacing: 6) { value(field) }
        } label: {
            fieldMenu(field)
        }
    }

    /// The field and whether it is what must not hold.
    private func fieldMenu(_ field: (key: String, label: String, kind: RuleText.Kind)?) -> some View {
        Menu {
            Picker(L("条件"), selection: Binding(get: { row.field }, set: { key in
                var r = row
                r.become(key, network: model.store.info?.network?.kind.rawValue)
                row = r
            })) {
                ForEach(RuleText.fields, id: \.key) { f in Text(f.label).tag(f.key) }
            }
            .pickerStyle(.inline).labelsHidden()
            Divider()
            Toggle(L("不是"), isOn: $row.negate)
            Divider()
            Button(L("去掉这个条件"), action: remove)
        } label: {
            HStack(spacing: 4) {
                Text((field?.label ?? row.field) + (row.negate ? L(" 不是") : ""))
                Image(systemName: "chevron.down").font(.system(size: 8, weight: .semibold)).foregroundStyle(.tertiary)
            }
            .contentShape(Rectangle())
        }
        #if os(macOS)
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        #else
        .buttonStyle(.borderless).tint(.primary)
        #endif
    }

    /// Several of what there is to choose from, as a picker looks.
    private func menu(_ options: [String]) -> some View {
        // What is written and there no more stays to be taken out.
        let all = options + row.values.filter { !options.contains($0) }
        return Menu {
            ForEach(all, id: \.self) { option in
                Toggle(RuleText.shown(row.field, option), isOn: Binding(
                    get: { row.values.contains(option) },
                    set: { on in row.text = all.filter { $0 == option ? on : row.values.contains($0) }.joined(separator: ", ") }))
            }
        } label: {
            HStack(spacing: 10) {
                Text(row.values.isEmpty ? L("选一个") : row.values.map { RuleText.shown(row.field, $0) }.joined(separator: L("、")))
                    .multilineTextAlignment(.trailing)
                #if os(iOS)
                Image(systemName: "chevron.up.chevron.down").font(.caption).foregroundStyle(.secondary)
                #else
                Image(systemName: "chevron.up.chevron.down").font(.system(size: 9, weight: .semibold))
                    .frame(width: 18, height: 18).background(Theme.fill, in: Circle())
                #endif
            }
            .foregroundStyle(Theme.t1)
            .contentShape(Rectangle())
        }
        #if os(macOS)
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden)
        #else
        .buttonStyle(.borderless)
        #endif
    }

    @ViewBuilder
    private func value(_ field: (key: String, label: String, kind: RuleText.Kind)?) -> some View {
        if field?.kind == .bool {
            Picker("", selection: $row.text) {
                Text(L("是")).tag("true")
                Text(L("否")).tag("false")
            }
            .labelsHidden()
        } else if !listed.isEmpty {
            menu(listed)
        } else {
            TextField("", text: input, prompt: Text(placeholder(row.field)), axis: .vertical)
                .labelsHidden()
                .autocorrectionDisabled()
                .lineLimit(1...8)
                #if os(iOS)
                .multilineTextAlignment(.trailing).textInputAutocapitalization(.never)
                .accessibilityLabel(field?.label ?? row.field)
                #endif
            if row.field == "wifi_ssid" { currentWifi }
        }
    }

    private var input: Binding<String> {
        #if os(iOS)
        if RivuletLanguage.current == .zh, !RuleText.linewise.contains(row.field) {
            return Binding(get: { row.text.replacingOccurrences(of: ", ", with: "、") },
                           set: { row.text = $0.replacingOccurrences(of: "、", with: ", ") })
        }
        #endif
        return $row.text
    }

    /// Fills in the Wi-Fi the device is on; on a Mac that may still ask, asks first.
    @ViewBuilder private var currentWifi: some View {
        let canAsk = model.store.info?.network?.kind == .wifi && model.store.wifiNameAccess.canAsk
        if wifiName.map({ !row.values.contains($0) }) ?? canAsk {
            Button(L("用当前 Wi-Fi")) {
                if let wifiName {
                    row.add(wifiName)
                } else {
                    awaitsWifiName = true
                    model.store.wifiNameAccess.ask()
                }
            }
            .buttonStyle(.borderless)
            .fixedSize()
        }
    }

    private func placeholder(_ field: String) -> String {
        [
            "process_name": "curl", "process_path": "/usr/bin/curl",
            "package_name": "com.example.app", "protocol": "tls", "domain_suffix": "example.com", "domain": "www.example.com", "domain_keyword": "example",
            "domain_wildcard": "*.example.com", "domain_regex": "^api\\.", "ip_cidr": "10.0.0.0/8", "port": "443",
            "port_range": "8000:9000", "network": "tcp, udp", "source_ip_cidr": "192.168.1.0/24", "source_port": "53",
            "source_port_range": ":1024", "auth_user": "alice", "wifi_ssid": "Home",
        ][field] ?? ""
    }

    /// What this field's values are picked from, when they are not typed.
    private var listed: [String] {
        switch row.field {
        case "protocol": RuleText.protocols
        case "network": RuleText.networks
        case "network_type": NetworkNames.types
        case "rule_set", "inbound", "mode": choices(row.field)
        default: []
        }
    }

    /// Values the configuration already has for a field: rule sets, inbounds, modes.
    private func choices(_ field: String) -> [String] {
        switch field {
        case "rule_set": model.ruleSets.map(\.name)
        case "inbound": (model.store.info?.listeners ?? []).map(\.name)
        case "mode": model.store.modes
        case "network": ["tcp", "udp", "icmp"]
        default: []
        }
    }
}

/// A recent connection the change sends elsewhere: from where, to where.
package struct RouteChangeRow: View {
    let change: RouteChange
    let store: KernelStore

    package init(change: RouteChange, store: KernelStore) {
        self.change = change
        self.store = store
    }

    package var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text(change.domain ?? change.destination).lineLimit(1).truncationMode(.middle).help(change.destination)
                Spacer(minLength: 4)
                if let app = change.process { Text(app).foregroundStyle(.secondary).lineLimit(1) }
            }
            HStack(spacing: 8) {
                Text(RouteOutcomeText.text(change.before, store)).foregroundStyle(.secondary)
                Image(systemName: "arrow.right").font(.caption).foregroundStyle(.tertiary)
                Text(RouteOutcomeText.text(change.after, store)).foregroundStyle(Color.accentColor)
            }.lineLimit(1).truncationMode(.middle).font(.callout)
        }
    }
}
