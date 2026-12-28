import Darwin

/// Looks for the control socket NetworkExtension opened in this process.
enum UtunDescriptor {
    // Darwin's sys/kern_control.h, sys/sys_domain.h and net/if_utun.h.
    // The iOS SDK exposes the calls but omits these declarations.
    private static let controlAddressSize = 32
    private static let controlNameSize = 96
    private static let controlAddressKind: UInt16 = 2
    private static let controlProtocol: Int32 = 2
    private static let controlInfo: UInt = 0xc0644e03
    private static let interfaceNameOption: Int32 = 2

    /// Borrows the unique matching descriptor. The provider keeps ownership.
    static func find() -> (fd: Int32, name: String)? {
        var limit = rlimit()
        guard getrlimit(RLIMIT_NOFILE, &limit) == 0, let end = Int32(exactly: limit.rlim_cur) else {
            return nil
        }
        var utunID: UInt32?
        var candidate: (Int32, String)?
        for fd in 0..<end {
            guard let peerID = peerControlID(fd) else { continue }
            if utunID == nil { utunID = lookupUtunID(fd) }
            guard peerID == utunID, let name = interfaceName(fd) else { continue }
            guard candidate == nil else { return nil }
            candidate = (fd, name)
        }
        return candidate
    }

    private static func peerControlID(_ fd: Int32) -> UInt32? {
        var address = sockaddr_storage()
        var length = socklen_t(MemoryLayout.size(ofValue: address))
        let result = withUnsafeMutablePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { getpeername(fd, $0, &length) }
        }
        guard result == 0, length == controlAddressSize, address.ss_family == AF_SYSTEM else {
            return nil
        }
        return withUnsafeBytes(of: &address) { bytes in
            // sockaddr_ctl: length and family, 16-bit kind, then 32-bit control ID.
            guard bytes.loadUnaligned(fromByteOffset: 2, as: UInt16.self) == controlAddressKind else {
                return nil
            }
            return bytes.loadUnaligned(fromByteOffset: 4, as: UInt32.self)
        }
    }

    private static func lookupUtunID(_ fd: Int32) -> UInt32? {
        // ctl_info: 32-bit control ID and a zero-terminated 96-byte name.
        let nameOffset = MemoryLayout<UInt32>.size
        var info = [UInt8](repeating: 0, count: nameOffset + controlNameSize)
        let name = "com.apple.net.utun_control".utf8
        info.replaceSubrange(nameOffset..<(nameOffset + name.count), with: name)
        return info.withUnsafeMutableBytes { bytes in
            guard ioctl(fd, controlInfo, bytes.baseAddress!) == 0 else { return nil }
            return bytes.loadUnaligned(as: UInt32.self)
        }
    }

    private static func interfaceName(_ fd: Int32) -> String? {
        var name = [UInt8](repeating: 0, count: Int(IFNAMSIZ))
        var length = socklen_t(name.count)
        let result = name.withUnsafeMutableBytes {
            getsockopt(fd, controlProtocol, interfaceNameOption, $0.baseAddress, &length)
        }
        guard result == 0, let end = name.prefix(Int(length)).firstIndex(of: 0), end > 0 else {
            return nil
        }
        return String(validating: name[..<end], as: UTF8.self)
    }
}
