import Foundation

/// How the app reaches the kernel. The interface hides whether the kernel is a system
/// service behind a Unix socket (way B, implemented here) or a library inside a network
/// extension (way A, later): the views only see calls, events and a status.
public protocol KernelConnection: AnyObject, Sendable {
    /// Status changes and events, for a single consumer.
    var signals: AsyncStream<KernelSignal> { get }
    /// Starts connecting, and reconnecting after every drop, until ``stop()``.
    func start() async
    func stop() async
    /// Calls a method. Calls made while disconnected wait for the connection, within the
    /// timeout.
    func call<P, R>(_ method: RPCMethod<P, R>, _ params: P) async throws -> R
    /// The event kinds to receive. Sent at once when connected and again after every
    /// reconnect; replaces the previous set.
    func subscribe(_ kinds: Set<EventKind>) async
    /// Calls a method that carries a file (`tailscale.file.send`, `tailscale.file.take`),
    /// passing the open descriptor `fd` with the request. The kernel may run as root and
    /// never opens a path it is given, so the app opens the file with its own identity.
    /// The call has a connection of its own, so a long copy holds up nothing else. `fd`
    /// stays the caller's: it may close it once this returns.
    func call<P, R>(_ method: RPCMethod<P, R>, _ params: P, passing fd: Int32, timeout: Duration) async throws -> R
    /// Calls a method that may take long (`daemon.upgrade` answers once the new kernel
    /// serves), on a connection of its own with its own timeout.
    func call<P, R>(_ method: RPCMethod<P, R>, _ params: P, timeout: Duration) async throws -> R
}

extension KernelConnection {
    public func call<R>(_ method: RPCMethod<Empty, R>) async throws -> R {
        try await call(method, Empty())
    }

    /// Normal polling skips the optional memory estimates.
    public func call<R>(_ method: RPCMethod<StatsQuery, R>) async throws -> R {
        try await call(method, StatsQuery())
    }

    /// Calls a method about one configuration, for the one in use.
    public func call<R>(_ method: RPCMethod<ProfileQuery, R>) async throws -> R {
        try await call(method, ProfileQuery())
    }

    public func call<P, R>(_ method: RPCMethod<P, R>, _ params: P, passing fd: Int32, timeout: Duration) async throws -> R {
        throw RpcError(code: ErrorCode.unsupported, message: L("这种连接不能传文件"))
    }

    public func call<P, R>(_ method: RPCMethod<P, R>, _ params: P, timeout: Duration) async throws -> R {
        try await call(method, params)
    }
}

/// A configuration and its facts come in pages: those of a few thousand nodes do not fit in a
/// message.
extension KernelConnection {
    /// The configuration in effect, or that of a version `config.history` lists.
    public func call(_ method: RPCMethod<ConfigQuery, ConfigPage>, generation: UInt64? = nil) async throws -> ConfigView {
        try await ConfigView(pages: { try await self.call(method, ConfigQuery(generation: generation, offset: $0)) })
    }

    public func call(_ method: RPCMethod<ConfigFactsQuery, ConfigFacts>) async throws -> ConfigFacts {
        var all = try await call(method, ConfigFactsQuery())
        while let offset = all.next {
            let page = try await call(method, ConfigFactsQuery(offset: offset))
            guard page.generation == all.generation else {
                all = try await call(method, ConfigFactsQuery())
                continue
            }
            all.facts += page.facts
            all.next = page.next
        }
        return all
    }
}

public enum KernelSignal: Sendable, Equatable {
    case status(ConnectionStatus)
    /// A connection opened and the subscription was sent; state read before is stale.
    case opened
    case update(Update)
}

public enum ConnectionStatus: Sendable, Equatable {
    case stopped
    case connecting
    case open
    /// Waiting before the next attempt; `reason` says why the last one ended.
    case retrying(reason: String)

    public var isOpen: Bool { self == .open }
}

/// One established connection carrying whole JSON-RPC messages.
public protocol MessageChannel: Sendable {
    /// Messages as they arrive; finishes when the peer closes, throws on errors.
    var messages: AsyncThrowingStream<Data, any Error> { get }
    /// Sends one message (without a delimiter).
    func send(_ message: Data) async throws
    /// Sends one message with the open descriptor `fd` attached (`SCM_RIGHTS`).
    func send(_ message: Data, passing fd: Int32) async throws
    func close()
}

extension MessageChannel {
    public func send(_ message: Data, passing fd: Int32) async throws {
        throw RpcError(code: ErrorCode.unsupported, message: L("这种连接不能传文件"))
    }
}

/// Opens message channels to a kernel: the transport part of a ``KernelConnection``.
public protocol KernelTransport: Sendable {
    func open() async throws -> any MessageChannel
}

extension ConfigView {
    /// Put together from the pages `config.get` answers with, each from an offset on.
    public init(pages: @Sendable (UInt64) async throws -> ConfigPage) async throws {
        var text = "", revision = "", offset: UInt64 = 0
        while true {
            let page = try await pages(offset)
            if offset == 0 {
                (text, revision) = ("", page.revision)
            } else if page.revision != revision {
                // It changed in between.
                offset = 0
                continue
            }
            text += page.text
            guard let next = page.next else {
                self = try JSONDecoder().decode(ConfigView.self, from: Data(text.utf8))
                return
            }
            offset = next
        }
    }
}
