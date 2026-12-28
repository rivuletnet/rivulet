import Foundation
import Network
import RivuletKit
import UIKit

/// The system asks once whether the app may reach the local network, and the kernel in the app
/// only sees its connection fail when it may not. A connection of the Network framework tells
/// the reason. The extension is never asked, so this matters only while the VPN is off.
enum LocalNetworkAccess {
    /// Connects to the device that shows `code`, which has the system ask the first time, and
    /// says whether the user does not let the app: once a moment passes after an answer.
    @MainActor
    static func denied(to code: String) async -> Bool {
        if let stand = Screenshot.localNetwork { return stand == "denied" }
        guard let (host, port) = DeviceLinks.codeAddress(code), let port = NWEndpoint.Port(rawValue: port) else { return false }
        let connection = NWConnection(host: NWEndpoint.Host(host), port: port, using: .tcp)
        defer { connection.cancel() }
        connection.start(queue: .global(qos: .userInitiated))
        var waited = 0
        while waited < 15 {
            try? await Task.sleep(for: .milliseconds(100))
            if Task.isCancelled { return false }
            switch connection.state {
            case .ready, .failed, .cancelled: return false
            case .waiting where connection.currentPath?.unsatisfiedReason != .localNetworkDenied: return false
            default: break
            }
            // The question is on screen while the app is not active.
            if UIApplication.shared.applicationState == .active { waited += 1 } else { waited = 0 }
        }
        return connection.currentPath?.unsatisfiedReason == .localNetworkDenied
    }
}
