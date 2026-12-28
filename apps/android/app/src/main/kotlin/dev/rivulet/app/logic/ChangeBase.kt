package dev.rivulet.app.logic

import dev.rivulet.control.ConfigView
import dev.rivulet.control.array
import dev.rivulet.control.get
import dev.rivulet.control.string
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.intOrNull

/**
 * What a change to a configuration is made to (the macOS App's `ChangeBase`). The user's own is
 * changed as its file has it. A provider's becomes the user's own with the change, so its file is
 * what the provider gave: the configuration in effect without what lies on top of it for a while.
 */
class ChangeBase(view: ConfigView) {
    /** Whether it is a provider's. */
    val provided: Boolean = view.file.config["managed"].let { it != null && it !is JsonNull }

    val config: JsonElement

    /** Whether the places of its rules are known. Only then can one be changed, or put before
     * another. */
    var rulesKnown = true
        private set

    init {
        val given = (view.config as? JsonObject)?.toMutableMap()?.takeIf { provided }
        if (given == null) {
            config = view.file.config
        } else {
            given.remove("managed")
            for (overlay in view.overlays.asReversed()) overlay.ops.array.orEmpty().asReversed().forEach { undo(it, given) }
            // There are some, whichever they are.
            if (!rulesKnown) given["rules"] = JsonArray(listOf(JsonNull))
            config = JsonObject(given)
        }
    }

    /** Takes a temporary change back. What it hid is not known, only where it was: nothing can be
     * kept in its place. */
    private fun undo(op: JsonElement, given: MutableMap<String, JsonElement>) {
        val section = op["section"].string ?: return
        val name = (op["to"] ?: op["name"]).string
        if (section == "rules") {
            val rules = if (rulesKnown) undoRule(op, given["rules"].array.orEmpty()) else null
            if (rules == null) rulesKnown = false else given["rules"] = JsonArray(rules)
        } else if (name != null) {
            given[section].array?.let { list -> given[section] = JsonArray(list.filter { Profile.name(it) != name }) }
        } else {
            given.remove(section)
        }
    }

    /** [rules] before [op], or null when it does not say where it was. */
    private fun undoRule(op: JsonElement, rules: List<JsonElement>): List<JsonElement>? {
        fun put() = rules.indexOf(op["value"]).takeIf { it >= 0 }
        return when (op["op"].string) {
            "insert_rule" -> put()?.let { rules.toMutableList().apply { removeAt(it) } }
            "replace_rule" -> put()?.let { rules.toMutableList().apply { set(it, JsonNull) } }
            "remove_rule" -> (op["rule"] as? JsonPrimitive)?.takeIf { !it.isString }?.intOrNull?.takeIf { it in 0..rules.size }
                ?.let { rules.toMutableList().apply { add(it, JsonNull) } }
            else -> null
        }
    }
}
