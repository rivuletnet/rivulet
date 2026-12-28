package dev.rivulet.app.logic

import dev.rivulet.control.ConclusionKind
import dev.rivulet.control.ConclusionLevel
import dev.rivulet.control.ConclusionObject
import dev.rivulet.control.ConclusionObjectKind
import dev.rivulet.control.Event
import dev.rivulet.control.HistoryEntry
import dev.rivulet.control.HistorySource
import dev.rivulet.control.InsightCauseKind
import dev.rivulet.control.InsightFinding
import dev.rivulet.control.TimelineEntry

/** The device's last hour: which events it lists, and where each of them leads. */
object LastHour {
    const val LENGTH_MS = 3_600_000L

    /** Where an event is told in full. */
    sealed interface Place {
        data class Object(val target: Notices.Target) : Place
        data class App(val key: String) : Place

        /** The configuration's versions, at the one the event made. */
        data object Versions : Place
        data object Connections : Place
        data object Home : Place
        data object Logs : Place
    }

    /**
     * The events of the hour before [now], the latest first, each occurrence of a conclusion once.
     * Those of another network than [network] say nothing about this one, and what still holds is
     * among the notices already, by its key in [held]. A change of the configuration says what
     * [history], the oldest first, has of it.
     */
    fun lines(timeline: List<TimelineEntry>, now: Long, network: String?, held: Set<String> = emptySet(), history: List<HistoryEntry> = emptyList(), networkName: (String) -> String? = { null }): List<Conclusions.Recent> {
        val seen = mutableSetOf<Any>()
        return timeline.sortedByDescending { it.endedMs ?: it.atMs }.mapNotNull { entry ->
            if ((entry.endedMs ?: entry.atMs) !in now - LENGTH_MS..now) return@mapNotNull null
            if (network != null && entry.networkId != null && entry.networkId != network) return@mapNotNull null
            val p = entry.event.payload
            // A temporary change and a switch have events of their own that say what they are for.
            if (p is Event.Payload.ConfigApplied && p.value.source in TOLD_APART) return@mapNotNull null
            val line = Conclusions.recent(leveled(entry), networkName) ?: return@mapNotNull null
            if (line.holding && line.id in held) return@mapNotNull null
            if (!seen.add(if (line.lasting) line.id to line.startMs else entry)) return@mapNotNull null
            val told = if (p is Event.Payload.ConfigApplied) version(entry, history)?.let(ConfigText::told) else null
            if (told == null) line else line.copy(text = told.first, detail = told.second.ifEmpty { null })
        }
    }

    private val TOLD_APART = setOf(HistorySource.OverlayAdded, HistorySource.OverlayRemoved, HistorySource.OverlayExpired, HistorySource.ProfileSwitch)

    /** Older kernels gave these no level. */
    private fun leveled(e: TimelineEntry): TimelineEntry = when (e.event.payload) {
        is Event.Payload.MemoryReclaimed, is Event.Payload.GroupSwitched, is Event.Payload.SystemResumed -> if (e.level == null) e.copy(level = ConclusionLevel.Handled) else e
        else -> e
    }

    /** Where [entry] leads: to what it is about, else to the logs. [direct] tells whether an
     * outbound is no node but the network itself. */
    fun place(entry: TimelineEntry, direct: (String) -> Boolean = { false }): Place {
        fun outbound(name: String, network: String): Place = Place.Object(if (direct(name)) Notices.Target.Network(network) else Notices.Target.Node(name))
        return when (val p = entry.event.payload) {
            is Event.Payload.ConclusionStarted -> p.value.let { conclusion(it.kind, it.`object`, it.args, entry.networkId) }
            is Event.Payload.ConclusionUpdated -> p.value.let { conclusion(it.kind, it.`object`, it.args, entry.networkId) }
            is Event.Payload.ConclusionEnded -> p.value.let { conclusion(it.kind, it.`object`, it.args, entry.networkId) }
            is Event.Payload.ConfigApplied, is Event.Payload.ProfileChanged, is Event.Payload.OverlayAdded, is Event.Payload.OverlayRemoved,
            is Event.Payload.OverlayExpired, is Event.Payload.OverlayInvalidated,
            -> Place.Versions
            is Event.Payload.ConfigProblem, is Event.Payload.ManagedPending, is Event.Payload.ManagedFailed, is Event.Payload.FollowChanged -> Place.Object(Notices.Target.Config)
            is Event.Payload.SelectorChanged -> Place.Object(Notices.Target.Group(p.value.group))
            is Event.Payload.ModeChanged, is Event.Payload.CaptureChanged -> Place.Home
            is Event.Payload.InsightFindingStarted -> finding(p.value, ::outbound)
            is Event.Payload.InsightFindingEnded -> finding(p.value, ::outbound)
            is Event.Payload.GroupSwitched -> {
                val member = p.value.member ?: p.value.previous
                val network = entry.networkId
                if (member != null && network != null) outbound(member, network) else Place.Object(Notices.Target.Group(p.value.group))
            }
            is Event.Payload.NetworkChanged -> p.value.network?.let { Place.Object(Notices.Target.Network(it.id)) } ?: Place.Logs
            else -> Place.Logs
        }
    }

    private fun conclusion(kind: ConclusionKind, about: ConclusionObject, args: Map<String, String>?, network: String?): Place = when (kind) {
        ConclusionKind.CaptureExternal -> Place.Home
        ConclusionKind.ManagedFailed -> Place.Object(Notices.Target.Config)
        ConclusionKind.FlowLimit -> Place.Connections
        ConclusionKind.StateNotSaved -> Place.Logs
        ConclusionKind.ChangeLeft -> Place.Versions
        else -> when (about.kind) {
            ConclusionObjectKind.App -> Place.App(about.name)
            // The text tells about the node, not about the group it is in.
            ConclusionObjectKind.Node -> Place.Object(Notices.Target.Node(about.name))
            ConclusionObjectKind.Network -> about.name.ifEmpty { network }?.let { Place.Object(Notices.Target.Network(it)) } ?: Place.Logs
            else -> Notices.target(kind, about, args)?.let(Place::Object) ?: Place.Logs
        }
    }

    private fun finding(f: InsightFinding, outbound: (String, String) -> Place): Place {
        val key = f.evidence.firstOrNull()?.key
        val network = Place.Object(Notices.Target.Network(f.network))
        return when (f.cause?.kind) {
            InsightCauseKind.LocalNetwork, InsightCauseKind.Dns -> network
            InsightCauseKind.Outbound -> (f.cause?.outbound ?: key?.outbound)?.let { outbound(it, f.network) } ?: Place.Logs
            else -> (f.cause?.service ?: key?.name)?.let { Place.Object(Notices.Target.Service(it)) }
                ?: key?.outbound?.let { outbound(it, f.network) } ?: network
        }
    }

    /** The version of what runs that [event] made, of [history], the oldest first; null when it is
     * no longer there. */
    fun version(event: TimelineEntry, history: List<HistoryEntry>): HistoryEntry? = when (val p = event.event.payload) {
        // It stays in the versions after it: only the first of them added it.
        is Event.Payload.OverlayAdded -> history.firstOrNull { it.source == HistorySource.OverlayAdded && it.overlays.orEmpty().any { o -> o.id == p.value.id } }
        is Event.Payload.OverlayRemoved -> history.ended(p.value.id)
        is Event.Payload.OverlayExpired -> history.ended(p.value.id)
        is Event.Payload.OverlayInvalidated -> history.lastOrNull { it.invalidated.orEmpty().any { o -> o.id == p.value.overlay.id } }
        is Event.Payload.ConfigApplied -> ConfigText.made(history, p.value.generation, p.value.source)
        is Event.Payload.ProfileChanged -> history.lastOrNull { it.profile == p.value.name && it.switched == true && it.appliedAtMs <= event.atMs }
        else -> null
    }

    private fun List<HistoryEntry>.ended(overlay: Long) = lastOrNull { it.ended.orEmpty().any { o -> o.id == overlay } }

    /** The configuration whose versions [event] is among, by name; null for the one in use. */
    fun profile(event: TimelineEntry, version: HistoryEntry?): String? = (event.event.payload as? Event.Payload.ProfileChanged)?.value?.name ?: version?.profile
}
