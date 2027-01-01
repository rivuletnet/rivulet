import Foundation
@preconcurrency import NetworkExtension
import RivuletControlBase
import os

/// The network extension: runs the kernel library (crates/embed) on the configuration in
/// the App Group container. The interface is declared to the system from the kernel's
/// `tunPlan`. The kernel reads and writes the utun socket directly when it can, or uses
/// `NEPacketTunnelFlow` through `feedPackets` and ``FlowWriter``. The app talks to the
/// kernel through its control socket.
final class PacketTunnelProvider: NEPacketTunnelProvider, @unchecked Sendable {
    private let log = Logger(subsystem: "dev.rivulet", category: "tunnel")
    private let startup = OSAllocatedUnfairLock<Startup?>(initialState: nil)
    private let watcher = NetworkWatcher()
    /// Calls into the kernel block; they run here, never on the provider's own queue.
    private let kernel = DispatchQueue(label: "dev.rivulet.kernel")
    /// Where read packets are handed to the kernel, which may wait there.
    private let reader = DispatchQueue(label: "dev.rivulet.reader")

    override func startTunnel(options: [String: NSObject]?, completionHandler: @escaping (Error?) -> Void) {
        TextTable.language = PhoneLanguage.current.rawValue
        let attempt = Startup()
        startup.withLock { $0 = attempt }
        try? FileManager.default.removeItem(at: SharedPaths.lastError)
        Task { @MainActor in AttentionPoster.shared.starting() }
        nonisolated(unsafe) let done = completionHandler
        let forcePacketFlow = (options?[VPNSwitch.forcePacketFlow] as? NSNumber)?.boolValue ?? false
        Task {
            do {
                try await run(attempt, forcePacketFlow: forcePacketFlow)
                try checkActive(attempt)
                done(nil)
            } catch {
                guard startup.withLock({ $0 === attempt }) else {
                    done(CancellationError())
                    return
                }
                // The system shows the app no more than "the tunnel failed".
                log.error("start failed: \(error.localizedDescription, privacy: .public)")
                (error as? VPNFailure ?? VPNFailure(system: error)).leave()
                let once = Once { done(error) }
                Task { @MainActor in
                    await VPNSwitch.letGo()
                    once.run()
                }
                DispatchQueue.global().asyncAfter(deadline: .now() + 1) { once.run() }
            }
        }
    }

    private func checkActive(_ attempt: Startup) throws {
        guard startup.withLock({ $0 === attempt }) else { throw CancellationError() }
    }

    private func run(_ attempt: Startup, forcePacketFlow: Bool) async throws {
        let config = SharedPaths.config.path
        // The kernel reads the configuration switched to last, which may be all there is.
        guard FileManager.default.fileExists(atPath: (try? selectedConfig(configPath: config)) ?? config) else {
            throw VPNFailure(phoneText("Import a configuration in Rivulet first."))
        }
        let plan: TunPlan
        do {
            guard let p = try tunPlan(configPath: config, stateDir: SharedPaths.state.path) else {
                throw VPNFailure(phoneText("This configuration can’t route traffic on this device. Choose another one and start the VPN again."))
            }
            plan = p
        } catch let e as EmbedError {
            throw VPNFailure(kernel: e)
        }
        if let configured = plan.mtuLoweredFrom {
            log.notice("mtu \(configured) is above what iOS takes for a tunnel; using \(plan.mtu)")
        }
        let push = SharedDefaults.applePush.inEffect(protocolConfiguration)
        if push != SharedDefaults.applePush {
            log.warning("Apple push: \(SharedDefaults.applePush.rawValue, privacy: .public) is chosen, but this start's configuration does not take all networks")
        }
        try checkActive(attempt)
        try await setTunnelNetworkSettings(Self.settings(plan, push: push))
        // What the system made of it: an MTU it does not take is clipped, not refused.
        let effective = plan.addresses.first.flatMap { NetworkWatcher.interfaceMTU(address: $0.address) }
        log.notice(
            "interface: mtu \(plan.mtu) asked, \(effective.map(String.init) ?? "unknown", privacy: .public) in effect; \(plan.excludedRoutes.count) excluded routes; Apple push: \(push.rawValue, privacy: .public)")
        for dir in [SharedPaths.state, SharedPaths.cache, SharedPaths.runtime] {
            try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        }
        let network = await watcher.start(if: { [startup] in
            startup.withLock { $0 === attempt }
        }) { [log] snapshot in
            log.notice("network changed: \(Self.describe(snapshot), privacy: .public)")
            networkChanged(snapshot: snapshot)
        }
        log.notice("network at start: \(Self.describe(network), privacy: .public)")
        let (started, usesPacketFlow): (Started, Bool) = try await withCheckedThrowingContinuation { done in
            kernel.async {
                do {
                    try self.checkActive(attempt)
                    done.resume(returning: try self.startKernel(
                        attempt, config: config, network: network, push: push, forcePacketFlow: forcePacketFlow))
                } catch {
                    done.resume(throwing: VPNFailure(kernel: error))
                }
            }
        }
        try checkActive(attempt)
        log.info("kernel started: generation \(started.generation), \(started.controlSocket, privacy: .public)")
        watcher.publishCurrent()
        if usesPacketFlow { readPackets() }
    }

    private func startKernel(
        _ attempt: Startup, config: String, network: NetworkSnapshot?, push: ApplePush, forcePacketFlow: Bool
    ) throws -> (Started, Bool) {
        SharedPaths.keepLinksOutOfBackups()
        var options = StartOptions(
            configPath: config, stateDir: SharedPaths.state.path, cacheDir: SharedPaths.cache.path,
            runtimeDir: SharedPaths.runtime.path, tunFd: nil, network: network,
            announcer: KernelNews(),
            // The push networks' routes are more specific than the default one.
            bindSockets: push == .everywhere, deviceName: DeviceName.current)
        let platform = Unprotected(watcher.resolver)
        if forcePacketFlow {
            log.notice("packet I/O: NEPacketTunnelFlow forced by the start options")
        } else if let utun = UtunDescriptor.find() {
            // Rust takes ownership of the duplicate even on a failed start.
            let fd = fcntl(utun.fd, F_DUPFD_CLOEXEC, 0)
            if fd >= 0 {
                options.tunFd = fd
                options.tunFdHasUtunHeader = true
                do {
                    let started = try attempt.start(options: options, platform: platform)
                    log.notice("packet I/O: utun_fd (\(utun.name, privacy: .public))")
                    return (started, false)
                } catch {
                    try checkActive(attempt)
                    log.warning("utun_fd start failed: \(error.localizedDescription, privacy: .public); trying NEPacketTunnelFlow")
                }
            } else {
                let code = errno
                log.warning("cannot duplicate \(utun.name, privacy: .public) descriptor (errno \(code)); trying NEPacketTunnelFlow")
            }
        } else {
            log.warning("no unique utun descriptor; trying NEPacketTunnelFlow")
        }
        options.tunFd = nil
        options.tunFdHasUtunHeader = false
        options.packetWriter = FlowWriter(flow: packetFlow)
        let started = try attempt.start(options: options, platform: platform)
        log.notice("packet I/O: packet_flow")
        return (started, true)
    }

    override func stopTunnel(with reason: NEProviderStopReason, completionHandler: @escaping () -> Void) {
        log.notice("stop requested: reason \(reason.rawValue)")
        let attempt = startup.withLock { current in
            defer { current = nil }
            return current
        }
        attempt?.cancel()
        watcher.stop()
        nonisolated(unsafe) let done = completionHandler
        // Only the expiry snapshot needs a live kernel. Finish the notification
        // and update work alongside shutdown, with the same one-second budget.
        let pending = DispatchGroup()
        pending.enter()
        let notices = Once { pending.leave() }
        DispatchQueue.global().asyncAfter(deadline: .now() + 1) { notices.run() }
        pending.enter()
        kernel.async { [log] in
            let expiries = subscriptionExpiries()
            log.notice("stop: expiries read")
            Task { @MainActor in
                if reason == .appUpdate { await VPNSwitch.letGo() }
                await AttentionPoster.shared.stopping(reason, expiries: expiries)
                log.notice("stop: notifications finished")
                notices.run()
            }
            stop()
            log.notice("stop: kernel stopped")
            pending.leave()
        }
        pending.notify(queue: kernel) { [log] in
            log.notice("stop: returning to iOS")
            done()
        }
    }

    override func sleep(completionHandler: @escaping () -> Void) {
        nonisolated(unsafe) let done = completionHandler
        kernel.async {
            willSleep()
            done()
        }
    }

    override func wake() {
        kernel.async { didWake() }
    }

    /// Reads the interface and hands the packets to the kernel, which waits while its stack
    /// is behind; the next read starts once it took them. Stops when the kernel does. The
    /// waiting happens on ``reader``, not on the flow's own queue, which the system may also
    /// need for the kernel's `writePackets`.
    private func readPackets() {
        packetFlow.readPackets { [weak self] packets, _ in
            guard let self else { return }
            self.reader.async {
                guard feedPackets(packets: packets) else { return }
                self.readPackets()
            }
        }
    }

    /// The interface as the system is told about it. The included routes keep the default
    /// route whole and the exclusions (`route_exclude_address`, ``ApplePush``) go in
    /// `excludedRoutes`: subtracting them from the default route would leave split prefixes,
    /// and the extension's own sockets need the default route (``coversAll(_:halves:)``).
    static func settings(_ plan: TunPlan, push: ApplePush) -> NEPacketTunnelNetworkSettings {
        let settings = NEPacketTunnelNetworkSettings(tunnelRemoteAddress: "127.0.0.1")
        settings.mtu = NSNumber(value: plan.mtu)
        let v4 = plan.addresses.filter { !$0.address.contains(":") }
        let v6 = plan.addresses.filter { $0.address.contains(":") }
        let routes4 = plan.includedRoutes.filter { !$0.address.contains(":") }
        let routes6 = plan.includedRoutes.filter { $0.address.contains(":") }
        let excluded4 = plan.excludedRoutes.filter { !$0.address.contains(":") }
        let excluded6 = plan.excludedRoutes.filter { $0.address.contains(":") }
        if !v4.isEmpty {
            let ipv4 = NEIPv4Settings(
                addresses: v4.map(\.address), subnetMasks: v4.map { Self.mask(Int($0.prefixLength)) })
            ipv4.includedRoutes = Self.coversAll(routes4, halves: ["0.0.0.0", "128.0.0.0"])
                ? [NEIPv4Route.default()]
                : routes4.map {
                    NEIPv4Route(destinationAddress: $0.address, subnetMask: Self.mask(Int($0.prefixLength)))
                }
            ipv4.excludedRoutes = excluded4.map {
                NEIPv4Route(destinationAddress: $0.address, subnetMask: Self.mask(Int($0.prefixLength)))
            }
            settings.ipv4Settings = ipv4
        }
        if !v6.isEmpty {
            let ipv6 = NEIPv6Settings(
                addresses: v6.map(\.address), networkPrefixLengths: v6.map { NSNumber(value: $0.prefixLength) })
            ipv6.includedRoutes = Self.coversAll(routes6, halves: ["::", "8000::"])
                ? [NEIPv6Route.default()]
                : routes6.map {
                    NEIPv6Route(destinationAddress: $0.address, networkPrefixLength: NSNumber(value: $0.prefixLength))
                }
            ipv6.excludedRoutes = excluded6.map {
                NEIPv6Route(destinationAddress: $0.address, networkPrefixLength: NSNumber(value: $0.prefixLength))
            }
            settings.ipv6Settings = ipv6
        }
        push.apply(to: settings)
        if !plan.dnsServers.isEmpty {
            let dns = NEDNSSettings(servers: plan.dnsServers)
            // Every name, not only some domains, and no search domains appended to them.
            dns.matchDomains = [""]
            dns.matchDomainsNoSearch = true
            settings.dnsSettings = dns
        }
        return settings
    }

    /// `pdp_ip0 (IPv4 via 10.0.0.1, IPv6) 2 addresses`, for the log.
    static func describe(_ s: NetworkSnapshot?) -> String {
        guard let s, let name = s.interface else { return "offline" }
        var families: [String] = []
        if s.ipv4Route { families.append("IPv4" + (s.ipv4Gateway.map { " via \($0)" } ?? "")) }
        if s.ipv6Route { families.append("IPv6" + (s.ipv6Gateway.map { " via \($0)" } ?? "")) }
        // The Wi-Fi name stays out of the log; only whether it was read.
        let kind = s.kind.map { "\($0)" } ?? "unknown"
        let named = s.wifiName != nil ? ", named" : ""
        return "\(name) \(kind)\(named) (\(families.joined(separator: ", "))) \(s.addresses.count) addresses"
    }

    /// Whether `routes` take every address of their family: a `/0` route, or the two `/1`
    /// halves the kernel plans for `auto_route` (what Android's `VpnService` wants). On iOS
    /// such routes must be the system's default route instead: the extension's own sockets
    /// leave through the physical interface only when the tunnel has the default route; with
    /// two more specific halves they are sent at the tunnel, which the extension may not
    /// use, and every connection fails with `ENETUNREACH`.
    static func coversAll(_ routes: [Prefix], halves: [String]) -> Bool {
        if routes.contains(where: { $0.prefixLength == 0 }) { return true }
        let firstHalf = routes.filter { $0.prefixLength == 1 }.map(\.address)
        return halves.allSatisfy(firstHalf.contains)
    }

    /// `24` → `255.255.255.0`.
    static func mask(_ prefix: Int) -> String {
        let bits: UInt32 = prefix <= 0 ? 0 : UInt32.max << (32 - UInt32(min(prefix, 32)))
        return [24, 16, 8, 0].map { String((bits >> $0) & 0xff) }.joined(separator: ".")
    }
}

/// The kernel's packets, out through the interface.
final class FlowWriter: PacketWriter, @unchecked Sendable {
    private let flow: NEPacketTunnelFlow

    init(flow: NEPacketTunnelFlow) {
        self.flow = flow
    }

    /// Called on the kernel's network stack thread, which Rust created: it has no
    /// autorelease pool, so without one here every batch's bridged `NSData` and
    /// `NSNumber` objects stay until the thread ends, and the extension grows with the
    /// traffic until the system kills it at its memory limit.
    func writePackets(packets: [Data]) {
        autoreleasepool {
            let families = packets.map { p -> NSNumber in
                // The version nibble: 6 is IPv6, anything else goes as IPv4.
                NSNumber(value: (p.first ?? 0) >> 4 == 6 ? AF_INET6 : AF_INET)
            }
            _ = flow.writePackets(packets, withProtocols: families)
        }
    }
}

/// The extension's own connections do not go into its tunnel on iOS (unlike Android's
/// `VpnService`), so there is nothing to protect. Where the tunnel has routes more specific
/// than the default one they would find no way out; the kernel binds them then
/// (`bindSockets`).
final class Unprotected: Platform, @unchecked Sendable {
    private let resolver: PhysicalDns
    init(_ resolver: PhysicalDns) { self.resolver = resolver }
    func networkDns() -> NetworkDns? { resolver }
    func protect(fd: Int32) -> Bool { true }

    func findPackage(protocol: UInt8, sourceIp: String, sourcePort: UInt16,
                     destinationIp: String, destinationPort: UInt16) -> String? { nil }
}

/// Runs its closure the first time only.
final class Once: @unchecked Sendable {
    private var closure: (@Sendable () -> Void)?
    private let lock = NSLock()
    init(_ closure: @escaping @Sendable () -> Void) { self.closure = closure }

    func run() {
        let c = lock.withLock { () -> (@Sendable () -> Void)? in
            defer { closure = nil }
            return closure
        }
        c?()
    }
}
