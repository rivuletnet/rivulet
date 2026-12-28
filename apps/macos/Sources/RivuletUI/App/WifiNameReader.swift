import CoreLocation
import CoreWLAN
import Foundation
import RivuletControl
import RivuletKit

/// Reads the Wi-Fi name for the kernel, which cannot: from macOS 14.4 it needs location
/// permission, even as root. Asks only when the user picks 显示 Wi-Fi 名称 in a network's
/// menu, never at launch; once answered, never again. With permission, reports the name of
/// the current Wi-Fi network to the kernel (`network.report_wifi_name`), again on every change.
@MainActor
final class WifiNameReader: NSObject, CLLocationManagerDelegate {
    private let manager = CLLocationManager()
    private weak var store: KernelStore?

    init(store: KernelStore) {
        self.store = store
        super.init()
        manager.delegate = self
        store.wifiNameAccess.ask = { [weak self] in self?.manager.requestWhenInUseAuthorization() }
        store.onNetwork = { [weak self] network in self?.report(network) }
        changed(manager.authorizationStatus)
    }

    nonisolated func locationManagerDidChangeAuthorization(_ manager: CLLocationManager) {
        let status = manager.authorizationStatus
        Task { @MainActor in self.changed(status) }
    }

    private func changed(_ status: CLAuthorizationStatus) {
        store?.wifiNameAccess.canAsk = status == .notDetermined
        if Self.allowed(status) { report(store?.info?.network) }
    }

    /// macOS grants a when-in-use request as `authorizedAlways`.
    private static func allowed(_ status: CLAuthorizationStatus) -> Bool {
        status == .authorizedAlways
    }

    /// Tells the kernel the Wi-Fi name of `network`, when it is Wi-Fi, the name can be read
    /// and the kernel does not have it already.
    private func report(_ network: NetworkIdentity?) {
        guard Self.allowed(manager.authorizationStatus), let store, let network, network.kind == .wifi,
            let name = CWWiFiClient.shared().interface()?.ssid(), !name.isEmpty, name != network.wifiName
        else { return }
        Task { await store.reportWifiName(network.id, name) }
    }
}
