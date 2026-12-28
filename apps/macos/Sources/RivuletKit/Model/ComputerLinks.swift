#if os(macOS)
import Foundation
import RivuletControl

/// A computer pairs and follows through its running kernel only.
private struct NoKernel: OfflineLinks {
    func answer(_ method: String, _ params: String) throws -> String {
        throw RpcError(code: ErrorCode.unsupported, message: "no kernel answers \(method)")
    }

    func profileNames() throws -> [String] { [] }
}

extension LinkCalls {
    public convenience init(computer store: KernelStore) {
        self.init(store: store, offline: NoKernel()) { true }
    }
}

extension WindowModel {
    /// What other devices call this computer unless the user says otherwise.
    public static var computerName: String { Host.current().localizedName ?? ProcessInfo.processInfo.hostName }

    /// Pairs with the computer that shows a code; `follows` goes on to a configuration of it.
    public func join(follows: Bool) {
        joining = JoinModel(calls: LinkCalls(computer: store), deviceName: Self.computerName, follows: follows)
    }

    /// Chooses a configuration to follow of a device paired before.
    public func follow(from device: LinkedDevice) {
        joining = JoinModel(calls: LinkCalls(computer: store), paired: device)
    }

    /// Pairing for its own sake is done: the devices show, that one among them.
    public func showPaired() {
        joining = nil
        openSettings(.devices)
    }

    /// What was just followed is the configuration in use: its page says how current it is.
    public func showFollowed() {
        joining = nil
        page = .config
    }
}
#endif
