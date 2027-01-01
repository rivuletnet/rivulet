package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.app.Language
import dev.rivulet.control.TextTable
import dev.rivulet.control.LatencyErrorKind
import dev.rivulet.control.LatencyResult
import dev.rivulet.control.LatencySegments
import dev.rivulet.control.TailscaleState
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import kotlin.math.max
import kotlin.math.roundToLong

/**
 * Number formatting shared with the panel, the command line and the macOS App: decimal
 * units (1 MB = 1,000,000 bytes) and three significant digits.
 */
object Format {
    private val latin = listOf("B", "KB", "MB", "GB", "TB", "PB")
    private val cyrillic = listOf("Б", "КБ", "МБ", "ГБ", "ТБ", "ПБ")
    private val units get() = if (Language.locale.language == "ru") cyrillic else latin
    val megabytes get() = units[2]
    val millis get() = if (Language.locale.language == "ru") "мс" else "ms"
    val second get() = if (Language.locale.language == "ru") "с" else "s"
    fun perSecond(unit: String) = "$unit/$second"
    val comma get() = if (Language.locale.language == "zh") "，" else ", "
    val listSeparator get() = if (Language.locale.language == "zh") "、" else ", "
    val wordSpace get() = if (Language.locale.language == "zh") "" else " "
    val colon get() = if (Language.locale.language == "zh") "：" else ": "
    fun parenthesized(value: String) = if (Language.locale.language == "zh") "（$value）" else " ($value)"
    fun quoted(value: String): String = when (Language.locale.language) {
        "zh" -> "「$value」"
        "ru" -> "«$value»"
        else -> "“$value”"
    }

    /** `18.4 GB`, `512 B`. */
    fun bytes(value: Double): String = split(value).let { "${it.first} ${it.second}" }

    fun bytes(value: Long): String = bytes(value.toDouble())

    /** Traffic of a provider's plan, `200 GB`: the panels it is compared with count in steps of
     * 1024 and write GB all the same. */
    fun plan(bytes: Long): String = split(bytes.toDouble(), step = 1024).let { "${it.first} ${it.second}" }

    /** `4.21 MB/s`. */
    fun rate(bytesPerSecond: Double): String = split(bytesPerSecond).let { "${it.first} ${perSecond(it.second)}" }

    /** The number and unit apart, for layouts that set the unit smaller. */
    fun split(value: Double, step: Int = 1000): Pair<String, String> {
        if (!value.isFinite() || value <= 0) return "0" to units.first()
        var v = value
        var i = 0
        // What would round to a whole step is one of the next unit.
        while (v >= step - 0.5 && i < units.size - 1) {
            v /= step
            i += 1
        }
        return significant(v, bytes = i == 0) to units[i]
    }

    private fun significant(v: Double, bytes: Boolean): String = when {
        bytes -> v.roundToLong().toString()
        v >= 99.95 -> String.format(Language.locale, "%.0f", v)
        v >= 9.995 -> String.format(Language.locale, "%.1f", v)
        else -> String.format(Language.locale, "%.2f", v)
    }

    /** `8 分钟前`, `刚刚`. */
    fun ago(ms: Long, nowMs: Long): String {
        val seconds = max(0.0, (nowMs - ms) / 1000.0)
        return when {
            seconds < 45 -> tr(S.just_now)
            seconds < 3600 -> tr(S.minutes_ago, (seconds / 60).roundToLong())
            seconds < 86400 -> tr(S.hours_ago, (seconds / 3600).toLong())
            else -> tr(S.days_ago, (seconds / 86400).toLong())
        }
    }

    /** `52 分钟后`, `2 小时后`. */
    fun until(ms: Long, nowMs: Long): String = tr(S.in_duration, remaining(ms, nowMs))

    /** The same where there is little room: `52 分钟`. */
    fun remaining(ms: Long, nowMs: Long): String {
        val seconds = max(0.0, (ms - nowMs) / 1000.0)
        return when {
            seconds < 60 -> tr(S.less_than_min)
            seconds < 3600 -> tr(S.duration_minutes, kotlin.math.ceil(seconds / 60).toLong())
            else -> tr(S.duration_hours, (seconds / 3600).toLong())
        }
    }

    /** The time between two checks: `6 小时`, `1 天`, `90 分钟`. */
    fun interval(ms: Long): String {
        val minutes = max(1L, ms / 60_000)
        return when {
            minutes % 1440 == 0L -> tr(S.duration_days, minutes / 1440)
            minutes % 60 == 0L -> tr(S.duration_hours, minutes / 60)
            else -> tr(S.duration_minutes, minutes)
        }
    }

    /** How long since `ms`: `12 秒`, `3 分钟`, `2 小时 5 分`. */
    fun elapsed(fromMs: Long, nowMs: Long): String {
        val s = max(0L, (nowMs - fromMs) / 1000)
        return when {
            s < 60 -> tr(S.duration_seconds, s)
            s < 3600 -> tr(S.duration_minutes, s / 60)
            else -> tr(S.hours_minutes, s / 3600, s % 3600 / 60)
        }
    }

    fun monthDay(date: java.time.LocalDate): String = date.format(
        java.time.format.DateTimeFormatter.ofPattern(when (Language.locale.language) {
            "zh" -> "M月d日"
            "ru" -> "d MMM"
            else -> "MMM d"
        }, Language.locale),
    )

    fun date(ms: Long): String = when (val locale = Language.locale) {
        Locale.SIMPLIFIED_CHINESE -> SimpleDateFormat("yyyy-MM-dd", locale)
        else -> java.text.DateFormat.getDateInstance(java.text.DateFormat.MEDIUM, locale)
    }.format(Date(ms))

    fun clock(ms: Long): String = SimpleDateFormat("HH:mm:ss", Language.locale).format(Date(ms))

    /**
     * A line of parts joined by ` · ` that breaks only between parts: inside a part, spaces do
     * not break and word joiners keep the characters together, so a line never leaves one or
     * two characters of a part on the next.
     */
    fun keepParts(text: String): String {
        if (text.isEmpty() || Language.locale.language != "zh") return text
        // The dot stays with the part before it; the line breaks after it.
        return text.split(" · ").joinToString("\u00a0· ") { part ->
            val b = StringBuilder(part.length * 2)
            var i = 0
            while (i < part.length) {
                val c = part.codePointAt(i)
                if (i > 0) b.append('\u2060')
                b.appendCodePoint(if (c == ' '.code) 0x00A0 else c)
                i += Character.charCount(c)
            }
            b.toString()
        }
    }

    /** `10:16`, local time. */
    fun hourMinute(ms: Long): String = SimpleDateFormat("HH:mm", Language.locale).format(Date(ms))

    /** A duration the kernel reports twice: in microseconds when it can (`8.4 ms`, `42 ms`), else
     * in whole milliseconds as they are (`8 ms`, `<1 ms`). As the Apple apps' `Format.ms(us:ms:)`. */
    fun ms(us: Long?, ms: Long): String = msFigure(us, ms) + " ${Format.millis}"

    /** The same without the unit: `8.4`, `42`, `<1`. */
    fun msFigure(us: Long?, ms: Long): String {
        if (us == null) return if (ms < 1) "<1" else "$ms"
        // A stage that did not happen (no TLS to shake hands for) took no time at all.
        if (us == 0L) return "0"
        val value = us / 1000.0
        return when {
            value < 0.05 -> if (Language.locale.language == "ru") "<0,1" else "<0.1"
            value < 9.95 -> String.format(Language.locale, "%.1f", value)
            else -> "${value.roundToLong()}"
        }
    }

    fun minuteClock(ms: Long): String = SimpleDateFormat("HH:mm", Language.locale).format(Date(ms))
}

/** Labels for modes and states, as the panel shows them. Protocol names come from the
 * configuration schema ([Catalog]). */
object Labels {
    fun mode(m: String): String = TextTable.word["mode.$m"] ?: m

    fun tailscaleState(s: TailscaleState): String = when (s) {
        TailscaleState.Starting -> Phrase.word("tailscale_state.starting")
        TailscaleState.NeedsLogin -> Phrase.word("tailscale_state.needs_login")
        TailscaleState.NeedsApproval -> Phrase.word("tailscale_state.needs_approval")
        TailscaleState.Running -> Phrase.word("tailscale_state.running")
        is TailscaleState.Unknown -> s.raw
    }

    /** What an outbound is called wherever the app names one: the two every configuration has
     * in words, any other by the name it was given. */
    fun outbound(tag: String): String = when (tag) {
        "direct" -> Phrase.direct
        "block" -> tr(S.block)
        else -> tag
    }

    /** `媒体组`, `Proxy 组`: a group's name where it stands among other things. */
    fun asGroup(tag: String): String = when {
        Language.locale.language != "zh" -> tr(S.named_group, tag)
        tag.endsWith("组") -> tag
        else -> tag + if (tag.lastOrNull()?.code?.let { it < 128 } == true) " 组" else "组"
    }
}

object LatencyText {
    /** `8.4 ms`, `42 ms`, `<1 ms`, or the failure in a word or two: `连接超时`, `状态码 503`. */
    fun short(r: LatencyResult?): String {
        if (r == null) return "—"
        r.error?.let { e ->
            // The stage that ran out of time, without the limit, to stay short.
            if (e.code == dev.rivulet.control.ReasonCode.LatencyTimeout) return e.params?.get("stage")?.let { (it as? kotlinx.serialization.json.JsonPrimitive)?.content }
                .let { if (it == null) "" else ReasonText.word("latency_stage", it) }.let { it + if (it.isEmpty()) "" else Format.wordSpace } + ReasonText.word("io_kind", "timed out")
            e.code?.let { c -> ReasonText.phrase(c, e.params.orEmpty())?.let { return it } }
            if (e.kind == LatencyErrorKind.Status && r.status != null) return TextTable.fill(Phrase.reason("latency.status"), mapOf("status" to "${r.status}"))
            return label(e.kind)
        }
        return figure(r)?.let { "$it ${Format.millis}" } ?: "—"
    }

    /** The figure without the unit: one decimal below 10 ms when the kernel reports
     * microseconds (`8.4`, `42`), whole milliseconds when it does not (`8`, `<1`). */
    fun figure(r: LatencyResult): String? {
        if (r.error != null) return null
        r.unifiedMs?.let { return Format.msFigure(r.unifiedUs, it) }
        return r.coldMs?.let { Format.msFigure(r.coldUs, it) }
    }

    /** The figure shown: the unified latency (a second request on the same connection), or
     * the new connection's when the second request did not succeed; nothing for a failed test. */
    fun ms(r: LatencyResult): Long? = if (r.error == null) r.unifiedMs ?: r.coldMs else null

    /** The figure to sort by, in milliseconds (microseconds when the kernel gives them); null
     * for a failed test. */
    fun value(r: LatencyResult): Double? {
        if (r.error != null) return null
        r.unifiedMs?.let { u -> return r.unifiedUs?.let { it / 1000.0 } ?: u.toDouble() }
        return r.coldMs?.let { ms -> r.coldUs?.let { it / 1000.0 } ?: ms.toDouble() }
    }

    fun format(ms: Long): String = if (ms < 1) "<1 ${Format.millis}" else "$ms ${Format.millis}"

    /** `统一延迟 71 ms · 新建连接 213 ms`, or the new connection's alone when the second request
     * failed; null for a failed test. */
    fun figures(r: LatencyResult): String? {
        val cold = r.coldMs
        if (r.error != null || cold == null) return null
        return r.unifiedMs?.let { tr(S.unified_latency_new_connection, format(it), format(cold)) } ?: tr(S.new_connection_second_request_failed_no_unified, format(cold))
    }

    /** `解析 0 · 连接 202 · 握手 61 · 请求 61 ms`: the new connection's stages that completed, or null. */
    fun stages(r: LatencyResult): String? {
        val s = r.segments ?: return null
        val parts = listOf(Phrase.word("latency_stage.resolve") to s.resolveMs, tr(S.connect_stage) to s.connectMs, Phrase.word("latency_stage.tls") to s.handshakeMs, Phrase.word("latency_stage.http") to s.requestMs)
            .mapNotNull { (label, ms) -> ms?.let { "$label $it" } }
        return if (parts.isEmpty()) null else parts.joinToString(" · ") + " ${Format.millis}"
    }

    /** One stage of a connection's time, with both of the kernel's figures. */
    data class Segment(val label: String, val ms: Long, val us: Long?)

    /** The stages that completed, in order. */
    fun segments(s: LatencySegments): List<Segment> = listOf(
        Triple(Phrase.word("latency_stage.resolve"), s.resolveMs, s.resolveUs), Triple(tr(S.connect_stage), s.connectMs, s.connectUs),
        Triple(Phrase.word("latency_stage.tls"), s.handshakeMs, s.handshakeUs), Triple(Phrase.word("latency_stage.http"), s.requestMs, s.requestUs),
    ).mapNotNull { (label, ms, us) -> ms?.let { Segment(label, it, us) } }

    fun label(k: LatencyErrorKind): String = when (k) {
        LatencyErrorKind.Timeout -> Phrase.timeout
        LatencyErrorKind.Connect -> Phrase.reason("latency.connect")
        LatencyErrorKind.Tls -> Phrase.reason("latency.tls")
        LatencyErrorKind.Http -> Phrase.reason("latency.http")
        LatencyErrorKind.Status -> Phrase.reason("latency.status/unknown")
        LatencyErrorKind.Blocked -> Phrase.reason("latency.blocked")
        is LatencyErrorKind.Unknown -> k.raw
    }
}

object HostPort {
    fun split(s: String): Pair<String, String?> {
        if (s.startsWith("[")) {
            val close = s.indexOf(']')
            if (close > 0) {
                val rest = s.substring(close + 1)
                return s.substring(1, close) to (if (rest.startsWith(":")) rest.substring(1) else null)
            }
        }
        if (s.count { it == ':' } == 1) {
            val i = s.lastIndexOf(':')
            return s.substring(0, i) to s.substring(i + 1)
        }
        return s to null
    }
}
