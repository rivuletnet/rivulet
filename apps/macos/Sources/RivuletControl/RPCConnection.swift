import Foundation

/// JSON-RPC 2.0 over a ``KernelTransport``: requests with timeouts, the event subscription,
/// and reconnection with backoff. The same protocol the command line and the web panel use.
public actor RPCConnection: KernelConnection {
    public struct Options: Sendable {
        /// Per-request timeout.
        public var timeout: Duration = .seconds(15)
        /// First and longest delay between reconnection attempts.
        public var retryMin: Duration = .milliseconds(500)
        public var retryMax: Duration = .seconds(15)

        public init(timeout: Duration = .seconds(15), retryMin: Duration = .milliseconds(500), retryMax: Duration = .seconds(15)) {
            self.timeout = timeout
            self.retryMin = retryMin
            self.retryMax = retryMax
        }
    }

    private struct Pending {
        let method: String
        let frame: Data
        var sent: Bool
        let reply: CheckedContinuation<Data, any Error>
        var timer: Task<Void, Never>?
    }

    public nonisolated let signals: AsyncStream<KernelSignal>
    private let emit: AsyncStream<KernelSignal>.Continuation
    private let transport: any KernelTransport
    private let options: Options
    private var channel: (any MessageChannel)?
    private var runner: Task<Void, Never>?
    private var sending: Task<Void, Never>?
    private var pending: [Int: Pending] = [:]
    private var nextID = 1
    private var kinds: Set<EventKind> = []
    /// The subscription not answered yet, and the kinds this kernel has refused: an older one
    /// refuses a whole subscription for one kind it does not know.
    private var subscribing: Int?
    private var refused: Set<String> = []
    private(set) var status: ConnectionStatus = .stopped
    /// Consecutive failed attempts since the last open connection.
    public private(set) var attempts = 0

    public init(transport: any KernelTransport, options: Options = Options()) {
        self.transport = transport
        self.options = options
        (signals, emit) = AsyncStream.makeStream(of: KernelSignal.self, bufferingPolicy: .bufferingNewest(256))
    }

    deinit {
        emit.finish()
    }

    public func start() {
        guard runner == nil else { return }
        attempts = 0
        runner = Task { await self.run() }
    }

    public func stop() {
        runner?.cancel()
        runner = nil
        channel?.close()
        channel = nil
        sending = nil
        setStatus(.stopped)
        failAll(sentOnly: false, message: L("连接已关闭"))
    }

    public func subscribe(_ kinds: Set<EventKind>) {
        guard kinds != self.kinds else { return }
        self.kinds = kinds
        if status == .open { sendSubscription() }
    }

    public func call<P, R>(_ method: RPCMethod<P, R>, _ params: P) async throws -> R {
        let id = nextID
        nextID += 1
        let frame = try JSONEncoder().encode(Request(id: id, method: method.name, params: params))
        let data = try await withCheckedThrowingContinuation { (reply: CheckedContinuation<Data, any Error>) in
            pending[id] = Pending(method: method.name, frame: frame, sent: false, reply: reply, timer: nil)
            let timeout = options.timeout
            pending[id]?.timer = Task { [weak self] in
                try? await Task.sleep(for: timeout)
                if !Task.isCancelled { await self?.expire(id) }
            }
            flush()
        }
        do {
            return try JSONDecoder().decode(Response<R>.self, from: data).result
        } catch {
            throw RpcError(code: -32700, message: L("%@ 的返回无法解析：%@", method.name, error))
        }
    }

    public func call<P, R>(_ method: RPCMethod<P, R>, _ params: P, passing fd: Int32, timeout: Duration) async throws -> R {
        try await oneShot(method, params, passing: fd, timeout: timeout)
    }

    public func call<P, R>(_ method: RPCMethod<P, R>, _ params: P, timeout: Duration) async throws -> R {
        try await oneShot(method, params, passing: nil, timeout: timeout)
    }

    /// One request on a connection of its own, which closes after the answer.
    private func oneShot<P, R>(_ method: RPCMethod<P, R>, _ params: P, passing fd: Int32?, timeout: Duration) async throws -> R {
        let channel = try await transport.open()
        defer { channel.close() }
        let frame = try JSONEncoder().encode(Request(id: 1, method: method.name, params: params))
        if let fd { try await channel.send(frame, passing: fd) } else { try await channel.send(frame) }
        let data = try await withThrowingTaskGroup(of: Data.self) { group in
            group.addTask {
                for try await message in channel.messages {
                    if let head = try? JSONDecoder().decode(Envelope.self, from: message), head.id == 1 {
                        return message
                    }
                }
                throw RpcError(code: ErrorCode.disconnected, message: L("与 Rivulet 的连接断开了"))
            }
            group.addTask {
                try await Task.sleep(for: timeout)
                throw RpcError(code: ErrorCode.timeout, message: L("%@ 超时", method.name))
            }
            let first = try await group.next()!
            group.cancelAll()
            return first
        }
        if let error = try JSONDecoder().decode(Envelope.self, from: data).error { throw error }
        do {
            return try JSONDecoder().decode(Response<R>.self, from: data).result
        } catch {
            throw RpcError(code: -32700, message: L("%@ 的返回无法解析：%@", method.name, error))
        }
    }

    // MARK: - Connection loop

    private func run() async {
        while !Task.isCancelled {
            setStatus(.connecting)
            var reason = L("连接已断开")
            do {
                let channel = try await transport.open()
                if Task.isCancelled {
                    channel.close()
                    break
                }
                self.channel = channel
                attempts = 0
                refused = []
                setStatus(.open)
                sendSubscription()
                flush()
                emit.yield(.opened)
                for try await message in channel.messages {
                    receive(message)
                }
            } catch {
                reason = (error as? LocalizedError)?.errorDescription ?? "\(error)"
            }
            // `stop` closed the channel; what is there now belongs to the next `start`.
            if Task.isCancelled { break }
            channel?.close()
            channel = nil
            sending = nil
            // Requests already on the wire will never be answered by this connection.
            failAll(sentOnly: true, message: L("与 Rivulet 的连接断开了"))
            attempts += 1
            setStatus(.retrying(reason: reason))
            try? await Task.sleep(for: retryDelay())
        }
    }

    func retryDelay() -> Duration {
        let exponent = min(attempts - 1, 10)
        let base = min(options.retryMax, options.retryMin * (1 << max(exponent, 0)))
        return base * Double.random(in: 0.75...1.25)
    }

    private func setStatus(_ s: ConnectionStatus) {
        guard status != s else { return }
        status = s
        emit.yield(.status(s))
    }

    private func sendSubscription() {
        // An empty list means "everything but traffic and logs" to the daemon, so the list
        // is always explicit.
        let id = nextID
        nextID += 1
        subscribing = id
        let known = kinds.filter { !refused.contains($0.rawValue) }
        let params = Subscribe(kinds: known.sorted { $0.rawValue < $1.rawValue })
        guard let frame = try? JSONEncoder().encode(Request(id: id, method: Methods.eventsSubscribe.name, params: params))
        else { return }
        enqueue(frame, id: nil)
    }

    /// Sends frames one after another, in the order they were queued.
    private func enqueue(_ frame: Data, id: Int?) {
        guard let channel else { return }
        let previous = sending
        sending = Task { [weak self] in
            await previous?.value
            do {
                try await channel.send(frame)
            } catch {
                if let id { await self?.fail(id, code: ErrorCode.disconnected, message: L("与 Rivulet 的连接断开了")) }
            }
        }
    }

    private func flush() {
        guard status == .open, channel != nil else { return }
        for (id, p) in pending.sorted(by: { $0.key < $1.key }) where !p.sent {
            pending[id]?.sent = true
            enqueue(p.frame, id: id)
        }
    }

    private func expire(_ id: Int) {
        guard let p = pending.removeValue(forKey: id) else { return }
        p.reply.resume(throwing: RpcError(code: ErrorCode.timeout, message: L("%@ 超时", p.method)))
    }

    private func fail(_ id: Int, code: Int32, message: String) {
        guard let p = pending.removeValue(forKey: id) else { return }
        p.timer?.cancel()
        p.reply.resume(throwing: RpcError(code: code, message: message))
    }

    private func failAll(sentOnly: Bool, message: String) {
        for (id, p) in pending where !sentOnly || p.sent {
            fail(id, code: ErrorCode.disconnected, message: message)
        }
    }

    /// The kind a kernel says it does not know: "unknown variant `agent_changes`, expected …".
    static func unknownKind(_ message: String) -> String? {
        message.firstMatch(of: /unknown variant `([^`]+)`/).map { String($0.1) }
    }

    private func receive(_ data: Data) {
        // A batch arrives as an array; the daemon answers single requests singly.
        if data.first == UInt8(ascii: "[") {
            guard let items = try? JSONSerialization.jsonObject(with: data) as? [Any] else { return }
            for item in items {
                if let d = try? JSONSerialization.data(withJSONObject: item) { receive(d) }
            }
            return
        }
        guard let head = try? JSONDecoder().decode(Envelope.self, from: data) else { return }
        if head.method == "events.notification" {
            if let n = try? JSONDecoder().decode(Notification.self, from: data) {
                emit.yield(.update(n.params))
            }
            return
        }
        if let id = head.id, id == subscribing {
            subscribing = nil
            if let error = head.error, let name = Self.unknownKind(error.message), refused.insert(name).inserted {
                sendSubscription()
            }
            return
        }
        guard let id = head.id, let p = pending.removeValue(forKey: id) else { return }
        p.timer?.cancel()
        if let error = head.error {
            p.reply.resume(throwing: error)
        } else {
            p.reply.resume(returning: data)
        }
    }
}

private struct Request<P: Encodable>: Encodable {
    let jsonrpc = "2.0"
    let id: Int
    let method: String
    let params: P
}

private struct Envelope: Decodable {
    let id: Int?
    let method: String?
    let error: RpcError?
}

private struct Response<R: Decodable>: Decodable {
    let result: R
}

private struct Notification: Decodable {
    let params: Update
}
