import Foundation
import RivuletControl

/// The origin and target the kernel would give a recorded connection that has none.
enum SamplePlace {
    /// A canned connection with an origin and a target: its own, else from its app, process,
    /// name and address.
    static func placed(_ f: Flow) -> Flow {
        var f = f
        if f.origin == nil { f.origin = origin(f) }
        if f.target == nil { f.target = target(f) }
        return f
    }

    private static func origin(_ f: Flow) -> FlowOrigin {
        if f.route.kernel != nil { return .init(key: "other", kind: .rivulet) }
        if let app = f.app, !app.isEmpty { return .init(key: app, kind: .app) }
        if let process = f.process, !process.isEmpty { return .init(key: process, kind: .system) }
        return .init(key: "unknown", kind: .system)
    }

    private static func target(_ f: Flow) -> FlowTarget {
        let host = f.domain ?? HostPort.split(f.destination).host
        if f.domain != nil { return .init(host: host, key: f.registrableDomain ?? host, kind: .domain) }
        if isPrivate(host) { return .init(host: host, key: "lan", kind: .lan) }
        return .init(host: host, key: host, kind: .address)
    }

    private static func isPrivate(_ a: String) -> Bool {
        ["10.", "192.168.", "127.", "169.254.", "fd", "fe80"].contains { a.hasPrefix($0) } || a == "::1"
            || a.range(of: #"^172\.(1[6-9]|2\d|3[01])\."#, options: .regularExpression) != nil
    }
}
