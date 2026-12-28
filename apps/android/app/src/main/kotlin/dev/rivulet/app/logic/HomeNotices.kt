package dev.rivulet.app.logic

import dev.rivulet.control.Conclusion
import dev.rivulet.control.ConclusionKind
import dev.rivulet.control.ConclusionLevel
import dev.rivulet.control.ConclusionObjectKind

/** The colour a notice wears, by what it asks of the reader, the most urgent first; as the
 * Apple apps tell them apart. */
enum class NoticeTone {
    /** It keeps traffic from getting through now. */
    Problem,

    /** It waits for the user, without hurry. */
    Action,

    /** Slower than usual, or told ahead of time. */
    Watch,

    /** A newer version of the app, which can wait. */
    Update,
    ;

    companion object {
        fun of(kind: String): NoticeTone = when (kind) {
            "node_down", "group_down", "capture_external", "captive_portal", "subscription_expired", "subscription_used_up" -> Problem
            "rule_set_empty", "tailscale_needs_login", "tailscale_needs_approval", "managed_failed" -> Action
            else -> Watch
        }
    }
}

/** What holds now and the reader should know of: one thing, what it opens and what can be done. */
data class HomeNotice(
    val id: String,
    val tone: NoticeTone,
    val title: String,
    val body: String? = null,
    /** Where what it is about is told in full. */
    val target: Notices.Target? = null,
    val buttons: List<Notices.Button> = emptyList(),
    /** When it began; null for what only the app knows. */
    val sinceMs: Long? = null,
    /** It was told before and came back. */
    val quiet: Boolean = false,
    /** The app keeps itself whether it was told: it floats as soon as the app is in use. */
    val untold: Boolean = false,
    /** That a paired device looks at this phone, which has a symbol of its own. */
    val looking: Boolean = false,
) {
    companion object {
        /** All of them, the most urgent first: [own] are the app's notes, [pending] the managed
         * configuration's first download. */
        fun of(
            held: List<Conclusion>, network: String?, own: List<Notices.Note> = emptyList(), pending: String? = null, networkName: (String) -> String? = { null },
        ): List<HomeNotice> = buildList {
            own.forEach { add(HomeNotice(it.key, it.tone, it.title, it.body, it.target, it.buttons, it.sinceMs)) }
            held.sortedWith(Conclusions.LISTED).forEach { c ->
                if (c.level != ConclusionLevel.NeedsYou && c.level != ConclusionLevel.TellsWhy && c.kind.raw != "device_viewing") return@forEach
                // Another network's says nothing about this one.
                val about = c.`object`
                if (about.kind == ConclusionObjectKind.Network && about.name.isNotEmpty() && network != null && about.name != network) return@forEach
                val note = Notices.note(c, networkName)
                // The buttons change the group; the text tells about the node.
                val target = if (about.kind == ConclusionObjectKind.Node) Notices.Target.Node(about.name) else note.target
                val looking = c.kind == ConclusionKind.DeviceViewing
                val (title, body) = if (looking) Links.viewed(c) else note.title to note.body
                add(HomeNotice(c.key, NoticeTone.of(c.kind.raw), title, body, target, note.buttons, c.sinceMs, c.quiet == true, looking = looking))
            }
            pending?.let { add(HomeNotice("managed", NoticeTone.Watch, it)) }
        }.sortedBy { it.tone }
    }
}

/**
 * Which notices float: each occurrence once, when it began within the last minute and while the
 * app was in use. What began before that the system's notification told already.
 */
class NoticeArrivals {
    private val known = mutableMapOf<String, Long>()

    fun take(items: List<HomeNotice>, nowMs: Long, usedSinceMs: Long?): List<String> = items.mapNotNull { item ->
        if (item.untold) return@mapNotNull item.id.takeIf { usedSinceMs != null && known.put(it, nowMs) == null }
        val since = item.sinceMs ?: return@mapNotNull null
        if (since <= (known[item.id] ?: 0)) return@mapNotNull null
        known[item.id] = since
        item.id.takeIf { usedSinceMs != null && since >= usedSinceMs && !item.quiet && since + RECENT_MS >= nowMs }
    }

    private companion object {
        const val RECENT_MS = 60_000L
    }
}
