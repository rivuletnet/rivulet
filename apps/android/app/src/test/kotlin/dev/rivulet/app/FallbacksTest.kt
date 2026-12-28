package dev.rivulet.app

import dev.rivulet.app.logic.FlowRow
import dev.rivulet.app.logic.InsightConnections.Show
import dev.rivulet.app.logic.LinkFacts
import dev.rivulet.app.logic.LinkKey
import dev.rivulet.app.logic.LinkNaming
import dev.rivulet.app.logic.fallback
import dev.rivulet.app.logic.from
import dev.rivulet.app.logic.joined
import dev.rivulet.app.logic.times
import dev.rivulet.app.model.LinkInvestigation
import dev.rivulet.control.Flow
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.decodeFromJsonElement
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

/** An app that goes on trying QUIC does not fill the list with its tries. */
class FallbacksTest {
    private val json = Json { ignoreUnknownKeys = true }

    private val file = json.parseToJsonElement(
        generateSequence(File("").absoluteFile) { it.parentFile }.map { File(it, "cases/fallbacks.json") }.first { it.exists() }.readText(),
    ).jsonObject

    private fun row(over: Map<String, JsonElement>) =
        FlowRow.of(json.decodeFromJsonElement<Flow>(JsonObject(file.getValue("flow").jsonObject + over)))

    /** The cases that every client keeps to. */
    @Test
    fun triesOfOneAppForOneNameAreOneConnection() {
        val cases = file.getValue("cases").jsonArray.map { it.jsonObject }
        assertTrue(cases.isNotEmpty())
        for (case in cases) {
            val shown = case.getValue("shown").jsonArray.map { it.jsonObject }.map { one ->
                one.getValue("rows").jsonArray.map { it.jsonPrimitive.long } to one.getValue("app").jsonPrimitive.content
            }
            val rows = case.getValue("rows").jsonArray.map { row(it.jsonObject) }.joined()
            assertEquals(case.getValue("name").jsonPrimitive.content, shown, rows.map { r -> r.tries.map { it.id }.ifEmpty { listOf(r.id) } to r.from.key })
        }
    }

    /** One in the list and in the numbers around it, with all of its tries in its details. */
    @Test
    fun theListCountsThemOnce() {
        fun tried(id: Long, at: Long) = row(mapOf("id" to JsonPrimitive(id), "started_ms" to JsonPrimitive(at), "ended_ms" to JsonPrimitive(at)))
        val state = LinkInvestigation().apply { period = LinkInvestigation.Period.Minute }
        // Of the last minute only the last try.
        val frame = LinkInvestigation.Frame(100_000, null, listOf(tried(1, 1_000), tried(2, 1_300), tried(3, 90_000)))
        val pool = state.pool(frame, LinkNaming.plain) { _, _ -> 0.0 }
        assertEquals(1, pool.count(Show.All))
        assertEquals(listOf(1), state.choices(LinkKey.Axis.Source, frame, LinkNaming.plain).map { it.count })
        val one = pool.visible.single()
        assertEquals("改走 TCP ×3", one.row.fallback)
        assertEquals(1_000L to 90_000L, one.row.startedMs to one.row.endedMs)
        val field = LinkFacts(one, null) { it }.sections.flatMap { it.fields }.single { it.title == "改走 TCP" }
        assertEquals(3, (field.value as LinkFacts.Value.Text).text.lines().size)
    }

    /** A counter that never gets through is one failure, however often its app tries. */
    @Test
    fun failuresAlikeAreCountedOnce() {
        val failed = file.getValue("cases").jsonArray.map { it.jsonObject }.last().getValue("rows").jsonArray[0].jsonObject
        val rows = (1L..101L).map { row(failed + mapOf("id" to JsonPrimitive(it), "started_ms" to JsonPrimitive(1_000 * it), "ended_ms" to JsonPrimitive(1_000 * it + 100))) }
        val pool = LinkInvestigation().pool(LinkInvestigation.Frame(102_000, null, rows), LinkNaming.plain) { _, _ -> 0.0 }
        assertEquals(1 to 1, pool.count(Show.Failed) to pool.count(Show.All))
        val one = pool.visible.single()
        assertEquals("×101", one.row.times)
        val fields = LinkFacts(one, null) { it }.sections.flatMap { it.fields }
        assertTrue((fields.single { it.title == "失败" }.value as LinkFacts.Value.Text).text.endsWith("×101"))
        assertTrue(fields.none { it.title == "耗时" || it.title == "改走 TCP" })
    }
}
