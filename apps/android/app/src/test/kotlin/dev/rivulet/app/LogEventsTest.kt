package dev.rivulet.app

import dev.rivulet.app.logic.LogEvent
import dev.rivulet.app.logic.LogLine
import dev.rivulet.app.logic.LogRow
import dev.rivulet.control.AttentionItem
import dev.rivulet.control.Event
import dev.rivulet.control.EventKind
import dev.rivulet.control.LogEntry
import dev.rivulet.control.LogLevel
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.StateStore
import dev.rivulet.control.TextTable
import java.io.File
import java.time.LocalDate
import java.time.ZoneId
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** The logs page's sentences, line for line the macOS App's `LogEventsTests`. */
class LogEventsTest {
    companion object {
        fun event(kind: String, data: String): Event = RivuletJson.decodeFromString(Event.serializer(), """{"kind":"$kind","data":$data}""")

        private const val overlay = """{"id":3,"actor":"macOS App","created_at_ms":0,"ops":[]}"""
        private const val finding =
            """{"network":"n","since_ms":0,"window_start_ms":0,"evidence":[],"states":["slower"],"cause":{"kind":"outbound","outbound":"tokyo"},"slower_stages":["connect"]}"""
        private const val observation = """{"id":4,"fact":{"kind":"ipv6_unreachable"},"path":{"kind":"node","tag":"hk","instance":1},"evidence":2,"started_ms":0}"""
        private const val route = """{"outbound":"direct","reason":"final","selectors":[]}"""
        private const val attention =
            """{"key":"node_down:hk","level":"connectivity","conclusion_level":"needs_you","since_ms":1,"updated_ms":1,"text":"conclusion.node_down","kind":"node_down","data":{"outbound":"hk","group":"proxy","stage":"tls","failures":4,"window_ms":12000}}"""

        /** An event of each kind the kernel logs, as it sends them. Kinds that never come as a
         * line: traffic, the log events themselves, network names. */
        val samples: Map<String, String> = mapOf(
        "fakeip_changed" to """{"code":"dns.fakeip_range_changed","params":{}}""",
        "flow_opened" to """{"destination":"a:443","downloaded_bytes":0,"generation":1,"id":4,"inbound":"mixed-in","network":"tcp","route":$route,"source":"b:1","started_ms":0,"state":"established","uploaded_bytes":0,"download_rate":0,"upload_rate":0}""",
        "flow_closed" to """{"downloaded_bytes":1,"id":4,"reason":"completed","route":$route,"uploaded_bytes":1}""",
        "flow_rejected" to """{"id":5,"inbound":"tun","source":"b:1","destination":"a:443","network":"tcp","cause":"rule","reason":"rule 2","method":"default"}""",
        "config_applied" to """{"generation":52,"source":"startup"}""",
        "profile_changed" to """{"name":"home"}""",
        "profile_list_changed" to "{}",
        "agent_changes" to "[]",
        "link_changed" to """{"devices":[]}""",
        "link_viewed" to """{"device":"k1","name":"书房的 Mac","viewer":"rivulet flows list"}""",
        "follow_changed" to """{"name":"日常","state":"refused","source":{"device":"k1","device_name":"书房的 Mac","profile":"日常"},"problem":{"error":"no such file","code":"follow.file_missing","params":{"path":"ads.txt"}}}""",
        "component_error" to """{"name":"us","category":"timeout","message":"timeout","target":"a.com:443"}""",
        "component_rebuilt" to """{"kind":"outbound","name":"tokyo","reason":"file changed"}""",
        "selector_changed" to """{"group":"proxy","member":"tokyo"}""",
        "group_switched" to """{"group":"auto","network":"tcp","previous":"sg","member":"hk","reason":"failure"}""",
        "latency_tested" to """{"outbound":"us","url":"u","tested_at_ms":0,"error":{"kind":"timeout","message":"timed out"}}""",
        "rule_set_updated" to """"ads"""",
        "rule_set_failed" to """{"name":"ads","category":"connect","error":"refused","fallback":"cached"}""",
        "subscription_updated" to """{"name":"air","added":1,"removed":0,"renamed":0}""",
        "subscription_failed" to """{"name":"air","category":"status","error":"HTTP 503","fallback":"cached"}""",
        "managed_failed" to """{"category":"timeout","error":"timed out","next_attempt_ms":0}""",
        "managed_pending" to """{"reason":"waiting for the network"}""",
        "mode_changed" to """{"mode":"global","previous":"rule","actor":"macOS App"}""",
        "capture_changed" to """{"external":false,"status":{"platform_controlled":false,"desired":{"tun":true},"actual":{"system_proxy":false,"tun":true}}}""",
        "overlay_added" to overlay,
        "overlay_removed" to overlay,
        "overlay_expired" to overlay,
        "overlay_invalidated" to """{"overlay":$overlay,"reason":"gone"}""",
        "state_problem" to """{"store":"timeline","problem":"save_failed","error":"disk full"}""",
        "config_problem" to """{"kind":"files_not_reloaded","error":"rules.txt: not found"}""",
        "resource_problem" to """{"kind":"rules_skipped","name":"ads","recognized":120,"skipped":{"PROCESS-NAME":2,"GEOIP":1},"no_resolve":3}""",
        "routing_problem" to """{"kind":"flow_limit","limit":4096}""",
        "system_problem" to """{"kind":"system_proxy_failed","error":"denied"}""",
        "control_problem" to """{"kind":"plaintext","listen":"0.0.0.0:9090"}""",
        "routes_changed" to """{"change":"interface","previous":{"name":"en0"},"current":{"name":"en1","gateway":"192.168.1.1"},"closed":2}""",
        "socket_failed" to """{"code":"socket.defunct","params":{"role":"dns"}}""",
        "system_resumed" to """{"slept_ms":60000,"short_sleeps":431,"detected_by":"notification"}""",
        "network_changed" to """{"change":"interface","network":{"id":"n","kind":"wifi","name":"家里"}}""",
        "observation_added" to observation,
        "conclusion_started" to """{"key":"mtu_blackhole:network:home","kind":"mtu_blackhole","object":{"kind":"network","name":"home"},"level":"handled","scope":"local_network","evidence":{"count":2,"first_ms":1,"last_ms":2},"action":"clamp_segments","text":"conclusion.mtu_blackhole","since_ms":1}""",
        "conclusion_updated" to """{"key":"mtu_blackhole:network:home","kind":"mtu_blackhole","object":{"kind":"network","name":"home"},"level":"handled","scope":"local_network","evidence":{"count":2,"first_ms":1,"last_ms":2},"action":"clamp_segments","text":"conclusion.mtu_blackhole","since_ms":1}""",
        "conclusion_ended" to """{"key":"mtu_blackhole:network:home","kind":"mtu_blackhole","object":{"kind":"network","name":"home"},"level":"handled","scope":"local_network","evidence":{"count":2,"first_ms":1,"last_ms":2},"action":"clamp_segments","text":"conclusion.mtu_blackhole","since_ms":1,"ended":"recovered","ended_ms":3}""",
        "observation_cleared" to observation,
        "memory_reclaimed" to """{"source":"system","freed_bytes":2048}""",
        "insight_finding_started" to finding,
        "insight_finding_ended" to finding,
        "attention_raised" to attention,
        "attention_updated" to attention,
        "attention_resolved" to """{"key":"node_down:hk","since_ms":1,"ended":"recovered","ended_ms":2,"text":"conclusion.node_down","kind":"node_down","data":{"outbound":"hk","stage":"tls","failures":4,"window_ms":12000}}""",
        "lifecycle" to """{"kind":"started","build":"0.9.0","generation":52}""",
        "tailscale_status" to """{"name":"ts","state":"running","peers":[],"complete":true}""",
        "taildrop_received" to """{"name":"ts","filename":"a.jpg","size":2,"from":"iphone"}""",
        "taildrop_sending" to """{"id":"1","name":"ts","filename":"a.pdf","target":"mac","sent":4,"size":4,"state":"done"}""",
        )

        /** Every step of the daemon's life, as the kernel sends it. */
        val lifecycle = listOf(
        """{"kind":"started","build":"0.9.0","generation":52,"config":"/etc/rivulet.json","control_socket":"/var/run/rivulet.sock"}""",
        """{"kind":"stopping","signal":"SIGTERM"}""",
        """{"kind":"stopped"}""",
        """{"kind":"draining","open":3,"timeout_s":30}""",
        """{"kind":"closing_flows","open":3,"cause":"timeout"}""",
        """{"kind":"took_over"}""",
        """{"kind":"handed_over"}""",
        """{"kind":"reload_ignored"}""",
        """{"kind":"reloading","config":"/etc/rivulet.json"}""",
        """{"kind":"reloaded","generation":53}""",
        """{"kind":"reload_failed","cause":"invalid","error":"line 3","keeping":52}""",
        """{"kind":"upgrade_starting","binary":"/usr/local/bin/rivulet"}""",
        """{"kind":"upgrade_spawned","pid":42}""",
        """{"kind":"upgrade_took_over","pid":42,"build":"0.9.1","elapsed_ms":800,"draining":3,"tun":1,"drain_timeout_s":30}""",
        """{"kind":"upgrade_failed","error":"exec"}""",
        """{"kind":"control_stopped"}""",
        """{"kind":"log_level_changed","from":"info","to":"debug"}""",
        """{"kind":"no_sleep_notification","reason":"no IOKit"}""",
        """{"kind":"network_watch_limited","error":"denied"}""",
        """{"kind":"handover_tun_missing","inbound":"tun-in"}""",
        """{"kind":"handover_unconfirmed","error":"broken pipe"}""",
        """{"kind":"upgrade_resumed"}""",
        """{"kind":"update_restarting","error":"versions differ"}""",
        )

        fun chinese(s: String) = s.any { it.code in 0x4E00..0x9FFF }

        fun of(kind: String) = LogEvent.of(LogEntry(event = event(kind, samples.getValue(kind)), level = LogLevel.Info, message = "", seq = 1, timeMs = 1))
    }

    @Test
    fun onlyExplicitRecoveryIsShownAsRecovered() {
        for ((reason, label) in listOf(
            "" to "判断结束，原因未知", "future" to "判断结束，原因未知",
            "no_samples" to "样本不足，停止判断", "recovered" to "已恢复",
        )) {
            val data = if (reason.isEmpty()) finding else finding.dropLast(1) + ""","ended":"$reason"}"""
            assertTrue(line("insight_finding_ended", data).text.endsWith("延迟$label"))
        }
        assertTrue(line("insight_finding_ended", finding.dropLast(1) + ""","ended":"superseded"}""").text.endsWith(" 被别的问题取代"))
    }

    @Test
    fun everyKindReadsInChinese() {
        val never = setOf(
            EventKind.Traffic, EventKind.TrafficTotal, EventKind.Log, EventKind.LogError, EventKind.LogWarn, EventKind.LogInfo, EventKind.LogDebug,
            EventKind.NetworkNamed, EventKind.UpdateChanged,
        )
        val kinds = EventKind.knownCases.filter { it !in never }.map { it.raw }
        assertEquals("a sample for every kind the kernel logs", kinds.toSet(), samples.keys)
        for (kind in kinds) {
            val e = LogEvent.of(LogEntry(event = event(kind, samples.getValue(kind)), level = LogLevel.Info, message = "english", seq = 1, timeMs = 1))
            assertNotEquals(kind, "english", e.text)
            assertTrue("$kind: ${e.text}", e.kind != LogEvent.Kind.Other && chinese(e.text))
            for (f in e.fields) assertTrue("$kind: ${f.label}", chinese(f.label))
        }
        for (step in lifecycle) {
            val e = LogEvent.of(LogEntry(event = event("lifecycle", step), level = LogLevel.Info, message = "english", seq = 1, timeMs = 1))
            assertTrue("$step: ${e.text}", e.kind != LogEvent.Kind.Other && chinese(e.text) && !e.text.contains("Rivulet："))
        }
    }

    @Test
    fun everyPathFactReadsInChinese() {
        fun text(kind: String, fact: String, path: String): String {
            val o = """{"id":4,"fact":$fact,"path":$path,"evidence":3,"started_ms":0}"""
            return LogEvent.of(LogEntry(event = event(kind, o), level = LogLevel.Info, message = "english", seq = 1, timeMs = 1)).text
        }
        val direct = """{"kind":"direct","network":1}"""
        val node = """{"kind":"node","tag":"hk","instance":1}"""
        assertEquals("路径观察 · QUIC 不通", text("observation_added", """{"kind":"quic_unreachable"}""", direct))
        assertEquals("路径观察结束 · hk QUIC 不通", text("observation_cleared", """{"kind":"quic_unreachable"}""", node))
        assertEquals("路径观察 · 大包不通", text("observation_added", """{"kind":"mtu_blackhole"}""", direct))
        assertEquals("路径观察结束 · hk 大包不通", text("observation_cleared", """{"kind":"mtu_blackhole"}""", node))
        assertEquals("路径观察 · 需要网页登录", text("observation_added", """{"kind":"captive_portal","portal":"http://wifi.example/"}""", direct))
        assertEquals("结论结束 · 大包不通 · 已恢复", of("conclusion_ended").text)
        assertEquals("路径观察结束 · 需要网页登录", text("observation_cleared", """{"kind":"captive_portal"}""", direct))
        assertEquals("路径观察 · IPv6 不通", text("observation_added", """{"kind":"ipv6_unreachable"}""", direct))
        assertEquals("路径观察 · DNS 答案可疑", text("observation_added", """{"kind":"suspect_dns","name":"a.example"}""", direct))
    }

    @Test
    fun attentionReadsAsTheNotificationsSay() {
        val raised = line("attention_raised", attention)
        assertEquals("待处理 · hk 连不上", raised.text)
        assertEquals(listOf(LogEvent.Link.Outbound("hk")), raised.links)
        assertEquals(listOf("详情：12 秒内 4 次握手失败"), raised.fields.map { "${it.label}：${it.value}" })
        val quiet = line(
            "attention_raised",
            """{"key":"group_down:auto","level":"connectivity","conclusion_level":"needs_you","since_ms":1,"updated_ms":1,"quiet":true,"text":"conclusion.group_down","kind":"group_down","data":{"group":"auto","members":3,"failed_members":3}}""",
        )
        assertEquals("待处理 · auto 的节点都连不上", quiet.text)
        for (end in listOf("recovered", "not_in_use", "replaced", "superseded", "no_samples")) {
            val e = line(
                "attention_resolved",
                """{"key":"node_down:hk","since_ms":1,"ended":"$end","ended_ms":2,"text":"conclusion.node_down","kind":"node_down","data":{"outbound":"hk","stage":"connect","failures":3,"window_ms":10000}}""",
            )
            assertEquals(end, "待处理结束 · hk 连不上 · " + TextTable.conclusionEnd.getValue(end), e.text)
            assertEquals(LogEvent.Kind.Node, e.kind)
        }
    }

    /** Whether the app knows [payload]'s kind; the `when` makes a new kind a compile error here. */
    private fun known(payload: AttentionItem.Payload): Boolean = when (payload) {
        is AttentionItem.Payload.NodeDown, is AttentionItem.Payload.GroupDown, is AttentionItem.Payload.LocalNetworkSlow,
        is AttentionItem.Payload.ServiceDown, is AttentionItem.Payload.NodeSlow, is AttentionItem.Payload.CaptureExternal,
        is AttentionItem.Payload.SubscriptionExpiring, is AttentionItem.Payload.SubscriptionExpired,
        is AttentionItem.Payload.SubscriptionQuotaLow, is AttentionItem.Payload.SubscriptionUsedUp,
        is AttentionItem.Payload.RuleSetEmpty, is AttentionItem.Payload.TailscaleNeedsLogin,
        is AttentionItem.Payload.TailscaleNeedsApproval, is AttentionItem.Payload.ManagedFailed,
        is AttentionItem.Payload.CaptivePortal, is AttentionItem.Payload.LocalNetworkFailing,
        is AttentionItem.Payload.DnsSlow, is AttentionItem.Payload.DnsFailing,
        is AttentionItem.Payload.FlowLimit, is AttentionItem.Payload.StateNotSaved, is AttentionItem.Payload.DeviceViewing,
        is AttentionItem.Payload.ChangeLeft -> true
        is AttentionItem.Payload.Unknown -> false
    }

    @Test
    fun everyKindOfAttentionReadsHeldAndEnded() {
        // kind, data, where the line goes, the sentence and its fields, the line when it ends.
        // Noon UTC for the expiry: the same day in any zone the tests run in.
        val kinds = listOf(
            listOf("node_down", """{"outbound":"hk","group":"proxy","stage":"tls","failures":4,"window_ms":12000}""", "Node",
                "hk 连不上 · 12 秒内 4 次握手失败|选择组：proxy", "hk 恢复"),
            listOf("group_down", """{"group":"auto","members":3,"failed_members":3}""", "Node",
                "auto 的节点都连不上 · 3/3 个成员探测失败", "auto 的节点 恢复"),
            listOf("local_network_slow", """{"network":"home","stage":"connect","median_ms":380,"reference_median_ms":40,"cellular_median_ms":60}""", "System",
                "home 慢 · 建连 380 ms，平时 40 ms|蜂窝：平时 60 ms", "home 的网速 恢复"),
            listOf("service_down", """{"network":"home","service":"YouTube","outbounds":["hk","jp"],"failure_rate":0.75}""", "System",
                "YouTube（旧分类） 连接失败增多 · 经 2 个出口 75% 失败|出口：hk、jp", "YouTube（旧分类） 恢复"),
            listOf("capture_external", """{"which":"system_proxy"}""", "System", "系统代理 被别的程序改了", "系统代理 恢复"),
            listOf("subscription_expiring", """{"subscription":"机场A","expire_ms":1797249600000}""", "Node",
                "订阅 机场A 快到期|到期：12月14日", "订阅 机场A 恢复"),
            listOf("subscription_expired", """{"subscription":"机场A","expire_ms":1797249600000}""", "Node",
                "订阅 机场A 已到期|到期：12月14日", "订阅 机场A 恢复"),
            listOf("subscription_quota_low", """{"subscription":"机场A","used_bytes":102005473280,"total_bytes":107374182400}""", "Node",
                "订阅 机场A 流量快用完 · 剩 5.00 GB|用量：95.0 GB / 100 GB", "订阅 机场A 恢复"),
            listOf("subscription_used_up", """{"subscription":"机场A","used_bytes":107374182400,"total_bytes":107374182400}""", "Node",
                "订阅 机场A 流量已用完|用量：100 GB / 100 GB", "订阅 机场A 恢复"),
            listOf("rule_set_empty", """{"rule_set":"ads","category":"http"}""", "RuleSet",
                "规则集 ads 为空|原因：下载中断 · 再试一次", "规则集 ads 恢复"),
            listOf("tailscale_needs_login", """{"endpoint":"ts","login_url":"https://login.example/a"}""", "Tailscale",
                "Tailscale ts 需要登录|登录：https://login.example/a", "Tailscale ts 恢复"),
            listOf("tailscale_needs_approval", """{"endpoint":"ts"}""", "Tailscale", "Tailscale ts 等待管理员批准", "Tailscale ts 恢复"),
            listOf("managed_failed", """{"host":"provider.example","category":"http"}""", "Config",
                "配置更新失败|来源：provider.example|原因：下载中断 · 再试一次", "配置更新失败 已恢复"),
            listOf("node_slow", """{"network":"home","outbound":"hk","states":["slower"],"stage":"tls"}""", "Node",
                "hk 比平时差 · 变慢 · 握手", "hk 恢复"),
            listOf("captive_portal", """{"portal":"http://login.wifi/"}""", "System",
                "当前网络需要网页登录|登录页：http://login.wifi/", "网页登录 恢复"),
            listOf("local_network_failing", """{"network":"home","failure_rate":0.4}""", "System",
                "home 失败变多 · 40% 失败", "home 恢复"),
            listOf("dns_slow", """{"network":"home","servers":["dhcp"],"median_ms":420,"reference_median_ms":18}""", "System",
                "home 的 DNS 变慢 · dhcp 420 ms，平时 18 ms", "home 的 DNS 恢复"),
            listOf("dns_failing", """{"network":"home","servers":["dhcp"],"failure_rate":0.9}""", "System",
                "home 的 DNS 不回应 · dhcp · 90% 没有回应", "home 的 DNS 恢复"),
            listOf("flow_limit", """{"limit":4096}""", "System", "连接数一直满 · 上限 4096 个，新连接被拒", "连接数一直满 恢复"),
            listOf("state_not_saved", """{"stores":["timeline","insight"]}""", "System",
                "状态文件一直写不进去 · 时间线、网络洞察", "状态文件一直写不进去 恢复"),
        )
        assertEquals(20, kinds.size)
        for ((kind, data, category, held, ended) in kinds) {
            val item = """{"key":"$kind:x","level":"diagnosis","conclusion_level":"needs_you","since_ms":1,"updated_ms":1,"text":"conclusion.$kind","kind":"$kind","data":$data}"""
            assertTrue(kind, known(RivuletJson.decodeFromString(AttentionItem.serializer(), item).payload))
            // The kernel's phrase around the conclusion's headline, which names the object.
            val raised = line("attention_raised", item)
            val subject = held.substringBefore("|").substringBefore(" ")
            assertTrue("$kind: ${raised.text}", raised.text.startsWith(TextTable.fill(TextTable.event.getValue("attention_raised"), mapOf("headline" to ""))))
            // The login page names no object.
            assertTrue("$kind: ${raised.text}", kind == "captive_portal" || subject in raised.text)
            assertEquals(kind, LogEvent.Kind.valueOf(category), raised.kind)
            val e = line("attention_resolved", """{"key":"$kind:x","since_ms":1,"ended":"recovered","ended_ms":2,"text":"conclusion.$kind","kind":"$kind","data":$data}""")
            assertTrue("$kind: ${e.text}", e.text.endsWith(" · " + TextTable.conclusionEnd.getValue("recovered")) && (kind == "captive_portal" || ended.substringBefore(" ") in e.text))
            assertEquals(kind, LogEvent.Kind.valueOf(category), e.kind)
        }
    }

    /** The log says what the kernel names, in the sample every client reads. */
    @Test
    fun theSharedSentencesAreSaid() {
        val sample = RivuletJson.parseToJsonElement(File(Repo.root, "apps/fixtures/sentences/sentences.json").readText()).jsonObject
        for (row in sample.getValue("events").jsonArray.map { it.jsonObject }) {
            val zh = row.getValue("zh").jsonPrimitive.content
            val event = RivuletJson.decodeFromJsonElement(Event.serializer(), row.getValue("event"))
            val said = requireNotNull(LogEvent.render(event)).text
            assertTrue("$said: $zh", zh in said)
        }
    }

    @Test
    fun linesWithoutAnEventStayAsTheyAre() {
        val line = "control: HTTP port 9090: address in use; keeping the current certificate"
        val e = LogEvent.of(LogEntry(level = LogLevel.Warn, message = line, seq = 1, timeMs = 1))
        assertTrue(e.kind == LogEvent.Kind.Other && e.text == line && e.raw)
    }

    private fun line(kind: String, data: String) = LogEvent.of(LogEntry(event = event(kind, data), level = LogLevel.Warn, message = "english", seq = 1, timeMs = 1))

    /** What the event's phrase makes of [what]: `状态文件出问题 · 运行状态没能保存`. */
    private fun wrapped(kind: String, what: String): String {
        val phrase = TextTable.event.getValue(kind)
        return if ("{what}" in phrase || "{step}" in phrase) TextTable.fill(phrase, mapOf("what" to what, "step" to what)) else what
    }

    private fun assertLine(kind: String, data: String, text: String, category: LogEvent.Kind, vararg fields: Pair<String, String>) {
        val e = line(kind, data)
        assertEquals(data, wrapped(kind, text), e.text)
        assertEquals(data, category, e.kind)
        assertEquals(data, fields.map { (l, v) -> LogEvent.Field(l, v) }, e.fields)
    }

    @Test
    fun namesEveryStateFile() {
        fun text(store: String, name: String? = null) =
            line("state_problem", """{"store":"$store","problem":"save_failed"${name?.let { ""","name":"$it"""" } ?: ""}}""").text
        val expected = mapOf(
            "runtime_state" to "运行状态没能保存",
            "config_history" to "配置历史没能保存",
            "overlays" to "临时修改没能保存",
            "traffic_history" to "流量记录没能保存",
            "rule_hits" to "规则的命中次数没能保存",
            "insight" to "网络洞察没能保存",
            "timeline" to "时间线没能保存",
            "network_conclusions" to "网络结论没能保存",
            "network_key" to "网络标识密钥没能保存",
            "network_names" to "网络名字没能保存",
            "latency_results" to "测速结果没能保存",
            "fakeip_mapping" to "FakeIP 映射没能保存",
            "subscription_retry" to "订阅 air 的重试时间没能保存",
            "rule_set_retry" to "规则集 ads 的重试时间没能保存",
            "service_catalog_retry" to "服务目录的重试时间没能保存",
            "managed_status" to "配置更新状态没能保存",
            "attention" to "待处理没能保存",
        )
        assertEquals("every store", StateStore.knownCases.map { it.raw }.toSet(), expected.keys)
        for ((store, sentence) in expected) {
            val name = mapOf("subscription_retry" to "air", "rule_set_retry" to "ads")[store]
            assertEquals(wrapped("state_problem", sentence), text(store, name))
        }
        assertEquals(wrapped("state_problem", "future_store 没能保存"), text("future_store"))
        assertEquals(wrapped("state_problem", "订阅的重试时间没能保存"), text("subscription_retry"))
    }

    @Test
    fun readsStateProblems() {
        val sys = LogEvent.Kind.System
        assertLine("state_problem", """{"store":"runtime_state","problem":"unreadable","error":"bad json"}""", "运行状态读不了，已忽略", sys, "错误" to "bad json")
        assertLine("state_problem", """{"store":"overlays","problem":"unreadable","entry":7,"error":"bad op"}""", "临时修改 7 读不了，已忽略", sys, "错误" to "bad op")
        assertLine("state_problem", """{"store":"overlays","problem":"unsupported_version","version":3}""", "临时修改是第 3 版格式，已忽略", sys)
        assertLine("state_problem", """{"store":"fakeip_mapping","problem":"save_failed","error":"disk full"}""", "FakeIP 映射没能保存", sys, "错误" to "disk full")
    }

    @Test
    fun readsConfigProblems() {
        val config = LogEvent.Kind.Config
        assertLine("config_problem", """{"kind":"files_not_reloaded","error":"e"}""", "本地文件没能重新读取，沿用上一版", config, "错误" to "e")
        assertLine("config_problem", """{"kind":"expiry_failed","error":"e"}""", "到期的临时修改没能移除，稍后重试", config, "错误" to "e")
        assertLine(
            "config_problem", """{"kind":"profile_fallback","cause":"unreadable","error":"e","remove_error":"busy"}""",
            "保存的配置选择读不了，改用默认配置", config, "错误" to "e", "删除失败" to "busy",
        )
        assertLine("config_problem", """{"kind":"profile_fallback","cause":"invalid_name"}""", "保存的配置名无效，改用默认配置", config)
        assertLine("config_problem", """{"kind":"profile_fallback","cause":"missing","profile":"work"}""", "配置 work 已不在，改用默认配置", config)
        assertLine("config_problem", """{"kind":"profile_fallback","cause":"missing"}""", "配置已不在，改用默认配置", config)
        assertLine("config_problem", """{"kind":"conversion_skipped","profile":"old"}""", "配置 old 不是有效的 JSONC，转换时跳过", config)
        assertLine("config_problem", """{"kind":"device_differs","profile":"old","selected":"home"}""", "配置 old 的本机设置和 home 不同，没有保留", config)
        assertLine("config_problem", """{"kind":"service_device_kept","profile":"old"}""", "沿用服务的本机设置，配置 old 里的没有保留", config)
    }

    @Test
    fun readsResourceProblems() {
        val rules = line("resource_problem", samples.getValue("resource_problem"))
        assertEquals(wrapped("resource_problem", "规则集 ads 跳过 3 条"), rules.text)
        assertEquals(LogEvent.Kind.RuleSet, rules.kind)
        assertEquals(listOf(LogEvent.Link.RuleSet("ads")), rules.links)
        assertEquals(
            listOf(LogEvent.Field("识别", "120 条"), LogEvent.Field("跳过", "GEOIP 1、PROCESS-NAME 2"), LogEvent.Field("忽略 no-resolve", "3")),
            rules.fields,
        )
        assertLine(
            "resource_problem", """{"kind":"rules_skipped","name":"ads","recognized":10,"skipped":{"GEOIP":1}}""",
            "规则集 ads 跳过 1 条", LogEvent.Kind.RuleSet, "识别" to "10 条", "跳过" to "GEOIP 1",
        )
        assertLine(
            "resource_problem", """{"kind":"nodes_skipped","name":"air","count":2,"cause":"unsupported_type","example":"vmess://…"}""",
            "订阅 air 跳过 2 个节点，协议不支持", LogEvent.Kind.Node, "例子" to "vmess://…",
        )
        assertEquals(wrapped("resource_problem", "订阅 air 跳过 1 个节点，选项不支持"), line("resource_problem", """{"kind":"nodes_skipped","name":"air","count":1,"cause":"unsupported_field","example":"x"}""").text)
        assertEquals(wrapped("resource_problem", "订阅 air 跳过 1 个节点，写法有误"), line("resource_problem", """{"kind":"nodes_skipped","name":"air","count":1,"cause":"invalid_field","example":"x"}""").text)
        val cache = """{"code":"resource.cache","params":{}}"""
        assertLine(
            "resource_problem", """{"kind":"cache_unusable","resource":"rule_set","name":"ads","reason":$cache}""",
            "规则集 ads 缓存不能用，重新完整下载", LogEvent.Kind.RuleSet, "原因" to "缓存写入失败",
        )
        assertLine(
            "resource_problem", """{"kind":"cache_unusable","resource":"service_catalog","reason":$cache,"error":"bad json"}""",
            "服务目录缓存不能用，重新下载", LogEvent.Kind.System, "原因" to "缓存写入失败", "错误" to "bad json",
        )
        assertLine("resource_problem", """{"kind":"cache_restored","name":"ads","reason":$cache}""", "规则集 ads 已重新完整下载", LogEvent.Kind.RuleSet, "原因" to "缓存写入失败")
        assertLine(
            "resource_problem",
            """{"kind":"service_catalog_failed","category":"connect","error":"refused","next_attempt_ms":0,"reason":{"code":"download.connect","params":{}}}""",
            "服务目录更新失败，稍后重试", LogEvent.Kind.System, "原因" to "连不上",
        )
        assertLine(
            "resource_problem",
            """{"kind":"service_catalog_failed","category":"connect","error":"refused","next_attempt_ms":0,"reason":{"code":"future.code","params":{}}}""",
            "服务目录更新失败，稍后重试", LogEvent.Kind.System, "原因" to "refused",
        )
        assertLine(
            "resource_problem", """{"kind":"service_catalog_url","url":"ftp://x","error":"not https"}""",
            "服务目录地址无效", LogEvent.Kind.System, "地址" to "ftp://x", "错误" to "not https",
        )
    }

    @Test
    fun readsRoutingProblems() {
        assertLine("routing_problem", samples.getValue("routing_problem"), "连接数到了上限 4096，拒绝新连接", LogEvent.Kind.System)
        assertLine(
            "routing_problem", """{"kind":"resolve_failed","name":"a.com","category":"timeout","reason":{"code":"download.connect","params":{}}}""",
            "分流时解析 a.com 失败", LogEvent.Kind.Dns, "原因" to "连不上",
        )
        val unsupported = line("routing_problem", """{"kind":"udp_unsupported","outbound":"hk","destination":"1.1.1.1:443"}""")
        assertEquals(wrapped("routing_problem", "hk 不支持 UDP，丢弃发往 1.1.1.1:443 的数据包"), unsupported.text)
        assertEquals(LogEvent.Kind.Node, unsupported.kind)
        assertEquals(listOf(LogEvent.Link.Outbound("hk")), unsupported.links)
        assertLine(
            "routing_problem", """{"kind":"udp_failed","category":"unsupported","destination":"1.1.1.1:443","error":"no udp"}""",
            "UDP 发不出去，丢弃发往 1.1.1.1:443 的数据包", LogEvent.Kind.Node, "原因" to "出站不支持",
        )
        assertLine(
            "routing_problem", """{"kind":"direct_retry","request":"rule_sets.ads.url","cause":"download.connect"}""",
            "rule_sets.ads.url 失败，直连再试一次", LogEvent.Kind.System, "原因" to "连不上",
        )
        assertLine("routing_problem", """{"kind":"dns_self_answer","address":"198.18.0.4"}""", "当前网络 DNS 答了隧道地址 198.18.0.4，已拒绝", LogEvent.Kind.Dns)
    }

    @Test
    fun readsSystemProblems() {
        val sys = LogEvent.Kind.System
        assertLine("system_problem", """{"kind":"leftover_reverted","change":"route 1.2.3.4"}""", "已撤销上次遗留的系统改动", sys, "改动" to "route 1.2.3.4")
        assertLine(
            "system_problem", """{"kind":"leftover_failed","change":"route 1.2.3.4","error":"e"}""",
            "上次遗留的系统改动没能撤销", sys, "改动" to "route 1.2.3.4", "错误" to "e",
        )
        assertLine("system_problem", """{"kind":"pf_reference_kept"}""", "pf 的启用引用可能留到重启", sys)
        assertLine("system_problem", """{"kind":"system_proxy_failed","error":"e"}""", "没能设置系统代理", sys, "错误" to "e")
        assertLine("system_problem", """{"kind":"system_proxy_restore_failed","error":"e"}""", "没能恢复系统代理", sys, "错误" to "e")
        assertLine("system_problem", """{"kind":"bypass_routes_failed","error":"e"}""", "没能设置绕开 TUN 的路由", sys, "错误" to "e")
        assertLine("system_problem", """{"kind":"block_when_down_failed","error":"e"}""", "没能设置崩溃时断网", sys, "错误" to "e")
        assertLine("system_problem", """{"kind":"redemption_routes_failed","error":"e"}""", "FakeIP 退场路由没能更新", sys, "错误" to "e")
        assertLine(
            "system_problem", """{"kind":"batch_io_disabled","socket":"tun","interface":"utun4","operation":"sendmsg_x","error":"e"}""",
            "utun4 改为逐包收发", sys, "调用" to "sendmsg_x", "错误" to "e",
        )
        assertEquals(wrapped("system_problem", "TUN 改为逐包收发"), line("system_problem", """{"kind":"batch_io_disabled","socket":"tun","operation":"recvmsg_x","error":"e"}""").text)
        assertEquals(wrapped("system_problem", "QUIC 改为逐包收发"), line("system_problem", """{"kind":"batch_io_disabled","socket":"quic","operation":"sendmsg_x","error":"e"}""").text)
        assertLine(
            "system_problem", """{"kind":"routing_loop","inbound":"tun-in","network":"udp","source":"172.19.0.1:5353","destination":"1.1.1.1:53"}""",
            "自己的连接绕回 TUN 入站 tun-in，已丢弃", sys, "协议" to "UDP", "来源" to "172.19.0.1:5353", "目标" to "1.1.1.1:53",
        )
    }

    @Test
    fun readsControlProblems() {
        val sys = LogEvent.Kind.System
        assertLine("control_problem", """{"kind":"http_failed","kept":false,"error":"in use"}""", "控制接口的 HTTP 端口没能启动", sys, "错误" to "in use")
        assertLine("control_problem", """{"kind":"http_failed","kept":true,"error":"in use"}""", "控制接口的 HTTP 端口没能更改，沿用原端口", sys, "错误" to "in use")
        assertLine("control_problem", """{"kind":"unix_user_unknown","user":"bob","error":"e"}""", "本机用户 bob 不存在，不能用控制接口", sys, "错误" to "e")
        assertLine(
            "control_problem", """{"kind":"certificate_kept","listen":"0.0.0.0:9090","error":"e"}""",
            "HTTP 端口 0.0.0.0:9090 的证书读不了，沿用当前证书", sys, "错误" to "e",
        )
        assertLine("control_problem", samples.getValue("control_problem"), "HTTP 端口 0.0.0.0:9090 对外开放，没有 TLS", sys)
    }

    @Test
    fun readsRouteChanges() {
        val sys = LogEvent.Kind.System
        assertLine("routes_changed", samples.getValue("routes_changed"), "默认网卡从 en0 换成 en1", sys, "网关" to "192.168.1.1", "关闭连接" to "2 条")
        assertLine("routes_changed", """{"change":"interface","current":{"name":"en1"}}""", "默认网卡换成 en1", sys)
        assertLine("routes_changed", """{"change":"interface","previous":{"name":"en0"},"current":{"name":"en0","gateway":"192.168.1.1"}}""", "en0 的网关变了", sys, "网关" to "192.168.1.1")
        assertLine("routes_changed", """{"change":"interface","previous":{"name":"en0"},"closed":5}""", "默认网卡 en0 断开", sys, "关闭连接" to "5 条")
        assertLine(
            "routes_changed",
            """{"change":"address","current":{"name":"en0"},"previous_addresses":["192.168.1.2"],"addresses":["192.168.1.3","2001:db8::1"],"global_ipv6":true}""",
            "en0 的地址变了", sys, "之前" to "192.168.1.2", "现在" to "192.168.1.3、2001:db8::1、全局 IPv6",
        )
        assertLine("routes_changed", """{"change":"address","current":{"name":"en0"},"closed":1}""", "en0 的地址变了", sys, "之前" to "无", "现在" to "无", "关闭连接" to "1 条")
        assertEquals(wrapped("routes_changed", "默认网卡的地址变了"), line("routes_changed", """{"change":"address"}""").text)
        assertEquals(wrapped("routes_changed", "默认网卡断开"), line("routes_changed", """{"change":"interface"}""").text)
        assertLine("routes_changed", """{"change":"reported"}""", "系统报告网络变化", sys)
    }

    @Test
    fun saysWhichMemberWasReplaced() {
        val e = line("selector_changed", """{"group":"proxy","member":"tokyo","replaced":"osaka"}""")
        assertEquals("proxy 换成 tokyo · osaka 已不在", e.text)
        assertEquals(LogEvent.Kind.Node, e.kind)
        assertEquals(listOf(LogEvent.Link.Outbound("proxy"), LogEvent.Link.Outbound("tokyo")), e.links)
    }

    @Test
    fun readsTheNewLifecycleSteps() {
        fun step(data: String) = line("lifecycle", data)
        assertEquals(wrapped("lifecycle", "交接来的 TUN 入站 tun-in 已不在配置里"), step("""{"kind":"handover_tun_missing","inbound":"tun-in"}""").text)
        val unconfirmed = step("""{"kind":"handover_unconfirmed","error":"broken pipe"}""")
        assertEquals(wrapped("lifecycle", "没能通知旧进程接手完成"), unconfirmed.text)
        assertEquals(listOf(LogEvent.Field("错误", "broken pipe")), unconfirmed.fields)
        assertEquals(wrapped("lifecycle", "升级没有完成，本进程继续运行"), step("""{"kind":"upgrade_resumed"}""").text)
        assertEquals(LogEvent.Kind.System, step("""{"kind":"upgrade_resumed"}""").kind)
        val restarting = step("""{"kind":"update_restarting","error":"versions differ"}""")
        assertEquals(wrapped("lifecycle", "新内核不能原地交接，改为重启"), restarting.text)
        assertEquals(listOf(LogEvent.Field("原因", "versions differ")), restarting.fields)
    }

    @Test
    fun namesThePanelForAccountChanges() {
        val config = LogEvent.Kind.Config
        assertLine(
            "config_applied", """{"generation":52,"actor":"alice","account":"alice","source":"write"}""",
            "配置已应用 · 面板", config, "发起" to "面板", "账户" to "alice",
        )
        assertLine(
            "config_applied", """{"generation":52,"actor":"alice","account":"alice","source":"apply"}""",
            "配置已应用 · 面板", config, "发起" to "面板", "账户" to "alice",
        )
        assertLine("mode_changed", """{"mode":"global","previous":"rule","actor":"alice","account":"alice"}""", "模式从规则换成全局 · 面板", config, "账户" to "alice")
        val overlay = """{"id":3,"actor":"alice","account":"alice","created_at_ms":0,"ops":[],"note":"临时直连"}"""
        assertLine("overlay_added", overlay, "临时直连，直到撤销 · 面板", config, "账户" to "alice")
        assertLine("overlay_removed", overlay, "撤销「临时直连」 · 面板", config, "账户" to "alice")
        assertLine("overlay_added", """{"id":4,"created_at_ms":1000,"expires_at_ms":3601000,"ops":[],"note":"ycombinator.com 改走 直连"}""", "ycombinator.com 改走 直连，1 小时后换回", config)
        // Without an account, the actor as before.
        assertLine("mode_changed", samples.getValue("mode_changed"), "模式从规则换成全局 · App", config)
    }

    @Test
    fun saysWhereAGenerationCameFrom() {
        fun text(data: String) = LogEvent.of(LogEntry(event = event("config_applied", data), level = LogLevel.Info, message = "", seq = 1, timeMs = 1)).text
        assertEquals("配置已应用 · 启动", text("""{"generation":52,"source":"startup"}"""))
        assertEquals("配置已应用 · App", text("""{"generation":52,"actor":"macOS App","source":"write"}"""))
        assertEquals("配置已应用 · 切换配置", text("""{"generation":52,"actor":"rivulet profiles select","source":"profile_switch"}"""))
        assertEquals("配置已应用 · 命令行", text("""{"generation":52,"actor":"SIGHUP"}"""))
        assertEquals("配置已应用 · 订阅", text("""{"generation":52,"source":"managed_update"}"""))
        assertEquals("配置已应用 · agent", text("""{"generation":52,"actor":"agent","source":"write"}"""))
    }

    @Test
    fun namesTheObjectsItMentions() {
        assertEquals(listOf(LogEvent.Link.Outbound("proxy"), LogEvent.Link.Outbound("tokyo")), of("selector_changed").links)
        assertEquals(listOf(LogEvent.Link.RuleSet("ads")), of("rule_set_failed").links)
        assertEquals(listOf(LogEvent.Link.Peer("iphone")), of("taildrop_received").links)
        assertEquals(listOf(LogEvent.Link.Network("n")), of("network_changed").links)
        val failure = of("component_error")
        assertEquals("us 出错 · 出站超时", failure.text)
        assertEquals(listOf(LogEvent.Link.Outbound("us")), failure.links)
        assertTrue(LogEvent.Field("目标", "a.com:443") in failure.fields)
        assertTrue(failure.fields.any { it.label == "原因" })
    }

    /** A component error toward [target]. */
    private fun entry(seq: Long, target: String, level: LogLevel = LogLevel.Error, at: Long = 0, name: String = "us-naive"): Pair<LogEntry, LogEvent> {
        val ev = event("component_error", """{"name":"$name","category":"timeout","message":"timeout","target":"$target"}""")
        val e = LogEntry(event = ev, level = level, message = "$name: $target: timeout", seq = seq, timeMs = if (at == 0L) seq * 1000 else at)
        return e to LogEvent.of(e)
    }

    @Test
    fun foldsTheSameEventInARow() {
        val lines = LogLine.fold(
            listOf(
                entry(1, "a.com:443"), entry(2, "b.com:443"), entry(3, "c.com:443"), entry(4, "c.com:443", name = "hk-ss"),
                entry(5, "c.com:443", LogLevel.Warn), entry(6, "d.com:443", LogLevel.Warn),
            ),
        )
        assertEquals(listOf(3, 1, 2), lines.map { it.count })
        assertTrue(lines[0].id == 1L && lines[0].last.seq == 3L)
        // The latest's fields, where it went last.
        assertEquals("c.com:443", lines[0].event.fields.first().value)
    }

    @Test
    fun headsEachEarlierDay() {
        val zone = ZoneId.of("Asia/Shanghai")
        val now = 1_765_420_000_000L // 2025-12-11 10:26 in Shanghai
        val today = LocalDate.of(2025, 12, 11).atStartOfDay(zone).toInstant().toEpochMilli()
        val yesterday = LogLine.fold(listOf(entry(1, "a.com:443", LogLevel.Info, at = today - 60_000)))
        val later = LogLine.fold(listOf(entry(2, "b.com:443", LogLevel.Info, at = today + 60_000)))
        assertEquals(1, LogRow.rows(later, now, zone).size)
        val rows = LogRow.rows(yesterday + later, now, zone)
        assertEquals(4, rows.size)
        assertEquals("12月10日 星期三", LogRow.title((rows[0] as LogRow.Day).date, now, zone))
        assertEquals("今天", LogRow.title((rows[2] as LogRow.Day).date, now, zone))
    }
}
