import Foundation
import RivuletControl
import Testing

@testable import RivuletKit

@Suite struct LogEventsTests {
    static func event(_ kind: String, _ data: String) -> Event {
        try! JSONDecoder().decode(Event.self, from: Data(#"{"kind":"\#(kind)","data":\#(data)}"#.utf8))
    }

    static let overlay = #"{"id":3,"actor":"macOS App","created_at_ms":0,"ops":[]}"#
    static let finding =
        #"{"network":"n","since_ms":0,"window_start_ms":0,"evidence":[],"states":["slower"],"cause":{"kind":"outbound","outbound":"tokyo"},"slower_stages":["connect"]}"#
    static let observation = #"{"id":4,"fact":{"kind":"ipv6_unreachable"},"path":{"kind":"node","tag":"hk","instance":1},"evidence":2,"started_ms":0}"#
    static let route = #"{"outbound":"direct","reason":"final","selectors":[]}"#
    static let attention =
        #"{"key":"node_down:hk","level":"connectivity","conclusion_level":"needs_you","since_ms":1,"updated_ms":1,"text":"conclusion.node_down","kind":"node_down","data":{"outbound":"hk","group":"proxy","stage":"tls","failures":4,"window_ms":12000}}"#

    /// An event of each kind the kernel logs, as it sends them. Kinds that never come as a line:
    /// traffic, the log events themselves.
    static let samples: [String: String] = [
        "fakeip_changed": #"{"code":"dns.fakeip_range_changed","params":{}}"#,
        "flow_opened":
            #"{"destination":"a:443","downloaded_bytes":0,"generation":1,"id":4,"inbound":"mixed-in","network":"tcp","route":\#(route),"source":"b:1","started_ms":0,"state":"established","uploaded_bytes":0,"download_rate":0,"upload_rate":0}"#,
        "flow_closed": #"{"downloaded_bytes":1,"id":4,"reason":"completed","route":\#(route),"uploaded_bytes":1}"#,
        "flow_rejected":
            #"{"id":5,"inbound":"tun","source":"b:1","destination":"a:443","network":"tcp","cause":"rule","reason":"rule 2","method":"default"}"#,
        "config_applied": #"{"generation":52,"source":"startup"}"#,
        "profile_changed": #"{"name":"home"}"#,
        "profile_list_changed": "{}",
        "agent_changes": "[]",
        "link_changed": #"{"devices":[]}"#,
        "link_viewed": #"{"device":"k1","name":"书房的 Mac","viewer":"rivulet flows list"}"#,
        "follow_changed":
            #"{"name":"日常","state":"refused","source":{"device":"k1","device_name":"书房的 Mac","profile":"日常"},"problem":{"error":"no such file","code":"follow.file_missing","params":{"path":"ads.txt"}}}"#,
        "component_error": #"{"name":"us","category":"timeout","message":"timeout","target":"a.com:443"}"#,
        "component_rebuilt": #"{"kind":"outbound","name":"tokyo","reason":"file changed"}"#,
        "selector_changed": #"{"group":"proxy","member":"tokyo"}"#,
        "group_switched": #"{"group":"auto","network":"tcp","previous":"sg","member":"hk","reason":"failure"}"#,
        "latency_tested": #"{"outbound":"us","url":"u","tested_at_ms":0,"error":{"kind":"timeout","message":"timed out"}}"#,
        "rule_set_updated": #""ads""#,
        "rule_set_failed": #"{"name":"ads","category":"connect","error":"refused","fallback":"cached"}"#,
        "subscription_updated": #"{"name":"air","added":1,"removed":0,"renamed":0}"#,
        "subscription_failed": #"{"name":"air","category":"status","error":"HTTP 503","fallback":"cached"}"#,
        "managed_failed": #"{"category":"timeout","error":"timed out","next_attempt_ms":0}"#,
        "managed_pending": #"{"reason":"waiting for the network"}"#,
        "mode_changed": #"{"mode":"global","previous":"rule","actor":"macOS App"}"#,
        "capture_changed": #"{"external":false,"status":{"platform_controlled":false,"desired":{"tun":true},"actual":{"system_proxy":false,"tun":true}}}"#,
        "overlay_added": overlay,
        "overlay_removed": overlay,
        "overlay_expired": overlay,
        "overlay_invalidated": #"{"overlay":\#(overlay),"reason":"gone"}"#,
        "state_problem": #"{"store":"timeline","problem":"save_failed","error":"disk full"}"#,
        "config_problem": #"{"kind":"files_not_reloaded","error":"denied"}"#,
        "resource_problem": #"{"kind":"cache_restored","name":"ads","reason":{"code":"rule_set.invalid_content","params":{}}}"#,
        "routing_problem": #"{"kind":"flow_limit","limit":4096}"#,
        "system_problem": #"{"kind":"pf_reference_kept"}"#,
        "control_problem": #"{"kind":"plaintext","listen":"0.0.0.0:9090"}"#,
        "routes_changed": #"{"change":"reported"}"#,
        "socket_failed": #"{"code":"socket.defunct","params":{"role":"dns"}}"#,
        "system_resumed": #"{"slept_ms":60000,"short_sleeps":431,"detected_by":"notification"}"#,
        "network_changed": #"{"change":"interface","network":{"id":"n","kind":"wifi","name":"家里"}}"#,
        "observation_added": observation,
        "conclusion_started": #"{"key":"mtu_blackhole:network:home","kind":"mtu_blackhole","object":{"kind":"network","name":"home"},"level":"handled","scope":"local_network","evidence":{"count":2,"first_ms":1,"last_ms":2},"action":"clamp_segments","text":"conclusion.mtu_blackhole","since_ms":1}"#,
        "conclusion_updated": #"{"key":"mtu_blackhole:network:home","kind":"mtu_blackhole","object":{"kind":"network","name":"home"},"level":"handled","scope":"local_network","evidence":{"count":2,"first_ms":1,"last_ms":2},"action":"clamp_segments","text":"conclusion.mtu_blackhole","since_ms":1}"#,
        "conclusion_ended": #"{"key":"mtu_blackhole:network:home","kind":"mtu_blackhole","object":{"kind":"network","name":"home"},"level":"handled","scope":"local_network","evidence":{"count":2,"first_ms":1,"last_ms":2},"action":"clamp_segments","text":"conclusion.mtu_blackhole","since_ms":1,"ended":"recovered","ended_ms":3}"#,
        "observation_cleared": observation,
        "memory_reclaimed": #"{"source":"system","freed_bytes":2048}"#,
        "insight_finding_started": finding,
        "insight_finding_ended": finding,
        "attention_raised": attention,
        "attention_updated": attention,
        "attention_resolved": #"{"key":"node_down:hk","since_ms":1,"ended":"recovered","ended_ms":2,"text":"conclusion.node_down","kind":"node_down","data":{"outbound":"hk","stage":"tls","failures":4,"window_ms":12000}}"#,
        "lifecycle": #"{"kind":"started","build":"0.9.0","generation":52}"#,
        "tailscale_status": #"{"name":"ts","state":"running","peers":[],"complete":true}"#,
        "taildrop_received": #"{"name":"ts","filename":"a.jpg","size":2,"from":"iphone"}"#,
        "taildrop_sending": #"{"id":"1","name":"ts","filename":"a.pdf","target":"mac","sent":4,"size":4,"state":"done"}"#,
    ]

    /// Every step of the daemon's life, as the kernel sends it.
    static let lifecycle = [
        #"{"kind":"started","build":"0.9.0","generation":52,"config":"/etc/rivulet.json","control_socket":"/var/run/rivulet.sock"}"#,
        #"{"kind":"stopping","signal":"SIGTERM"}"#,
        #"{"kind":"stopped"}"#,
        #"{"kind":"draining","open":3,"timeout_s":30}"#,
        #"{"kind":"closing_flows","open":3,"cause":"timeout"}"#,
        #"{"kind":"took_over"}"#,
        #"{"kind":"handed_over"}"#,
        #"{"kind":"reload_ignored"}"#,
        #"{"kind":"reloading","config":"/etc/rivulet.json"}"#,
        #"{"kind":"reloaded","generation":53}"#,
        #"{"kind":"reload_failed","cause":"invalid","error":"line 3","keeping":52}"#,
        #"{"kind":"upgrade_starting","binary":"/usr/local/bin/rivulet"}"#,
        #"{"kind":"upgrade_spawned","pid":42}"#,
        #"{"kind":"upgrade_took_over","pid":42,"build":"0.9.1","elapsed_ms":800,"draining":3,"tun":1,"drain_timeout_s":30}"#,
        #"{"kind":"upgrade_failed","error":"exec"}"#,
        #"{"kind":"control_stopped"}"#,
        #"{"kind":"log_level_changed","from":"info","to":"debug"}"#,
        #"{"kind":"no_sleep_notification","reason":"no IOKit"}"#,
        #"{"kind":"network_watch_limited","error":"denied"}"#,
        #"{"kind":"handover_tun_missing","inbound":"tun-in"}"#,
        #"{"kind":"handover_unconfirmed","error":"broken pipe"}"#,
        #"{"kind":"upgrade_resumed"}"#,
        #"{"kind":"update_restarting","error":"versions differ"}"#,
    ]

    static func chinese(_ s: String) -> Bool { s.unicodeScalars.contains { (0x4E00...0x9FFF).contains($0.value) } }

    @Test func whatIsSaidOfANodeIsSaidInTheLog() {
        let conclusion = #"{"key":"node_slow:node:hk","kind":"node_slow","object":{"kind":"node","name":"hk"},"level":"tells_why","scope":"node_instance","evidence":{"count":2,"first_ms":1,"last_ms":2},"args":{"outbound":"hk"},"text":"conclusion.node_slow/unsure_lossy","since_ms":1,"ended":"recovered","ended_ms":3}"#
        for kind in ["conclusion_started", "conclusion_updated", "conclusion_ended"] {
            #expect(Self.render(kind, conclusion).text.contains("hk 或本地网络丢包"), "\(kind)")
        }
        let finding = #"{"network":"n","states":["lossy"],"since_ms":1,"window_start_ms":1,"cause":{"kind":"outbound","outbound":"hk","unsure":true,"text":"word.insight_cause.outbound_or_local"},"evidence":[]}"#
        #expect(Self.render("insight_finding_started", finding).text.contains("hk 或本地网络"))
    }

    @Test func everyKindReadsInChinese() {
        let never: Set<EventKind> = [.traffic, .trafficTotal, .log, .logError, .logWarn, .logInfo, .logDebug, .networkNamed, .updateChanged]
        let kinds = EventKind.knownCases.filter { !never.contains($0) }.map(\.rawValue)
        #expect(Set(kinds) == Set(Self.samples.keys), "a sample for every kind the kernel logs")
        for kind in kinds {
            guard let data = Self.samples[kind] else { continue }
            let e = LogEvent.of(LogEntry(event: Self.event(kind, data), level: .info, message: "english", seq: 1, timeMs: 1))
            #expect(e.text != "english", "\(kind)")
            #expect(e.kind != .other && Self.chinese(e.text), "\(kind): \(e.text)")
            for f in e.fields { #expect(Self.chinese(f.label), "\(kind): \(f.label)") }
        }
        for step in Self.lifecycle {
            let e = LogEvent.of(LogEntry(event: Self.event("lifecycle", step), level: .info, message: "english", seq: 1, timeMs: 1))
            #expect(e.kind != .other && Self.chinese(e.text) && !e.text.contains("Rivulet："), "\(step): \(e.text)")
        }
    }

    @Test func onlyExplicitRecoveryIsShownAsRecovered() {
        for (reason, label) in [
            ("", "判断结束，原因未知"), ("future", "判断结束，原因未知"),
            ("no_samples", "样本不足，停止判断"), ("recovered", "已恢复"),
        ] {
            let data = reason.isEmpty ? Self.finding : String(Self.finding.dropLast()) + #","ended":"\#(reason)"}"#
            #expect(Self.render("insight_finding_ended", data).text.hasSuffix("延迟" + label))
        }
        let taken = String(Self.finding.dropLast()) + #","ended":"superseded"}"#
        #expect(Self.render("insight_finding_ended", taken).text.hasSuffix(" 被别的问题取代"))
    }

    static func render(_ kind: String, _ data: String) -> LogEvent {
        LogEvent.of(LogEntry(event: event(kind, data), level: .warn, message: "english", seq: 1, timeMs: 1))
    }

    static func fields(_ e: LogEvent) -> [String] { e.fields.map { "\($0.label)：\($0.value)" } }

    /// Each kind of each typed problem, as the three clients write it.
    static let problems: [(kind: String, data: String, category: LogEvent.Kind, text: String, fields: [String])] = [
        ("state_problem", #"{"store":"runtime_state","problem":"unreadable","error":"bad json"}"#, .system, "运行状态读不了，已忽略", ["错误：bad json"]),
        ("state_problem", #"{"store":"overlays","problem":"unreadable","entry":7,"error":"bad op"}"#, .system, "临时修改 7 读不了，已忽略", ["错误：bad op"]),
        ("state_problem", #"{"store":"config_history","problem":"unsupported_version","version":9}"#, .system, "配置历史是第 9 版格式，已忽略", []),
        ("state_problem", #"{"store":"fakeip_mapping","problem":"save_failed","error":"disk full"}"#, .system, "FakeIP 映射没能保存", ["错误：disk full"]),
        ("state_problem", #"{"store":"a_future_file","problem":"save_failed"}"#, .system, "a_future_file 没能保存", []),
        ("config_problem", #"{"kind":"files_not_reloaded","error":"denied"}"#, .config, "本地文件没能重新读取，沿用上一版", ["错误：denied"]),
        ("config_problem", #"{"kind":"expiry_failed","error":"busy"}"#, .config, "到期的临时修改没能移除，稍后重试", ["错误：busy"]),
        ("config_problem", #"{"kind":"profile_fallback","cause":"unreadable","error":"eof","remove_error":"denied"}"#, .config, "保存的配置选择读不了，改用默认配置", ["错误：eof", "删除失败：denied"]),
        ("config_problem", #"{"kind":"profile_fallback","cause":"invalid_name"}"#, .config, "保存的配置名无效，改用默认配置", []),
        ("config_problem", #"{"kind":"profile_fallback","cause":"missing","profile":"work"}"#, .config, "配置 work 已不在，改用默认配置", []),
        ("config_problem", #"{"kind":"conversion_skipped","profile":"old"}"#, .config, "配置 old 不是有效的 JSONC，转换时跳过", []),
        ("config_problem", #"{"kind":"device_differs","profile":"old","selected":"home"}"#, .config, "配置 old 的本机设置和 home 不同，没有保留", []),
        ("config_problem", #"{"kind":"service_device_kept","profile":"old"}"#, .config, "沿用服务的本机设置，配置 old 里的没有保留", []),
        ("resource_problem", #"{"kind":"rules_skipped","name":"ads","recognized":120,"skipped":{"PROCESS-NAME":2,"GEOIP":1},"no_resolve":3}"#, .ruleSet, "规则集 ads 跳过 3 条", ["识别：120 条", "跳过：GEOIP 1、PROCESS-NAME 2", "忽略 no-resolve：3"]),
        ("resource_problem", #"{"kind":"rules_skipped","name":"ads","recognized":5,"skipped":{"GEOIP":1}}"#, .ruleSet, "规则集 ads 跳过 1 条", ["识别：5 条", "跳过：GEOIP 1"]),
        ("resource_problem", #"{"kind":"nodes_skipped","name":"air","count":3,"cause":"unsupported_type","example":"hy-1"}"#, .node, "订阅 air 跳过 3 个节点 · 协议不支持", ["例子：hy-1"]),
        ("resource_problem", #"{"kind":"cache_unusable","resource":"rule_set","name":"ads","reason":{"code":"rule_set.invalid_content","params":{}}}"#, .ruleSet, "规则集 ads 缓存不能用，重新完整下载", ["原因：内容无效"]),
        ("resource_problem", #"{"kind":"cache_unusable","resource":"service_catalog","reason":{"code":"resource.cache","params":{}},"error":"eof"}"#, .system, "服务目录缓存不能用，重新下载", ["原因：缓存写入失败", "错误：eof"]),
        ("resource_problem", #"{"kind":"cache_restored","name":"ads","reason":{"code":"rule_set.invalid_content","params":{}}}"#, .ruleSet, "规则集 ads 已重新完整下载", ["原因：内容无效"]),
        ("resource_problem", #"{"kind":"service_catalog_failed","category":"connect","error":"refused","next_attempt_ms":0,"reason":{"code":"download.connect","params":{}}}"#, .system, "服务目录更新失败，稍后重试", ["原因：连不上"]),
        ("resource_problem", #"{"kind":"service_catalog_failed","category":"connect","error":"refused","next_attempt_ms":0,"reason":{"code":"a.future_code","params":{}}}"#, .system, "服务目录更新失败，稍后重试", ["原因：refused"]),
        ("resource_problem", #"{"kind":"service_catalog_url","url":"ftp://x","error":"scheme"}"#, .system, "服务目录地址无效", ["地址：ftp://x", "错误：scheme"]),
        ("routing_problem", #"{"kind":"flow_limit","limit":4096}"#, .system, "连接数到了上限 4096，拒绝新连接", []),
        ("routing_problem", #"{"kind":"resolve_failed","name":"a.com","category":"dns","reason":{"code":"dns.failed","params":{}}}"#, .dns, "分流时解析 a.com 失败", ["原因：DNS 失败"]),
        ("routing_problem", #"{"kind":"udp_unsupported","outbound":"hk","destination":"1.1.1.1:53"}"#, .node, "hk 不支持 UDP，丢弃发往 1.1.1.1:53 的数据包", []),
        ("routing_problem", #"{"kind":"udp_failed","destination":"1.1.1.1:53","category":"timeout","error":"timed out"}"#, .node, "UDP 发不出去，丢弃发往 1.1.1.1:53 的数据包", ["原因：出站超时"]),
        ("routing_problem", #"{"kind":"direct_retry","request":"rule_sets.ads.url","cause":"download.connect"}"#, .system, "rule_sets.ads.url 失败，直连再试一次", ["原因：连不上"]),
        ("routing_problem", #"{"kind":"dns_self_answer","address":"198.18.0.1"}"#, .dns, "当前网络 DNS 答了隧道地址 198.18.0.1，已拒绝", []),
        ("system_problem", #"{"kind":"leftover_reverted","change":"route 1.1.1.1"}"#, .system, "已撤销上次遗留的系统改动", ["改动：route 1.1.1.1"]),
        ("system_problem", #"{"kind":"leftover_failed","change":"route 1.1.1.1","error":"busy"}"#, .system, "上次遗留的系统改动没能撤销", ["改动：route 1.1.1.1", "错误：busy"]),
        ("system_problem", #"{"kind":"pf_reference_kept"}"#, .system, "pf 的启用引用可能留到重启", []),
        ("system_problem", #"{"kind":"system_proxy_failed","error":"denied"}"#, .system, "没能设置系统代理", ["错误：denied"]),
        ("system_problem", #"{"kind":"system_proxy_restore_failed","error":"denied"}"#, .system, "没能恢复系统代理", ["错误：denied"]),
        ("system_problem", #"{"kind":"bypass_routes_failed","error":"denied"}"#, .system, "没能设置绕开 TUN 的路由", ["错误：denied"]),
        ("system_problem", #"{"kind":"block_when_down_failed","error":"denied"}"#, .system, "没能设置崩溃时断网", ["错误：denied"]),
        ("system_problem", #"{"kind":"redemption_routes_failed","error":"denied"}"#, .system, "FakeIP 退场路由没能更新", ["错误：denied"]),
        ("system_problem", #"{"kind":"batch_io_disabled","socket":"tun","interface":"utun9","operation":"recvmsg_x","error":"ENOSYS"}"#, .system, "utun9 改为逐包收发", ["调用：recvmsg_x", "错误：ENOSYS"]),
        ("system_problem", #"{"kind":"batch_io_disabled","socket":"tun","operation":"recvmsg_x","error":"ENOSYS"}"#, .system, "TUN 改为逐包收发", ["调用：recvmsg_x", "错误：ENOSYS"]),
        ("system_problem", #"{"kind":"batch_io_disabled","socket":"quic","operation":"sendmsg_x","error":"EINVAL"}"#, .system, "QUIC 改为逐包收发", ["调用：sendmsg_x", "错误：EINVAL"]),
        ("system_problem", #"{"kind":"routing_loop","inbound":"tun-in","network":"udp","source":"10.0.0.2:5353","destination":"8.8.8.8:53"}"#, .system, "自己的连接绕回 TUN 入站 tun-in，已丢弃", ["协议：UDP", "来源：10.0.0.2:5353", "目标：8.8.8.8:53"]),
        ("control_problem", #"{"kind":"http_failed","error":"in use","kept":false}"#, .system, "控制接口的 HTTP 端口没能启动", ["错误：in use"]),
        ("control_problem", #"{"kind":"http_failed","error":"in use","kept":true}"#, .system, "控制接口的 HTTP 端口没能更改，沿用原端口", ["错误：in use"]),
        ("control_problem", #"{"kind":"unix_user_unknown","user":"bob","error":"no such user"}"#, .system, "本机用户 bob 不存在，不能用控制接口", ["错误：no such user"]),
        ("control_problem", #"{"kind":"certificate_kept","listen":"0.0.0.0:9090","error":"bad pem"}"#, .system, "HTTP 端口 0.0.0.0:9090 的证书读不了，沿用当前证书", ["错误：bad pem"]),
        ("control_problem", #"{"kind":"plaintext","listen":"0.0.0.0:9090"}"#, .system, "HTTP 端口 0.0.0.0:9090 对外开放，没有 TLS", []),
        ("routes_changed", #"{"change":"interface","previous":{"name":"en0"},"current":{"name":"en1","gateway":"192.168.1.1"},"closed":2}"#, .system, "默认网卡从 en0 换成 en1", ["网关：192.168.1.1", "关闭连接：2 条"]),
        ("routes_changed", #"{"change":"interface","previous":{"name":"en0"},"current":{"name":"en0","gateway":"192.168.1.1"}}"#, .system, "en0 的网关变了", ["网关：192.168.1.1"]),
        ("routes_changed", #"{"change":"interface","current":{"name":"en1"}}"#, .system, "默认网卡换成 en1", []),
        ("routes_changed", #"{"change":"interface","previous":{"name":"en0"}}"#, .system, "默认网卡 en0 断开", []),
        ("routes_changed", #"{"change":"address","current":{"name":"en0"},"previous_addresses":["192.168.1.2"],"addresses":["192.168.1.3"],"global_ipv6":true}"#, .system, "en0 的地址变了", ["之前：192.168.1.2", "现在：192.168.1.3、全局 IPv6"]),
        ("routes_changed", #"{"change":"address","current":{"name":"en0"},"previous_addresses":["192.168.1.2"],"closed":1}"#, .system, "en0 的地址变了", ["之前：192.168.1.2", "现在：无", "关闭连接：1 条"]),
        ("routes_changed", #"{"change":"reported"}"#, .system, "系统报告网络变化", []),
        ("selector_changed", #"{"group":"proxy","member":"tokyo","replaced":"osaka"}"#, .node, "proxy 换成 tokyo · osaka 已不在", []),
        ("lifecycle", #"{"kind":"handover_tun_missing","inbound":"tun-in"}"#, .system, "交接来的 TUN 入站 tun-in 已不在配置里", []),
        ("lifecycle", #"{"kind":"handover_unconfirmed","error":"broken pipe"}"#, .system, "没能通知旧进程接手完成", ["错误：broken pipe"]),
        ("lifecycle", #"{"kind":"upgrade_resumed"}"#, .system, "升级没有完成，本进程继续运行", []),
        ("lifecycle", #"{"kind":"update_restarting","error":"versions differ"}"#, .system, "新内核不能原地交接，改为重启", ["原因：versions differ"]),
    ]

    @Test func everyProblemReadsAsWritten() {
        for p in Self.problems {
            let e = Self.render(p.kind, p.data)
            #expect(e.kind == p.category && e.text == p.text && Self.fields(e) == p.fields, "\(p.data): \(e.kind) \(e.text) \(Self.fields(e))")
        }
        // A sample of every kind of each problem.
        func kinds(_ event: String) -> Set<String> {
            Set(Self.problems.filter { $0.kind == event }.compactMap {
                (try? JSONSerialization.jsonObject(with: Data($0.data.utf8)) as? [String: Any])?["kind"] as? String
            })
        }
        #expect(kinds("config_problem").count == 6)
        #expect(kinds("resource_problem").count == 6)
        #expect(kinds("routing_problem").count == 6)
        #expect(kinds("system_problem").count == 10)
        #expect(kinds("control_problem").count == 4)
        #expect(kinds("routes_changed").isEmpty && Set(Self.problems.filter { $0.kind == "routes_changed" }.map(\.text)).count == 6)
        #expect(Set(StateProblemKind.knownCases.map(\.rawValue)).isSubset(of: Set(Self.problems.compactMap {
            (try? JSONSerialization.jsonObject(with: Data($0.data.utf8)) as? [String: Any])?["problem"] as? String
        })))
    }

    @Test func attentionReadsAsTheNotificationsSay() {
        let raised = Self.render("attention_raised", Self.attention)
        #expect(raised.text == "待处理 · hk 连不上 · 12 秒内 4 次握手失败")
        #expect(raised.links == [.outbound("hk")])
        let quiet = Self.render(
            "attention_raised",
            #"{"key":"group_down:auto","level":"connectivity","conclusion_level":"needs_you","since_ms":1,"updated_ms":1,"quiet":true,"text":"conclusion.group_down","kind":"group_down","data":{"group":"auto","members":3,"failed_members":3}}"#)
        #expect(quiet.text == "待处理 · auto 的节点都连不上 · 3/3 个成员探测失败")
        #expect(Self.fields(quiet) == ["通知：之前提示过，不弹"])
        let ends = ["recovered": "已恢复", "not_in_use": "不在用了", "replaced": "配置改了", "superseded": "被别的问题取代", "no_samples": "之后没有数据"]
        for (end, word) in ends {
            let e = Self.render(
                "attention_resolved",
                #"{"key":"node_down:hk","since_ms":1,"ended":"\#(end)","ended_ms":2,"text":"conclusion.node_down","kind":"node_down","data":{"outbound":"hk","stage":"connect","failures":3,"window_ms":10000}}"#)
            #expect(e.text == "待处理结束 · hk 连不上 · \(word)" && e.kind == .node, "\(end)")
        }
    }

    /// Each kind of attention item, held and ended, in the words the notifications use.
    static let attentionKinds: [(kind: String, data: String, category: LogEvent.Kind)] = [
        ("node_down", #"{"outbound":"hk","group":"proxy","stage":"tls","failures":4,"window_ms":12000}"#, .node),
        ("group_down", #"{"group":"auto","members":3,"failed_members":3}"#, .node),
        ("local_network_slow", #"{"network":"home","stage":"connect","median_ms":380,"reference_median_ms":40,"cellular_median_ms":60}"#, .system),
        ("service_down", #"{"network":"home","service":"YouTube","outbounds":["hk","jp"],"failure_rate":0.75}"#, .system),
        ("capture_external", #"{"which":"system_proxy"}"#, .system),
        ("subscription_expiring", #"{"subscription":"机场A","expire_ms":1797249600000}"#, .node),
        ("subscription_expired", #"{"subscription":"机场A","expire_ms":1797249600000}"#, .node),
        ("subscription_quota_low", #"{"subscription":"机场A","used_bytes":102005473280,"total_bytes":107374182400}"#, .node),
        ("subscription_used_up", #"{"subscription":"机场A","used_bytes":107374182400,"total_bytes":107374182400}"#, .node),
        ("rule_set_empty", #"{"rule_set":"ads","category":"http"}"#, .ruleSet),
        ("tailscale_needs_login", #"{"endpoint":"ts","login_url":"https://login.example/a"}"#, .tailscale),
        ("tailscale_needs_approval", #"{"endpoint":"ts"}"#, .tailscale),
        ("managed_failed", #"{"host":"provider.example","category":"http"}"#, .config),
        ("node_slow", #"{"network":"home","outbound":"hk","states":["slower"],"stage":"tls"}"#, .node),
        ("captive_portal", #"{"portal":"http://login.wifi/"}"#, .system),
        ("local_network_failing", #"{"network":"home","failure_rate":0.4}"#, .system),
        ("dns_slow", #"{"network":"home","servers":["dhcp"],"median_ms":420,"reference_median_ms":18}"#, .system),
        ("dns_failing", #"{"network":"home","servers":["dhcp"],"failure_rate":0.9}"#, .system),
        ("flow_limit", #"{"limit":4096}"#, .system),
        ("state_not_saved", #"{"stores":["timeline"]}"#, .system),
        ("change_left", #"{"device":"d1","name":"书房的 Mac","change":3,"groups":["Proxy"]}"#, .system),
    ]

    /// Whether the app knows `payload`'s kind; the switch makes a new kind a compile error here.
    static func known(_ payload: AttentionItem.Payload) -> Bool {
        switch payload {
        case .deviceViewing: true  // a notice, not a fault: FollowTests
        case .nodeDown, .groupDown, .localNetworkSlow, .serviceDown, .nodeSlow, .captureExternal, .subscriptionExpiring, .subscriptionExpired,
            .subscriptionQuotaLow, .subscriptionUsedUp, .ruleSetEmpty, .tailscaleNeedsLogin, .tailscaleNeedsApproval, .managedFailed,
            .captivePortal, .localNetworkFailing, .dnsSlow, .dnsFailing, .flowLimit, .stateNotSaved, .changeLeft:
            true
        case .unknown: false
        }
    }

    @Test func everyKindOfAttentionReadsHeldAndEnded() throws {
        #expect(Self.attentionKinds.count == 21)
        for k in Self.attentionKinds {
            let item = #"{"key":"\#(k.kind):x","level":"diagnosis","conclusion_level":"tells_why","since_ms":1,"updated_ms":1,"text":"conclusion.\#(k.kind)","kind":"\#(k.kind)","data":\#(k.data)}"#
            let decoded = try JSONDecoder().decode(AttentionItem.self, from: Data(item.utf8))
            #expect(Self.known(decoded.payload), "\(k.kind)")
            let words = AttentionWords.of(decoded)
            let headline = words.headline.map(\.text).joined()
            let held = Self.render("attention_raised", item)
            #expect(held.text == "待处理 · " + headline + (words.detail.map { " · " + $0 } ?? ""), "\(k.kind)")
            #expect(held.kind == k.category && !headline.contains("{"), "\(k.kind)")
            let ended = Self.render(
                "attention_resolved", #"{"key":"\#(k.kind):x","since_ms":1,"ended":"recovered","ended_ms":2,"text":"conclusion.\#(k.kind)","kind":"\#(k.kind)","data":\#(k.data)}"#)
            #expect(ended.text == "待处理结束 · \(headline) · 已恢复" && ended.kind == k.category, "\(k.kind)")
        }
    }

    /// Every file of the state directory has a name.
    @Test func everyStoreHasAName() {
        let names: [StateStore: String] = [
            .runtimeState: "运行状态", .configHistory: "配置历史", .overlays: "临时修改", .trafficHistory: "流量记录",
            .ruleHits: TextTable.text(.word, "state_store.rule_hits"),
            .insight: "网络洞察", .timeline: "时间线", .networkConclusions: "网络结论", .networkKey: "网络标识密钥", .networkNames: "网络名字",
            .latencyResults: "测速结果", .fakeipMapping: "FakeIP 映射", .subscriptionRetry: "订阅 air 的重试时间",
            .ruleSetRetry: "规则集 air 的重试时间", .serviceCatalogRetry: "服务目录的重试时间", .managedStatus: "配置更新状态",
            .attention: "待处理",
        ]
        #expect(Set(names.keys) == Set(StateStore.knownCases))
        for (store, name) in names {
            let e = Self.render("state_problem", #"{"store":"\#(store.rawValue)","problem":"save_failed","name":"air"}"#)
            #expect(e.text == "\(name)没能保存", "\(store.rawValue): \(e.text)")
        }
        #expect(Self.render("state_problem", #"{"store":"timeline","problem":"unreadable"}"#).text == "时间线读不了，已忽略")
    }

    /// A change an account made over HTTP came from the panel, the account beside it.
    @Test func namesThePanel() {
        let applied = Self.render("config_applied", #"{"generation":52,"actor":"alice","account":"alice","source":"write"}"#)
        #expect(applied.text == "配置已应用 · 面板")
        #expect(Self.fields(applied) == ["发起：面板", "账户：alice"])
        let reloaded = Self.render("config_applied", #"{"generation":52,"actor":"alice","account":"alice","source":"apply"}"#)
        #expect(reloaded.text == "配置已应用 · 面板")
        let mode = Self.render("mode_changed", #"{"mode":"global","previous":"rule","actor":"alice","account":"alice"}"#)
        #expect(mode.text == "模式从规则换成全局 · 面板" && Self.fields(mode) == ["账户：alice"])
        let overlay = #"{"id":3,"actor":"alice","account":"alice","note":"test","created_at_ms":0,"ops":[]}"#
        let added = Self.render("overlay_added", overlay)
        #expect(added.text == "test，直到撤销 · 面板" && Self.fields(added) == ["账户：alice"])
        let hour = Self.render("overlay_added", #"{"id":4,"note":"ycombinator.com 改走 直连","created_at_ms":1000,"expires_at_ms":3601000,"ops":[]}"#)
        #expect(hour.text == "ycombinator.com 改走 直连，1 小时后换回")
        #expect(Self.render("overlay_added", #"{"id":5,"created_at_ms":0,"ops":[]}"#).text == "临时修改 5 已添加")
        let removed = Self.render("overlay_removed", overlay)
        #expect(removed.text == "撤销「test」 · 面板" && Self.fields(removed) == ["账户：alice"])
        // Without an account the actor names itself, as before.
        let local = Self.render("mode_changed", #"{"mode":"global","previous":"rule","actor":"agent"}"#)
        #expect(local.text == "模式从规则换成全局 · agent" && local.fields.isEmpty)
    }

    @Test func everyPathFactReadsInChinese() {
        func text(_ kind: String, _ fact: String, _ path: String) -> String {
            let o = #"{"id":4,"fact":\#(fact),"path":\#(path),"evidence":3,"started_ms":0}"#
            return LogEvent.of(LogEntry(event: Self.event(kind, o), level: .info, message: "english", seq: 1, timeMs: 1)).text
        }
        let direct = #"{"kind":"direct","network":1}"#
        let node = #"{"kind":"node","tag":"hk","instance":1}"#
        #expect(text("observation_added", #"{"kind":"quic_unreachable"}"#, direct) == "路径观察 · QUIC 不通")
        #expect(text("observation_cleared", #"{"kind":"quic_unreachable"}"#, node) == "路径观察结束 · QUIC 不通 · hk")
        #expect(text("observation_added", #"{"kind":"mtu_blackhole"}"#, direct) == "路径观察 · 大包不通")
        #expect(Self.render("conclusion_ended", Self.samples["conclusion_ended"]!).text == "结论结束 · 大包不通 · 已恢复")
        #expect(text("observation_cleared", #"{"kind":"mtu_blackhole"}"#, node) == "路径观察结束 · 大包不通 · hk")
        #expect(text("observation_added", #"{"kind":"captive_portal","portal":"http://wifi.example/"}"#, direct) == "路径观察 · 需要网页登录")
        #expect(text("observation_cleared", #"{"kind":"captive_portal"}"#, direct) == "路径观察结束 · 需要网页登录")
        #expect(text("observation_added", #"{"kind":"ipv6_unreachable"}"#, direct) == "路径观察 · IPv6 不通")
        #expect(text("observation_added", #"{"kind":"suspect_dns","name":"a.example"}"#, direct) == "路径观察 · DNS 答案可疑")
    }

    @Test func linesWithoutAnEventStayAsTheyAre() {
        let line = "control: HTTP port 9090: address in use; keeping the current certificate"
        let e = LogEvent.of(LogEntry(level: .warn, message: line, seq: 1, timeMs: 1))
        #expect(e.kind == .other && e.text == line)
    }

    @Test func saysWhereAGenerationCameFrom() {
        func text(_ data: String) -> String {
            LogEvent.of(LogEntry(event: Self.event("config_applied", data), level: .info, message: "", seq: 1, timeMs: 1)).text
        }
        #expect(text(#"{"generation":52,"source":"startup"}"#) == "配置已应用 · 启动")
        #expect(text(#"{"generation":52,"actor":"macOS App","source":"write"}"#) == "配置已应用 · App")
        #expect(text(#"{"generation":52,"actor":"rivulet profiles select","source":"profile_switch"}"#) == "配置已应用 · 切换配置")
        #expect(text(#"{"generation":52,"actor":"SIGHUP"}"#) == "配置已应用 · 命令行")
        #expect(text(#"{"generation":52,"source":"managed_update"}"#) == "配置已应用 · 订阅")
        #expect(text(#"{"generation":52,"actor":"agent","source":"write"}"#) == "配置已应用 · agent")
    }

    @Test func namesTheObjectsItMentions() {
        func of(_ kind: String) -> LogEvent { LogEvent.of(LogEntry(event: Self.event(kind, Self.samples[kind]!), level: .info, message: "", seq: 1, timeMs: 1)) }
        #expect(of("selector_changed").links == [.outbound("proxy"), .outbound("tokyo")])
        #expect(of("rule_set_failed").links == [.ruleSet("ads")])
        #expect(of("taildrop_received").links == [.peer("iphone")])
        #expect(of("network_changed").links == [.network("n")])
        let failure = of("component_error")
        #expect(failure.text == "us 出错 · 出站超时" && failure.links == [.outbound("us")])
        #expect(failure.fields.contains(LogEvent.Field(label: "目标", value: "a.com:443")))
    }

    /// A component error toward `target`, or with `event` nil a line without an event.
    func entry(_ seq: UInt64, _ target: String, _ level: LogLevel = .error, at ms: UInt64 = 0, name: String = "us-naive") -> (LogEntry, LogEvent) {
        let event = Self.event("component_error", #"{"name":"\#(name)","category":"timeout","message":"timeout","target":"\#(target)"}"#)
        let e = LogEntry(event: event, level: level, message: "\(name): \(target): timeout", seq: seq, timeMs: ms == 0 ? seq * 1000 : ms)
        return (e, LogEvent.of(e))
    }

    @Test func foldsTheSameEventInARow() {
        let lines = LogLine.fold([
            entry(1, "a.com:443"),
            entry(2, "b.com:443"),
            entry(3, "c.com:443"),
            entry(4, "c.com:443", name: "hk-ss"),
            entry(5, "c.com:443", .warn),
            entry(6, "d.com:443", .warn),
        ])
        #expect(lines.map(\.count) == [3, 1, 2])
        #expect(lines[0].id == 1 && lines[0].last.seq == 3)
        // The latest's fields, where it went last.
        #expect(lines[0].event.fields.first?.value == "c.com:443")
    }

    @Test func headsEachEarlierDay() {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "Asia/Shanghai")!
        let now = Date(timeIntervalSince1970: 1_765_420_000)  // 2025-12-11 10:26 in Shanghai
        let today = calendar.startOfDay(for: now)
        let ms = { (d: Date) in UInt64(d.timeIntervalSince1970 * 1000) }
        let yesterday = LogLine.fold([entry(1, "a.com:443", .info, at: ms(today) - 60_000)])
        let later = LogLine.fold([entry(2, "b.com:443", .info, at: ms(today) + 60_000)])
        #expect(LogRow.rows(later, now: now, calendar: calendar).count == 1)
        let rows = LogRow.rows(yesterday + later, now: now, calendar: calendar)
        #expect(rows.map(\.id).count == 4)
        if case .day(let d) = rows[2] { #expect(LogRow.title(d, now: now, calendar: calendar) == "今天") } else { Issue.record("no heading for today") }
    }

    @MainActor @Test func pausedLogKeepsContextAndIndexFindsFoldedFailures() {
        let model = LogsModel(store: KernelStore(connection: SampleKernel()))
        for i in 1...48 {
            let level: LogLevel = [12, 13, 38].contains(i) ? .error : (i == 8 ? .warn : .info)
            model.received(LogEntry(level: level, message: level == .error ? "failure" : "event \(i)", seq: UInt64(i), timeMs: UInt64(i)))
        }
        model.pause()
        model.received(LogEntry(level: .error, message: "new", seq: 49, timeMs: 49))
        let index = LogIndex(LogLine.fold(model.matching))
        #expect(index.errors == 3 && index.warnings == 1 && index.marks.count == 47)
        #expect(index.previous(.error, before: nil)?.id == 38)
        #expect(index.previous(.error, before: 38)?.id == 12)
        #expect(index.previous(.error, before: 12)?.id == 38)
        #expect(index.columns(limit: 2, selected: nil).map(\.id) == [12, 38])
        model.search = "new"
        #expect(model.matching.isEmpty)
        model.resume()
        #expect(model.matching.map(\.0.seq) == [49] && model.follow)
    }

    @MainActor @Test func logBurstKeepsNewestEntriesWithoutMovingPausedRows() async {
        let model = LogsModel(store: KernelStore(connection: SampleKernel()))
        model.received(entry(1, "a.com:443").0)
        model.pause()
        for i in 2...5100 {
            model.received(entry(UInt64(i), "b.com:443").0)
        }
        #expect(await until { model.arrivals > 0 })
        #expect(model.displayed.map(\.seq) == [1])
        model.resume()
        #expect(model.arrivals == 0 && model.displayed.count == LogsModel.limit)
        #expect(model.displayed.first?.seq == 3101 && model.displayed.last?.seq == 5100)
    }

    /// What is read further up stays with all above it. One who never comes back has a snapshot.
    @MainActor @Test func nothingIsDroppedAboveALineBeingRead() async {
        let model = LogsModel(store: KernelStore(connection: SampleKernel()))
        let limit = LogsModel.limit
        func comes(_ numbers: ClosedRange<Int>) { for i in numbers { model.received(entry(UInt64(i), "a.com:443").0) } }
        comes(1...limit)
        #expect(await until { model.displayed.count == limit })
        model.follow = false
        comes(limit + 1...limit + 500)
        #expect(await until { model.displayed.count == limit + 500 })
        #expect(model.displayed.first?.seq == 1 && !model.paused)
        model.follow = true
        #expect(model.displayed.count == limit && model.displayed.first?.seq == 501)
        model.follow = false
        comes(limit + 501...limit * 3)
        #expect(await until { model.paused })
        #expect(model.displayed.first?.seq == 501 && model.arrivals > 0)
        model.resume()
        #expect(model.follow && model.displayed.last?.seq == UInt64(limit * 3) && model.displayed.count == limit)
    }

    /// The log is found again as it was left: the lines there were, then those that came.
    @MainActor @Test func theLogGoesOnFromWhatItHad() async {
        let kernel = SampleKernel(), store = KernelStore(connection: kernel), model = LogsModel(store: store)
        func keeps(_ numbers: ClosedRange<Int>, host: String = "a.com") {
            kernel.respond(Methods.logsRead.name, with: LogList(capacity: 5_000, entries: numbers.map { entry(UInt64($0), host + ":443").0 }, level: .info))
        }
        #expect(!model.loaded)
        keeps(1...600)
        await model.load()
        #expect(model.loaded && model.displayed.first?.seq == 101 && model.displayed.last?.seq == 600)
        keeps(1...700)
        await model.load()
        #expect(model.displayed.first?.seq == 101 && model.displayed.last?.seq == 700)
        // What is read stays while more came than is read at once.
        model.follow = false
        keeps(1...2_000)
        await model.load()
        #expect(model.paused && model.arrivals > 0 && model.displayed.last?.seq == 700)
        model.resume()
        #expect(model.displayed.first?.seq == 1_501 && model.displayed.last?.seq == 2_000)
        // Another run of the kernel counts from one again.
        model.pause()
        keeps(1...20, host: "b.com")
        await model.load()
        #expect(!model.paused && model.follow && model.displayed.map(\.seq) == (1...20).map(UInt64.init))
    }

    @Test func aRowIsFoundByItsLine() {
        let line = LogLine.fold([entry(7, "a.com:443")])[0]
        #expect(LogRow.rows([line], now: Date(timeIntervalSince1970: 0)).last?.id == LogRow.id(line: line.id))
        #expect(LogRow.line(id: LogRow.id(line: 7)) == 7 && LogRow.line(id: "day") == nil)
    }

    @MainActor @Test func filtersByLevelKindAndText() async throws {
        let model = LogsModel(store: KernelStore(connection: SampleKernel()))
        model.received(LogEntry(event: Self.event("selector_changed", Self.samples["selector_changed"]!), level: .info, message: "selector proxy selects tokyo", seq: 1, timeMs: 1))
        model.received(LogEntry(level: .warn, message: "rule set 'ads': bad line", seq: 2, timeMs: 2))
        model.received(entry(3, "a.com:443").0)
        #expect(await until { model.matching.count == 3 && !model.filtered })
        model.least = .warn
        #expect(model.matching.map(\.0.seq) == [2, 3])
        model.kinds = [.node]
        #expect(model.matching.map(\.0.seq) == [3])
        model.least = nil
        model.search = "换成"
        #expect(model.matching.map(\.0.seq) == [1])
        model.search = "a.com"
        #expect(model.matching.map(\.0.seq) == [3])
        model.showContext(around: 3)
        model.received(LogEntry(level: .info, message: "later", seq: 4, timeMs: 4))
        #expect(model.matching.map(\.0.seq) == [1, 2, 3] && model.paused)
        model.returnToFilter()
        #expect(model.matching.map(\.0.seq) == [3] && model.search == "a.com" && model.kinds == [.node])
        model.resume()
        #expect(model.contextSequence == nil && model.displayed.count == 4)
    }
}
