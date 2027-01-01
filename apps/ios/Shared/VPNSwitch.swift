import Foundation
import NetworkExtension
import os

/// Turning the app's VPN configuration on and off, from the app and from the Control Center
/// switch (which runs in its own extension). Only the app creates the configuration: the
/// first start, when iOS asks to allow adding a VPN, has to happen in the app. The
/// managers are not `Sendable`, so they stay on the main actor.
enum VPNSwitch {
    static let log = Logger(subsystem: "dev.rivulet", category: "vpn")

    /// The Control Center switch's kind, for reloading it when the status changes.
    static let controlKind = "dev.rivulet.vpn"

    /// The start option for NEPacketTunnelFlow where the extension would take the utun
    /// descriptor. The app passes it when launched with `-forcePacketFlow YES`; nothing
    /// keeps it, so the next start without the argument is an ordinary one.
    static let forcePacketFlow = "forcePacketFlow"

    /// The app's VPN configuration, if it was created.
    @MainActor
    static func manager() async throws -> NETunnelProviderManager? {
        try await NETunnelProviderManager.loadAllFromPreferences().first
    }

    static func isOn(_ status: NEVPNStatus) -> Bool {
        status == .connected || status == .connecting || status == .reasserting
    }

    /// Whether the VPN runs or is starting.
    @MainActor
    static func isOn() async -> Bool {
        guard let manager = try? await manager() else { return false }
        return isOn(manager.connection.status)
    }

    /// Starts or stops the VPN of an existing configuration.
    @MainActor
    static func set(_ on: Bool) async throws {
        guard let manager = try await manager() else { throw NotSetUp() }
        if on {
            try await start(manager)
        } else {
            try await stopLoaded(manager)
        }
    }

    /// Starts `manager`, enabled, with connect on demand as ``SharedDefaults/onDemand`` says.
    @MainActor
    static func start(_ manager: NETunnelProviderManager) async throws {
        let onDemand = SharedDefaults.onDemand
        // The extension may have saved it since (``letGo()``); a stale one cannot be saved.
        try await manager.loadFromPreferences()
        let switches = applySwitches(manager)
        if !manager.isEnabled || manager.isOnDemandEnabled != onDemand || switches {
            manager.isEnabled = true
            setOnDemand(manager, onDemand)
            try await manager.saveToPreferences()
            // A saved configuration has to be loaded again before it can start.
            try await manager.loadFromPreferences()
        }
        let forced = UserDefaults.standard.bool(forKey: forcePacketFlow)
        try manager.connection.startVPNTunnel(options: forced ? [forcePacketFlow: NSNumber(value: true)] : nil)
    }

    /// Stops `manager`. Connect on demand is turned off first, or the system would start
    /// the VPN again at once; the next start turns it back on.
    @MainActor
    static func stop(_ manager: NETunnelProviderManager) async throws {
        try? await manager.loadFromPreferences()
        try await stopLoaded(manager)
    }

    @MainActor
    private static func stopLoaded(_ manager: NETunnelProviderManager) async throws {
        log.notice("stop: preferences ready")
        if manager.isOnDemandEnabled {
            manager.isOnDemandEnabled = false
            try await manager.saveToPreferences()
        }
        log.notice("stop: requesting disconnect")
        manager.connection.stopVPNTunnel()
    }

    /// The switches of `manager`'s protocol for the choice in the settings; returns whether
    /// anything changed, to save it then.
    @MainActor @discardableResult
    static func applySwitches(_ manager: NETunnelProviderManager) -> Bool {
        guard let proto = manager.protocolConfiguration else { return false }
        return SharedDefaults.applePush.apply(to: proto)
    }

    /// Whether the saved configuration starts the VPN as the settings say.
    @MainActor
    static func isCurrent(_ manager: NETunnelProviderManager) -> Bool {
        SharedDefaults.applePush.inEffect(manager.protocolConfiguration) == SharedDefaults.applePush
    }

    /// Saves the choice in the settings to an existing configuration that is not running, so
    /// that a start without the app (on demand, Settings, Shortcuts) follows it.
    @MainActor
    static func save(_ manager: NETunnelProviderManager) async throws {
        try await manager.loadFromPreferences()
        guard applySwitches(manager) else { return }
        try await manager.saveToPreferences()
    }

    /// Gives the phone its network back when the VPN cannot carry it: a configuration that
    /// takes all networks has iOS drop everything while the VPN is not connected, which
    /// connect on demand would keep up for as long as it fails, and an app update for as
    /// long as it installs. The next start from the app or the Control Center takes them
    /// again (``start(_:)``). Called by the app and by the extension.
    @MainActor
    static func letGo() async {
        guard let manager = try? await manager(), let proto = manager.protocolConfiguration,
              proto.includeAllNetworks else { return }
        ApplePush.system.apply(to: proto)
        try? await manager.saveToPreferences()
    }

    /// Connect on demand: on every network, as long as it is enabled.
    @MainActor
    static func setOnDemand(_ manager: NETunnelProviderManager, _ on: Bool) {
        let rule = NEOnDemandRuleConnect()
        rule.interfaceTypeMatch = .any
        manager.onDemandRules = [rule]
        manager.isOnDemandEnabled = on
    }

    struct NotSetUp: LocalizedError {
        var errorDescription: String? { phoneText("Start the VPN in Rivulet first.") }
    }
}
