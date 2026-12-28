import Foundation
import RivuletControl
import Testing

@testable import RivuletKit

/// The connections half: what its rows say and how they sort, and one connection's details.
@Suite struct InsightConnectionsTests {
    static func flow(_ json: String) -> Flow {
        try! JSONDecoder().decode(Flow.self, from: Data(json.utf8))
    }

    /// A connection with an origin and a target; `extra` adds JSON fields.
    static func row(
        id: UInt64, app: String = "com.spotify.client", site: String = "spotifycdn.com", host: String? = nil,
        outbound: String = "company-naive", state: String = "established", bytes: UInt64 = 1000, started: UInt64 = 1_000,
        extra: String = ""
    ) -> FlowRow {
        let h = host ?? "audio.\(site)"
        let kind = app == "unknown" ? "system" : "app"
        let json = """
            {"id": \(id), "destination": "\(h):443", "domain": "\(h)", "domain_source": "fakeip", "download_rate": 0,
             "downloaded_bytes": \(bytes), "uploaded_bytes": 0, "upload_rate": 0, "generation": 1, "inbound": "tun-in",
             "network": "tcp", "source": "[fd00::7]:52256", "started_ms": \(started), "state": "\(state)",
             "route": {"outbound": "\(outbound)", "reason": "final", "selectors": [{"group": "proxy", "member": "\(outbound)"}]},
             "origin": {"kind": "\(kind)", "key": "\(app)"}, "target": {"kind": "domain", "key": "\(site)", "host": "\(h)"}
             \(extra.isEmpty ? "" : ", " + extra)}
            """
        return FlowRow(flow: flow(json))
    }

    @Test func originsAndWaysOutHaveNames() {
        // Without a name of its own, an app takes the kernel's.
        let named = FlowOrigin(key: "com.apple.python3", kind: .app, name: "Python")
        #expect(InsightConnections.name(named) == "Python")
        #expect(InsightConnections.name(named) { _ in "Mine" } == "Mine")
        #expect(InsightConnections.name(FlowOrigin(key: "unknown", kind: .system)) == "未知进程")
        #expect(InsightConnections.name(FlowOrigin(key: "rule_sets", kind: .rivulet)) == "Rivulet · 规则集")
        #expect(InsightConnections.name(FlowTarget(key: "lan", kind: .lan)) == "局域网")
        #expect(InsightConnections.exit(Self.row(id: 1, outbound: "direct"), role: .direct) == "直连")
        #expect(InsightConnections.exit(Self.row(id: 1, outbound: "专线"), role: .direct) == "专线")
        #expect(InsightConnections.exit(Self.row(id: 2, outbound: "", state: "rejected"), role: nil) == "拦截")
    }

    /// The app went on over TCP: nobody was refused anything, and none of the kernel's English shows.
    @Test @MainActor func quicGivenUpForTCPIsNoRefusal() {
        func refused(_ code: String, outbound: String) -> FlowRow {
            Self.row(id: 1, outbound: outbound, state: "rejected", extra: """
                "ended_ms": 3000, "rejection": {"reason": "QUIC is unreachable through 'jp' (observation 2)", "cause": "observation",
                                                "code": "\(code)", "params": {"observation": 2}, "method": "default"}
                """)
        }
        let row = refused("route.quic_unreachable", outbound: "jp"), trace = LinkTrace(row)
        #expect(row.fellBack && row.rule == "—" && row.ending == "这条路径的 QUIC 不通，让应用改走 TCP")
        #expect(trace.status == .all && trace.exit.id == .exit("jp") && trace.exit.title == "jp")
        #expect(InsightConnections.Show.all.admits(row) && !InsightConnections.Show.rejected.admits(row))
        let sheet = FlowFacts.sheet(row, .init(role: .node))
        #expect(sheet.header.state.title == "改走 TCP")
        #expect(sheet.sections.first { $0.title == "出口" }?.summary == .name("jp"))
        // Another refusal stays one.
        let none = refused("route.no_route", outbound: "")
        #expect(!none.fellBack && none.rule == "—" && LinkTrace(none).status == .rejected && LinkTrace(none).exit.title == "拦截")
        #expect(InsightConnections.Show.rejected.admits(none))
    }

    // MARK: Details

    static let outbound = try! JSONDecoder().decode(InsightOutbound.self, from: Data("""
        {"outbound": "company-naive", "ended": 10, "failed": 0, "routes": [],
         "tcp": {"down_bytes": 0, "flows": 0, "open": 0, "up_bytes": 0}, "udp": {"down_bytes": 0, "flows": 0, "open": 0, "up_bytes": 0},
         "node_rtt": {"median_ms": 180, "p90_ms": 200, "samples": 10,
                      "reference": {"median_ms": 190, "p10_ms": 160, "p90_ms": 240, "samples": 500}}}
        """.utf8))

    @Test func firstByteLightsTheLongestAndMarksTheSlow() {
        let r = Self.row(id: 1, extra: #""timing": {"node_rtt_ms": 172, "site_estimated": true, "first_download_ms": 238, "wait": {"routing_ms": 0.5, "node_ms": 172, "site_ms": 65.5}}"#)
        let sheet = FlowFacts.sheet(r, .init(role: .node, outbound: Self.outbound, from: "Spotify"))
        let first = sheet.sections.first { $0.title == "首字节" }!
        #expect(first.summary == .figure(.init("238", "ms")))
        #expect(first.rows.map(\.key) == ["匹配规则", "到节点", "到网站"])
        #expect(first.rows[1].tone == .top)
        #expect(first.rows[2].mark == "估算")
        #expect(first.tone == .plain)
        let slow = Self.row(id: 2, extra: #""timing": {"node_rtt_ms": 250, "first_download_ms": 400}"#)
        func exit(_ row: FlowRow) -> FlowFacts.Section { FlowFacts.sheet(row, .init(role: .node, outbound: Self.outbound)).sections.first { $0.title == "出口" }! }
        #expect(exit(r).tone == .plain && exit(r).rows.last?.key == "往返" && exit(r).rows.last?.usual == "平时 190 ms")
        #expect(exit(slow).tone == .warn && exit(slow).rows.last?.tone == .warn)
        #expect(sheet.header.from == "Spotify" && sheet.header.title == "spotifycdn.com" && sheet.header.state == .active)
    }

    @Test func sessionIdentityDoesNotImplyReuse() {
        for (reused, mode) in [(false, "新建"), (true, "复用")] {
            let flow = Self.row(id: 1, extra: """
                "timing": {"reused": \(reused)},
                "detail": {"session": {"id": 4, "established_ms": 900000, "flows": 1}}
                """)
            let sheet = FlowFacts.sheet(flow, .init(role: .node))
            let exit = sheet.sections.first { $0.title == "出口" }
            guard case .text(let text) = exit?.rows.first(where: { $0.key == "会话" })?.value else {
                Issue.record("Missing session")
                return
            }
            #expect(text.hasPrefix(mode))
        }
    }

    @Test func blocksGiveTheirConclusionAndOnlyWhatTheKernelGave() {
        let r = Self.row(id: 1, state: "closed", extra: """
            "ended_ms": 1000000, "process": "Spotify Helper",
            "timing": {"node_rtt_ms": 172, "reused": true},
            "transfer": {"path": {"source": "session", "rtt_ms": 179, "base_rtt_ms": 172, "queue_ms": 7,
                                  "out_segments": 1000, "out_retransmitted": 0, "in_segments": 1000, "in_out_of_order": 89}},
            "detail": {"remote": "203.0.113.10:443", "pid": 3057,
                       "process_path": "/Applications/Spotify.app/Contents/Frameworks/Spotify Helper.app/Contents/MacOS/Spotify Helper",
                       "handshake": {"sni": "audio.spotifycdn.com", "alpn": ["h2", "http/1.1"]},
                       "session": {"id": 4, "established_ms": 900000, "flows": 4}, "closed_by": "client", "dropped": "app upload: connection reset",
                       "dns": {"fakeip": {"queried_ms": 999000, "query_type": "A"}}}
            """)
        let sheet = FlowFacts.sheet(r, .init(role: .node, from: "Spotify", rule: "兜底规则"))
        func section(_ t: String) -> FlowFacts.Section? { sheet.sections.first { $0.title == t } }
        let exit = section("出口")!
        #expect(exit.summary == .name("company-naive"))
        #expect(exit.rows.map(\.key) == ["规则", "节点地址", "会话", "往返"])
        #expect(exit.rows[0].value == .text("兜底规则 › proxy"))
        #expect(exit.rows[1].value == .mono("203.0.113.10:443"))
        let path = section("链路")!
        #expect(path.tone == .warn && path.rows.map(\.key) == ["排队", "重传", "乱序"])
        #expect(path.rows[1].value == .text("0.0%") && path.rows[2].tone == .warn)
        let origin = section("来源")!
        #expect(origin.summary == .named("Spotify Helper", small: "3057"))
        #expect(origin.rows[0].value == .path(short: "Spotify.app", full: r.detail!.processPath!))
        #expect(origin.rows[1].value == .labelled("TUN", mono: "[fd00::7]:52256"))
        let target = section("目标")!
        #expect(target.summary == .name("audio.spotifycdn.com"))
        // The server name repeats the host: only the protocols.
        #expect(target.rows.map(\.key) == ["端口", "握手", "域名来自"])
        #expect(target.rows[1].value == .text("TLS · h2, http/1.1"))
        let time = section("时间")!
        #expect(time.rows.map(\.key) == ["开始", "结束", "断开方", "原始原因"])
        #expect(time.rows[2].value == .text("App 先关"))
        #expect(sheet.header.state == .ended && sheet.header.failure == nil)
        // Nothing of its first byte is known.
        #expect(section("首字节") == nil)
    }

    @Test func aFailureSaysWhereAndTheKernelsWords() {
        let r = Self.row(id: 1, state: "closed", extra: """
            "ended_ms": 2000, "timing": {"node_rtt_ms": 170, "failed_stage": "confirm", "wait": {"node_ms": 170}},
            "end": {"reason": "error", "error": "remote download: connection aborted"}
            """)
        let sheet = FlowFacts.sheet(r, .init(role: .node))
        #expect(sheet.header.state == .failed)
        #expect(sheet.header.failure?.words == "节点连网站时断开")
        #expect(sheet.header.failure?.raw == "对方一侧中断 · connection aborted")
        #expect(sheet.header.down == nil)
        let first = sheet.sections.first { $0.title == "首字节" }!
        #expect(first.rows.last?.tone == .bad && first.rows.last?.value == .text("断开"))
        #expect(sheet.sections.first { $0.title == "时间" }?.rows.map(\.key) == ["开始"])
    }

    @Test func directShowsTheSiteLegAndItsAddress() {
        let r = Self.row(id: 1, outbound: "direct", extra: #""timing": {"connect_ms": 15, "first_download_ms": 101, "wait": {"site_ms": 15, "processing_ms": 86}}, "detail": {"remote": "[2001:db8::d]:80"}"#)
        let sheet = FlowFacts.sheet(r, .init(role: .direct))
        #expect(sheet.sections.first { $0.title == "首字节" }?.rows.map(\.key) == ["到网站", "网站处理"])
        #expect(sheet.sections.first { $0.title == "出口" }?.summary == .name("直连"))
        #expect(sheet.sections.first { $0.title == "出口" }?.rows.map(\.key) == ["规则"])
        #expect(sheet.sections.first { $0.title == "目标" }?.rows.first?.value == .mono("2001:db8::d"))
        #expect(FlowFacts.shortPath("/usr/bin/curl") == "curl")
        #expect(FlowFacts.duration(1_037_000) == .init("17 分 17", "秒"))
    }
}
