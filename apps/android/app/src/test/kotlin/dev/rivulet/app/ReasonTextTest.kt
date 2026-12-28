package dev.rivulet.app

import dev.rivulet.app.logic.ReasonText
import dev.rivulet.control.ReasonCode
import kotlinx.serialization.json.JsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** The phrases come from the text table (apps/text.toml), filled with a code's params. */
class ReasonTextTest {
    @Test
    fun everyCodeHasAPhrase() {
        for (code in ReasonCode.knownCases) {
            assertTrue(code.raw, ReasonText.phrase(code, emptyMap()) != null)
        }
    }

    @Test
    fun paramsFillThePhrase() {
        fun p(vararg kv: Pair<String, Any>) = kv.associate { (k, v) -> k to if (v is Number) JsonPrimitive(v) else JsonPrimitive(v.toString()) }
        assertEquals("DNS 超时 · 5 s", ReasonText.phrase(ReasonCode.DnsTimeout, p("timeout_ms" to 5000)))
        assertEquals("连节点超时 · 1.5 s", ReasonText.phrase(ReasonCode.DiagnoseProbeTimeout, p("stage" to "connect_node", "timeout_ms" to 1500)))
        assertEquals("规则拦截 · #4 ads", ReasonText.phrase(ReasonCode.RouteRuleRejected, p("rule" to 3, "rule_name" to "ads")))
        assertEquals("上传 · 连接被重置", ReasonText.phrase(ReasonCode.FlowRelayFailed, p("side" to "upload", "io_kind" to "connection reset")))
        assertEquals(
            "远端 · 下载 · 连接被重置",
            ReasonText.phrase(ReasonCode.FlowRelayFailed, p("side" to "download", "peer" to "remote", "io_kind" to "connection reset")),
        )
        assertEquals("出站不支持 · udp", ReasonText.phrase(ReasonCode.RouteUnsupported, p("network" to "udp")))
        val fields = mapOf("fields" to kotlinx.serialization.json.JsonArray(listOf(JsonPrimitive("private_key"), JsonPrimitive("address"))))
        assertEquals("这台设备上不生效 · 缺 private_key、address", ReasonText.phrase(ReasonCode.ConfigDeviceIdentityMissing, fields))
        val seen = java.time.LocalDateTime.of(2026, 12, 21, 8, 14).atZone(java.time.ZoneId.systemDefault()).toInstant().toEpochMilli()
        assertEquals("nas 离线 · 上次在线 12月21日 08:14", ReasonText.phrase(ReasonCode.TailscalePeerOffline, p("device" to "nas", "last_seen_ms" to seen)))
        assertEquals("nas 离线", ReasonText.phrase(ReasonCode.TailscalePeerOffline, p("device" to "nas")))
        assertEquals("kernel words", ReasonText.text(ReasonCode.Unknown("new.code"), null, "kernel words"))
        assertEquals("kernel words", ReasonText.text(null, null, "kernel words"))
        assertEquals("DNS timed out", ReasonText.help(ReasonCode.DnsTimeout, null, "DNS timed out"))
    }
}
