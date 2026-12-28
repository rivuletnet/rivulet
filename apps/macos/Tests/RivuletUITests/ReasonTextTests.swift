import Foundation
import RivuletControl
import Testing

@testable import RivuletKit

@Suite struct ReasonTextTests {
    /// Each param the code table names, with a value of its type.
    static let sampleParams: [String: JSONValue] = [
        "current_generation": .number(7), "path": .string("outbounds[0].server"), "line": .number(3), "column": .number(5),
        "side": .string("download"), "io_kind": .string("connection reset"), "rule": .number(3), "rule_name": .string("ads"),
        "limit": .number(1024), "outbound": .string("block"), "network": .string("udp"), "timeout_ms": .number(5000),
        "method": .string("drop"), "rcode": .string("SERVFAIL"), "stage": .string("connect"), "interface": .string("utun9"),
        "kind": .string("node"), "location": .string("/proxies/7"), "status": .number(503), "limit_bytes": .number(16_777_216),
        "rule_set": .string("cn"), "tag": .string("hk"), "port": .number(27843), "device": .string("iPhone"), "profile": .string("日常"),
        "last_seen_ms": .number(1_766_304_840_000), "name": .string("home"),
        "overlay": .number(2), "group": .string("proxy"), "member": .string("hk"), "by": .string("iPhone"),
        "endpoint": .string("office"), "map_source": .string("live"), "first_rules": .array([.string("#2"), .string("#4 nas")]),
    ]

    @Test func anOfflineDeviceSaysWhenItWasLastSeen() throws {
        let seen = try #require(Calendar.current.date(from: DateComponents(year: 2026, month: 12, day: 21, hour: 8, minute: 14)))
        let params: [String: JSONValue] = ["device": .string("nas"), "last_seen_ms": .number(seen.timeIntervalSince1970 * 1000)]
        #expect(ReasonText.phrase(.tailscalePeerOffline, params) == "nas 离线 · 上次在线 12月21日 08:14")
        #expect(ReasonText.phrase(.tailscalePeerOffline, ["device": .string("nas"), "last_seen_ms": .null]) == "nas 离线")
        #expect(FlowRow.failure(.error, "connect: timeout", code: .tailscalePeerOffline, params: params) == "对方离线")
    }

    /// Every code the generated bindings know has words in every language, with and without
    /// its params.
    @Test func everyCodeHasWords() {
        for code in ReasonCode.knownCases {
            let phrase = ReasonText.phrase(code, Self.sampleParams)
            #expect(phrase?.isEmpty == false, "\(code.rawValue) has no words")
            #expect(phrase?.contains("{") != true, "\(code.rawValue): \(phrase ?? "")")
            // Without params a part is left out, never filled with nothing.
            let bare = ReasonText.phrase(code, [:])
            #expect(bare?.isEmpty != true && bare?.contains("{") != true, "\(code.rawValue): \(bare ?? "")")
        }
        #expect(ReasonCode.knownCases.count > 100)
    }

    @Test func paramsAreFilledIn() {
        func text(_ code: ReasonCode, _ params: [String: JSONValue]) -> String { ReasonText.text(code, params, message: "x") }
        #expect(text(.configTailnetRoute, Self.sampleParams) == "Tailscale 目标默认走端点 office · 先判断 #2、#4 nas")
        #expect(text(.configTailnetDns, ["endpoint": .string("office"), "first_rules": .array([])]) == "默认由端点 office 的 MagicDNS 回答")
        #expect(text(.dnsTimeout, ["timeout_ms": .number(5000)]) == "DNS 超时 · 5 s")
        #expect(text(.dnsTimeout, ["timeout_ms": .number(800)]) == "DNS 超时 · 800 ms")
        #expect(text(.downloadTimeout, ["timeout_ms": .number(1500)]) == "下载超时 · 1.5 s")
        #expect(text(.latencyTimeout, ["stage": .string("tls"), "timeout_ms": .number(5000)]) == "握手超时 · 5 s")
        #expect(text(.diagnoseProbeTimeout, ["stage": .string("connect_node"), "timeout_ms": .number(10_000)]) == "连节点超时 · 10 s")
        #expect(text(.routeRuleRejected, ["rule": .number(3), "rule_name": .string("ads")]) == "规则拦截 · #4 ads")
        #expect(text(.routeRuleRejected, ["rule": .null, "rule_name": .null]) == "规则拦截 · 默认")
        #expect(text(.flowRelayFailed, ["side": .string("upload"), "io_kind": .string("broken pipe")]) == "上传 · 连接已断")
        #expect(text(.downloadStatus, ["status": .number(404)]) == "HTTP 404")
        #expect(text(.downloadTooLarge, ["limit_bytes": .number(16_777_216)]) == "文件太大 · 上限 16.8 MB")
        #expect(text(.serviceHandoverIncompatible, ["running_handover_version": .number(1), "new_handover_version": .number(2)])
            == "交接版本不同 · 1 → 2")
        #expect(text(.serviceHandoverIncompatible, [:]) == "交接版本不同")
        #expect(text(.routeUnsupported, ["network": .string("udp")]) == "出站不支持 · UDP")
        #expect(text(.configInvalidValue, ["path": .string("dns.servers"), "line": .number(3), "column": .number(5)]) == "第 3 行 · 值无效 · dns.servers")
        // A missing param leaves its part out.
        #expect(text(.dnsTimeout, [:]) == "DNS 超时")
    }

    @Test func unknownCodesShowTheMessage() {
        #expect(ReasonText.text(.unknown("future.code"), [:], message: "something new") == "something new")
        #expect(ReasonText.text(nil, nil, message: "from an older kernel") == "from an older kernel")
        let f = DiagnoseFailure(class: .dns, code: .unknown("dns.future"), message: "lookup failed", params: [:])
        #expect(f.reasonText == "lookup failed" && f.reasonHelp == nil)
        let known = DiagnoseFailure(class: .dns, code: .dnsFailed, message: "lookup failed", params: [:])
        #expect(known.reasonText == "DNS 失败" && known.reasonHelp == "lookup failed")
    }

    @Test func callErrors() {
        #expect(RpcError(code: -32004, message: "not supported", reasonCode: .rpcUnsupported).reasonText == "内核不支持")
        #expect(
            RpcError(code: -32002, message: "outbounds[0]: missing server", reasonCode: .rpcInvalidConfig).reasonText
                == "配置无效：outbounds[0]: missing server")
        // What the kernel sends: the message says nothing, the diagnostics what is wrong.
        let found: JSONValue = .object(["diagnostics": .array([.object([
            "line": .number(3), "column": .number(5), "path": .string("/nodes/0/server"), "message": .string("invalid port"),
        ])])])
        #expect(
            RpcError(code: -32002, data: found, message: "Invalid configuration", reasonCode: .rpcInvalidConfig).reasonText
                == "配置无效：/nodes/0/server: invalid port")
        #expect(RpcError(code: ErrorCode.forbidden, message: "forbidden").reasonText == "没有权限")
        // One that says who does not allow what says it.
        let follow = RpcError(
            code: ErrorCode.forbidden, message: "forbidden", params: ["device": .string("书房的 Mac"), "here": .string("iPhone")],
            reasonCode: .followNotAllowed)
        #expect(follow.reasonText == "书房的 Mac 没有打开允许跟随")
        #expect(RpcError(code: -32000, message: "older kernel").reasonText == "older kernel")
    }

    @Test func flowsEndAndAreRefusedInWords() {
        #expect(FlowRow.endLabel(.error, "upload: connection reset") == "出错：upload: connection reset")
        #expect(
            FlowRow.endLabel(.error, "download: broken pipe", code: .flowRelayFailed, params: ["side": .string("download"), "io_kind": .string("broken pipe")])
                == "下载 · 连接已断")
        #expect(
            FlowRow.endLabel(
                .error, "app upload: connection reset", code: .flowRelayFailed,
                params: ["side": .string("upload"), "peer": .string("app"), "io_kind": .string("connection reset")])
                == "App 端 · 上传 · 连接被重置")
        #expect(FlowRow.rejectLabel(.rule, .drop, code: .routeRuleRejected, params: ["rule": .number(3)]) == "规则拦截（丢弃）")
        #expect(FlowRow.rejectLabel(.flowLimit, .default, code: .routeFlowLimit, params: ["limit": .number(4096)]) == "超过连接数上限 · 4096")
        #expect(FlowRow.rejectedRule(.routeRuleRejected, ["rule": .number(3), "rule_name": .string("ads")], reason: "rule 3 (ads)") == "ads")
        #expect(FlowRow.rejectedRule(.routeRuleRejected, ["rule": .number(3), "rule_name": .null], reason: "rule 4") == "规则 4")
        #expect(FlowRow.rejectedRule(.routeBlocked, ["outbound": .string("block")], reason: "rule 2 (ads)") == "ads")
        #expect(FlowRow.rejectedRule(nil, nil, reason: "rule 2 (ads)") == nil)
    }

    @Test func importSkipsSayWhy() {
        let lines = ImportPlan.skippedLines(SampleKernel.importPreview)
        #expect(lines.map(\.reason) == ["协议不支持 · ssr", "不支持", "不能按来源地区匹配"])
        #expect(lines.map(\.kind) == ["节点", "组", "SRC-GEOIP,CN"])
        #expect(lines.map(\.name) == ["香港 09", "流媒体", "/rules/46"])
        #expect(lines[0].help == "unsupported protocol ssr")
        let skip = Skip(code: .subscriptionUnsupportedType, example: "vmess://…", index: 3, params: [:], reason: .unsupportedType)
        #expect(ImportPlan.skippedLines([skip]) == [ImportPlan.SkippedLine(name: "#3", kind: "节点", reason: "协议不支持", help: "vmess://…")])
    }
}
