package dev.rivulet.app

import dev.rivulet.app.logic.ConclusionText
import dev.rivulet.app.logic.Conclusions
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.sample.ConclusionSample
import dev.rivulet.control.Event
import dev.rivulet.control.RivuletJson
import java.io.File
import kotlinx.serialization.Serializable
import kotlinx.serialization.builtins.ListSerializer
import org.junit.Assert.assertEquals
import org.junit.Test

/**
 * The cross-platform check: the shared sample of conclusions (`apps/fixtures/conclusions`)
 * placed, colored and notified as its expectations say, by the same code the home page, the
 * recent events and the notifications use.
 */
class ConclusionsFixtureTest {
    @Serializable
    data class Row(val key: String, val places: List<String>, val tone: String, val notify: Boolean, val ended: Boolean? = null) {
        val id: String get() = key + if (ended == true) " ended" else ""
    }

    private val dir = File(Repo.root, "apps/fixtures/conclusions")
    private val sample = ConclusionSample.load(dir)
    private val expected = RivuletJson.decodeFromString(ListSerializer(Row.serializer()), File(dir, "expected.json").readText())
    private val names = { id: String -> sample.networkNames[id] }

    @Test
    fun theSampleReadsAsExpected() {
        val recent = mutableMapOf<String, Conclusions.Recent>()
        for (e in sample.timeline) {
            val shown = Conclusions.recent(e, names) ?: continue
            when (val p = e.event.payload) {
                is Event.Payload.ConclusionStarted -> recent[p.value.key] = shown
                is Event.Payload.ConclusionEnded -> recent["ended:" + p.value.key] = shown
                else -> Unit
            }
        }
        val actual = sample.conclusions.map { c ->
            val place = Conclusions.home(c)
            val shown = recent[c.key]
            if (place.home != Conclusions.Home.None && shown != null) assertEquals("${c.key}: one tone on the page and in 最近", place.tone, shown.tone)
            Row(
                key = c.key,
                places = listOfNotNull(place.home.takeIf { it != Conclusions.Home.None }?.id, "recent".takeIf { shown != null }),
                tone = place.tone.takeIf { place.home != Conclusions.Home.None }?.id ?: shown?.tone?.id ?: Conclusions.Tone.None.id,
                notify = Conclusions.notifies(c, Notices.Channel::onByDefault),
            )
        } + sample.ended.map { c ->
            val shown = recent["ended:" + c.key]
            Row(c.key, listOfNotNull("recent".takeIf { shown != null }), shown?.tone?.id ?: Conclusions.Tone.None.id, notify = false, ended = true)
        }
        assertEquals("every row of the expectations, and only those", expected.map { it.id }.toSet(), actual.map { it.id }.toSet())
        for (row in expected) assertEquals(row, actual.first { it.id == row.id })
    }

    @Test
    fun theWordsComeFromTheTextTable() {
        val said = sample.conclusions.associate { it.key to Notices.note(it, names) }
        val down = said.getValue("node_down:node:company-naive")
        assertEquals("company-naive 连不上", down.title)
        assertEquals(listOf("换节点"), down.buttons.map { it.label })
        assertEquals("蜂窝 变慢", said.getValue("local_network_slow:network:${sample.networkId}").title)
        assertEquals("company-naive 变慢", said.getValue("node_slow:node:company-naive").title)
        assertEquals("example.com 失败变多", said.getValue("service_down:site:example.com").title)
        val ipv6 = sample.conclusions.first { it.kind.raw == "ipv6_unreachable" }
        assertEquals("IPv6 不通，改走 IPv4", ConclusionText.handled(ConclusionText.said(ipv6)))
        val first = sample.conclusions.first()
        assertEquals("从 ${dev.rivulet.app.logic.Format.hourMinute(first.sinceMs)} 起 · 这个节点 · 依据 ${first.evidence.count} 次", ConclusionText.meta(first))
    }
}
