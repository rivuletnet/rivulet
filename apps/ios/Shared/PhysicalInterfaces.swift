import Darwin
import Foundation

enum PhysicalInterfaces {
    /// Physical interfaces that are up and running with an address other than link-local,
    /// Wi-Fi and Ethernet (`en…`) before cellular (`pdp_ip…`).
    static func upInterfaces() -> [String] {
        var list: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&list) == 0, let first = list else { return [] }
        defer { freeifaddrs(list) }
        var names: [String] = []
        for entry in sequence(first: first, next: { $0.pointee.ifa_next }) {
            let ifa = entry.pointee
            let name = String(cString: ifa.ifa_name)
            guard name.hasPrefix("en") || name.hasPrefix("pdp_ip"), !names.contains(name),
                ifa.ifa_flags & UInt32(IFF_UP | IFF_RUNNING) == UInt32(IFF_UP | IFF_RUNNING),
                let addr = ifa.ifa_addr
            else { continue }
            let family = Int32(addr.pointee.sa_family)
            if family == AF_INET { names.append(name) }
            if family == AF_INET6,
                addresses(of: name).contains(where: { !$0.lowercased().hasPrefix("fe80") })
            {
                names.append(name)
            }
        }
        return names.sorted { a, b in a.hasPrefix("en") && !b.hasPrefix("en") }
    }

    /// The interface's addresses with their prefix lengths (`192.168.1.20/24`), from
    /// `getifaddrs`.
    static func prefixedAddresses(of name: String) -> [String] {
        var list: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&list) == 0, let first = list else { return [] }
        defer { freeifaddrs(list) }
        var out: [String] = []
        for entry in sequence(first: first, next: { $0.pointee.ifa_next }) {
            let ifa = entry.pointee
            guard let addr = ifa.ifa_addr, String(cString: ifa.ifa_name) == name,
                let text = numeric(addr)
            else { continue }
            guard let mask = ifa.ifa_netmask else {
                out.append(text)
                continue
            }
            let bits: Int
            switch Int32(addr.pointee.sa_family) {
            case AF_INET:
                bits = mask.withMemoryRebound(to: sockaddr_in.self, capacity: 1) {
                    UInt32(bigEndian: $0.pointee.sin_addr.s_addr).nonzeroBitCount
                }
            default:
                bits = mask.withMemoryRebound(to: sockaddr_in6.self, capacity: 1) {
                    withUnsafeBytes(of: $0.pointee.sin6_addr) { $0.reduce(0) { $0 + $1.nonzeroBitCount } }
                }
            }
            out.append("\(text)/\(bits)")
        }
        return out
    }

    /// An IPv4 or IPv6 address as text, without the zone of a link-local one.
    private static func numeric(_ addr: UnsafeMutablePointer<sockaddr>) -> String? {
        let family = Int32(addr.pointee.sa_family)
        guard family == AF_INET || family == AF_INET6 else { return nil }
        var host = [CChar](repeating: 0, count: Int(NI_MAXHOST))
        let length = socklen_t(family == AF_INET ? MemoryLayout<sockaddr_in>.size : MemoryLayout<sockaddr_in6>.size)
        guard getnameinfo(addr, length, &host, socklen_t(host.count), nil, 0, NI_NUMERICHOST) == 0 else { return nil }
        let text = String(decoding: host.prefix(while: { $0 != 0 }).map { UInt8(bitPattern: $0) }, as: UTF8.self)
        return text.split(separator: "%").first.map(String.init) ?? text
    }

    /// The interface's addresses, from `getifaddrs`.
    static func addresses(of name: String) -> [String] {
        var list: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&list) == 0, let first = list else { return [] }
        defer { freeifaddrs(list) }
        var out: [String] = []
        for entry in sequence(first: first, next: { $0.pointee.ifa_next }) {
            let ifa = entry.pointee
            guard let addr = ifa.ifa_addr, String(cString: ifa.ifa_name) == name else { continue }
            let family = Int32(addr.pointee.sa_family)
            guard family == AF_INET || family == AF_INET6 else { continue }
            var host = [CChar](repeating: 0, count: Int(NI_MAXHOST))
            let length = socklen_t(family == AF_INET ? MemoryLayout<sockaddr_in>.size : MemoryLayout<sockaddr_in6>.size)
            guard getnameinfo(addr, length, &host, socklen_t(host.count), nil, 0, NI_NUMERICHOST) == 0 else { continue }
            let text = String(decoding: host.prefix(while: { $0 != 0 }).map { UInt8(bitPattern: $0) }, as: UTF8.self)
            // Link-local IPv6 carries its zone.
            out.append(text.split(separator: "%").first.map(String.init) ?? text)
        }
        return out
    }
}
