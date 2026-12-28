package dev.rivulet.app.logic

import dev.rivulet.control.InsightLeg
import dev.rivulet.control.TextTable
import dev.rivulet.control.TimingStage

/** How the hosts that some connections went to are doing, by the rule the kernel tells at
 * `FlowTiming.failedStage`: a host tried many times is one, and one that works again none. */
class HostReach {
    /** One of the hosts in trouble. */
    data class Trouble(
        val host: String,
        /** The connections to it that failed, whatever came between them. */
        val attempts: Int,
        /** Where the last of them failed. */
        val stage: String,
        /** Something had come from it each time. */
        val broken: Boolean,
    )

    private class Failure(val at: Long, val stage: String, val broken: Boolean)

    private class Host {
        /** When the last connection that got through began. */
        var through: Long? = null
        val failed = ArrayList<Failure>()

        /** Those since then, once they are enough to say it is in trouble. */
        val trouble: List<Failure>
            get() {
                val since = failed.filter { f -> through?.let { f.at > it } ?: true }
                return if (since.size > if (through == null) 0 else 1) since else emptyList()
            }
    }

    private val hosts = HashMap<String, Host>()
    private val turnedAway = HashSet<String>()

    /** [direct] when no node carried it. */
    fun add(row: FlowRow, direct: Boolean) {
        val host = row.host.lowercase()
        if (InsightConnections.blocked(row)) {
            turnedAway += host
        } else if (InsightConnections.failed(row)) {
            val (stage, broken) = stage(row, direct) to (row.timing?.failedStage == TimingStage.Transfer)
            hosts.getOrPut(host, ::Host).failed += row.tries.map { it.atMs }.ifEmpty { listOf(row.startedMs) }.map { Failure(it, stage, broken) }
        } else if (row.kind != FlowRow.Kind.Rejected && row.downloaded > 0) {
            hosts.getOrPut(host, ::Host).run { through = maxOf(through ?: 0, row.startedMs) }
        }
    }

    /** The hosts in trouble, those tried most first. */
    val troubled: List<Trouble>
        get() = hosts.mapNotNull { (name, host) ->
            val trouble = host.trouble
            trouble.maxByOrNull { it.at }?.let { Trouble(name, host.failed.size, it.stage, trouble.all(Failure::broken)) }
        }.sortedWith(compareByDescending<Trouble> { it.attempts }.thenBy { it.host })

    /** The hosts the DNS server blocks. */
    val blocked: Int get() = turnedAway.count { it !in hosts }

    /** Whether nothing of what [key] names works: that is what is marked red. For a site, also
     * when the host a person opens does not. One host alone says nothing of an outbound, and
     * connections whose app is not known have nothing in common. */
    fun fails(key: LinkKey): Boolean {
        if (key == LinkKey.unknownProcess) return false
        val troubled = hosts.filterValues { it.trouble.isNotEmpty() }
        if (key.axis == LinkKey.Axis.Site && (key.name in troubled || "www." + key.name in troubled)) return true
        return troubled.size >= (if (key.axis == LinkKey.Axis.Exit) 2 else 1) && hosts.values.all { it.through == null }
    }

    companion object {
        /** `3 个域名没连上`, null when all of them were. */
        fun words(troubled: List<Trouble>): String? =
            if (troubled.isEmpty()) null
            else TextTable.fill(Phrase.word(if (troubled.all { it.broken }) "hosts.broken" else "hosts.unreached"), mapOf("count" to "${troubled.size}"))

        private fun stage(row: FlowRow, direct: Boolean): String = when (row.timing?.failedStage) {
            TimingStage.Resolve -> Phrase.stage("resolve")
            TimingStage.Connect -> (if (direct) InsightLeg.Site else InsightLeg.Node).title
            TimingStage.Tls -> InsightLeg.Node.title
            TimingStage.Confirm -> InsightLeg.Site.title
            else -> Phrase.stage("transfer")
        }
    }
}
