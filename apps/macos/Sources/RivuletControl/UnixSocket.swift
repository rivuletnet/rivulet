import Darwin
import Foundation

public enum SocketError: Error, LocalizedError, Equatable {
    /// None of the candidate paths exists: the kernel is not running.
    case notFound([String])
    case pathTooLong(String)
    case system(call: String, path: String, errno: Int32)
    case messageTooLarge

    public var errorDescription: String? {
        switch self {
        case .notFound:
            L("Rivulet 没有运行")
        case .pathTooLong(let path):
            L("socket 路径太长：%@", path)
        case .system(let call, let path, let code):
            switch code {
            case ECONNREFUSED: L("Rivulet 没有运行")
            case EACCES, EPERM: L("无权限：%@（control.unix_users）", path)
            default: L("%@ %@ 失败：%@", call, path, String(cString: strerror(code)))
            }
        case .messageTooLarge:
            L("收到的消息太大")
        }
    }
}

/// Connects to a kernel's control socket, resolving the path again on every attempt so a
/// kernel that starts later, or a changed setting, is picked up.
public struct UnixSocketTransport: KernelTransport {
    public let candidates: @Sendable () -> [String]

    public init(candidates: @escaping @Sendable () -> [String]) {
        self.candidates = candidates
    }

    public init(path: String) {
        self.candidates = { [path] }
    }

    public func open() async throws -> any MessageChannel {
        let paths = candidates()
        guard let path = paths.first(where: { access($0, F_OK) == 0 }) else {
            throw SocketError.notFound(paths)
        }
        return try UnixSocketChannel.connect(path: path)
    }
}

/// A connected `AF_UNIX` stream socket speaking newline-delimited JSON, as the daemon does
/// (`crates/control/src/frame.rs`). Reads are driven by a dispatch source, so an idle
/// connection costs no wakeups.
public final class UnixSocketChannel: MessageChannel, @unchecked Sendable {
    /// Largest message accepted from the daemon; its own limit is 1 MiB by default.
    static let messageLimit = 16 * 1024 * 1024

    public let messages: AsyncThrowingStream<Data, any Error>
    public let path: String
    private let continuation: AsyncThrowingStream<Data, any Error>.Continuation
    private let fd: Int32
    // Reads, writes and closing all run here, so the descriptor is never used after close.
    private let queue: DispatchQueue
    private let source: DispatchSourceRead
    private var partial = Data()
    private var closed = false
    private var chunk = [UInt8](repeating: 0, count: 64 * 1024)

    public static func connect(path: String) throws -> UnixSocketChannel {
        var addr = sockaddr_un()
        let bytes = Array(path.utf8)
        guard bytes.count < MemoryLayout.size(ofValue: addr.sun_path) else { throw SocketError.pathTooLong(path) }
        let fd = socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else { throw SocketError.system(call: "socket", path: path, errno: errno) }
        var on: Int32 = 1
        setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &on, socklen_t(MemoryLayout<Int32>.size))
        addr.sun_family = sa_family_t(AF_UNIX)
        addr.sun_len = UInt8(MemoryLayout<sockaddr_un>.size)
        withUnsafeMutableBytes(of: &addr.sun_path) { raw in
            raw.copyBytes(from: bytes)
            raw[bytes.count] = 0
        }
        let result = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                Darwin.connect(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        if result != 0 {
            let code = errno
            Darwin.close(fd)
            throw SocketError.system(call: "connect", path: path, errno: code)
        }
        return UnixSocketChannel(fd: fd, path: path)
    }

    private init(fd: Int32, path: String) {
        self.fd = fd
        self.path = path
        queue = DispatchQueue(label: "rivulet.control-socket", qos: .utility)
        (messages, continuation) = AsyncThrowingStream.makeStream(of: Data.self)
        source = DispatchSource.makeReadSource(fileDescriptor: fd, queue: queue)
        source.setEventHandler { [unowned self] in self.readAvailable() }
        source.setCancelHandler { [fd, continuation] in
            Darwin.close(fd)
            continuation.finish()
        }
        continuation.onTermination = { [weak self] _ in self?.close() }
        source.activate()
    }

    private func readAvailable() {
        let n = chunk.withUnsafeMutableBytes { Darwin.read(fd, $0.baseAddress, $0.count) }
        if n == 0 {
            finish(nil)
            return
        }
        if n < 0 {
            if errno == EAGAIN || errno == EINTR { return }
            finish(SocketError.system(call: "read", path: path, errno: errno))
            return
        }
        var start = 0
        chunk.withUnsafeBytes { buf in
            for i in 0..<n where buf[i] == UInt8(ascii: "\n") {
                partial.append(buf.baseAddress!.advanced(by: start).assumingMemoryBound(to: UInt8.self), count: i - start)
                if !partial.isEmpty { continuation.yield(partial) }
                partial = Data()
                start = i + 1
            }
            partial.append(buf.baseAddress!.advanced(by: start).assumingMemoryBound(to: UInt8.self), count: n - start)
        }
        if partial.count > Self.messageLimit { finish(SocketError.messageTooLarge) }
    }

    private func finish(_ error: (any Error)?) {
        guard !closed else { return }
        closed = true
        if let error { continuation.finish(throwing: error) }
        source.cancel()
    }

    public func send(_ message: Data) async throws {
        try await withCheckedThrowingContinuation { (done: CheckedContinuation<Void, any Error>) in
            queue.async { [self] in
                guard !closed else {
                    done.resume(throwing: SocketError.system(call: "write", path: path, errno: EPIPE))
                    return
                }
                var frame = message
                frame.append(UInt8(ascii: "\n"))
                let failure: Int32? = frame.withUnsafeBytes { buf in
                    var sent = 0
                    while sent < buf.count {
                        let n = Darwin.write(fd, buf.baseAddress!.advanced(by: sent), buf.count - sent)
                        if n < 0 {
                            if errno == EINTR { continue }
                            return errno
                        }
                        sent += n
                    }
                    return nil
                }
                if let failure {
                    done.resume(throwing: SocketError.system(call: "write", path: path, errno: failure))
                } else {
                    done.resume()
                }
            }
        }
    }

    public func send(_ message: Data, passing descriptor: Int32) async throws {
        try await withCheckedThrowingContinuation { (done: CheckedContinuation<Void, any Error>) in
            queue.async { [self] in
                guard !closed else {
                    done.resume(throwing: SocketError.system(call: "sendmsg", path: path, errno: EPIPE))
                    return
                }
                var frame = message
                frame.append(UInt8(ascii: "\n"))
                if let failure = Self.send(frame, on: fd, passing: descriptor) {
                    done.resume(throwing: SocketError.system(call: "sendmsg", path: path, errno: failure))
                } else {
                    done.resume()
                }
            }
        }
    }

    /// Writes `frame` to `socket` with `descriptor` attached to its first bytes; answers the
    /// errno of a failure. Darwin's `CMSG_*` macros do not come through to Swift: a
    /// `cmsghdr` is 12 bytes and its data is aligned to 4, so one descriptor needs 16.
    static func send(_ frame: Data, on socket: Int32, passing descriptor: Int32) -> Int32? {
        let header = MemoryLayout<cmsghdr>.size
        let space = header + MemoryLayout<Int32>.size
        var control = [UInt8](repeating: 0, count: space)
        control.withUnsafeMutableBytes { raw in
            raw.storeBytes(of: socklen_t(space), toByteOffset: 0, as: socklen_t.self)
            raw.storeBytes(of: SOL_SOCKET, toByteOffset: 4, as: Int32.self)
            raw.storeBytes(of: SCM_RIGHTS, toByteOffset: 8, as: Int32.self)
            raw.storeBytes(of: descriptor, toByteOffset: header, as: Int32.self)
        }
        return frame.withUnsafeBytes { buf -> Int32? in
            var sent = 0
            while sent == 0 {
                var iov = iovec(iov_base: UnsafeMutableRawPointer(mutating: buf.baseAddress), iov_len: buf.count)
                let n = control.withUnsafeMutableBytes { ctl in
                    withUnsafeMutablePointer(to: &iov) { iovp in
                        var msg = msghdr(
                            msg_name: nil, msg_namelen: 0, msg_iov: iovp, msg_iovlen: 1,
                            msg_control: ctl.baseAddress, msg_controllen: socklen_t(ctl.count), msg_flags: 0)
                        return sendmsg(socket, &msg, 0)
                    }
                }
                if n < 0 {
                    if errno == EINTR { continue }
                    return errno
                }
                sent = n
            }
            while sent < buf.count {
                let n = Darwin.write(socket, buf.baseAddress!.advanced(by: sent), buf.count - sent)
                if n < 0 {
                    if errno == EINTR { continue }
                    return errno
                }
                sent += n
            }
            return nil
        }
    }

    public func close() {
        queue.async { [self] in finish(nil) }
    }
}

/// Where the app looks for the control socket, following the kernel's own rules
/// (`crates/cli/src/paths.rs`, `socket_candidates`): an explicit path wins; otherwise the
/// current user's runtime directory, then the system service's.
public enum SocketLocator {
    public static let fileName = "control.sock"
    public static let systemSocket = "/var/run/rivulet/control.sock"

    public static func candidates(override: String?, environment: [String: String]) -> [String] {
        if let override, !override.isEmpty { return [(override as NSString).expandingTildeInPath] }
        if let dir = absolute(environment["RIVULET_RUNTIME_DIR"]) {
            return [(dir as NSString).appendingPathComponent(fileName)]
        }
        let base = absolute(environment["XDG_RUNTIME_DIR"]) ?? absolute(environment["TMPDIR"]) ?? "/tmp"
        let user = ((base as NSString).appendingPathComponent("rivulet") as NSString)
            .appendingPathComponent(fileName)
        return user == systemSocket ? [user] : [user, systemSocket]
    }

    private static func absolute(_ path: String?) -> String? {
        guard let path, path.hasPrefix("/") else { return nil }
        return path
    }
}
