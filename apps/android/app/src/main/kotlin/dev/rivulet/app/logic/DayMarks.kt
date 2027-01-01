package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.InsightBar
import dev.rivulet.control.InsightProblem
import java.time.Instant
import java.time.ZoneId
import java.time.temporal.ChronoUnit
import java.util.Locale

/** Where the problems stand on the chart of a day: the bars each one covers, and a place for its
 * name above them where it hides neither a bar nor another name. */
object DayMarks {
    data class Mark(val id: Long, val bars: IntRange, val running: Boolean, val started: Long)

    /** A name's place, in the chart's own units. */
    data class Place(val x: Float, val y: Float, val width: Float, val height: Float) {
        internal fun meets(o: Place) = x < o.x + o.width + APART && o.x < x + width + APART && y < o.y + o.height && o.y < y + height
    }

    private const val APART = 8f

    fun marks(problems: List<InsightProblem>, bars: List<InsightBar>, until: Long): List<Mark> {
        val first = bars.firstOrNull()?.startMs ?: return emptyList()
        fun bar(at: Long) = bars.indexOfLast { it.startMs <= at.coerceAtLeast(first) }
        return problems.filter { it.startedMs < until && it.lastMs >= first }.map { p ->
            val from = bar(p.startedMs)
            Mark(p.id, from..maxOf(from, bar(p.lastMs)), p.running, p.startedMs)
        }
    }

    /** The names that fit, by mark. What holds now comes first, then the latest; one without room
     * is left out rather than squeezed in. [tops] is where each bar's column begins. */
    fun place(marks: List<Mark>, widths: Map<Long, Float>, tops: List<Float>, step: Float, width: Float, line: Float): Map<Long, Place> {
        val out = LinkedHashMap<Long, Place>()
        if (tops.isEmpty()) return out
        for (mark in marks.sortedWith(compareByDescending<Mark> { it.running }.thenByDescending { it.started })) {
            val size = widths[mark.id]?.takeIf { it <= width } ?: continue
            val center = step * (mark.bars.first + mark.bars.last + 1) / 2
            val x = (center - size / 2).coerceIn(0f, width - size)
            val under = (x / step).toInt().coerceIn(tops.indices)..((x + size) / step).toInt().coerceIn(tops.indices)
            var place = Place(x, under.minOf { tops[it] } - line - 3, size, line)
            // Over another name when there is room above it.
            repeat(out.size) { out.values.firstOrNull(place::meets)?.let { place = place.copy(y = it.y - line) } }
            if (place.y >= 0) out[mark.id] = place
        }
        return out
    }
}

/** The times under the chart, on whole hours or days of the local clock. */
object DayTicks {
    data class Tick(val at: Long, val label: String)

    fun ticks(from: Long, until: Long, days: Boolean, every: Int, zone: ZoneId = ZoneId.systemDefault()): List<Tick> = buildList {
        val end = Instant.ofEpochMilli(until).atZone(zone)
        var at = Instant.ofEpochMilli(from).atZone(zone).truncatedTo(ChronoUnit.DAYS)
        while (at < end) {
            val ms = at.toInstant().toEpochMilli()
            if (ms in from until until) add(Tick(ms, if (days) tr(S.quantity_753, at.monthValue, at.dayOfMonth) else String.format(Locale.ROOT, "%02d:00", at.hour)))
            // Whole steps of the clock, also over a day of 23 or 25 hours.
            if (days) at = at.plusDays(every.toLong()) else do at = at.plusHours(1) while (at < end && at.hour % every != 0)
        }
    }
}
