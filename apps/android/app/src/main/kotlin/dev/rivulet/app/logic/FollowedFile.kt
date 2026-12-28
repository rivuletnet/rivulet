package dev.rivulet.app.logic

import dev.rivulet.control.array
import dev.rivulet.control.get
import dev.rivulet.control.string
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * Changes to the file of a configuration that follows another device's, as patch operations. The
 * file has only what was added here: nodes, endpoints, subscriptions, and for a group of the other
 * device the members and subscriptions to add to it (`{name, members}`). The rest
 * is the other device's and is not written here.
 */
object FollowedFile {
    fun follows(file: JsonElement): Boolean = file["follow"] is JsonObject

    /** The nodes, endpoints and subscriptions added here. */
    fun added(file: JsonElement): Set<String> =
        (file["nodes"].array.orEmpty() + Profile.endpoints(file) + file["subscriptions"].array.orEmpty()).mapNotNull(Profile::name).toSet()

    /** The node [name] added here. */
    fun node(file: JsonElement, name: String): JsonObject? =
        if (follows(file)) file["nodes"].array?.firstOrNull { Profile.name(it) == name } as? JsonObject else null

    /** The endpoint [name] added here. */
    fun endpoint(file: JsonElement, name: String): JsonElement? = Profile.endpoints(file).firstOrNull { Profile.name(it) == name }

    /** The groups [name] can be in, and whether the file puts it there: those in effect, and any
     * the other device has no more. [key] is `members` for a node or endpoint, `subscriptions`
     * for a source. */
    fun memberOf(file: JsonElement, effective: JsonElement, key: String, name: String): Map<String, Boolean> =
        memberOf(file, Profile.groups(effective).mapNotNull(Profile::name), key, name)

    fun memberOf(file: JsonElement, groups: List<String>, key: String, name: String): Map<String, Boolean> {
        val chosen = Profile.groups(file).filter { g -> g["members"].array.orEmpty().any { (if (key == "subscriptions") it["subscription"] else it).string == name } }.mapNotNull(Profile::name)
        return (groups + chosen).associateWith { it in chosen }
    }

    /** Adding the endpoint [name] to the groups [memberOf] names, and taking it out of the others. */
    fun join(file: JsonElement, name: String, memberOf: Map<String, Boolean>): List<JsonElement> = groups(file, "members", listOf(name), memberOf)

    /** Saving the subscription [value] in the place of [original], and which groups take it. */
    fun saveSource(file: JsonElement, value: JsonObject, original: String, takenBy: Map<String, Boolean>): List<JsonElement>? {
        val name = value["name"].string.orEmpty()
        return SourceEdit.replacing(original, value, file)?.plus(groups(file, "subscriptions", listOf(name), takenBy) { if (it == original) name else it })
    }

    /** Saving the node [value] (new, or in the place of [original]) and adding it to the groups
     * [memberOf] names. */
    fun save(file: JsonElement, value: JsonObject, original: String?, memberOf: Map<String, Boolean>): List<JsonElement> {
        val name = value["name"].string.orEmpty()
        return ComponentChange.put(value, "nodes", original, file) + groups(file, "members", listOf(name), memberOf) { if (it == original) name else it }
    }

    /** Taking out the node or subscription [name]; the kernel takes it out of the groups. */
    fun remove(file: JsonElement, name: String): List<JsonElement> =
        listOf(ComponentChange.op("remove", if (file["nodes"].array?.any { Profile.name(it) == name } == true) "nodes" else "subscriptions", name))

    /** A new remote subscription, its nodes added to [group] or in a group of its own. */
    fun addSource(file: JsonElement, name: String, url: String, group: String?): List<JsonElement> {
        val source = JsonObject(mapOf("type" to JsonPrimitive("remote"), "name" to JsonPrimitive(name), "url" to JsonPrimitive(url)))
        return listOf(ComponentChange.op("upsert", "subscriptions", name, source)) +
            groups(file, "subscriptions", listOf(name), group?.takeIf { it != name }?.let { mapOf(it to true) }.orEmpty())
    }

    /** What importing nodes adds, with [group] taking them. */
    fun addNodes(file: JsonElement, nodes: ImportPlan.Nodes, group: String, taken: Set<String>): List<JsonElement> = when (nodes) {
        is ImportPlan.Nodes.Source -> addSource(file, nodes.name, nodes.url, group)
        is ImportPlan.Nodes.List -> {
            val used = taken.toMutableSet()
            val named = nodes.nodes.filterIsInstance<JsonObject>().map { n ->
                val name = ComponentCheck.uniqueName(n["name"].string ?: "node", used).also(used::add)
                JsonObject(n + ("name" to JsonPrimitive(name)))
            }
            named.map { ComponentChange.op("upsert", "nodes", it["name"].string.orEmpty(), it) } +
                groups(file, "members", named.map { it["name"].string.orEmpty() }, mapOf(group to true))
        }
    }

    /** The operations that put [names] into the [key] of the groups [wanted] says, and take them
     * out of those it says not. [now] is what an entry is called once the rest is applied. */
    private fun groups(file: JsonElement, key: String, names: List<String>, wanted: Map<String, Boolean>, now: (String) -> String = { it }): List<JsonElement> {
        val ops = mutableListOf<JsonElement>()
        for ((group, want) in wanted) {
            val entry = Profile.group(group, file) as? JsonObject
            val source = key == "subscriptions"
            fun ref(row: JsonElement) = (if (source) row["subscription"] else row).string
            val current = entry?.get("members").array.orEmpty()
            val next = current.mapNotNull { row ->
                val name = ref(row)?.let(now) ?: return@mapNotNull row
                if (!want && name in names) return@mapNotNull null
                if (source) JsonObject((row as JsonObject) + ("subscription" to JsonPrimitive(name))) else JsonPrimitive(name)
            }.toMutableList()
            if (want) for (name in names) if (next.none { ref(it) == name }) {
                next.add(if (source) JsonObject(mapOf("subscription" to JsonPrimitive(name))) else JsonPrimitive(name))
            }
            if (next.size != current.size) ops += ComponentChange.op("upsert", "groups", group, with(entry ?: JsonObject(mapOf("name" to JsonPrimitive(group))), "members", JsonArray(next)))
        }
        return ops
    }

    /** With nothing to add, only the group's name is left: the kernel then takes the entry out. */
    private fun with(group: JsonObject, key: String, list: JsonArray): JsonObject =
        JsonObject(if (list.isEmpty()) group - key else group + (key to list))
}
