import NetworkExtension
import XCTest

/// What the VPN's configuration becomes for each choice about Apple's push service. No app,
/// no VPN: only the values handed to iOS.
final class ApplePushTests: XCTestCase {
    private func defaults() -> UserDefaults {
        let name = "ApplePushTests-" + UUID().uuidString
        let store = UserDefaults(suiteName: name)!
        addTeardownBlock { UserDefaults.standard.removePersistentDomain(forName: name) }
        return store
    }

    func testTheFormerSwitchBecomesAChoice() {
        let store = defaults()
        XCTAssertEqual(ApplePush.read(store), .system)
        store.set(false, forKey: ApplePush.formerKey)
        XCTAssertEqual(ApplePush.read(store), .system)
        store.set(true, forKey: ApplePush.formerKey)
        XCTAssertEqual(ApplePush.read(store), .excluded)
        for choice in ApplePush.allCases {
            choice.write(store)
            XCTAssertEqual(ApplePush.read(store), choice)
            XCTAssertNil(store.object(forKey: ApplePush.formerKey))
        }
    }

    func testSwitchesOfTheConfiguration() {
        let proto = NETunnelProviderProtocol()
        for choice in [ApplePush.system, .everywhere, .excluded, .everywhere, .system] {
            choice.apply(to: proto)
            XCTAssertEqual(proto.includeAllNetworks, choice == .everywhere)
            XCTAssertEqual(proto.excludeAPNs, choice != .everywhere)
            XCTAssertFalse(proto.enforceRoutes)
            XCTAssertTrue(proto.excludeLocalNetworks && proto.excludeCellularServices && proto.excludeDeviceCommunication)
            XCTAssertFalse(choice.apply(to: proto), "nothing left to save")
            XCTAssertEqual(choice.inEffect(proto), choice)
        }
        // Saved before the choice, or let go of: the start goes by what was saved.
        XCTAssertEqual(ApplePush.everywhere.inEffect(proto), .system)
        XCTAssertEqual(ApplePush.everywhere.inEffect(nil), .system)
        ApplePush.everywhere.apply(to: proto)
        XCTAssertEqual(ApplePush.excluded.inEffect(proto), .everywhere)
    }

    private func settings(ipv6: Bool = true) -> NEPacketTunnelNetworkSettings {
        let settings = NEPacketTunnelNetworkSettings(tunnelRemoteAddress: "127.0.0.1")
        let v4 = NEIPv4Settings(addresses: ["172.19.0.1"], subnetMasks: ["255.255.255.252"])
        v4.includedRoutes = [.default()]
        v4.excludedRoutes = [NEIPv4Route(destinationAddress: "10.0.0.0", subnetMask: "255.0.0.0")]
        settings.ipv4Settings = v4
        if ipv6 {
            let v6 = NEIPv6Settings(addresses: ["fd00::1"], networkPrefixLengths: [126])
            v6.includedRoutes = [.default()]
            settings.ipv6Settings = v6
        }
        return settings
    }

    private func routes(_ settings: NEPacketTunnelNetworkSettings) -> (into: [String], around: [String]) {
        let into = (settings.ipv4Settings?.includedRoutes ?? []).map(\.destinationAddress)
            + (settings.ipv6Settings?.includedRoutes ?? []).map(\.destinationAddress)
        let around = (settings.ipv4Settings?.excludedRoutes ?? []).map(\.destinationAddress)
            + (settings.ipv6Settings?.excludedRoutes ?? []).map(\.destinationAddress)
        return (into, around)
    }

    func testPushRoutesGoOneWayOnly() {
        let push = ["17.0.0.0", "2620:149:a44::", "2403:300:a42::", "2403:300:a51::", "2a01:b740:a42::"]
        let plain = settings()
        ApplePush.system.apply(to: plain)
        XCTAssertEqual(routes(plain).into, ["0.0.0.0", "::"])
        XCTAssertEqual(routes(plain).around, ["10.0.0.0"])

        let excluded = settings()
        ApplePush.excluded.apply(to: excluded)
        XCTAssertEqual(routes(excluded).into, ["0.0.0.0", "::"])
        XCTAssertEqual(routes(excluded).around, ["10.0.0.0"] + push)

        // Beside the default route, which stays whole; and over the configuration's own
        // exclusion of the same network.
        let everywhere = settings()
        everywhere.ipv4Settings?.excludedRoutes?.append(NEIPv4Route(destinationAddress: "17.0.0.0", subnetMask: "255.0.0.0"))
        ApplePush.everywhere.apply(to: everywhere)
        XCTAssertEqual(routes(everywhere).into, ["0.0.0.0", "17.0.0.0", "::"] + push.dropFirst())
        XCTAssertEqual(routes(everywhere).around, ["10.0.0.0"])

        let v4 = settings(ipv6: false)
        ApplePush.everywhere.apply(to: v4)
        XCTAssertNil(v4.ipv6Settings)
        XCTAssertEqual(routes(v4).into, ["0.0.0.0", "17.0.0.0"])
    }
}
