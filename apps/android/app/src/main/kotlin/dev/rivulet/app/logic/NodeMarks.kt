package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.LatencyResult

/** How a list of nodes is put in order (the Apple apps' `NodeMarks`). */
object NodeMarks {
    enum class Order(private val localized: () -> String) {
        Config({ tr(S.original_order) }), Latency({ tr(S.latency) }), Name({ tr(S.name_label) });

        val label: String get() = localized()
    }

    /** [tags] filtered by [search] (case-insensitive, on the name) and put in [order]. By latency,
     * tested ones come first from fastest; failed and untested keep their order after them. */
    fun arrange(tags: List<String>, search: String, order: Order, latency: (String) -> LatencyResult?): List<String> {
        val q = search.trim()
        val found = if (q.isEmpty()) tags else tags.filter { it.contains(q, ignoreCase = true) }
        return when (order) {
            Order.Config -> found
            Order.Name -> found.sortedWith(String.CASE_INSENSITIVE_ORDER)
            Order.Latency -> found.withIndex()
                .map { (i, t) -> Triple(i, t, latency(t)?.let(LatencyText::value)) }
                .sortedWith(compareBy<Triple<Int, String, Double?>> { it.third == null }.thenBy { it.third ?: 0.0 }.thenBy { it.first })
                .map { it.second }
        }
    }
}

/** Every node: those of the configuration, then the subscriptions'. */
class NodeInventory(configured: List<String>, subscriptions: List<List<String>>) {
    enum class Origin(private val localized: () -> String) {
        Any({ tr(S.all_sources) }), Local({ tr(S.local_nodes) }), Subscriptions({ tr(S.subscription_nodes) });

        val label: String get() = localized()
    }

    val imported: Set<String> = subscriptions.flatten().toSet()
    val all: List<String> = (configured + imported).distinct()

    fun of(origin: Origin): List<String> = when (origin) {
        Origin.Any -> all
        Origin.Local -> all.filter { it !in imported }
        Origin.Subscriptions -> all.filter { it in imported }
    }
}
