package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.ConfigFacts
import dev.rivulet.control.FactStatus
import dev.rivulet.control.ReasonCode
import dev.rivulet.control.array
import dev.rivulet.control.get
import dev.rivulet.control.json
import dev.rivulet.control.long
import dev.rivulet.control.string
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * The device settings (`device.jsonc`) the settings page shows, and the `device.set` changes
 * it sends: each change replaces one top-level item, endpoints by name; null clears it.
 * Everything is off until set. The macOS App's `DeviceShape`.
 */
object DeviceShape {
    /** The port a newly turned-on local proxy listens on. */
    private const val PROXY_PORT = 7488

    /** The saved port is shown even while the switch is off. */
    fun savedProxyPort(d: JsonElement?): Int = d["proxy"]["port"].long?.toInt() ?: PROXY_PORT

    fun proxyPort(d: JsonElement?): Int? =
        d["proxy"]["port"].long?.toInt()?.takeUnless { d["proxy"]["enabled"] == JsonPrimitive(false) }

    fun proxy(enabled: Boolean?, d: JsonElement?, port: Int? = null): Map<String, JsonElement> {
        val proxy = ((d["proxy"] as? JsonObject) ?: json("port" to PROXY_PORT)).toMutableMap()
        if (port != null) proxy["port"] = JsonPrimitive(port)
        if (enabled == true) proxy.remove("enabled")
        if (enabled == false) proxy["enabled"] = JsonPrimitive(false)
        return mapOf("proxy" to JsonObject(proxy))
    }

    /** This device's settings for the endpoint [name]. */
    fun identity(name: String, d: JsonElement?): Map<String, JsonElement> = (d["endpoints"][name] as? JsonObject).orEmpty()

    /** Replaces the endpoint's settings with [value], or clears them when it is empty. */
    fun identity(name: String, value: Map<String, JsonElement>): Map<String, JsonElement> =
        mapOf("endpoints" to JsonObject(mapOf(name to if (value.isEmpty()) JsonNull else JsonObject(value))))

    /** The fields an endpoint of [type] keeps on this device, in the schema's order: those
     * the device schema marks for the type (`x-rivulet-types`), WireGuard's per-peer keys
     * (`peers`) aside. */
    fun identityFields(type: String, catalog: Catalog): List<String> =
        catalog.deviceEndpointFields().values.filter { f -> f.name != "peers" && type in f.schema["x-rivulet-types"].array.orEmpty().mapNotNull { it.string } }
            .map { it.name }

    /** The empty field's text where the schema's default reads as a kernel value: `listen_port`
     * 0 picks a free port. */
    fun placeholder(field: String): String? = if (field == "listen_port") tr(S.automatic) else null

    /** The identity the kernel says endpoint [name] lacks on this device: its type fact is
     * unavailable here (`config.device_identity_missing`) with the missing fields; null when it
     * works here, or the facts are not read yet. */
    fun missing(name: String, facts: ConfigFacts?): List<String>? {
        val fact = facts?.facts?.firstOrNull { it.key == "endpoints.${SelectionWhy.segment(name)}.type" } ?: return null
        val reason = (fact.status as? FactStatus.Unavailable)?.value ?: return null
        if (reason.code != ReasonCode.ConfigDeviceIdentityMissing) return null
        return reason.params["fields"].array.orEmpty().mapNotNull { it.string }
    }
}
