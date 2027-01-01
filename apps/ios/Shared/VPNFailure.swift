import Foundation
import NetworkExtension

/// Why the VPN did not start or went: what happened and what to do about it, for the user,
/// and what the system or the kernel said, behind the ⓘ.
struct VPNFailure: LocalizedError, Codable, Equatable {
    var message: String
    var detail: String?

    var errorDescription: String? { [message, detail].compactMap { $0 }.joined(separator: ": ") }

    init(_ message: String, detail: String? = nil) {
        (self.message, self.detail) = (message, detail)
    }

    /// The VPN's preferences or its service answered with an error.
    init(system error: any Error) {
        let message = switch (error as? NEVPNError)?.code {
        case .configurationDisabled: phoneText("Another VPN is active. Tap Start to switch back to Rivulet.")
        case .configurationStale: phoneText("VPN settings just changed. Try again.")
        default: phoneText("VPN isn’t responding. Try again. If the problem persists, restart your phone.")
        }
        self.init(message, detail: error.localizedDescription)
    }

    /// The connection ended by itself, for what the system says of it.
    init(disconnect error: any Error) {
        let system = error as NSError
        let code = system.domain == NEVPNConnectionErrorDomain ? NEVPNConnectionError(rawValue: system.code) : nil
        let message = switch code {
        case .noNetworkAvailable: phoneText("No network was available. Connect to a network and start the VPN again.")
        case .configurationFailed, .configurationNotFound: phoneText("The system VPN settings are unavailable. Restart the VPN.")
        default: phoneText("VPN stopped unexpectedly. Restart it.")
        }
        self.init(message, detail: error.localizedDescription)
    }

    /// The user did not let the app add its VPN when the system asked.
    static let refused = VPNFailure(phoneText("Permission to add a VPN was denied. Try again and choose Allow."))

    // MARK: From the extension, which the system lets say no more than that it failed

    /// Leaves it for the app.
    func leave() {
        try? FileManager.default.createDirectory(at: SharedPaths.state, withIntermediateDirectories: true)
        try? JSONEncoder().encode(self).write(to: SharedPaths.lastError, options: .atomic)
    }

    /// Takes what the extension left.
    static func taken() -> VPNFailure? {
        guard let data = try? Data(contentsOf: SharedPaths.lastError) else { return nil }
        try? FileManager.default.removeItem(at: SharedPaths.lastError)
        return try? JSONDecoder().decode(VPNFailure.self, from: data)
    }
}
