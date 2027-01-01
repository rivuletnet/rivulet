package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.TrafficBytes
import dev.rivulet.control.TrafficPoint
import dev.rivulet.control.TrafficSplit
import java.time.Instant
import java.time.ZoneId
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToLong

/** Average rates over one interval, bytes per second. [t] is the interval's start, Unix ms. */
data class RatePoint(val t: Long, val down: Double, val up: Double)

/** One bar per second for a minute, per minute for an hour, per hour for today. */
enum class TrafficRange(private val localized: () -> String, val slots: Int, val stepMs: Long) {
    Minute({ tr(S.minute) }, 60, 1_000),
    Hour({ tr(S.hour) }, 60, 60_000),
    Day({ tr(S.today) }, 24, 3_600_000);

    val label: String get() = localized()
}

/**
 * Turns the kernel's traffic samples (byte counts per interval) into rates, the same way the
 * panel and the macOS App do.
 */
object Traffic {
    const val MINUTE_MS = 60_000L
    const val QUARTER_MS = 15 * 60_000L

    /** The rates of a sample. A running interval (`partial`) is divided by the time it has run
     * so far, so the newest bar does not dip just because the interval is not over. */
    fun rate(p: TrafficPoint, nowMs: Long): RatePoint {
        val ms = if (p.partial == true) {
            val ran = if (nowMs > p.timeMs) nowMs - p.timeMs else 0
            max(1000, min(p.intervalMs, ran))
        } else {
            p.intervalMs
        }
        val per = if (ms > 0) 1000.0 / ms else 0.0
        return RatePoint(p.timeMs, p.downloadedBytes * per, p.uploadedBytes * per)
    }

    /** Adds one second to coarser points (minutes, quarter hours): into the running interval,
     * or as a new running interval. Points older than [keepMs] are dropped. Seconds older than
     * the running interval are ignored. A running interval read from the kernel carries the
     * time it had run then; from here on it spans [stepMs], so its rate is its bytes over the
     * time it has run now ([rate]), not over the time it had run when it was read. */
    fun accumulate(points: List<TrafficPoint>, second: TrafficPoint, stepMs: Long, keepMs: Long): List<TrafficPoint> {
        // The kernel puts a whole sample where its last millisecond falls.
        val start = (second.timeMs + max(1L, second.intervalMs) - 1) / stepMs * stepMs
        val next = points.toMutableList()
        val last = next.lastOrNull()
        val (down, up) = peakRates(second)
        if (last != null && last.timeMs == start) {
            next[next.size - 1] = last.copy(
                partial = true,
                intervalMs = stepMs,
                downloadedBytes = last.downloadedBytes + second.downloadedBytes,
                uploadedBytes = last.uploadedBytes + second.uploadedBytes,
                outbounds = adding(last.outbounds, second.outbounds),
                split = adding(last.split, second.split),
                peakDownloadRate = max(last.peakDownloadRate ?: 0, down),
                peakUploadRate = max(last.peakUploadRate ?: 0, up),
            )
        } else if (last == null || last.timeMs < start) {
            for (i in next.indices) if (next[i].partial == true) next[i] = next[i].copy(partial = false, intervalMs = stepMs)
            next += TrafficPoint(
                downloadedBytes = second.downloadedBytes, intervalMs = stepMs, partial = true, timeMs = start,
                uploadedBytes = second.uploadedBytes, peakDownloadRate = down, peakUploadRate = up,
                outbounds = second.outbounds, split = second.split,
            )
        } else {
            return points
        }
        val cutoff = if (start > keepMs) start - keepMs else 0
        val firstKept = next.indexOfFirst { it.timeMs >= cutoff }
        return if (firstKept > 0) next.drop(firstKept) else next
    }

    /** A point's fastest second, bytes per second. A second without the kernel's figure is its
     * own speed; a coarser point without it (saved before the kernel counted it) is at least its
     * average. */
    fun peakRates(p: TrafficPoint): Pair<Long, Long> {
        val per = 1000.0 / max(1L, p.intervalMs)
        return (p.peakDownloadRate ?: (p.downloadedBytes * per).toLong()) to (p.peakUploadRate ?: (p.uploadedBytes * per).toLong())
    }

    /** The fastest second among [points], bytes per second. */
    fun peak(points: Iterable<TrafficPoint>): Pair<Double, Double> {
        var down = 0L
        var up = 0L
        for (p in points) {
            val (d, u) = peakRates(p)
            down = max(down, d)
            up = max(up, u)
        }
        return down.toDouble() to up.toDouble()
    }

    /** Appends a second, keeping the last [keep] seconds. */
    fun appendSecond(points: List<TrafficPoint>, second: TrafficPoint, keep: Int = 60): List<TrafficPoint> {
        val last = points.lastOrNull()
        if (last != null && last.timeMs >= second.timeMs) return points
        return (points + second).takeLast(keep)
    }

    fun localMidnight(nowMs: Long, zone: ZoneId = ZoneId.systemDefault()): Long =
        Instant.ofEpochMilli(nowMs).atZone(zone).toLocalDate().atStartOfDay(zone).toInstant().toEpochMilli()

    /** Bytes since local midnight, from quarter-hour points (the running one included). */
    fun todayTotals(quarters: List<TrafficPoint>, nowMs: Long, zone: ZoneId = ZoneId.systemDefault()): Pair<Long, Long> {
        val midnight = localMidnight(nowMs, zone)
        var down = 0L
        var up = 0L
        for (p in quarters) {
            if (p.timeMs in midnight..nowMs) {
                down += p.downloadedBytes
                up += p.uploadedBytes
            }
        }
        return down to up
    }

    /** Today's bytes by where they went, as the kernel classified them when they moved: neither an
     * old point without it nor the rest of one is told apart by the configuration in use now. */
    fun todayDestinations(quarters: List<TrafficPoint>, nowMs: Long, zone: ZoneId = ZoneId.systemDefault()): HomeData.Destinations {
        val midnight = localMidnight(nowMs, zone)
        return quarters.filter { it.timeMs in midnight..nowMs }.fold(HomeData.Destinations()) { sum, p ->
            val total = p.downloadedBytes + p.uploadedBytes
            val split = p.split?.takeIf { it.direct + it.mesh + it.proxy <= total } ?: TrafficSplit(direct = 0, mesh = 0, proxy = 0)
            HomeData.Destinations(
                sum.proxy + split.proxy, sum.direct + split.direct, sum.mesh + split.mesh,
                sum.unknown + total - split.direct - split.mesh - split.proxy,
            )
        }
    }

    private fun adding(a: Map<String, TrafficBytes>?, b: Map<String, TrafficBytes>?): Map<String, TrafficBytes>? {
        if (a == null || b == null) return a ?: b
        return a + b.mapValues { (name, more) ->
            a[name]?.let { TrafficBytes(downloadedBytes = it.downloadedBytes + more.downloadedBytes, uploadedBytes = it.uploadedBytes + more.uploadedBytes) } ?: more
        }
    }

    private fun adding(a: TrafficSplit?, b: TrafficSplit?): TrafficSplit? {
        if (a == null || b == null) return a ?: b
        return TrafficSplit(direct = a.direct + b.direct, mesh = a.mesh + b.mesh, proxy = a.proxy + b.proxy)
    }

    /** Hourly rates for today, local time, from quarter-hour points. Every hour boundary in
     * every time zone falls on a quarter hour, so each point belongs to exactly one hour. The
     * current hour is divided by the time it has run. */
    fun hourlyToday(quarters: List<TrafficPoint>, nowMs: Long, zone: ZoneId = ZoneId.systemDefault()): List<RatePoint> {
        val midnight = Instant.ofEpochMilli(nowMs).atZone(zone).toLocalDate().atStartOfDay(zone)
        val out = mutableListOf<RatePoint>()
        for (h in 0 until 24) {
            val start = midnight.plusHours(h.toLong()).toInstant().toEpochMilli()
            val end = midnight.plusHours(h + 1L).toInstant().toEpochMilli()
            if (start > nowMs) break
            var down = 0L
            var up = 0L
            var seen = false
            for (p in quarters) {
                if (p.timeMs >= start && p.timeMs < end) {
                    down += p.downloadedBytes
                    up += p.uploadedBytes
                    seen = true
                }
            }
            if (!seen) continue
            val secs = max(1.0, (min(end, nowMs) - start) / 1000.0)
            out += RatePoint(start, down / secs, up / secs)
        }
        return out
    }

    /** Places points into `range.slots` fixed slots ending at the current one, so bars keep
     * their position as time moves; empty slots are null. */
    fun slots(points: List<RatePoint>, range: TrafficRange, nowMs: Long, zone: ZoneId = ZoneId.systemDefault()): List<RatePoint?> {
        val out = arrayOfNulls<RatePoint>(range.slots)
        if (range == TrafficRange.Day) {
            // Slot i is local hour i of today.
            val midnight = localMidnight(nowMs, zone)
            for (p in points) {
                val hour = Instant.ofEpochMilli(p.t).atZone(zone).hour
                if (p.t >= midnight && hour < out.size) out[hour] = p
            }
            return out.toList()
        }
        val step = range.stepMs
        val newest = points.maxByOrNull { it.t }
        if (range == TrafficRange.Minute && newest != null) {
            // The kernel stamps a second when it samples, not on the second, so a stamp's
            // second can skip one or repeat one. Seconds are counted back from the newest
            // instead, which stands in the last slot until a second goes by without one.
            val late = if (nowMs > newest.t + 2 * step) ((nowMs - newest.t - step) / step).toInt() else 0
            for (p in points) {
                val back = late + ((newest.t - p.t).toDouble() / step).roundToLong().toInt()
                if (back in 0 until range.slots) out[range.slots - 1 - back] = p
            }
            return out.toList()
        }
        val current = nowMs / range.stepMs
        for (p in points) {
            val index = p.t / range.stepMs
            if (index > current || current - index >= range.slots) continue
            out[range.slots - 1 - (current - index).toInt()] = p
        }
        return out.toList()
    }

    /** A smooth made-up wave, for sample data. */
    internal fun wave(i: Int, base: Double, amp: Double, period: Double): Long =
        max(0.0, base + amp * abs(kotlin.math.sin(i / period))).toLong()
}
