package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.runtime.Immutable
import dev.rivulet.control.FlowOrigin
import dev.rivulet.control.FlowOriginKind
import dev.rivulet.control.FlowTarget
import dev.rivulet.control.FlowTargetKind
import dev.rivulet.control.SiteKey
import dev.rivulet.control.TextTable
import kotlinx.serialization.Serializable

/** What a connection has a part of, by what it is and never by what it is called: a rule's number
 * is that of one configuration, and several apps can share a name. [kind] tells apart the names
 * of one axis: an origin's kind, a rule's generation. */
@Serializable
data class LinkKey(val axis: Axis, val name: String, val kind: String = "") {
    /** In the order of a connection's way. */
    @Serializable
    enum class Axis { Source, Inlet, Rule, Group, Exit, Host, Network, FailureStage, Site }

    companion object {
        /** The way out of what a rule refused. */
        val blocked = LinkKey(Axis.Exit, "", "blocked")

        /** What the kernel calls the source of connections whose app it could not tell. */
        val unknownProcess = LinkKey(Axis.Source, "unknown", FlowOriginKind.System.raw)

        fun source(o: FlowOrigin) = LinkKey(Axis.Source, o.key, o.kind.raw)
        fun exit(tag: String) = LinkKey(Axis.Exit, tag)

        /** A registrable domain, or the main one of a service whose domains count as one. */
        fun site(domain: String) = LinkKey(Axis.Site, domain)
    }
}

/** Whether it is what Rivulet itself connected for. Those connections are not the user's visits:
 * lists and counts leave them out, but for a list narrowed to one of these or of evidence. */
val LinkKey.own: Boolean get() = axis == LinkKey.Axis.Source && kind == FlowOriginKind.Rivulet.raw

/** One of them with the name it shows. */
@Serializable
@Immutable
data class LinkPoint(val id: LinkKey, val title: String) {
    companion object {
        fun site(site: SiteKey) = LinkPoint(LinkKey.site(site.key), site.name ?: site.key)

        fun site(target: FlowTarget): LinkPoint {
            val shown = if (target.kind == FlowTargetKind.Domain) target.site?.name ?: target.site?.key ?: target.key else InsightConnections.name(target)
            return LinkPoint(LinkKey.site(target.site?.key ?: target.key), shown.ifEmpty { tr(S.unknown_destination) })
        }

        fun origin(o: FlowOrigin, appName: (String) -> String? = { null }) = LinkPoint(LinkKey.source(o), InsightConnections.name(o, appName))
    }
}

/** Which connection a row is: an id is used again by a later kernel. */
data class FlowRecord(val id: Long, val generation: Long, val startedMs: Long, val rejected: Boolean)

val FlowRow.record: FlowRecord get() = FlowRecord(id, generation, startedMs, kind == FlowRow.Kind.Rejected)

/** Who started it, also when the kernel only named an app. */
val FlowRow.from: FlowOrigin
    get() = origin ?: app?.let { FlowOrigin(key = it, kind = FlowOriginKind.App) } ?: FlowOrigin(key = "unknown", kind = FlowOriginKind.System)

val FlowRow.to: FlowTarget
    get() = target ?: FlowTarget(host = host, key = registrable ?: host, kind = if (domain == null) FlowTargetKind.Address else FlowTargetKind.Domain)

/** Whether Rivulet itself opened it (see [LinkKey.own]). */
val FlowRow.own: Boolean get() = origin?.kind == FlowOriginKind.Rivulet

/** What names the connections of a list as one configuration has them. */
class LinkNaming(
    private val generation: Long?,
    private val roles: Map<String, Catalog.Role>,
    private val app: (String) -> String?,
    /** What marks those that failed. */
    val troubles: Troubles = Troubles.none,
    /** A rule by its conditions when it has no name of its own. */
    private val ruleTitle: (FlowRow) -> String,
) {
    private val titles = HashMap<Triple<Long, FlowRow.Kind, String>, String>()

    fun rule(row: FlowRow): String = if (unnamedRule(row.reason) == null) row.rule else titles.getOrPut(Triple(row.generation, row.kind, row.reason)) { ruleTitle(row) }

    fun role(row: FlowRow): Catalog.Role? = if (row.generation == generation) roles[row.outbound] else null

    fun app(pkg: String): String? = app.invoke(pkg)

    companion object {
        val plain = LinkNaming(null, emptyMap(), { null }) { it.rule }
    }
}

/** A connection as the lists show and narrow it. Its parts are named when they are asked for: a
 * list of thousands is made anew every second, of which a screen shows ten. */
@Immutable
data class LinkTrace(val row: FlowRow, val naming: LinkNaming = LinkNaming.plain) {
    val id: FlowRecord get() = row.record

    val source: LinkPoint get() = LinkPoint(LinkKey.source(row.from), InsightConnections.name(row.from, naming::app))
    val inlet: LinkPoint get() = LinkPoint(LinkKey(LinkKey.Axis.Inlet, row.inbound), row.inbound.ifEmpty { tr(S.unknown_entry) })
    val rule: LinkPoint
        get() = LinkPoint(
            LinkKey(LinkKey.Axis.Rule, if (row.kind == FlowRow.Kind.Rejected) row.rule else row.reason, row.generation.toString()),
            naming.rule(row).ifEmpty { tr(S.unknown_rule) },
        )
    val exit: LinkPoint
        get() = LinkPoint(exitKey, InsightConnections.exit(row, naming.role(row)))
    private val exitKey: LinkKey get() = if (row.kind == FlowRow.Kind.Rejected && !(row.fellBack && row.outbound.isNotEmpty())) LinkKey.blocked else LinkKey.exit(row.outbound)
    val host: LinkPoint get() = LinkPoint(LinkKey(LinkKey.Axis.Host, row.host.lowercase()), row.host.ifEmpty { tr(S.unknown_destination) })
    val site: LinkPoint get() = LinkPoint.site(row.to)
    val groups: List<LinkPoint> get() = row.selectors.map { LinkPoint(LinkKey(LinkKey.Axis.Group, it.group), it.group) }

    val direct: Boolean get() = naming.role(row) == Catalog.Role.Direct

    /** [InsightConnections.Show.All] for one that ended well: none of the others lists it. */
    val status: InsightConnections.Show
        get() = when {
            row.fellBack -> InsightConnections.Show.All
            row.kind == FlowRow.Kind.Rejected || InsightConnections.blocked(row) -> InsightConnections.Show.Rejected
            row.kind == FlowRow.Kind.Active -> InsightConnections.Show.Active
            InsightConnections.failed(row) -> InsightConnections.Show.Failed
            else -> InsightConnections.Show.All
        }

    /** The listed problem it failed in. */
    val trouble: Trouble? get() = naming.troubles.of(row)

    /** Where it lost most of its time, when it was slow: `慢在解析域名`. */
    val slow: String?
        get() {
            val leg = row.timing?.slowIn?.takeIf { status != InsightConnections.Show.Failed } ?: return null
            return TextTable.fill(TextTable.leg[leg.raw + "/slow"] ?: return null, mapOf("outbound" to exit.title, "subject" to host.title))
        }

    /** Its part on an axis of the choosers. */
    fun point(axis: LinkKey.Axis): LinkPoint = when (axis) {
        LinkKey.Axis.Source -> source
        LinkKey.Axis.Exit -> exit
        LinkKey.Axis.Site -> site
        else -> host
    }

    operator fun contains(key: LinkKey): Boolean = when (key.axis) {
        LinkKey.Axis.Source -> row.from.let { it.key == key.name && it.kind.raw == key.kind }
        LinkKey.Axis.Inlet -> row.inbound == key.name
        LinkKey.Axis.Rule -> key == rule.id
        LinkKey.Axis.Group -> row.selectors.any { it.group == key.name }
        LinkKey.Axis.Exit -> key == exitKey
        LinkKey.Axis.Host -> row.host.equals(key.name, ignoreCase = true)
        // A site can also be asked for by one of its domains.
        LinkKey.Axis.Site -> row.to.let { it.key == key.name || it.site?.key == key.name }
        LinkKey.Axis.Network -> row.networkId == key.name
        LinkKey.Axis.FailureStage -> status == InsightConnections.Show.Failed && row.timing?.failedStage?.raw == key.name
    }

    val path: List<LinkPoint> get() = listOf(source, inlet, rule) + groups + listOf(exit, host)

    fun matches(query: String): Boolean = query.isEmpty() || row.matches(query) || listOf(source, host, rule, site, exit, inlet).any { it.title.contains(query, ignoreCase = true) }
}

/** The orders a list of connections can be in. */
enum class LinkOrder(private val localized: () -> String) {
    Recent({ tr(S.recently_started) }), Ended({ tr(S.recently_ended) }), DownRate({ tr(S.download_speed) }), UpRate({ tr(S.upload_speed) }), Bytes({ tr(S.total_traffic) }), Latency({ tr(S.time_to_first_byte) });

    val title: String get() = localized()

    /** Follows what goes on in a connection, so the order would never rest by itself. */
    val live: Boolean get() = this == DownRate || this == UpRate || this == Bytes
}
