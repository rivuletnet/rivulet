import Darwin
import Foundation
import Testing

@testable import RivuletControl

/// A stand-in daemon on a Unix socket: newline-delimited JSON, one handler per request.
final class FakeServer: @unchecked Sendable {
    typealias Handler = @Sendable (_ request: [String: Any], _ reply: @escaping @Sendable (Any) -> Void) -> Void

    let path: String
    private let listener: Int32
    private let lock = NSLock()
    private var clients: [Int32] = []
    private var handler: Handler
    private(set) var requests: [[String: Any]] = []
    private(set) var connections = 0

    init(path given: String? = nil, handler: @escaping Handler) throws {
        path = given ?? NSTemporaryDirectory() + "rv-\(UUID().uuidString.prefix(8)).sock"
        self.handler = handler
        listener = socket(AF_UNIX, SOCK_STREAM, 0)
        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        let bytes = Array(path.utf8)
        withUnsafeMutableBytes(of: &addr.sun_path) { raw in
            raw.copyBytes(from: bytes)
            raw[bytes.count] = 0
        }
        let bound = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                bind(listener, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        guard bound == 0, listen(listener, 8) == 0 else { throw SocketError.system(call: "bind", path: path, errno: errno) }
        Thread.detachNewThread { [self] in acceptLoop() }
    }

    deinit {
        dropClients()
        Darwin.close(listener)
        unlink(path)
    }

    func setHandler(_ h: @escaping Handler) {
        lock.withLock { handler = h }
    }

    var received: [[String: Any]] { lock.withLock { requests } }
    var connectionCount: Int { lock.withLock { connections } }

    func methods() -> [String] { received.compactMap { $0["method"] as? String } }

    /// Closes every client connection, as a daemon that exits would.
    func dropClients() {
        lock.withLock {
            for c in clients { Darwin.shutdown(c, SHUT_RDWR); Darwin.close(c) }
            clients = []
        }
    }

    /// Sends a raw message to every client.
    func push(_ message: Any) {
        let data = try! JSONSerialization.data(withJSONObject: message) + Data("\n".utf8)
        lock.withLock {
            for c in clients { _ = data.withUnsafeBytes { write(c, $0.baseAddress, $0.count) } }
        }
    }

    private func acceptLoop() {
        while true {
            let c = accept(listener, nil, nil)
            if c < 0 { return }
            var on: Int32 = 1
            setsockopt(c, SOL_SOCKET, SO_NOSIGPIPE, &on, socklen_t(MemoryLayout<Int32>.size))
            lock.withLock {
                clients.append(c)
                connections += 1
            }
            Thread.detachNewThread { [self] in serve(c) }
        }
    }

    /// Descriptors clients passed (`SCM_RIGHTS`), in arrival order.
    private(set) var passed: [Int32] = []

    func takePassed() -> Int32? {
        lock.withLock { passed.isEmpty ? nil : passed.removeFirst() }
    }

    /// Reads with `recvmsg`, keeping any descriptor that comes along.
    private func receive(_ c: Int32, into chunk: inout [UInt8]) -> Int {
        var control = [UInt8](repeating: 0, count: 64)
        let count = chunk.count
        let n = chunk.withUnsafeMutableBytes { buf in
            control.withUnsafeMutableBytes { ctl in
                var iov = iovec(iov_base: buf.baseAddress, iov_len: count)
                return withUnsafeMutablePointer(to: &iov) { iovp in
                    var msg = msghdr(
                        msg_name: nil, msg_namelen: 0, msg_iov: iovp, msg_iovlen: 1, msg_control: ctl.baseAddress,
                        msg_controllen: socklen_t(ctl.count), msg_flags: 0)
                    let n = recvmsg(c, &msg, 0)
                    if n > 0, msg.msg_controllen >= 16 {
                        let level = ctl.load(fromByteOffset: 4, as: Int32.self)
                        let type = ctl.load(fromByteOffset: 8, as: Int32.self)
                        if level == SOL_SOCKET, type == SCM_RIGHTS {
                            let fd = ctl.load(fromByteOffset: 12, as: Int32.self)
                            lock.withLock { passed.append(fd) }
                        }
                    }
                    return n
                }
            }
        }
        return n
    }

    private func serve(_ c: Int32) {
        var buffer = Data()
        var chunk = [UInt8](repeating: 0, count: 4096)
        while true {
            let n = receive(c, into: &chunk)
            if n <= 0 { return }
            buffer.append(contentsOf: chunk[0..<n])
            while let nl = buffer.firstIndex(of: UInt8(ascii: "\n")) {
                let line = buffer[buffer.startIndex..<nl]
                buffer = Data(buffer[(nl + 1)...])
                guard let req = try? JSONSerialization.jsonObject(with: line) as? [String: Any] else { continue }
                let h = lock.withLock {
                    requests.append(req)
                    return handler
                }
                let id = req["id"] as? Int
                h(req) { result in
                    var msg: [String: Any] = ["jsonrpc": "2.0", "id": id.map { $0 as Any } ?? NSNull()]
                    if let r = result as? [String: Any], let e = r["__error"] { msg["error"] = e } else { msg["result"] = result }
                    let data = try! JSONSerialization.data(withJSONObject: msg) + Data("\n".utf8)
                    _ = data.withUnsafeBytes { write(c, $0.baseAddress, $0.count) }
                }
            }
        }
    }
}

/// Answers `daemon.info` and `events.subscribe` like the daemon.
let standardHandler: FakeServer.Handler = { req, reply in
    switch req["method"] as? String {
    case "daemon.info": reply(["version": "0.0.0", "generation": 3, "features": []])
    case "events.subscribe": reply([String: Any]())
    case "selector.select": reply(["__error": ["code": -32003, "message": "no such member"]])
    default: break  // never answered
    }
}

/// Collects signals from a connection in the background.
actor SignalLog {
    private(set) var signals: [KernelSignal] = []
    func add(_ s: KernelSignal) { signals.append(s) }

    func wait(timeout: Duration = .seconds(5), until: ([KernelSignal]) -> Bool) async -> Bool {
        let deadline = ContinuousClock.now + timeout
        while ContinuousClock.now < deadline {
            if until(signals) { return true }
            try? await Task.sleep(for: .milliseconds(10))
        }
        return until(signals)
    }
}

func collect(_ conn: RPCConnection) -> SignalLog {
    let log = SignalLog()
    Task {
        for await s in conn.signals { await log.add(s) }
    }
    return log
}

func eventually(_ timeout: Duration = .seconds(5), _ condition: () -> Bool) async -> Bool {
    let deadline = ContinuousClock.now + timeout
    while ContinuousClock.now < deadline {
        if condition() { return true }
        try? await Task.sleep(for: .milliseconds(10))
    }
    return condition()
}

let fast = RPCConnection.Options(timeout: .seconds(2), retryMin: .milliseconds(20), retryMax: .milliseconds(80))

@Suite(.serialized) struct RPCConnectionTests {
    @Test func callsAndDecodesResults() async throws {
        let server = try FakeServer(handler: standardHandler)
        let conn = RPCConnection(transport: UnixSocketTransport(path: server.path), options: fast)
        await conn.subscribe([.selectorChanged, .traffic])
        await conn.start()
        let info = try await conn.call(Methods.daemonInfo)
        #expect(info.generation == 3)
        // The subscription goes out first, always with an explicit list.
        let first = server.received.first
        #expect(first?["method"] as? String == "events.subscribe")
        #expect((first?["params"] as? [String: Any])?["kinds"] as? [String] == ["selector_changed", "traffic"])
        await conn.stop()
    }

    /// What waits for the network is answered when it is done, after what was asked later.
    @Test func answersFindTheirRequestsInAnyOrder() async throws {
        let server = try FakeServer(handler: standardHandler)
        server.setHandler { [server] req, reply in
            guard req["method"] as? String == "insight.icon" else { return standardHandler(req, reply) }
            let asked = server.received.filter { $0["method"] as? String == "insight.icon" }
            guard asked.count == 2 else { return }
            for request in asked.reversed() {
                let domain = (request["params"] as? [String: Any])?["service"] as? String ?? ""
                server.push(["jsonrpc": "2.0", "id": request["id"] ?? 0, "result": ["domain": domain]])
            }
        }
        let conn = RPCConnection(transport: UnixSocketTransport(path: server.path), options: fast)
        await conn.start()
        async let one = conn.call(Methods.insightIcon, InsightIconQuery(service: "one.example"))
        async let two = conn.call(Methods.insightIcon, InsightIconQuery(service: "two.example"))
        let (first, second) = try await (one, two)
        #expect(first.domain == "one.example" && second.domain == "two.example")
        await conn.stop()
    }

    @Test func passesFilesOnAConnectionOfTheirOwn() async throws {
        let server = try FakeServer(handler: standardHandler)
        server.setHandler { [server] req, reply in
            switch req["method"] as? String {
            case "tailscale.file.take":
                guard let fd = server.takePassed() else { return reply(["__error": ["code": -32602, "message": "no file"]]) }
                let text = Data("hello from the kernel".utf8)
                _ = text.withUnsafeBytes { write(fd, $0.baseAddress, $0.count) }
                close(fd)
                reply(["size": text.count])
            default: standardHandler(req, reply)
            }
        }
        let conn = RPCConnection(transport: UnixSocketTransport(path: server.path), options: fast)
        await conn.start()
        _ = try await conn.call(Methods.daemonInfo)
        let before = server.connectionCount
        let path = NSTemporaryDirectory() + "rv-take-\(UUID().uuidString.prefix(8))"
        defer { unlink(path) }
        let fd = open(path, O_WRONLY | O_CREAT | O_EXCL, 0o600)
        #expect(fd >= 0)
        let taken = try await conn.call(
            Methods.tailscaleFileTake, TaildropTake(filename: "a.txt"), passing: fd, timeout: .seconds(5))
        close(fd)
        #expect(taken.size == 21)
        #expect(try String(contentsOfFile: path, encoding: .utf8) == "hello from the kernel")
        #expect(server.connectionCount == before + 1)
        // Errors come back as usual.
        server.setHandler { req, reply in reply(["__error": ["code": -32003, "message": "no waiting file"]]) }
        let fd2 = open(path, O_WRONLY)
        await #expect(throws: RpcError.self) {
            _ = try await conn.call(Methods.tailscaleFileTake, TaildropTake(filename: "b"), passing: fd2, timeout: .seconds(5))
        }
        close(fd2)
        await conn.stop()
    }

    @Test func reportsErrors() async throws {
        let server = try FakeServer(handler: standardHandler)
        let conn = RPCConnection(transport: UnixSocketTransport(path: server.path), options: fast)
        await conn.start()
        await #expect {
            try await conn.call(Methods.selectorSelect, Selection(group: "proxy", member: "x"))
        } throws: { ($0 as? RpcError)?.code == ErrorCode.notFound }
        await conn.stop()
    }

    @Test func timesOut() async throws {
        let server = try FakeServer(handler: standardHandler)
        let conn = RPCConnection(
            transport: UnixSocketTransport(path: server.path),
            options: .init(timeout: .milliseconds(200), retryMin: .milliseconds(20), retryMax: .milliseconds(80)))
        await conn.start()
        await #expect {
            try await conn.call(Methods.statsGet)
        } throws: { ($0 as? RpcError)?.code == ErrorCode.timeout }
        await conn.stop()
    }

    /// Stopping and starting again ends a long wait between attempts (`KernelStore.reconnect`).
    @Test func connectsAtOnceWhenStartedAgain() async throws {
        let path = NSTemporaryDirectory() + "rv-\(UUID().uuidString.prefix(8)).sock"
        let conn = RPCConnection(
            transport: UnixSocketTransport(path: path),
            options: .init(timeout: .seconds(5), retryMin: .seconds(60), retryMax: .seconds(60)))
        let log = collect(conn)
        await conn.start()
        #expect(await log.wait { $0.contains { if case .status(.retrying) = $0 { true } else { false } } })
        let server = try FakeServer(path: path, handler: standardHandler)
        await conn.stop()
        await conn.start()
        #expect(await log.wait { $0.contains(.opened) })
        #expect(try await conn.call(Methods.daemonInfo).generation == 3)
        #expect(server.connectionCount == 1)
        await conn.stop()
    }

    @Test func oneFailedRequestKeepsTheConnection() async throws {
        let server = try FakeServer(handler: standardHandler)
        server.setHandler { req, reply in
            switch req["method"] as? String {
            // What a kernel answers when the reply does not fit in a message.
            case "flows.list":
                reply(["__error": ["code": -32005, "message": "Message too large", "params": [:], "reason_code": "rpc.message_too_large"]])
            case "stats.get": reply(["unexpected": true])  // does not decode
            case "logs.read": break  // never answered: times out
            default: standardHandler(req, reply)
            }
        }
        let conn = RPCConnection(
            transport: UnixSocketTransport(path: server.path),
            options: .init(timeout: .milliseconds(300), retryMin: .milliseconds(20), retryMax: .milliseconds(80)))
        let log = collect(conn)
        await conn.start()
        _ = try await conn.call(Methods.daemonInfo)
        await #expect {
            try await conn.call(Methods.flowsList, FlowPage(limit: 2000, scope: .closed))
        } throws: { ($0 as? RpcError)?.reasonCode?.rawValue == "rpc.message_too_large" }
        await #expect {
            try await conn.call(Methods.statsGet)
        } throws: { ($0 as? RpcError)?.code == -32700 }
        await #expect {
            try await conn.call(Methods.logsRead, LogQuery())
        } throws: { ($0 as? RpcError)?.code == ErrorCode.timeout }
        #expect(try await conn.call(Methods.daemonInfo).generation == 3)
        #expect(server.connectionCount == 1)
        #expect(await log.signals.filter { $0 == .opened }.count == 1)
        #expect(await conn.status == .open)
        await conn.stop()
    }

    @Test func readsFlowsInPagesThatFit() async throws {
        // 1300 flows; a reply of more than 300 does not fit.
        let count = 1300
        @Sendable func flow(_ id: Int) -> [String: Any] {
            [
                "destination": "192.0.2.1:443", "download_rate": 0, "downloaded_bytes": 0, "generation": 1, "id": id,
                "inbound": "tun-in", "network": "tcp", "route": ["outbound": "direct", "reason": "final", "selectors": [Any]()],
                "source": "172.19.0.1:50000", "started_ms": 1, "state": "closed", "upload_rate": 0, "uploaded_bytes": 0,
            ]
        }
        let server = try FakeServer(handler: standardHandler)
        server.setHandler { req, reply in
            guard req["method"] as? String == "flows.list", let p = req["params"] as? [String: Any] else {
                return standardHandler(req, reply)
            }
            let offset = p["offset"] as? Int ?? 0
            let limit = p["limit"] as? Int ?? 100
            if limit > 300 { return reply(["__error": ["code": -32005, "message": "Message too large"]]) }
            reply(["flows": (1...count).dropFirst(offset).prefix(limit).map(flow), "total": count])
        }
        let conn = RPCConnection(transport: UnixSocketTransport(path: server.path), options: fast)
        await conn.start()
        let list = try await conn.flows(FlowPage(limit: 2000, scope: .closed))
        #expect(list.flows.map(\.id) == Array(1...1300))
        #expect(list.total == 1300)
        let limits = server.received.filter { $0["method"] as? String == "flows.list" }
            .compactMap { ($0["params"] as? [String: Any])?["limit"] as? Int }
        // 500 does not fit, 250 does; a short page is the last.
        #expect(limits == [500, 250, 250, 250, 250, 250, 250])
        #expect(server.connectionCount == 1)
        await conn.stop()
    }

    @Test func deliversEvents() async throws {
        let server = try FakeServer(handler: standardHandler)
        let conn = RPCConnection(transport: UnixSocketTransport(path: server.path), options: fast)
        let log = collect(conn)
        await conn.start()
        _ = try await conn.call(Methods.daemonInfo)
        server.push([
            "jsonrpc": "2.0", "method": "events.notification",
            "params": ["event": ["generation": 3, "kind": "selector_changed", "data": ["group": "proxy", "member": "b"]]],
        ])
        server.push(["jsonrpc": "2.0", "method": "events.notification", "params": ["lost": 2]])
        let expected = Update.event(Notice(payload: .selectorChanged(Selection(group: "proxy", member: "b")), generation: 3))
        #expect(await log.wait { $0.contains(.update(expected)) && $0.contains(.update(.lost(2))) })
        await conn.stop()
    }

    @Test func waitsForTheKernelAndReconnects() async throws {
        // Nothing listens yet: the client keeps retrying and reports why.
        let missing = NSTemporaryDirectory() + "rv-missing-\(UUID().uuidString.prefix(6)).sock"
        let conn = RPCConnection(transport: UnixSocketTransport(path: missing), options: fast)
        let log = collect(conn)
        await conn.start()
        #expect(
            await log.wait {
                $0.contains { if case .status(.retrying(let r)) = $0 { r.contains("Rivulet 没有运行") } else { false } }
            })
        await conn.stop()

        let server = try FakeServer(handler: standardHandler)
        let conn2 = RPCConnection(transport: UnixSocketTransport(path: server.path), options: fast)
        let log2 = collect(conn2)
        await conn2.subscribe([.tailscaleStatus])
        await conn2.start()
        _ = try await conn2.call(Methods.daemonInfo)
        server.dropClients()
        #expect(await log2.wait { $0.filter { $0 == .opened }.count >= 2 })
        #expect(server.connectionCount >= 2)
        // The subscription is sent again on the new connection.
        #expect(await eventually { server.methods().filter { $0 == "events.subscribe" }.count >= 2 })
        let info = try await conn2.call(Methods.daemonInfo)
        #expect(info.version == "0.0.0")
        await conn2.stop()
        #expect(await log2.wait { $0.last == .status(.stopped) })
    }

    @Test func failsCallsInFlightWhenTheConnectionDrops() async throws {
        let server = try FakeServer(handler: standardHandler)
        let conn = RPCConnection(transport: UnixSocketTransport(path: server.path), options: fast)
        await conn.start()
        _ = try await conn.call(Methods.daemonInfo)
        let pending = Task { try await conn.call(Methods.statsGet) }  // never answered
        #expect(await eventually { server.methods().contains("stats.get") })
        server.dropClients()
        await #expect {
            try await pending.value
        } throws: { ($0 as? RpcError)?.code == ErrorCode.disconnected }
        await conn.stop()
    }

    @Test func queuesCallsUntilConnected() async throws {
        let path = NSTemporaryDirectory() + "rv-\(UUID().uuidString.prefix(8)).sock"
        let conn = RPCConnection(transport: UnixSocketTransport(path: path), options: fast)
        await conn.start()
        let info = Task { try await conn.call(Methods.daemonInfo) }
        try await Task.sleep(for: .milliseconds(100))
        // The kernel appears at the same path; the queued call goes out once connected.
        let late = try FakeServer(path: path, handler: standardHandler)
        #expect(try await info.value.generation == 3)
        _ = late
        await conn.stop()
    }

    /// A kernel older than the app refuses a subscription for one kind it does not know.
    @Test func subscribesWithoutTheKindsAnOlderKernelRefuses() async throws {
        let server = try FakeServer(handler: standardHandler)
        server.setHandler { req, reply in
            guard req["method"] as? String == "events.subscribe" else { return standardHandler(req, reply) }
            let kinds = (req["params"] as? [String: Any])?["kinds"] as? [String] ?? []
            if kinds.contains("agent_changes") {
                reply(["__error": ["code": -32602, "message": "unknown variant `agent_changes`, expected one of `flow_opened`, `flow_closed`"]])
            } else { reply([String: Any]()) }
        }
        let conn = RPCConnection(transport: UnixSocketTransport(path: server.path), options: fast)
        await conn.subscribe([.selectorChanged, .agentChanges])
        await conn.start()
        _ = try await conn.call(Methods.daemonInfo)
        #expect(await eventually { server.methods().filter { $0 == "events.subscribe" }.count == 2 })
        let last = server.received.last { $0["method"] as? String == "events.subscribe" }
        #expect((last?["params"] as? [String: Any])?["kinds"] as? [String] == ["selector_changed"])
        await conn.stop()
    }

    @Test func resubscribesWhenKindsChange() async throws {
        let server = try FakeServer(handler: standardHandler)
        let conn = RPCConnection(transport: UnixSocketTransport(path: server.path), options: fast)
        await conn.subscribe([.selectorChanged])
        await conn.start()
        _ = try await conn.call(Methods.daemonInfo)
        await conn.subscribe([.selectorChanged, .traffic])
        await conn.subscribe([.selectorChanged, .traffic])  // unchanged: nothing sent
        #expect(await eventually { server.methods().filter { $0 == "events.subscribe" }.count == 2 })
        try await Task.sleep(for: .milliseconds(50))
        let subs = server.received.filter { $0["method"] as? String == "events.subscribe" }
        #expect(subs.count == 2)
        #expect((subs.last?["params"] as? [String: Any])?["kinds"] as? [String] == ["selector_changed", "traffic"])
        await conn.stop()
    }
}
