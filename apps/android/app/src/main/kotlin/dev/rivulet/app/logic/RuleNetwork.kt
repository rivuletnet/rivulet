package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.NetworkIdentity
import dev.rivulet.control.NetworkKind
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject

/** Rules on the network the device is on: `network_type` and `wifi_ssid`. */
object RuleNetwork {
    /** The kinds a rule can name, in the schema's order. */
    val kinds get() = listOf("wifi" to "Wi-Fi", "wired" to tr(S.ethernet), "cellular" to tr(S.mobile), "other" to tr(S.other_network))

    fun kind(v: String) = kinds.firstOrNull { it.first == v }?.second ?: v

    /** The kind of [network] as rules call it. */
    fun of(network: NetworkIdentity): String = when (network.kind) {
        NetworkKind.Wifi -> "wifi"
        NetworkKind.Wired -> "wired"
        NetworkKind.Cellular -> "cellular"
        else -> "other"
    }

    /** Whether [field] is a condition anywhere in [rule], inside `any`, `all` and `not` too. */
    fun uses(rule: JsonElement?, field: String): Boolean = when (rule) {
        is JsonObject -> field in rule || listOf("any", "all", "not").any { uses(rule[it], field) }
        is JsonArray -> rule.any { uses(it, field) }
        else -> false
    }

    /** What the kernel lacks to decide a condition: neither it nor its negation holds then. */
    enum class Lacking(private val localized: () -> String) {
        Network({ tr(S.no_network_to_evaluate) }),
        WifiName({ tr(S.wi_fi_name_unavailable_for_evaluation) });

        val text: String get() = localized()
    }

    /** What is lacking for a condition on [field] on [network]: a name only matters on Wi-Fi,
     * anywhere else it is known not to match. */
    fun lacking(field: String, network: NetworkIdentity?): Lacking? = when {
        field != "network_type" && field != "wifi_ssid" -> null
        network == null -> Lacking.Network
        field == "wifi_ssid" && network.kind == NetworkKind.Wifi && network.wifiName == null -> Lacking.WifiName
        else -> null
    }
}
