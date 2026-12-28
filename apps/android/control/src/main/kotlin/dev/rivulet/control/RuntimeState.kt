package dev.rivulet.control

/** Every member of every group by its name: the kernel names a subscription all of whose nodes are
 * members once, not each of them again. */
fun RuntimeState.expanded(): RuntimeState = copy(
    groups = groups.mapValues { (_, group) ->
        if (group.subscriptions.isNullOrEmpty()) return@mapValues group
        val members = mutableListOf<String>()
        var taken = 0
        for (whole in group.subscriptions) {
            val at = whole.at.toInt().coerceIn(taken, group.members.size)
            members += group.members.subList(taken, at)
            taken = at
            members += subscriptions?.get(whole.name).orEmpty().map { it.name }
        }
        group.copy(members = members + group.members.drop(taken), subscriptions = null)
    },
)
