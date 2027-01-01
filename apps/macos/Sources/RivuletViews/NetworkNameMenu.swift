import RivuletControl
import RivuletKit
import SwiftUI

/// A network's name that opens a small menu: 改名…, 恢复为「…」 while the user's name is
/// on it, and on macOS, until the user answered, 显示 Wi-Fi 名称, which asks for location
/// permission. Names stay on this device.
public struct NetworkNameMenu<Label: View>: View {
    let store: KernelStore
    let network: NetworkIdentity
    let label: Label
    @State private var renaming = false
    @State private var draft = ""

    public init(store: KernelStore, network: NetworkIdentity, @ViewBuilder label: () -> Label) {
        self.store = store
        self.network = network
        self.label = label()
    }

    public var body: some View {
        Menu {
            NetworkNameItems(store: store, network: network, renaming: $renaming, draft: $draft)
        } label: {
            label
        }
        .menuIndicator(.hidden)
        #if os(macOS)
        .menuStyle(.button)
        .buttonStyle(.plain)
        #endif
        .modifier(NetworkRenameAlert(store: store, network: network, renaming: $renaming, draft: $draft))
        .overlay(alignment: .topLeading) {
            if NetworkMenuStandIn.shown {
                NetworkMenuStandIn(store: store, network: network)
                    .fixedSize()
                    .offset(x: -6, y: 30)
            }
        }
    }
}

/// The menu as it looks open, for screenshots: a real one opens in a window of its own,
/// which drawing the main window offscreen does not catch.
public struct NetworkMenuStandIn: View {
    /// Draw every network's menu open.
    @MainActor public static var shown: Bool {
        get { state.shown }
        set { state.shown = newValue }
    }
    @MainActor private static let state = NetworkMenuStandInSwitch()
    let titles: [String]

    package init(store: KernelStore, network: NetworkIdentity) {
        titles = NetworkNameItems.titles(store: store, network: network)
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(titles, id: \.self) { title in
                Text(title).font(.system(size: 13)).foregroundStyle(Theme.t1)
                    .padding(.horizontal, 10).padding(.vertical, 4)
                    .frame(minWidth: 150, alignment: .leading)
            }
        }
        .padding(5)
        .background(
            Theme.menu,
            in: RoundedRectangle(cornerRadius: 10, style: .continuous)
        )
        .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(Theme.line, lineWidth: 0.5))
        .shadow(color: Theme.shadow.opacity(0.2), radius: 10, y: 4)
    }
}

@MainActor @Observable private final class NetworkMenuStandInSwitch {
    var shown = false
}

/// The same items as a context menu, for a row that does something else when clicked.
public struct NetworkContextMenu: ViewModifier {
    let store: KernelStore
    let network: NetworkIdentity?
    @State private var renaming = false
    @State private var draft = ""

    public init(store: KernelStore, network: NetworkIdentity?) {
        self.store = store
        self.network = network
    }

    public func body(content: Content) -> some View {
        if let network {
            content
                .contextMenu { NetworkNameItems(store: store, network: network, renaming: $renaming, draft: $draft) }
                .modifier(NetworkRenameAlert(store: store, network: network, renaming: $renaming, draft: $draft))
        } else {
            content
        }
    }
}

/// 改名…, 恢复为「…」 while the user's name is on it, and 显示 Wi-Fi 名称 while the app may
/// ask.
struct NetworkNameItems: View {
    let store: KernelStore
    let network: NetworkIdentity
    @Binding var renaming: Bool
    @Binding var draft: String

    var body: some View {
        Button(Self.rename) {
            draft = NetworkNames.userName(network) ?? ""
            renaming = true
        }
        if let restore = NetworkNames.restoreTitle(network) {
            Button(restore) { store.renameNetwork(network.id, nil) }
        }
        if Self.asks(store: store, network: network) {
            Button(Self.showWifiName) { store.wifiNameAccess.ask() }
        }
    }

    static let rename = L("改名…")
    static let showWifiName = L("显示 Wi-Fi 名称")

    @MainActor static func asks(store: KernelStore, network: NetworkIdentity) -> Bool {
        network.kind == .wifi && store.wifiNameAccess.canAsk
    }

    @MainActor static func titles(store: KernelStore, network: NetworkIdentity) -> [String] {
        [rename] + [NetworkNames.restoreTitle(network)].compactMap(\.self)
            + (asks(store: store, network: network) ? [showWifiName] : [])
    }
}

/// The name to give, over what the network is called without one; empty drops the name.
struct NetworkRenameAlert: ViewModifier {
    let store: KernelStore
    let network: NetworkIdentity
    @Binding var renaming: Bool
    @Binding var draft: String

    func body(content: Content) -> some View {
        content.alert(L("给网络起名"), isPresented: $renaming) {
            TextField(NetworkNames.fallback(network), text: $draft)
            Button(L("取消"), role: .cancel) {}
            Button(L("好")) { store.renameNetwork(network.id, draft) }
        }
    }
}

extension NetworkNameMenu where Label == NetworkNameLabel {
    /// The name as text in `font`, with a small chevron.
    public init(store: KernelStore, network: NetworkIdentity, font: Font) {
        self.init(store: store, network: network) {
            NetworkNameLabel(name: NetworkNames.label(network), font: font)
        }
    }
}

/// A network's name with a small chevron that says it opens a menu.
public struct NetworkNameLabel: View {
    let name: String
    let font: Font

    public var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 4) {
            Text(name).font(font).foregroundStyle(Theme.t1).lineLimit(1)
            Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold)).foregroundStyle(Theme.t4)
        }
        .contentShape(Rectangle())
    }
}
