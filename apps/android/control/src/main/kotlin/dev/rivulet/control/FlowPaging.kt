package dev.rivulet.control

/**
 * Reads up to `page.limit` flows of `flows.list` in pages of at most [step], so no one reply
 * outgrows the kernel's message limit (1 MiB: about 1300 flows of today's size). A page whose
 * reply still does not fit is asked again at half the size.
 *
 * Pages are read one after another while the kernel's list moves. Newer closed flows push
 * older ones down, so a flow may come twice; it is kept once. An active flow that closes
 * between pages may be missed; it is then among the closed ones.
 */
suspend fun KernelConnection.flows(page: FlowPage, step: Long = 500): FlowList {
    // Reuse across starts and UDP rejections sharing a session id are separate evidence.
    data class Identity(
        val id: Long, val generation: Long, val start: Long, val end: Long?, val network: String?,
        val source: String, val destination: String, val domain: String?, val transport: Network, val outbound: String,
    )
    val seen = HashSet<Identity>()
    val flows = ArrayList<Flow>()
    var total: Long? = null
    var offset = page.offset
    var size = maxOf(step, 1)
    while (flows.size < page.limit) {
        val next = page.copy(offset = offset, limit = minOf(size, page.limit - flows.size))
        val list = try {
            call(Methods.flowsList, next)
        } catch (e: RpcException) {
            if (e.code != ErrorCode.MESSAGE_TOO_LARGE || size == 1L) throw e
            size /= 2
            continue
        }
        if (total == null) total = list.total
        for (f in list.flows) {
            val key = Identity(f.id, f.generation, f.startedMs, f.endedMs, f.networkId, f.source, f.destination,
                f.domain.takeIf { page.scope == FlowScope.Rejected }, f.network, f.route.outbound)
            if (seen.add(key)) flows.add(f)
        }
        offset += list.flows.size
        if (list.flows.size < next.limit) break
    }
    return FlowList(flows = flows, total = total ?: 0)
}
