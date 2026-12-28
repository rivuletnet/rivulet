import Darwin

/// This machine's own address on the local network.
public enum LocalAddress {
    /// The IPv4 address on the network of `gateway`, or of the first network interface that has one.
    public static func ipv4(gateway: String?) -> String? {
        var list: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&list) == 0 else { return nil }
        defer { freeifaddrs(list) }
        let router = gateway.flatMap(number)
        var first: String?
        var next = list
        while let entry = next?.pointee {
            next = entry.ifa_next
            guard entry.ifa_flags & UInt32(IFF_UP) != 0, entry.ifa_flags & UInt32(IFF_LOOPBACK | IFF_POINTOPOINT) == 0,
                let address = entry.ifa_addr.flatMap(number), address >> 16 != 0xA9FE else { continue }
            let mask = entry.ifa_netmask.flatMap(number) ?? .max
            if let router, router & mask == address & mask { return text(address) }
            first = first ?? text(address)
        }
        return first
    }

    private static func number(_ address: UnsafeMutablePointer<sockaddr>) -> UInt32? {
        guard address.pointee.sa_family == sa_family_t(AF_INET) else { return nil }
        return address.withMemoryRebound(to: sockaddr_in.self, capacity: 1) { UInt32(bigEndian: $0.pointee.sin_addr.s_addr) }
    }

    private static func number(_ text: String) -> UInt32? {
        var address = in_addr()
        return inet_pton(AF_INET, text, &address) == 1 ? UInt32(bigEndian: address.s_addr) : nil
    }

    private static func text(_ address: UInt32) -> String {
        [24, 16, 8, 0].map { String(address >> $0 & 0xFF) }.joined(separator: ".")
    }
}
