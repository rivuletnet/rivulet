package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.OutboundStats
import dev.rivulet.control.Stats
import kotlin.math.max

/** What the home page derives from the kernel's numbers. */
object HomeData {
    /** Bytes by where they went: proxies, direct, and the mesh (Tailscale and WireGuard
     * endpoints); [unknown] is what the kernel did not say. */
    data class Destinations(val proxy: Long = 0, val direct: Long = 0, val mesh: Long = 0, val unknown: Long = 0) {
        val total: Long get() = proxy + direct + mesh + unknown
    }

    /** A share in whole percent, `<1%` for a sliver that is not nothing. */
    fun percent(part: Long, total: Long): String {
        if (total <= 0) return "—"
        val f = part.toDouble() / total * 100
        if (part > 0 && f < 1) return "<1%"
        return "${Math.round(f)}%"
    }

    /** The open connections but for the kernel's own, which the list leaves out as well. */
    fun active(stats: Stats): Long = max(0L, stats.activeFlows - stats.ownFlows)

    /** Counts per outbound can omit an unassigned flow or count a flow on several paths.
     * What the configuration does not name is a node of a subscription. In full, `按出口 代理 22 ·
     * 直连 9`, and then without what the numbers are by, for where that is too wide. */
    fun activeCaption(outbounds: List<OutboundStats>, roles: Map<String, Catalog.Role>, active: Long): List<String> {
        val ways = outbounds.groupBy { roles[it.name]?.takeIf { role -> role != Catalog.Role.Group } ?: Catalog.Role.Node }
        val counts = listOf(
            tr(S.proxy) to Catalog.Role.Node, Phrase.direct to Catalog.Role.Direct, tr(S.mesh) to Catalog.Role.Endpoint, tr(S.block) to Catalog.Role.Block,
        ).mapNotNull { (label, role) ->
            ways[role].orEmpty().sumOf { it.activeFlows }.takeIf { it > 0 }?.let { "$label $it" }
        }
        if (counts.isEmpty()) return listOf(if (active == 0L) tr(S.no_connections_now) else tr(S.no_outbound_statistics_yet))
        return counts.joinToString(" · ").let { listOf(tr(S.by_outbound, it), it) }
    }

    /** `3 小时 12 分`, `5 分钟`, `2 天 3 小时`. */
    fun uptime(sinceMs: Long, nowMs: Long): String {
        val s = max(0L, (nowMs - sinceMs) / 1000)
        return when {
            s < 60 -> tr(S.less_than_min)
            s < 3600 -> tr(S.duration_minutes, s / 60)
            s < 86400 -> tr(S.hours_minutes, s / 3600, s % 3600 / 60)
            else -> tr(S.days_hours, s / 86400, s % 86400 / 3600)
        }
    }

}
