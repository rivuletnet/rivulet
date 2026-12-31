import Foundation
import NetworkExtension
import Observation
import WidgetKit
import os

/// The VPN as the system knows it: the app's `NETunnelProviderManager`, which the system's
/// own VPN switch (Settings, the Shortcuts "Set VPN" action) turns on and off as well.
/// Created on the first start, which is when iOS asks to allow adding a VPN.
@MainActor @Observable
final class TunnelController {
    private(set) var status: NEVPNStatus = .invalid
    /// Whether ``status`` is what the system says yet.
    private(set) var loaded = false
    /// Why the tunnel stopped or did not start, as the extension or the system said.
    private(set) var failure: VPNFailure?
    private(set) var busy = false
    /// A stop was requested, including during startup or while saving VPN preferences.
    private(set) var givingUp = false
    /// ``failure`` is still being read.
    private(set) var reading = false
    /// Whether the system has the app's VPN: it asked once, and was let.
    private(set) var added = false
    /// Called with every status change.
    @ObservationIgnored var onStatus: (@MainActor (NEVPNStatus) -> Void)?

    @ObservationIgnored private var manager: NETunnelProviderManager?
    @ObservationIgnored private var observer: NSObjectProtocol?
    /// A status the system has no part in, for screenshots and the sample.
    @ObservationIgnored private let fixed: NEVPNStatus?

    init(fixed: NEVPNStatus? = nil) {
        self.fixed = fixed
        if let fixed { (status, loaded, added) = (fixed, true, !Screenshot.firstRun) }
    }

    var isOn: Bool { VPNSwitch.isOn(status) }
    /// The VPN runs or is on its way: starting, stopping, or stopped only to start again
    /// (``restart()``). Pages of the kernel keep showing its last state meanwhile.
    var isUp: Bool { isOn || status == .disconnecting || restarting || busy }
    /// Set by ``restart()`` until the VPN stopped, to start it again then.
    private var restarting = false
    @ObservationIgnored private var caughtUp = false

    /// Finds the app's VPN configuration, if it was added before.
    func load() async {
        guard fixed == nil else { return }
        do {
            manager = try await NETunnelProviderManager.loadAllFromPreferences().first
        } catch {
            failure = VPNFailure(system: error)
        }
        added = manager != nil
        observe()
        update()
        loaded = true
    }

    func start() async {
        busy = true
        givingUp = false
        defer { (busy, givingUp) = (false, false) }
        failure = nil
        // A failure that comes at once would look as if the tap had done nothing.
        let shown = ContinuousClock.now + .milliseconds(700)
        await attempt()
        if givingUp { failure = nil }
        if failure != nil { try? await Task.sleep(until: shown) }
        if fixed == nil { update() }
    }

    private func attempt() async {
        guard fixed == nil else { return await pretend() }
        do {
            // Saving the first on-demand configuration can itself start the tunnel.
            await Task.detached(priority: .userInitiated) { ConfigFile.prepareKeys() }.value
            guard !givingUp else { return }
            let m = manager ?? NETunnelProviderManager()
            if manager == nil || m.protocolConfiguration == nil {
                let proto = NETunnelProviderProtocol()
                proto.providerBundleIdentifier = (Bundle.main.bundleIdentifier ?? "") + ".tunnel"
                proto.serverAddress = "Rivulet"
                m.protocolConfiguration = proto
                VPNSwitch.applySwitches(m)
                m.localizedDescription = "Rivulet"
                m.isEnabled = true
                VPNSwitch.setOnDemand(m, SharedDefaults.onDemand)
                do {
                    try await m.saveToPreferences()
                } catch let error as NEVPNError where error.code == .configurationReadWriteFailed {
                    // What a 不允许 comes back as.
                    throw VPNFailure.refused
                }
                try await m.loadFromPreferences()
                manager = m
                added = true
                observe()
            }
            guard !givingUp else { return }
            try await VPNSwitch.start(m)
            // Given up while the system was still asked.
            if givingUp { try await VPNSwitch.stop(m) }
        } catch {
            failure = error as? VPNFailure ?? VPNFailure(system: error)
            await VPNSwitch.letGo()
        }
    }

    /// The sample's start (`-vpn refused|fails|connects|waits`): the Simulator has no VPN.
    private func pretend() async {
        guard let answer = Screenshot.vpn else { return }
        switch answer {
        case "refused": failure = .refused
        case "waits": while !givingUp, !Task.isCancelled { try? await Task.sleep(for: .milliseconds(50)) }
        case "fails":
            try? await Task.sleep(for: .milliseconds(2500))
            guard !givingUp else { return }
            failure = VPNFailure(system: NSError(domain: NEVPNErrorDomain, code: 0, userInfo: [NSLocalizedDescriptionKey: "IPC failed"]))
        default:
            try? await Task.sleep(for: .milliseconds(600))
            guard !Task.isCancelled, !givingUp else { return }
            added = true
            status = .connected
            onStatus?(status)
        }
    }

    func stop() {
        guard !givingUp else { return }
        VPNSwitch.log.notice("stop: tapped")
        // What starts it saves the system's configuration, and stops it again itself.
        guard !busy else { return givingUp = true }
        if fixed != nil, Screenshot.vpn != nil {
            status = .disconnected
            onStatus?(status)
        }
        guard fixed == nil, let manager else { return }
        givingUp = true
        Task {
            do {
                try await VPNSwitch.stop(manager)
                update()
            } catch {
                givingUp = false
                restarting = false
                failure = VPNFailure(system: error)
            }
        }
    }

    /// Stops the VPN and starts it again once it stopped, for a new configuration. Does
    /// nothing while it is off.
    func restart() {
        guard isOn else { return }
        restarting = true
        stop()
    }

    /// Connect on demand changed in the settings: applied now while the VPN runs, at the
    /// next start otherwise.
    func onDemandChanged() {
        guard fixed == nil, let manager, isOn else { return }
        VPNSwitch.setOnDemand(manager, SharedDefaults.onDemand)
        Task {
            do {
                try await manager.saveToPreferences()
            } catch {
                failure = VPNFailure(system: error)
            }
        }
    }

    /// The choice about Apple's push service changed in the settings: a running VPN starts
    /// again with it; otherwise the configuration is saved, for the starts without the app.
    func applePushChanged() {
        guard fixed == nil, let manager else { return }
        guard !isUp else { return restart() }
        Task {
            do {
                try await VPNSwitch.save(manager)
            } catch {
                failure = VPNFailure(system: error)
            }
        }
    }

    /// A VPN that connected on a configuration other than the settings' starts again on
    /// theirs: the extension let go of all networks during an app update or a failed start.
    /// Once at most while the app runs, should the system not keep what is saved.
    private func catchUp() async {
        guard !caughtUp, let manager, (try? await manager.loadFromPreferences()) != nil,
              status == .connected, !VPNSwitch.isCurrent(manager) else { return }
        caughtUp = true
        restart()
    }

    private func observe() {
        if let observer { NotificationCenter.default.removeObserver(observer) }
        observer = NotificationCenter.default.addObserver(
            forName: .NEVPNStatusDidChange, object: manager?.connection, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.update() }
        }
    }

    private func update() {
        let new = manager?.connection.status ?? .invalid
        let old = status
        status = new
        if !busy, !VPNSwitch.isOn(new) { givingUp = false }
        if new != old, new == .disconnecting || new == .disconnected {
            VPNSwitch.log.notice("stop: VPN status \(new.rawValue)")
        }
        if new == .connected {
            failure = nil
            if old != .connected { Task { await catchUp() } }
        }
        if new == .disconnected, old != .disconnected, old != .invalid {
            if restarting {
                // Busy at once, so nothing shows the VPN off before it starts again.
                busy = true
                restarting = false
                Task { await start() }
            } else {
                reading = true
                Task {
                    await readStopReason()
                    reading = false
                }
            }
        }
        if new != old {
            onStatus?(new)
            ControlCenter.shared.reloadControls(ofKind: VPNSwitch.controlKind)
        }
    }

    /// What the extension left in the container when it failed, or else what the system
    /// says about the last disconnect.
    private func readStopReason() async {
        if let left = VPNFailure.taken() {
            failure = left
            // It did not start; the extension did this too, if the system let it.
            await VPNSwitch.letGo()
            return
        }
        do {
            try await manager?.connection.fetchLastDisconnectError()
        } catch {
            failure = VPNFailure(disconnect: error)
        }
    }
}
