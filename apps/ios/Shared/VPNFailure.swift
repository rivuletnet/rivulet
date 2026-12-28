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
        case .configurationDisabled: "另一个 VPN 正在使用，点「启动」换回 Rivulet"
        case .configurationStale: "VPN 设置刚被改过，请重试"
        default: "VPN 没有响应，请重试。多次失败时请重启手机。"
        }
        self.init(message, detail: error.localizedDescription)
    }

    /// The connection ended by itself, for what the system says of it.
    init(disconnect error: any Error) {
        let system = error as NSError
        let code = system.domain == NEVPNConnectionErrorDomain ? NEVPNConnectionError(rawValue: system.code) : nil
        let message = switch code {
        case .noNetworkAvailable: "当时没有网络，请连上网络后再启动"
        case .configurationFailed, .configurationNotFound: "系统里的 VPN 设置不可用，请重新启动 VPN"
        default: "VPN 意外停止，请重新启动"
        }
        self.init(message, detail: error.localizedDescription)
    }

    /// The user did not let the app add its VPN when the system asked.
    static let refused = VPNFailure("没有允许添加 VPN，请重试并选「允许」")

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
