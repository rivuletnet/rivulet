import Darwin
import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI

/// Against a real `rivulet run` (non-TUN, loopback only), whose control socket is given in
/// `RIVULET_E2E_SOCKET`. `Tests/e2e-real-kernel.sh` starts it with `Tests/e2e-kernel.jsonc`: selector
/// `proxy` with members `direct`, `naive-dead` and `block`, and a latency test URL served on
/// loopback.
let e2eSocket = ProcessInfo.processInfo.environment["RIVULET_E2E_SOCKET"]

@MainActor @Suite(.enabled(if: e2eSocket != nil, "set RIVULET_E2E_SOCKET to run"), .serialized)
struct EndToEndTests {
    @Test func showsSwitchesAndTests() async throws {
        let socket = try #require(e2eSocket)
        let store = KernelStore(connection: RPCConnection(transport: UnixSocketTransport(path: socket)))
        store.start()
        #expect(await until(.seconds(5)) { store.status.isOpen && store.groups.contains("proxy") && store.info != nil && !store.summary.components.isEmpty })
        #expect(store.members("proxy") == ["direct", "naive-dead", "block"])
        #expect(store.summary.types["naive-dead"] == "naive")

        // A second client sees what the app changed.
        let observer = RPCConnection(transport: UnixSocketTransport(path: socket))
        await observer.start()

        func kernelState(_ check: (RuntimeState) -> Bool) async -> Bool {
            for _ in 0..<100 {
                if let s = try? await observer.call(Methods.stateGet), check(s) { return true }
                try? await Task.sleep(for: .milliseconds(20))
            }
            return false
        }

        store.select("proxy", "naive-dead")
        #expect(await kernelState { $0.selectors["proxy"] == "naive-dead" })
        // The kernel's selector_changed event reaches the app.
        #expect(await until { store.recent.contains { $0.text.contains("proxy 切换到 naive-dead") } })
        store.select("proxy", "direct")
        #expect(await kernelState { $0.selectors["proxy"] == "direct" })
        #expect(await until { store.recent.contains { $0.text.contains("proxy 切换到 direct") } })

        let before = UInt64(Date().timeIntervalSince1970 * 1000)
        store.test(["proxy"])
        #expect(await until(.seconds(10)) { !store.isTesting("direct") && (store.measured("direct")?.testedAtMs ?? 0) >= before })
        #expect(store.measured("direct")?.coldMs != nil)
        #expect(store.measured("naive-dead")?.error != nil)
        #expect(store.measured("block")?.error?.kind == .blocked)
        #expect(LatencyTone(store.measured("direct")) == .fast)

        store.setMode("global")
        #expect(await until { store.runtime?.mode == "global" })
        #expect(store.modes.first == "rule")
        #expect(await kernelState { $0.mode == "global" })
        // Another client changing the mode reaches the app through `mode_changed`.
        _ = try await observer.call(Methods.modeSet, Mode(mode: "direct"))
        #expect(await until { store.runtime?.mode == "direct" })
        #expect(store.modes == ["rule", "global", "direct"])
        #expect(store.kernelBuild?.isEmpty == false)
        #expect((store.startedAtMs ?? 0) > 0)
        // The kernel's own schema names the types.
        #expect(await until { !store.catalog.isEmpty })
        #expect(store.catalog.label("naive") == "Naive" && store.isDirect("direct"))
        store.setMode("rule")
        #expect(await kernelState { $0.mode == "rule" })

        let model = WindowModel(store: store)
        model.attach()
        #expect(await until(.seconds(5)) { model.stats != nil && !model.minutes.isEmpty })
        #expect((model.stats?.residentBytes ?? 0) > 0)
        // Connections: a real tunnel through the kernel's mixed inbound shows up, is
        // explained, and is closed from the page.
        let tunnel = try openTunnel(port: 17890, to: "127.0.0.1:17880")
        defer { Darwin.close(tunnel) }
        model.page = .connections
        let conns = try #require(model.connections)
        #expect(await until(.seconds(5)) { conns.rows.contains { $0.destination == "127.0.0.1:17880" } })
        let row = try #require(conns.rows.first { $0.destination == "127.0.0.1:17880" })
        #expect(row.outbound == "direct")
        conns.selection = [row.record]
        #expect(await until(.seconds(5)) { conns.explanation?.verdict == .route(outbound: "direct", chain: ["proxy", "direct"]) })
        #expect(store.focusedFlow?.id == row.id)
        conns.close([row])
        // It stays in the table, ended, with why.
        #expect(await until(.seconds(5)) { conns.rows.contains { $0.id == row.id && $0.kind == .ended && $0.ending == "被手动关闭" } })

        // Rules: a temporary rule added from the editor shows up, then is taken back.
        model.page = .rules
        let rules = try #require(model.rules)
        #expect(await until(.seconds(5)) { !rules.list.isEmpty })
        let ruleCount = rules.list.count
        rules.beginNew()
        rules.editing?.draft.name = "e2e temporary"
        rules.editing?.draft.rows = [RuleDraft.Row(field: "domain", text: "e2e.example.com")]
        rules.editing?.mode = .temporary
        rules.schedulePreview()
        #expect(await until(.seconds(5)) { rules.preview != nil })
        rules.commit()
        #expect(await until(.seconds(5)) { rules.list.count == ruleCount + 1 && rules.list.last?.overlay != nil })
        rules.revoke(rules.list.last!)
        #expect(await until(.seconds(5)) { rules.list.count == ruleCount })

        model.page = .logs
        let logs = try #require(model.logs)
        #expect(await until(.seconds(5)) { !logs.entries.isEmpty })
        model.detach()
        await observer.stop()
        await store.connection.stop()
        #expect(store.actionError == nil)
    }
}

/// Opens an HTTP CONNECT tunnel through the kernel's inbound and leaves it idle.
func openTunnel(port: UInt16, to target: String) throws -> Int32 {
    let fd = socket(AF_INET, SOCK_STREAM, 0)
    var addr = sockaddr_in()
    addr.sin_family = sa_family_t(AF_INET)
    addr.sin_port = port.bigEndian
    addr.sin_addr.s_addr = inet_addr("127.0.0.1")
    let ok = withUnsafePointer(to: &addr) {
        $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) }
    }
    guard ok == 0 else { throw SocketError.system(call: "connect", path: "127.0.0.1:\(port)", errno: errno) }
    let request = "CONNECT \(target) HTTP/1.1\r\nHost: \(target)\r\n\r\n"
    _ = request.withCString { write(fd, $0, strlen($0)) }
    var reply = [UInt8](repeating: 0, count: 512)
    _ = read(fd, &reply, reply.count)
    return fd
}
