package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.LogEntry
import dev.rivulet.control.LogLevel

/** Log lines kept on screen, newest last, bounded (the Apple apps' `LogBuffer`). */
object LogBuffer {
    val order: List<LogLevel> = listOf(LogLevel.Error, LogLevel.Warn, LogLevel.Info, LogLevel.Debug, LogLevel.Trace)

    /** Whether [level] is at least as severe as [threshold]. */
    fun shown(level: LogLevel, threshold: LogLevel): Boolean {
        fun rank(l: LogLevel) = order.indexOf(l).let { if (it < 0) order.size else it }
        return rank(level) <= rank(threshold)
    }

    /** Adds newer entries at the end, keeping [limit] and dropping duplicates by `seq`. */
    fun append(entries: List<LogEntry>, new: List<LogEntry>, limit: Int): List<LogEntry> {
        val last = entries.lastOrNull()?.seq ?: 0
        val out = entries + new.filter { it.seq > last }
        return if (out.size > limit) out.drop(out.size - limit) else out
    }

    /** Adds older entries in front (paging back), of them the newest up to [limit] in all, so none
     * is missing between two that are there. */
    fun prepend(entries: List<LogEntry>, older: List<LogEntry>, limit: Int): List<LogEntry> {
        val first = entries.firstOrNull()?.seq ?: Long.MAX_VALUE
        return older.filter { it.seq < first }.sortedBy { it.seq }.takeLast(maxOf(0, limit - entries.size)) + entries
    }

    fun label(l: LogLevel): String = when (l) {
        LogLevel.Error -> tr(S.log_error)
        LogLevel.Warn -> tr(S.log_warning)
        LogLevel.Info -> tr(S.info)
        LogLevel.Debug -> tr(S.debug)
        LogLevel.Trace -> tr(S.trace)
        is LogLevel.Unknown -> l.raw
    }
}

