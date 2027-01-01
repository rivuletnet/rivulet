import Foundation
import NetworkExtension

/// What the VPN does with Apple's push service (APNs), as the settings offer it. One value
/// decides both the switches of the saved configuration, which start the VPN without the
/// app (on demand, Settings, Shortcuts), and the routes the extension declares.
enum ApplePush: String, CaseIterable, Identifiable {
    /// Its addresses stay out of the tunnel.
    case excluded
    /// As iOS does it: into the tunnel on Wi-Fi, around it on cellular.
    case system
    /// Into the tunnel on cellular too.
    case everywhere

    var id: Self { self }

    var title: String {
        switch self {
        case .excluded: phoneText("Bypass VPN")
        case .system: phoneText("System default")
        case .everywhere: phoneText("Include cellular")
        }
    }

    /// The networks Apple asks firewalls to let through for APNs
    /// (https://support.apple.com/102266).
    static let ipv4 = [(address: "17.0.0.0", mask: "255.0.0.0")]
    static let ipv6 = ["2620:149:a44::", "2403:300:a42::", "2403:300:a51::", "2a01:b740:a42::"].map { (address: $0, prefix: 48) }

    // MARK: The choice

    static let key = "applePush"
    /// The switch before the choice had three values.
    static let formerKey = "excludeAPNs"

    static func read(_ store: UserDefaults) -> ApplePush {
        store.string(forKey: key).flatMap(ApplePush.init(rawValue:)) ?? (store.bool(forKey: formerKey) ? .excluded : .system)
    }

    func write(_ store: UserDefaults) {
        store.set(rawValue, forKey: Self.key)
        store.removeObject(forKey: Self.formerKey)
    }

    // MARK: The configuration

    /// Sets the protocol's switches, all of them explicitly rather than left unset. Only
    /// `everywhere` takes all networks: iOS then drops what would leave outside the tunnel
    /// while the VPN is not connected. Local networks, cellular services and device
    /// communication stay out either way, and routes are not enforced, which would leave
    /// the extension's own sockets no way around the tunnel. Returns whether anything
    /// changed, to save it then.
    @discardableResult
    func apply(to proto: NEVPNProtocol) -> Bool {
        var changed = false
        func set(_ key: ReferenceWritableKeyPath<NEVPNProtocol, Bool>, _ value: Bool) {
            if proto[keyPath: key] != value {
                proto[keyPath: key] = value
                changed = true
            }
        }
        set(\.includeAllNetworks, self == .everywhere)
        set(\.excludeAPNs, self != .everywhere)
        set(\.enforceRoutes, false)
        set(\.excludeLocalNetworks, true)
        set(\.excludeCellularServices, true)
        set(\.excludeDeviceCommunication, true)
        return changed
    }

    /// What holds for a VPN started with `proto`: the configuration may have been saved
    /// before the choice changed, or have been let go of (``VPNSwitch/letGo()``).
    func inEffect(_ proto: NEVPNProtocol?) -> ApplePush {
        if let proto, proto.includeAllNetworks, !proto.excludeAPNs { return .everywhere }
        return self == .excluded ? .excluded : .system
    }

    // MARK: The routes

    /// Adds the push networks to the routes into the tunnel or to the ones around it, never
    /// to both. `everywhere` needs them beside the default route: on cellular, iOS 27 sends
    /// push into the tunnel only where a route names its addresses. The default route stays
    /// whole, which the extension's own sockets need.
    func apply(to settings: NEPacketTunnelNetworkSettings) {
        guard self != .system else { return }
        let push4 = Self.ipv4.map { NEIPv4Route(destinationAddress: $0.address, subnetMask: $0.mask) }
        let push6 = Self.ipv6.map { NEIPv6Route(destinationAddress: $0.address, networkPrefixLength: NSNumber(value: $0.prefix)) }
        if let v4 = settings.ipv4Settings {
            let into = (v4.includedRoutes ?? []).filter { route in !push4.contains { $0.same(route) } }
            let around = (v4.excludedRoutes ?? []).filter { route in !push4.contains { $0.same(route) } }
            v4.includedRoutes = self == .everywhere ? into + push4 : into
            v4.excludedRoutes = self == .excluded ? around + push4 : around
        }
        if let v6 = settings.ipv6Settings {
            let into = (v6.includedRoutes ?? []).filter { route in !push6.contains { $0.same(route) } }
            let around = (v6.excludedRoutes ?? []).filter { route in !push6.contains { $0.same(route) } }
            v6.includedRoutes = self == .everywhere ? into + push6 : into
            v6.excludedRoutes = self == .excluded ? around + push6 : around
        }
    }
}

private extension NEIPv4Route {
    func same(_ other: NEIPv4Route) -> Bool {
        destinationAddress == other.destinationAddress && destinationSubnetMask == other.destinationSubnetMask
    }
}

private extension NEIPv6Route {
    func same(_ other: NEIPv6Route) -> Bool {
        destinationAddress == other.destinationAddress && destinationNetworkPrefixLength == other.destinationNetworkPrefixLength
    }
}
