package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.InsightReport
import dev.rivulet.control.InsightReportCursor
import dev.rivulet.control.InsightReportQuery
import dev.rivulet.control.ReportCategory
import dev.rivulet.control.RivuletJson
import java.io.OutputStream
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.serialization.json.*

/** In-memory JSON Lines only. The private cursor and its key are never part of the document. */
class InsightReportPreview private constructor(
    val window: Window,
    val categories: Map<ReportCategory, Long>,
    val kept: Set<ReportCategory>,
    val omitted: Long,
    private val lines: List<ByteArray>,
    val sizeBytes: Long,
) {
    val count get() = lines.size

    fun line(index: Int): String = lines[index].decodeToString()

    fun writeTo(output: OutputStream) {
        for (line in lines) {
            output.write(line)
            output.write('\n'.code)
        }
    }

    class TooLarge : Exception()

    /** What it is about: from [start] until [end]. */
    data class Window(val start: Long, val end: Long)

    companion object {
        val defaults = setOf(ReportCategory.Nodes, ReportCategory.Services, ReportCategory.Apps)
        val labels get() = linkedMapOf(
            ReportCategory.Addresses to tr(S.ip_address), ReportCategory.Domains to tr(S.domain),
            ReportCategory.Networks to Phrase.kind("network"), ReportCategory.Nodes to Phrase.kind("node"),
            ReportCategory.Services to tr(S.service), ReportCategory.Apps to Phrase.kind("app"),
        )

        suspend fun collect(
            window: Window,
            keep: Set<ReportCategory>,
            limit: Long = 16L shl 20,
            fetch: suspend (InsightReportQuery) -> InsightReport,
        ): InsightReportPreview {
            val lines = ArrayList<ByteArray>()
            var size = 0L
            var cursor: InsightReportCursor? = null
            var started: Long? = null
            do {
                currentCoroutineContext().ensureActive()
                val previous = cursor
                val query = if (previous == null) {
                    InsightReportQuery(keep = keep.toList(), sinceMs = window.start, untilMs = window.end)
                } else InsightReportQuery(after = previous)
                val page = fetch(query)
                require(page.lines.isNotEmpty() || previous != null && page.next == null)
                for (line in page.lines) {
                    require(line.isNotBlank() && '\n' !in line && '\r' !in line)
                    val bytes = line.encodeToByteArray()
                    size += bytes.size + 1
                    if (size > limit) throw TooLarge()
                    lines += bytes
                }
                cursor = page.next
                if (cursor != null) {
                    require(cursor.sinceMs == window.start && cursor.untilMs == window.end && cursor.keep.toSet() == keep)
                    require(cursor.key.isNotEmpty())
                    if (previous == null) {
                        started = cursor.atMs
                    } else {
                        require(cursor.key == previous.key && cursor.atMs == previous.atMs && cursor.flowsSkipped == previous.flowsSkipped)
                        require(cursor.part > previous.part || cursor.part == previous.part && cursor.sent > previous.sent)
                    }
                }
            } while (cursor != null)
            val header = RivuletJson.parseToJsonElement(lines.first().decodeToString()).jsonObject
            require(header.getValue("kind").jsonPrimitive.content == "report")
            val report = header.getValue("report").jsonObject
            require(report.getValue("since_ms").jsonPrimitive.long == window.start)
            require(report.getValue("until_ms").jsonPrimitive.long == window.end)
            if (started != null) require(report.getValue("at_ms").jsonPrimitive.long == started)
            require(report.getValue("keep").jsonArray.map { ReportCategory.of(it.jsonPrimitive.content) }.toSet() == keep)
            val fields = report.getValue("categories").jsonArray
            require(fields.size == labels.size)
            val categories = fields.associate {
                val category = ReportCategory.of(it.jsonObject.getValue("category").jsonPrimitive.content)
                require(it.jsonObject.getValue("kept").jsonPrimitive.boolean == (category in keep))
                category to it.jsonObject.getValue("values").jsonPrimitive.long
            }
            require(categories.keys == labels.keys)
            val removed = report["removed"]?.jsonObject
            val omitted = listOf("flows_beyond_limit", "logs_beyond_limit").sumOf {
                removed?.get(it)?.jsonPrimitive?.longOrNull ?: 0L
            }
            return InsightReportPreview(window, categories, keep.toSet(), omitted, lines, size)
        }
    }
}
