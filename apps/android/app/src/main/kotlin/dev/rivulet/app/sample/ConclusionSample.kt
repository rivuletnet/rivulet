package dev.rivulet.app.sample

import dev.rivulet.control.Conclusion
import dev.rivulet.control.ConclusionEnded
import dev.rivulet.control.Event
import dev.rivulet.control.NetworkIdentity
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.TimelineEntry
import java.io.File
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.longOrNull

/**
 * The conclusions sample all three apps and the panel share (`apps/fixtures/conclusions`, the
 * Mac's `ConclusionSample`): what `conclusions.list` answers with every level at once, the
 * conclusions that ended and the network they are about. The cross-platform test reads it with
 * its expectations; the debug build shows it on the sample kernel.
 */
data class ConclusionSample(
    val nowMs: Long,
    /** The current network. */
    val networkId: String,
    val networks: List<NetworkIdentity>,
    /** The conclusions that hold. */
    val conclusions: List<Conclusion>,
    /** The conclusions that ended. */
    val ended: List<ConclusionEnded>,
) {
    /** The timeline the kernel would keep for the sample: a `conclusion_started` for each
     * conclusion that holds, a `conclusion_ended` for each that ended, oldest first. */
    val timeline: List<TimelineEntry>
        get() = (
            conclusions.map { TimelineEntry(atMs = it.sinceMs, level = it.level, networkId = networkId, event = Event(Event.Payload.ConclusionStarted(it))) } +
                ended.map {
                    TimelineEntry(
                        atMs = it.endedMs, level = it.level, networkId = networkId, ended = it.ended, endedMs = it.endedMs,
                        event = Event(Event.Payload.ConclusionEnded(it)),
                    )
                }
            ).sortedBy { it.atMs }

    /** The network names the sample gives, by id. */
    val networkNames: Map<String, String> get() = networks.associate { it.id to it.name }

    companion object {
        /** The sample's own now (2026-12-18 10:21 +08:00, as its README says); its times are around it. */
        const val SAMPLE_NOW_MS = 1_797_560_460_000L

        /** The keys that hold a time, not a length. */
        private val TIMES = setOf("since_ms", "ended_ms", "first_ms", "last_ms", "at_ms")

        /**
         * The sample in [dir], every time moved so that its now is [nowMs] when given, and its
         * network's id replaced by [network] when given, so it is about the network the app is on.
         */
        fun load(dir: File, nowMs: Long? = null, network: String? = null): ConclusionSample {
            val by = nowMs?.let { it - SAMPLE_NOW_MS } ?: 0
            val networks = RivuletJson.decodeFromString(ListSerializer(NetworkIdentity.serializer()), File(dir, "network.list.json").readText())
            val id = networks.firstOrNull()?.id.orEmpty()
            fun moved(e: JsonElement): JsonElement = when (e) {
                is JsonObject -> JsonObject(e.mapValues { (k, v) -> if (k in TIMES && v is JsonPrimitive && v.longOrNull != null) JsonPrimitive(v.longOrNull!! + by) else moved(v) })
                is JsonArray -> JsonArray(e.map(::moved))
                is JsonPrimitive -> if (network != null && e.isString && e.content == id) JsonPrimitive(network) else e
            }
            fun <T> read(name: String, serializer: kotlinx.serialization.KSerializer<T>): T =
                RivuletJson.decodeFromJsonElement(serializer, moved(RivuletJson.parseToJsonElement(File(dir, name).readText())))
            return ConclusionSample(
                nowMs = SAMPLE_NOW_MS + by, networkId = network ?: id,
                networks = if (network == null) networks else networks.map { if (it.id == id) it.copy(id = network) else it },
                conclusions = read("conclusions.list.json", ListSerializer(Conclusion.serializer())),
                ended = read("conclusion_ended.json", ListSerializer(ConclusionEnded.serializer())),
            )
        }
    }
}
