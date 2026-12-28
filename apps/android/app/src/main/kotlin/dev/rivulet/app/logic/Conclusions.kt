package dev.rivulet.app.logic

import dev.rivulet.control.Conclusion
import dev.rivulet.control.ConclusionLevel
import dev.rivulet.control.ConclusionObject
import dev.rivulet.control.ConclusionObjectKind
import dev.rivulet.control.Event
import dev.rivulet.control.TimelineEntry

/**
 * Where the kernel's conclusions show: the kernel decides each one's
 * level and object, this only places it by them. The same rules as the Apple apps and the
 * panel; `apps/fixtures/conclusions` holds a sample and where each of its items goes, which
 * `ConclusionsFixtureTest` checks.
 */
object Conclusions {
    /** Where a conclusion shows on the home page. */
    enum class Home(val id: String) {
        /** The cards at the top: one each, with its buttons. */
        Card("card"),
        Network("network"),

        /** The nodes' layer: nodes and groups. */
        Node("node"),

        /** The services' layer, on the site's row. */
        Site("service"),

        /** Under the cards: what has no layer of its own (subscriptions, rule sets, endpoints,
         * the device). */
        Other("below_card"),
        None("none"),
    }

    enum class Tone(val id: String) { Orange("orange"), Gray("gray"), Plain("plain"), None("none") }

    data class Place(val home: Home, val tone: Tone)

    /** Where a conclusion that holds shows on the home page, by its level and object. */
    fun home(level: ConclusionLevel, kind: ConclusionObjectKind): Place = when (level) {
        ConclusionLevel.NeedsYou -> Place(Home.Card, Tone.Orange)
        ConclusionLevel.TellsWhy -> Place(layer(kind) ?: Home.Other, Tone.Orange)
        // The device's (memory, waking) and those without a layer: only in the recent events.
        ConclusionLevel.Handled -> layer(kind)?.takeIf { it != Home.Site }?.let { Place(it, Tone.Gray) } ?: Place(Home.None, Tone.None)
        else -> Place(Home.None, Tone.None)
    }

    private fun layer(kind: ConclusionObjectKind): Home? = when (kind) {
        ConclusionObjectKind.Network -> Home.Network
        ConclusionObjectKind.Node, ConclusionObjectKind.Group -> Home.Node
        ConclusionObjectKind.Site -> Home.Site
        else -> null
    }

    fun home(c: Conclusion): Place = home(c.level, c.`object`.kind)

    /** How a line of the recent events reads: what needs the user only once over (its card
     * shows it while it holds), gray; what tells why orange while it holds, gray once over; what
     * the kernel handled gray; what passes plain. */
    fun recentTone(level: ConclusionLevel?, holding: Boolean): Tone = when (level) {
        ConclusionLevel.NeedsYou -> if (holding) Tone.None else Tone.Gray
        ConclusionLevel.TellsWhy -> if (holding) Tone.Orange else Tone.Gray
        ConclusionLevel.Handled -> Tone.Gray
        ConclusionLevel.Passing -> Tone.Plain
        else -> Tone.None
    }

    /** Whether a conclusion that starts to hold is notified: one whose switch is [on], unless it
     * held again just now. */
    fun notifies(c: Conclusion, on: (Notices.Channel) -> Boolean): Boolean =
        c.quiet != true && Notices.channel(c.level, c.kind.raw)?.let(on) == true

    /** The kernel's order: the highest level first, then the latest. */
    val LISTED: Comparator<Conclusion> = compareByDescending<Conclusion> { rank(it.level) }.thenByDescending { it.sinceMs }

    fun rank(l: ConclusionLevel): Int = when (l) {
        ConclusionLevel.NeedsYou -> 4
        ConclusionLevel.TellsWhy -> 3
        ConclusionLevel.Handled -> 2
        ConclusionLevel.Passing -> 1
        else -> 0
    }

    /** What the page marks in orange: what needs the user or tells why. */
    fun isProblem(c: Conclusion): Boolean = c.level == ConclusionLevel.NeedsYou || c.level == ConclusionLevel.TellsWhy

    /** The conclusions about an object of the insight pages: a network by its id, a node, a
     * site by its service's name. */
    fun about(held: List<Conclusion>, kind: ConclusionObjectKind, name: String): List<Conclusion> =
        held.filter { it.`object`.kind == kind && it.`object`.name == name }

    /** A group's conclusions, and those of the nodes the kernel names it for. */
    fun aboutGroup(held: List<Conclusion>, group: String): List<Conclusion> = held.filter {
        (it.`object`.kind == ConclusionObjectKind.Group && it.`object`.name == group) ||
            (it.`object`.kind == ConclusionObjectKind.Node && it.args?.get("group") == group)
    }

    // MARK: The recent events

    /** One line of the recent events: one thing from its start to its end. */
    data class Recent(
        /** A conclusion's key; `event:<kind>@<at_ms>` for an event. */
        val id: String,
        val startMs: Long,
        /** When it ended; null while it holds, and for an event. */
        val endMs: Long?,
        /** A conclusion, with a start and maybe an end; else an event at [startMs]. */
        val lasting: Boolean,
        val text: String,
        val tone: Tone,
        val entry: TimelineEntry,
        /** What it is about, for a conclusion. */
        val about: ConclusionObject? = null,
        /** What there is to say under it, for a change of the configuration: how it was made. */
        val detail: String? = null,
    ) {
        val holding: Boolean get() = lasting && endMs == null
    }

    fun eventId(e: TimelineEntry): String = "event:${e.event.payload.kind}@${e.atMs}"

    /** A timeline entry as a line, or null for what the recent events leave out. */
    fun recent(e: TimelineEntry, networkName: (String) -> String? = { null }): Recent? {
        val level = e.level ?: return null
        return when (val p = e.event.payload) {
            is Event.Payload.ConclusionStarted, is Event.Payload.ConclusionUpdated -> {
                val c = (p as? Event.Payload.ConclusionStarted)?.value ?: (p as Event.Payload.ConclusionUpdated).value
                val tone = recentTone(level, holding = e.endedMs == null)
                if (tone == Tone.None) return null
                Recent(c.key, c.sinceMs, e.endedMs, true, line(ConclusionText.said(c), level, networkName), tone, e, c.`object`)
            }
            is Event.Payload.ConclusionEnded -> {
                val c = p.value
                val tone = recentTone(level, holding = false)
                if (tone == Tone.None) return null
                Recent(c.key, c.sinceMs, e.endedMs ?: c.endedMs, true, line(ConclusionText.said(c), level, networkName), tone, e, c.`object`)
            }
            else -> {
                // An event is over as it happens.
                val tone = recentTone(level, holding = false)
                if (tone == Tone.None) return null
                val text = LogEvent.render(e.event)?.named(networkName)?.text ?: return null
                Recent(eventId(e), e.atMs, null, false, text, tone, e)
            }
        }
    }

    /** A conclusion's line: what the kernel did with it, when it handled it. */
    private fun line(s: ConclusionText.Said, level: ConclusionLevel, networkName: (String) -> String?): String =
        if (level == ConclusionLevel.Handled) ConclusionText.handled(s, networkName) else ConclusionText.headline(s, networkName)

    /** The newest [limit] lines, newest first. */
    fun recent(timeline: List<TimelineEntry>, networkName: (String) -> String? = { null }, limit: Int = Int.MAX_VALUE): List<Recent> =
        timeline.asReversed().asSequence().mapNotNull { recent(it, networkName) }.take(limit).toList()
}
