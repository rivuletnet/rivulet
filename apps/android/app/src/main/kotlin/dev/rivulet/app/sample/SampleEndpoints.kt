package dev.rivulet.app.sample

import dev.rivulet.control.ComponentStatus
import dev.rivulet.control.ConfigFact
import dev.rivulet.control.ConfigFacts
import dev.rivulet.control.ConfigView
import dev.rivulet.control.DeviceSettings
import dev.rivulet.control.EndpointPeer
import dev.rivulet.control.FactScope
import dev.rivulet.control.FactSource
import dev.rivulet.control.FactStatus
import dev.rivulet.control.Reason
import dev.rivulet.control.ReasonCode
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.RuleSetStatus
import dev.rivulet.control.RuleSetType
import dev.rivulet.control.RuntimeState
import dev.rivulet.control.TailscaleState
import dev.rivulet.control.TailscaleStatus
import dev.rivulet.control.array
import dev.rivulet.control.get
import dev.rivulet.control.json
import dev.rivulet.control.string
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * The sample's endpoints: Tailscale `ts` and WireGuard `wg` with two peers, one online; the
 * kernel's report of them, and what writing them does. With [broken], `wg` lacks its private key
 * here and `ts` waits for a login.
 */
object SampleEndpoints {
    const val PEER_ONLINE = "xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg="
    const val PEER_WAITING = "TrMvSoP4jYQlY6RIzBgbssQqY3vxI2Pi+y71lOWWXX0="
    private const val PRIVATE_KEY = "YNXtAzepDqRv9H52osJVDQnznT5AL11eVtDPP+jdQ2Q="

    val wireGuard: JsonElement = json(
        "name" to "wg", "type" to "wireguard",
        "peers" to listOf(
            json("public_key" to PEER_ONLINE, "address" to "wg.example.com", "port" to 51820, "allowed_ips" to listOf("10.8.0.0/24"), "persistent_keepalive_interval" to "25s"),
            json("public_key" to PEER_WAITING, "allowed_ips" to listOf("10.8.0.3/32"), "reserved" to listOf(0, 0, 0)),
        ),
    )

    val configured: List<JsonElement> = listOf(json("name" to "ts", "type" to "tailscale"), wireGuard)

    fun device(broken: Boolean): JsonElement = json(
        "ts" to json("hostname" to "pixel"),
        "wg" to JsonObject(
            buildMap {
                if (!broken) put("private_key", JsonPrimitive(PRIVATE_KEY))
                put("address", JsonArray(listOf(JsonPrimitive("10.8.0.2/24"))))
                put("peers", json(PEER_ONLINE to json("pre_shared_key" to "FpCyhws9cxwWoV4xELtfJvjJN+zQVRPISllRWgeopVE=")))
            },
        ),
    )

    fun components(now: Long, broken: Boolean): List<ComponentStatus> = listOf(
        ComponentStatus(kind = "endpoint", name = "ts", status = "running"),
        if (broken) {
            ComponentStatus(kind = "endpoint", name = "wg", status = "unavailable")
        } else {
            ComponentStatus(
                kind = "endpoint", name = "wg", status = "running", listenPort = 43117,
                peers = listOf(
                    EndpointPeer(publicKey = PEER_ONLINE, online = true, lastHandshakeMs = now - 41_000, rxBytes = 182_300_000, txBytes = 24_600_000),
                    EndpointPeer(publicKey = PEER_WAITING, online = false, rxBytes = 0, txBytes = 0),
                ),
            )
        },
    )

    /** `wg` lacks this device's private key. */
    fun missingFact(): ConfigFact = ConfigFact(
        key = "endpoints.wg.type", scope = FactScope.Device,
        source = FactSource.Default(Reason(ReasonCode.ConfigDefault, emptyMap())),
        status = FactStatus.Unavailable(Reason(ReasonCode.ConfigDeviceIdentityMissing, mapOf("fields" to JsonArray(listOf(JsonPrimitive("private_key")))))),
    )

    /** `ts` waiting for its login again, and `wg` without its key. */
    fun breakAll(responses: MutableMap<String, Any>, now: Long) {
        val ts = (responses[dev.rivulet.control.Methods.tailscaleStatus.name] as List<*>).filterIsInstance<TailscaleStatus>()
        responses[dev.rivulet.control.Methods.tailscaleStatus.name] = ts.map {
            it.copy(state = TailscaleState.NeedsLogin, loginLapsed = true, loginUrl = "https://login.tailscale.com/a/1a2b3c4d", node = null, peers = emptyList(), exitNode = null)
        }
        val state = responses[dev.rivulet.control.Methods.stateGet.name] as RuntimeState
        responses[dev.rivulet.control.Methods.stateGet.name] = state.copy(components = components(now, broken = true))
        val device = responses[dev.rivulet.control.Methods.deviceGet.name] as DeviceSettings
        responses[dev.rivulet.control.Methods.deviceGet.name] = device.copy(settings = JsonObject((device.settings as JsonObject) + ("endpoints" to device(broken = true))))
        val facts = responses[dev.rivulet.control.Methods.configFacts.name] as ConfigFacts
        responses[dev.rivulet.control.Methods.configFacts.name] = facts.copy(facts = facts.facts + missingFact())
    }

    /** A `config.write` patch's endpoints and rule sets, applied to the sample's configuration; a
     * new Tailscale endpoint waits for its login, a new remote rule set for its download. */
    fun write(responses: MutableMap<String, Any>, patch: String) {
        val ops = runCatching { RivuletJson.parseToJsonElement(patch) }.getOrNull().array.orEmpty()
            .filter { it["op"].string in setOf("upsert", "remove") && it["section"].string in setOf("endpoints", "rule_sets") }
        if (ops.isEmpty()) return
        val view = responses[dev.rivulet.control.Methods.configGet.name] as ConfigView
        fun upsert(config: JsonElement): JsonElement {
            val o = (config as JsonObject).toMutableMap()
            for (op in ops) {
                val name = op["name"].string
                val list = o[op["section"].string!!].array.orEmpty()
                val at = list.indexOfFirst { it["name"].string == name }.let { if (it < 0) list.size else it }
                o[op["section"].string!!] = JsonArray(list.take(at) + listOfNotNull(op["value"]) + list.drop(at + 1))
            }
            return JsonObject(o)
        }
        responses[dev.rivulet.control.Methods.configGet.name] = view.copy(config = upsert(view.config), file = view.file.copy(config = upsert(view.file.config)))
        for (op in ops.filter { it["section"].string == "rule_sets" }) {
            val list = (responses[dev.rivulet.control.Methods.ruleSetList.name] as List<*>).filterIsInstance<RuleSetStatus>()
            val (name, value) = op["name"].string!! to op["value"]
            val now = value?.let {
                val remote = it["type"].string == "remote"
                list.firstOrNull { r -> r.name == name && r.source == (it["url"].string ?: it["path"].string) }
                    ?: RuleSetStatus(entries = 0, format = it["format"].string.orEmpty(), source = it["url"].string ?: it["path"].string.orEmpty(), name = name, type = if (remote) RuleSetType.Remote else RuleSetType.Local)
            }
            val at = list.indexOfFirst { it.name == name }.let { if (it < 0) list.size else it }
            responses[dev.rivulet.control.Methods.ruleSetList.name] = list.take(at) + listOfNotNull(now) + list.drop(at + 1)
        }
        val ts = (responses[dev.rivulet.control.Methods.tailscaleStatus.name] as List<*>).filterIsInstance<TailscaleStatus>()
        val added = ops.filter { it["section"].string == "endpoints" }.filter { it["value"]["type"].string == "tailscale" }.mapNotNull { it["name"].string }.filter { n -> ts.none { it.name == n } }
        val removed = ops.filter { it["op"].string == "remove" && it["section"].string == "endpoints" }.mapNotNull { it["name"].string }
        responses[dev.rivulet.control.Methods.tailscaleStatus.name] = ts.filter { it.name !in removed } + added.map { TailscaleStatus(name = it, state = TailscaleState.NeedsLogin) }
    }

    /** A `device.set`: each endpoint replaced, or cleared with null. */
    fun setDevice(responses: MutableMap<String, Any>, changes: JsonElement) {
        val device = responses[dev.rivulet.control.Methods.deviceGet.name] as DeviceSettings
        val settings = (device.settings as JsonObject).toMutableMap()
        for ((key, value) in (changes as? JsonObject).orEmpty()) {
            if (key != "endpoints") {
                if (value is JsonNull) settings.remove(key) else settings[key] = value
                continue
            }
            val endpoints = (settings["endpoints"] as? JsonObject).orEmpty().toMutableMap()
            for ((name, v) in (value as? JsonObject).orEmpty()) if (v is JsonNull) endpoints.remove(name) else endpoints[name] = v
            settings["endpoints"] = JsonObject(endpoints)
        }
        responses[dev.rivulet.control.Methods.deviceGet.name] = device.copy(generation = device.generation + 1, settings = JsonObject(settings))
    }
}
