package dev.rivulet.app.model

import dev.rivulet.app.Language
import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.rivulet.app.logic.LogBuffer
import dev.rivulet.app.logic.LogEvent
import dev.rivulet.app.logic.LogLine
import dev.rivulet.control.EventKind
import dev.rivulet.control.LogEntry
import dev.rivulet.control.LogLevel
import dev.rivulet.control.LogQuery
import dev.rivulet.control.Methods
import dev.rivulet.control.SetLogLevel
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

/**
 * The logs page's data (the Apple apps' `LogsModel`): what the kernel's buffer holds, then live
 * entries while the page is shown, bounded; each line's sentence from its event.
 */
class LogsModel(val store: KernelStore, private val scope: CoroutineScope) {
    /** The least severe level shown. */
    var level: LogLevel by mutableStateOf(LogLevel.Info)
    var search by mutableStateOf("")

    /** Whether the page goes along with the newest line. While it does not, nothing being read is
     * dropped for what is new. */
    val following = mutableStateOf(true)
    var follow by following
    var entries: List<LogEntry> by mutableStateOf(emptyList())
        private set

    /** The least severe level the kernel keeps. */
    var kept: LogLevel by mutableStateOf(LogLevel.Info)
        private set
    var capacity by mutableStateOf(0L)
        private set
    private var reachedStart by mutableStateOf(false)

    /** The kernel's lines were read: without any, there are none. */
    var loaded by mutableStateOf(false)
        private set

    /** Whether older lines can be read. */
    val hasEarlier: Boolean get() = entries.isNotEmpty() && !reachedStart && entries.size < MOST
    var loadingEarlier by mutableStateOf(false)
        private set

    private var users = 0

    /** The kernel process (its start time) [entries] come from: it numbers them from 1. */
    private var session: Long? = null

    fun attach() {
        users += 1
        if (users > 1) return
        store.logs = this
        store.setPageKinds(KEY, setOf(EventKind.Log))
        scope.launch { load() }
    }

    fun detach() {
        users -= 1
        if (users > 0) return
        if (store.logs === this) store.logs = null
        store.setPageKinds(KEY, emptySet())
    }

    /** Lets go of the entries while no page shows them. */
    fun rest() {
        if (users > 0) return
        entries = emptyList()
        rendered.clear()
        reachedStart = false
        loaded = false
        follow = true
    }

    /** Each entry's sentence, rendered once per language. */
    private val rendered = HashMap<Long, LogEvent>()

    private var renderedLocale = Language.locale

    fun event(e: LogEntry): LogEvent {
        if (renderedLocale != Language.locale) {
            rendered.clear()
            renderedLocale = Language.locale
        }
        if (rendered.size > 2 * MOST) rendered.keys.retainAll(entries.map { it.seq }.toSet())
        return rendered.getOrPut(e.seq) { LogEvent.of(e) }.named(store::networkName)
    }

    /** The lines shown: at the level or above, the search found in the sentence or in the
     * kernel's own text, the same in a row folded. */
    val lines: List<LogLine> by derivedStateOf {
        val q = search.trim().lowercase()
        val level = level
        val shown = entries.filter { LogBuffer.shown(it.level, level) }.map { it to event(it) }
            .filter { (e, ev) -> q.isEmpty() || ev.text.lowercase().contains(q) || e.message.lowercase().contains(q) }
        LogLine.fold(shown)
    }

    /** Another process counts its entries from 1 again: those of the last one would hide them. */
    private fun follow(process: Long?) {
        if (process == null || process == session) return
        if (session != null) {
            entries = emptyList()
            rendered.clear()
            reachedStart = false
            loaded = false
            follow = true
        }
        session = process
    }

    suspend fun load() {
        follow(store.startedAtMs)
        val process = session
        val known = entries.lastOrNull()?.seq
        var read = emptyList<LogEntry>()
        var start: Boolean
        // Back to what is known from before, when the page was away for more than one read has.
        do {
            val list = runCatching { store.connection.call(Methods.logsRead, LogQuery(beforeSeq = read.firstOrNull()?.seq, limit = PAGE)) }.getOrNull() ?: return
            if (process != session) return
            kept = list.level
            capacity = list.capacity
            read = LogBuffer.prepend(read, list.entries, MOST)
            start = list.entries.size < PAGE
            val joins = known != null && (read.firstOrNull()?.seq ?: 0) <= known + 1
        } while (known != null && !joins && !start && read.size < MOST)
        // What does not join is left out rather than shown with a gap.
        val before = if (known != null && (read.firstOrNull()?.seq ?: 0) <= known + 1) entries.filter { it.seq <= known } else emptyList()
        if (before.isEmpty()) reachedStart = start
        // Entries that arrived while reading stay: the append drops the read ones they repeat.
        put(LogBuffer.append(before, read, MOST), entries)
        loaded = true
    }

    fun loadEarlier() {
        val first = entries.firstOrNull() ?: return
        if (loadingEarlier || reachedStart) return
        loadingEarlier = true
        val process = session
        scope.launch {
            try {
                val list = store.connection.call(Methods.logsRead, LogQuery(beforeSeq = first.seq, limit = PAGE))
                if (process != session) return@launch
                entries = LogBuffer.prepend(entries, list.entries, MOST)
                reachedStart = list.entries.size < PAGE
            } catch (_: Exception) {
            } finally {
                loadingEarlier = false
            }
        }
    }

    fun received(entry: LogEntry) {
        put(entries, listOf(entry))
    }

    private fun put(before: List<LogEntry>, new: List<LogEntry>) {
        val limit = if (follow) LIMIT else MOST
        val first = before.firstOrNull()?.seq
        entries = LogBuffer.append(before, new, limit)
        if (first != null && entries.first().seq != first) reachedStart = false
    }

    /** Changes what the kernel keeps, until it restarts. */
    fun keep(l: LogLevel) {
        scope.launch {
            try {
                kept = store.connection.call(Methods.logsSetLevel, SetLogLevel(level = l)).level
                // A level no longer kept would show nothing new.
                if (!LogBuffer.shown(level, kept)) level = kept
            } catch (e: Exception) {
                store.actionError = tr(S.couldn_t_change_log_level, KernelStore.message(e))
            }
        }
    }

    companion object {
        /** Lines kept while the newest are followed, and at most while older ones are read. */
        const val LIMIT = 2000
        const val MOST = 6000
        const val PAGE = 500L
        private const val KEY = "logs"
    }
}
