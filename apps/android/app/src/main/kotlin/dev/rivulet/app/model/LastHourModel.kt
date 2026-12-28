package dev.rivulet.app.model

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.rivulet.app.logic.LastHour
import dev.rivulet.control.Empty
import dev.rivulet.control.Event
import dev.rivulet.control.HistoryEntry
import dev.rivulet.control.InsightTimelineQuery
import dev.rivulet.control.Methods
import dev.rivulet.control.ProfileQuery
import dev.rivulet.control.TimelineEntry
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive

/** The version [entry] of the configuration [profile] that an event leads to: none when it is no
 * longer there, and no name when what runs is no configuration of this device's list. */
class AskedVersion(val profile: String?, val entry: HistoryEntry?)

/** What the device's last hour lists, while it is shown. */
class LastHourModel(private val store: KernelStore) {
    var shown by mutableStateOf(false)
        private set

    /** The hour as last read; null before that. */
    var timeline: List<TimelineEntry>? by mutableStateOf(null)
        private set

    /** What the changes of the configuration in it changed, the oldest first. */
    var history: List<HistoryEntry> by mutableStateOf(emptyList())
        private set

    /** It could not be read. */
    var failed by mutableStateOf(false)
        private set

    fun show() {
        timeline = null
        history = emptyList()
        failed = false
        shown = true
    }

    fun close() {
        shown = false
    }

    suspend fun read() {
        val network = store.info?.network?.id
        val since = System.currentTimeMillis() - LastHour.LENGTH_MS
        val read = runCatching { store.call(Methods.insightTimeline, InsightTimelineQuery(network = network, sinceMs = since)) }.getOrNull()
        val versions = if (read?.entries.orEmpty().any { it.event.payload is Event.Payload.ConfigApplied }) versions() else null
        currentCoroutineContext().ensureActive()
        failed = read == null
        if (versions != null) history = versions
        if (read != null) timeline = read.entries
    }

    private suspend fun versions() = runCatching { store.call(Methods.configHistory, ProfileQuery()) }.getOrNull()

    /** Which version of which configuration [event] made. */
    suspend fun version(event: TimelineEntry): AskedVersion {
        val entry = LastHour.version(event, versions().orEmpty())
        val profiles = runCatching { store.call(Methods.profileList, Empty()) }.getOrNull().orEmpty()
        val current = profiles.firstOrNull { it.current }?.name ?: store.profileName
        val name = LastHour.profile(event, entry) ?: return AskedVersion(current, entry)
        // One that is gone has no versions, and none of the others is its.
        return if (profiles.any { it.name == name }) AskedVersion(name, entry) else AskedVersion(current, null)
    }
}
