package dev.rivulet.app.vpn

import dev.rivulet.embed.EmbedException
import java.io.IOException
import org.junit.Assert.assertEquals
import org.junit.Test

class VpnFailureTest {
    /** A configuration that cannot be used is not told to start again; what the kernel said stays
     * behind the ⓘ. */
    @Test
    fun aFailureSaysWhatToDo() {
        fun words(e: Exception) = VpnFailure.of(e).let { it.said to it.detail }
        assertEquals("这份配置用不了，请换一份，或在「配置」里修改" to "rules[2]: no outbound named hk", words(EmbedException.Config("rules[2]: no outbound named hk")))
        val said = """{"code":-32001,"message":"Invalid configuration","reason_code":"rpc.invalid_config","params":{},"data":{"diagnostics":[""" +
            """{"line":3,"column":5,"path":"/rules/0/outbound","message":"unknown field","code":"config.unknown_field","params":{"line":3,"column":5,"path":"/rules/0/outbound"}}]}}"""
        assertEquals("这份配置用不了，请换一份，或在「配置」里修改" to "配置无效：第 3 行 · 不认识的设置 · /rules/0/outbound", words(EmbedException.Refused(said)))
        val again = "VPN 启动失败，请重试。多次失败时请重启手机。"
        assertEquals(again to "the engine is already running", words(EmbedException.AlreadyRunning("the engine is already running")))
        assertEquals(again to "address in use", words(EmbedException.Start("address in use")))
        assertEquals(again to "java.io.IOException", words(IOException()))
        assertEquals(VpnFailure.NOT_ALLOWED to null, words(VpnFailure(VpnFailure.NOT_ALLOWED)))
    }
}
