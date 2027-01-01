package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.RuleSetStatus
import dev.rivulet.control.RuleSetType
import dev.rivulet.control.string
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * A rule set being edited (the macOS App's `RuleSetDraft`). Keys not shown here are kept; a
 * switch of source drops only the old source's keys.
 */
data class RuleSetDraft(
    val name: String = "",
    val remote: Boolean = true,
    val url: String = "",
    val path: String = "",
    val format: String = "binary",
    val behavior: String = "",
    val interval: String = "",
    val detour: String = "",
    private val fields: Map<String, JsonElement> = emptyMap(),
) {
    val key: String get() = name.trim()
    private val address: String? get() = ImportPlan.address(url)

    /** Formats that do not say what their entries are, and those that may say it. */
    val needsBehavior: Boolean get() = format == "mihomo-text" || format == "mihomo-yaml"
    val takesBehavior: Boolean get() = needsBehavior || format == "mihomo-mrs"

    /** What is missing, in words. */
    val problem: String?
        get() = when {
            key.isEmpty() -> tr(S.enter_rule_set_name)
            needsBehavior && behavior.isEmpty() -> tr(S.choose_entry_type)
            remote && url.isBlank() -> tr(S.enter_rule_set_url)
            remote && address == null -> ImportPlan.addressProblem(url) ?: tr(S.missing_domain_after_https)
            remote && "@" in address.orEmpty().substringAfter("://").substringBefore("/") -> tr(S.remove_the_username_and_password_from_the)
            !remote && path.isBlank() -> tr(S.choose_a_local_file_or_enter_its)
            else -> null
        }

    val value: JsonElement
        get() {
            val out = fields.toMutableMap()
            fun put(key: String, text: String?) {
                val t = text?.trim()
                if (t.isNullOrEmpty()) out.remove(key) else out[key] = JsonPrimitive(t)
            }
            put("name", key)
            put("type", if (remote) "remote" else "local")
            put("format", format)
            put("url", (address ?: url).takeIf { remote })
            put("path", path.takeIf { !remote })
            put("update_interval", interval.takeIf { remote })
            put("download_detour", detour.takeIf { remote })
            put("behavior", behavior.takeIf { takesBehavior })
            return JsonObject(out)
        }

    companion object {
        val formats get() = listOf(
            "binary" to "sing-box · SRS", "source" to "sing-box · JSON", "mihomo-yaml" to "Mihomo · YAML", "mihomo-text" to "Mihomo · Text",
            "mihomo-mrs" to "Mihomo · MRS", "surge-domain" to tr(S.surge_domain_list),
        )
        val behaviors get() = listOf("domain" to tr(S.domain), "ipcidr" to tr(S.ip_ranges), "classical" to tr(S.mixed))

        fun of(entry: JsonElement): RuleSetDraft {
            val o = (entry as? JsonObject).orEmpty()
            fun s(key: String) = o[key].string.orEmpty()
            return RuleSetDraft(
                name = s("name"), remote = s("type") == "remote", url = s("url"), path = s("path"), format = s("format").ifEmpty { "binary" },
                behavior = s("behavior"), interval = s("update_interval"), detour = s("download_detour"), fields = o,
            )
        }

        /** What the kernel tells of a rule set, before the file was read: not how often it is
         * updated, nor of what kind its entries are. */
        fun of(status: RuleSetStatus): RuleSetDraft {
            val remote = status.type == RuleSetType.Remote
            return RuleSetDraft(
                name = status.name, remote = remote, url = status.source.takeIf { remote }.orEmpty(), path = status.source.takeIf { !remote }.orEmpty(),
                format = status.format.ifEmpty { "binary" }, detour = status.downloadDetour.orEmpty(),
            )
        }

        /** The format a file's name gives away, else null. */
        fun formatOf(file: String): String? = when (file.substringAfterLast('.', "").lowercase()) {
            "srs" -> "binary"
            "json" -> "source"
            "mrs" -> "mihomo-mrs"
            "yaml", "yml" -> "mihomo-yaml"
            else -> null
        }
    }
}
