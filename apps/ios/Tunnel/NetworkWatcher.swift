import Darwin
import Foundation
import Network
@preconcurrency import NetworkExtension
import os

/// The underlying network as the kernel wants to know it (`NetworkSnapshot`): the
/// interface the system uses (not the tunnel), its kind, gateways and addresses, and the
/// Wi-Fi name that identifies the network. The kernel reads none of this itself; changes
/// go to it through `networkChanged`.
final class NetworkWatcher: @unchecked Sendable {
    private static let log = Logger(subsystem: "dev.rivulet", category: "network")
    private let queue = DispatchQueue(label: "dev.rivulet.network")
    let resolver = PhysicalDns()
    private var lastIndex: UInt32 = 0
    private var monitor: NWPathMonitor?
    /// Touched only on `queue`.
    private var last: NetworkSnapshot?
    /// The last path's snapshot before the Wi-Fi name was added: a path update that
    /// leaves it as it was is no change, and the name is not read again.
    private var lastPath: NetworkSnapshot?
    /// Counts path changes, so a Wi-Fi name read for an older one is dropped.
    private var generation = 0
    private var first: CheckedContinuation<NetworkSnapshot?, Never>?

    /// Starts watching; returns the network now and calls `changed` on every later change.
    func start(
        if active: @escaping @Sendable () -> Bool,
        _ changed: @escaping @Sendable (NetworkSnapshot) -> Void
    ) async -> NetworkSnapshot? {
        let monitor = NWPathMonitor()
        return await withCheckedContinuation { first in
            queue.async {
                // A stop may have passed through the queue while iOS applied settings.
                guard active() else { return first.resume(returning: nil) }
                self.monitor?.cancel()
                self.first?.resume(returning: nil)
                self.first = first
                self.monitor = monitor
                monitor.pathUpdateHandler = { [weak self, weak monitor] path in
                    guard let self, let monitor, self.monitor === monitor else { return }
                    Self.log.debug("path: \(Self.describe(path), privacy: .public)")
                    let snapshot = Self.snapshot(path)
                    let index = snapshot.interface.map { if_nametoindex($0) } ?? 0
                    let moved = index != self.lastIndex
                    guard self.first != nil || snapshot != self.lastPath || moved else { return }
                    self.lastPath = snapshot
                    self.lastIndex = index
                    self.resolver.move(to: index)
                    self.generation += 1
                    let generation = self.generation
                    guard snapshot.kind == .wifi else {
                        self.deliver(snapshot, moved: moved, changed)
                        return
                    }
                    // Needs the Access Wi-Fi Information entitlement; without it the name is
                    // nil and the kernel identifies the network by its gateway, subnet and
                    // name servers. Read once per network change.
                    NEHotspotNetwork.fetchCurrent { [weak self] network in
                        let name = network?.ssid
                        guard let self else { return }
                        self.queue.async {
                            guard self.monitor === monitor, generation == self.generation else { return }
                            var named = snapshot
                            named.wifiName = name
                            self.deliver(named, moved: moved, changed)
                        }
                    }
                }
                monitor.start(queue: self.queue)
            }
        }
    }

    /// Hands a new snapshot to the start or to `changed`; on `queue`.
    private func deliver(
        _ snapshot: NetworkSnapshot, moved: Bool, _ changed: @Sendable (NetworkSnapshot) -> Void
    ) {
        if let first = self.first {
            self.first = nil
            self.last = snapshot
            first.resume(returning: snapshot)
            return
        }
        guard snapshot != self.last || moved else { return }
        self.last = snapshot
        changed(snapshot)
    }

    func publishCurrent() {
        queue.async { if let last = self.last { networkChanged(snapshot: last) } }
    }

    func stop() {
        queue.sync {
            monitor?.cancel()
            monitor = nil
            first?.resume(returning: nil)
            first = nil
            resolver.move(to: 0)
            last = nil
            lastPath = nil
            lastIndex = 0
        }
    }

    /// What the monitor saw, for the log: status and the interfaces with their types.
    static func describe(_ path: NWPath) -> String {
        let interfaces = path.availableInterfaces.map { "\($0.name):\($0.type)" }.joined(separator: " ")
        return "\(path.status) [\(interfaces)]"
    }

    /// The underlying network. Inside the provider the path's status follows the tunnel,
    /// which has the default route (unsatisfied while it starts, and unsatisfied for any
    /// path that leaves the tunnel out), so the status is not used: the interface is the
    /// first physical one the path lists, or else the first physical one that is up with
    /// an address (`getifaddrs`). The families come from its addresses.
    static func snapshot(_ path: NWPath) -> NetworkSnapshot {
        let physical: [NWInterface.InterfaceType] = [.wifi, .cellular, .wiredEthernet]
        let interface = path.availableInterfaces.first(where: { physical.contains($0.type) })
        let name = interface?.name ?? PhysicalInterfaces.upInterfaces().first
        guard let name else {
            return NetworkSnapshot(
                interface: nil, ipv4Route: false, ipv4Gateway: nil, ipv6Route: false, ipv6Gateway: nil,
                addresses: [], dnsServers: [])
        }
        var gateway4: String?
        var gateway6: String?
        for g in path.gateways {
            guard case .hostPort(let host, _) = g else { continue }
            switch host {
            case .ipv4(let a): gateway4 = gateway4 ?? "\(a)"
            case .ipv6(let a): gateway6 = gateway6 ?? "\(a)".split(separator: "%").first.map(String.init)
            default: break
            }
        }
        let addresses = PhysicalInterfaces.addresses(of: name)
        let v4 = addresses.contains { !$0.contains(":") }
        let v6 = addresses.contains { $0.contains(":") && !$0.lowercased().hasPrefix("fe80") }
        return NetworkSnapshot(
            interface: name, ipv4Route: v4, ipv4Gateway: gateway4, ipv6Route: v6, ipv6Gateway: gateway6,
            // With prefix lengths: the subnets identify the network.
            addresses: PhysicalInterfaces.prefixedAddresses(of: name), dnsServers: [],
            kind: kind(interface?.type, name: name))
    }

    /// The kind of the interface: its type when the path lists it, otherwise by its name
    /// (`pdp_ip…` is cellular, `en0` Wi-Fi).
    static func kind(_ type: NWInterface.InterfaceType?, name: String) -> NetworkKind {
        switch type {
        case .wifi: return .wifi
        case .cellular: return .cellular
        case .wiredEthernet: return .wired
        default:
            if name.hasPrefix("pdp_ip") { return .cellular }
            return name == "en0" ? .wifi : .other
        }
    }

    /// The MTU in effect on the interface that has `address` (the tunnel's own, after
    /// `setTunnelNetworkSettings`), from the link entry's `if_data`.
    static func interfaceMTU(address: String) -> Int? {
        var list: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&list) == 0, let first = list else { return nil }
        defer { freeifaddrs(list) }
        let entries = Array(sequence(first: first, next: { $0.pointee.ifa_next }))
        let names = Set(entries.map { String(cString: $0.pointee.ifa_name) })
        guard let name = names.first(where: { PhysicalInterfaces.addresses(of: $0).contains(address) }) else { return nil }
        for entry in entries {
            let ifa = entry.pointee
            guard String(cString: ifa.ifa_name) == name, let addr = ifa.ifa_addr,
                Int32(addr.pointee.sa_family) == AF_LINK, let data = ifa.ifa_data
            else { continue }
            return Int(data.assumingMemoryBound(to: if_data.self).pointee.ifi_mtu)
        }
        return nil
    }

}
