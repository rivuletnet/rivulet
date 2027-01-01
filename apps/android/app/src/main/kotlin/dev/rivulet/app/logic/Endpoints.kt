package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.Conclusion
import dev.rivulet.control.ConclusionLevel
import dev.rivulet.control.ConclusionObjectKind
import dev.rivulet.control.ConfigFacts
import dev.rivulet.control.RuntimeState
import dev.rivulet.control.Stats
import dev.rivulet.control.TailscaleState
import dev.rivulet.control.TailscaleStatus
import dev.rivulet.control.TextTable
import dev.rivulet.control.array
import dev.rivulet.control.get
import dev.rivulet.control.long
import dev.rivulet.control.string
import java.math.BigInteger
import java.security.SecureRandom
import java.util.Base64
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/** The endpoint types with a page of their own, and what the app does per type: the one place
 * the app names endpoint types (the macOS App's `EndpointKind`). Which fields an endpoint keeps
 * on this device comes from the schema ([DeviceShape.identityFields]). */
object EndpointKind {
    const val TAILSCALE = "tailscale"
    const val WIREGUARD = "wireguard"

    /** Its product's name. */
    fun title(type: String): String = when (type) {
        TAILSCALE -> "Tailscale"
        WIREGUARD -> "WireGuard"
        else -> type
    }

    /** What an address of a Tailscale control server of one's own looks like. */
    const val OWN_SERVER_EXAMPLE = "https://headscale.example.com"

    /** Whether a wg-quick file can fill its form. */
    fun importsConf(type: String): Boolean = type == WIREGUARD

    /** Whether its peers are listed one by one in the form, each with this device's key. */
    fun hasPeers(type: String): Boolean = type == WIREGUARD

    /** The form's fields shown first, by type: what an ordinary user changes; a new Tailscale
     * endpoint on one's own control server starts with that. The rest go under 更多, as on macOS
     * (`EndpointDraft.layout`). */
    fun primary(type: String, ownServer: Boolean): List<String>? = when (type) {
        TAILSCALE -> if (ownServer) listOf("control_url", "auth_key") else listOf("hostname", "accept_routes")
        WIREGUARD -> listOf("private_key", "address")
        else -> null
    }

    /** Of the rest, those with a purpose of their own, before the technical ones. */
    val next = listOf("hostname", "accept_routes", "exit_node", "advertise_exit_node", "advertise_routes", "control_url", "auth_key", "listen_port")

    /** Fields the form does not offer: the peers have their own sections, `workers` does nothing. */
    val hidden = setOf("peers", "workers")
}

/** What the add menu offers, in its order. */
enum class EndpointAddition(val type: String) {
    /** On to the login: it needs nothing filled in. */
    Tailscale(EndpointKind.TAILSCALE),
    WireGuard(EndpointKind.WIREGUARD),

    /** Another control server (Headscale), whose address is needed before the login. */
    TailscaleOwnServer(EndpointKind.TAILSCALE);

    val title: String
        get() = when (this) {
            Tailscale -> EndpointKind.title(type)
            WireGuard -> EndpointKind.title(type) + "…"
            TailscaleOwnServer -> TextTable.message.getValue("endpoint_own_server")
        }
}

/** Names for new components: the type's short name, numbered when taken. */
object ComponentNames {
    /** The short name a new endpoint of [type] starts from. */
    fun base(type: String): String = when (type) {
        EndpointKind.TAILSCALE -> "ts"
        EndpointKind.WIREGUARD -> "wg"
        else -> type
    }

    /** `ts`, then `ts-2`, `ts-3`… past the names taken. */
    fun unique(base: String, taken: Set<String>): String = ComponentCheck.uniqueName(base, taken)

    /** A name from a file's: letters, digits, `-` and `_` kept, the rest dropped. */
    fun fromFile(file: String): String? {
        val stem = file.substringBeforeLast('.')
        return stem.filter { it.isLetterOrDigit() || it == '-' || it == '_' }.ifEmpty { null }
    }
}

/**
 * An endpoint's whole set of parameters as one form edits them, split back into the shared
 * configuration's entry and this device's settings (`device.endpoints.<name>`): the device's
 * fields are those the schema marks for the type ([deviceFields]), and a WireGuard peer's
 * pre-shared key, kept under its public key (the macOS App's `EndpointDraft`).
 */
data class EndpointDraft(
    val type: String,
    val name: String,
    /** The configuration's fields, without `name`, `type` and the peers. */
    val shared: Map<String, JsonElement>,
    /** This device's fields, without the peers' keys. */
    val device: Map<String, JsonElement>,
    /** WireGuard's peers, each with its pre-shared key from this device. */
    val peers: List<Peer>,
    /** The fields kept on this device for the type. */
    val deviceFields: Set<String>,
) {
    data class Peer(val id: Int, val value: Map<String, JsonElement> = emptyMap(), val preSharedKey: String? = null) {
        val publicKey: String? get() = value["public_key"].string?.ifEmpty { null }
    }

    /** The configuration's entry. */
    val entry: JsonObject
        get() {
            val o = LinkedHashMap<String, JsonElement>()
            o["name"] = JsonPrimitive(name)
            o["type"] = JsonPrimitive(type)
            o.putAll(shared)
            if (EndpointKind.hasPeers(type)) o["peers"] = JsonArray(peers.map { JsonObject(it.value) })
            return JsonObject(o)
        }

    /** This device's settings for the endpoint. */
    val identity: Map<String, JsonElement>
        get() {
            val o = LinkedHashMap(device)
            if (EndpointKind.hasPeers(type)) {
                val keys = peers.mapNotNull { p ->
                    val key = p.publicKey ?: return@mapNotNull null
                    val psk = p.preSharedKey?.takeIf { it.isNotEmpty() } ?: return@mapNotNull null
                    key to JsonObject(mapOf("pre_shared_key" to JsonPrimitive(psk)))
                }
                if (keys.isNotEmpty()) o["peers"] = JsonObject(keys.toMap())
            }
            return o
        }

    fun isDevice(field: String): Boolean = field in deviceFields

    operator fun get(field: String): JsonElement? = if (isDevice(field)) device[field] else shared[field]

    /** The draft with [field] set, or cleared with null. */
    fun with(field: String, value: JsonElement?): EndpointDraft {
        val v = value?.takeIf { it !is JsonNull }
        fun Map<String, JsonElement>.put() = if (v == null) this - field else this + (field to v)
        return if (isDevice(field)) copy(device = device.put()) else copy(shared = shared.put())
    }

    fun withPeer(id: Int, change: (Peer) -> Peer): EndpointDraft = copy(peers = peers.map { if (it.id == id) change(it) else it })

    /** A new peer, numbered after the others. */
    fun addPeer(): EndpointDraft = copy(peers = peers + Peer((peers.maxOfOrNull { it.id } ?: -1) + 1))

    fun removePeer(id: Int): EndpointDraft = copy(peers = peers.filter { it.id != id })

    /** What keeps the draft from being saved, or null. */
    fun problem(taken: Set<String>, isNew: Boolean): String? {
        val trimmed = name.trim()
        if (trimmed.isEmpty()) return tr(S.name_required)
        if (isNew && trimmed in taken) return tr(S.is_already_taken, trimmed)
        if (EndpointKind.hasPeers(type)) {
            if (peers.isEmpty()) return tr(S.add_at_least_one_peer)
            peers.forEachIndexed { i, p ->
                if (p.publicKey == null) return tr(S.peer_needs_a_public_key, i + 1)
                if (p.value["allowed_ips"].array.isNullOrEmpty()) return tr(S.peer_needs_allowed_addresses, i + 1)
            }
        }
        return null
    }

    companion object {
        /** The endpoint [name] as configured ([entry]) and set on this device ([identity]). */
        fun of(type: String, name: String, entry: JsonElement?, identity: Map<String, JsonElement>, deviceFields: Set<String>): EndpointDraft {
            val shared = (entry as? JsonObject).orEmpty().toMutableMap()
            shared.remove("name")
            shared.remove("type")
            val device = identity.toMutableMap()
            val keys = device.remove("peers") as? JsonObject
            var peers = emptyList<Peer>()
            if (EndpointKind.hasPeers(type)) {
                peers = shared.remove("peers").array.orEmpty().mapIndexed { i, p ->
                    val value = (p as? JsonObject).orEmpty()
                    Peer(i, value, keys[value["public_key"].string.orEmpty()]["pre_shared_key"].string)
                }
            }
            return EndpointDraft(type, name, shared, device, peers, deviceFields)
        }

        /** The form's fields: those shown first, then the rest under 更多. The configuration's
         * and the device's are mixed by what they are about, not where they are kept. */
        fun layout(type: String, catalog: Catalog, ownServer: Boolean = false): Pair<List<String>, List<String>> {
            val spec = catalog.spec(type)
            val own = spec?.let { (it.primary + it.more).map { f -> f.name } }.orEmpty()
            val device = DeviceShape.identityFields(type, catalog)
            val all = (own + device).filter { it !in EndpointKind.hidden }.distinct()
            val primary = EndpointKind.primary(type, ownServer) ?: (spec?.primary?.map { it.name }.orEmpty() + device)
            val first = primary.filter { it in all }
            return first to (EndpointKind.next.filter { it in all } + all).distinct().filter { it !in first }
        }

        /** The field behind a name: the device's from the device schema, the configuration's
         * from the type's. */
        fun field(name: String, type: String, catalog: Catalog): Catalog.Field? {
            if (name in DeviceShape.identityFields(type, catalog)) return catalog.deviceEndpointFields()[name]
            return catalog.spec(type)?.let { s -> (s.primary + s.more).firstOrNull { it.name == name } }
        }
    }
}

/** A wg-quick file (`[Interface]` and `[Peer]` sections), read into an endpoint: the keys and
 * addresses of this device, the peers for the configuration. Settings Rivulet has no place for
 * (DNS, routing tables, scripts) are named in [ignored]. */
data class WireGuardConf(
    val privateKey: String? = null,
    val addresses: List<String> = emptyList(),
    val listenPort: Int? = null,
    val mtu: Int? = null,
    val peers: List<Peer> = emptyList(),
    val ignored: List<String> = emptyList(),
) {
    data class Peer(
        val publicKey: String? = null,
        val preSharedKey: String? = null,
        val allowedIps: List<String> = emptyList(),
        val host: String? = null,
        val port: Int? = null,
        val keepalive: Int? = null,
    )

    sealed class ParseError : Exception() {
        data object NotWireGuard : ParseError()

        data class Line(val number: Int) : ParseError()
    }

    /** The endpoint the file describes, named [name]. */
    fun draft(name: String, deviceFields: Set<String>): EndpointDraft {
        val shared = buildMap<String, JsonElement> { mtu?.let { put("mtu", JsonPrimitive(it)) } }
        val device = buildMap<String, JsonElement> {
            privateKey?.let { put("private_key", JsonPrimitive(it)) }
            if (addresses.isNotEmpty()) put("address", JsonArray(addresses.map(::JsonPrimitive)))
            listenPort?.takeIf { it != 0 }?.let { put("listen_port", JsonPrimitive(it)) }
        }
        val peers = peers.mapIndexed { i, p ->
            val v = buildMap<String, JsonElement> {
                p.publicKey?.let { put("public_key", JsonPrimitive(it)) }
                if (p.allowedIps.isNotEmpty()) put("allowed_ips", JsonArray(p.allowedIps.map(::JsonPrimitive)))
                p.host?.let { put("address", JsonPrimitive(it)) }
                p.port?.let { put("port", JsonPrimitive(it)) }
                p.keepalive?.takeIf { it > 0 }?.let { put("persistent_keepalive_interval", JsonPrimitive("${it}s")) }
            }
            EndpointDraft.Peer(i, v, p.preSharedKey)
        }
        return EndpointDraft(EndpointKind.WIREGUARD, name, shared, device, peers, deviceFields)
    }

    companion object {
        fun parse(text: String): WireGuardConf {
            var conf = WireGuardConf()
            var section: String? = null
            var sawInterface = false
            fun lastPeer(change: (Peer) -> Peer) {
                conf = conf.copy(peers = conf.peers.dropLast(1) + change(conf.peers.last()))
            }
            text.lines().forEachIndexed { i, raw ->
                val line = raw.substringBefore('#').trim()
                if (line.isEmpty()) return@forEachIndexed
                if (line.startsWith("[") && line.endsWith("]")) {
                    section = line.drop(1).dropLast(1).trim().lowercase()
                    if (section == "interface") sawInterface = true
                    if (section == "peer") conf = conf.copy(peers = conf.peers + Peer())
                    return@forEachIndexed
                }
                val eq = line.indexOf('=')
                if (eq < 0) throw ParseError.Line(i + 1)
                val rawKey = line.substring(0, eq).trim()
                val key = rawKey.lowercase()
                val value = line.substring(eq + 1).trim()
                val list = value.split(',').map { it.trim() }.filter { it.isNotEmpty() }
                when (section) {
                    null -> throw ParseError.Line(i + 1)
                    "interface" -> when (key) {
                        "privatekey" -> conf = conf.copy(privateKey = value)
                        "address" -> conf = conf.copy(addresses = conf.addresses + list)
                        "listenport" -> conf = conf.copy(listenPort = value.toIntOrNull())
                        "mtu" -> conf = conf.copy(mtu = value.toIntOrNull())
                        else -> conf = conf.ignore(rawKey)
                    }
                    "peer" -> when (key) {
                        "publickey" -> lastPeer { it.copy(publicKey = value) }
                        "presharedkey" -> lastPeer { it.copy(preSharedKey = value) }
                        "allowedips" -> lastPeer { it.copy(allowedIps = it.allowedIps + list) }
                        "endpoint" -> endpoint(value).let { (h, p) -> lastPeer { it.copy(host = h, port = p) } }
                        "persistentkeepalive" -> lastPeer { it.copy(keepalive = if (value.lowercase() == "off") null else value.toIntOrNull()) }
                        else -> conf = conf.ignore(rawKey)
                    }
                    else -> conf = conf.ignore(rawKey)
                }
            }
            if (!sawInterface && conf.peers.isEmpty()) throw ParseError.NotWireGuard
            return conf
        }

        private fun WireGuardConf.ignore(key: String) = if (key in ignored) this else copy(ignored = ignored + key)

        /** `host:port`, `[v6]:port`. */
        fun endpoint(s: String): Pair<String?, Int?> {
            if (s.startsWith("[")) {
                val close = s.indexOf(']')
                if (close > 0) {
                    val rest = s.substring(close + 1)
                    return s.substring(1, close) to (if (rest.startsWith(":")) rest.drop(1).toIntOrNull() else null)
                }
            }
            val colon = s.lastIndexOf(':')
            if (colon >= 0 && s.indexOf(':') == colon) return s.substring(0, colon) to s.substring(colon + 1).toIntOrNull()
            return s.ifEmpty { null } to null
        }
    }
}

/** WireGuard's keys: Curve25519 (X25519, RFC 7748), in base64. */
object WireGuardKey {
    private val P: BigInteger = BigInteger.valueOf(2).pow(255) - BigInteger.valueOf(19)
    private val A24: BigInteger = BigInteger.valueOf(121665)

    /** A new private key, as `wg genkey` makes. */
    fun generate(random: SecureRandom = SecureRandom()): String {
        val k = ByteArray(32).also(random::nextBytes)
        k[0] = (k[0].toInt() and 248).toByte()
        k[31] = ((k[31].toInt() and 127) or 64).toByte()
        return Base64.getEncoder().encodeToString(k)
    }

    /** The public key of a private key, as `wg pubkey` gives; null when it is not one. */
    fun publicKey(privateKey: String): String? {
        val raw = runCatching { Base64.getDecoder().decode(privateKey.trim()) }.getOrNull() ?: return null
        if (raw.size != 32) return null
        val u = ByteArray(32).also { it[0] = 9 }
        return Base64.getEncoder().encodeToString(x25519(raw, u))
    }

    /** `cGVl…MDA=`: a key's start and end, enough to tell keys apart. */
    fun short(key: String): String = if (key.length <= 12) key else "${key.take(4)}…${key.takeLast(4)}"

    /** The X25519 function on a scalar and a u-coordinate, both little-endian. */
    fun x25519(scalar: ByteArray, u: ByteArray): ByteArray {
        val k = scalar.copyOf()
        k[0] = (k[0].toInt() and 248).toByte()
        k[31] = ((k[31].toInt() and 127) or 64).toByte()
        val uc = u.copyOf().also { it[31] = (it[31].toInt() and 127).toByte() }
        val x1 = little(uc).mod(P)
        var x2 = BigInteger.ONE
        var z2 = BigInteger.ZERO
        var x3 = x1
        var z3 = BigInteger.ONE
        var swap = 0
        val kn = little(k)
        for (t in 254 downTo 0) {
            val bit = if (kn.testBit(t)) 1 else 0
            if ((swap xor bit) == 1) {
                x2 = x3.also { x3 = x2 }
                z2 = z3.also { z3 = z2 }
            }
            swap = bit
            val a = (x2 + z2).mod(P)
            val aa = a.multiply(a).mod(P)
            val b = (x2 - z2).mod(P)
            val bb = b.multiply(b).mod(P)
            val e = (aa - bb).mod(P)
            val c = (x3 + z3).mod(P)
            val d = (x3 - z3).mod(P)
            val da = d.multiply(a).mod(P)
            val cb = c.multiply(b).mod(P)
            x3 = (da + cb).pow(2).mod(P)
            z3 = x1.multiply((da - cb).pow(2)).mod(P)
            x2 = aa.multiply(bb).mod(P)
            z2 = e.multiply(aa + A24.multiply(e)).mod(P)
        }
        if (swap == 1) {
            x2 = x3
            z2 = z3
        }
        val out = x2.multiply(z2.modPow(P - BigInteger.valueOf(2), P)).mod(P)
        return toLittle(out)
    }

    private fun little(b: ByteArray): BigInteger = BigInteger(1, b.reversedArray())

    private fun toLittle(n: BigInteger): ByteArray {
        val big = n.toByteArray().let { if (it.size > 32) it.takeLast(32).toByteArray() else it }
        val out = ByteArray(32)
        for (i in big.indices) out[i] = big[big.size - 1 - i]
        return out
    }
}

/** One WireGuard endpoint as its page shows it, from what the kernel reports now: the
 * component's state, bound port and peers, the configuration's peers and this device's
 * settings (the macOS App's `WireGuardView`). */
data class WireGuardView(
    val name: String,
    /** The component's state (`running`, `stopped`, `unavailable`, or an error). */
    val state: String?,
    /** The device's fields the endpoint needs here and lacks, as the kernel says. */
    val missing: List<String>,
    val addresses: List<String>,
    /** The listen port set here; null picks one at random. */
    val listenPort: Int?,
    /** The port the kernel's socket is bound to now; null through a detour or when not running. */
    val boundPort: Int?,
    val publicKey: String?,
    val peers: List<Peer>,
    /** What went through the endpoint, from the outbound statistics. */
    val uploaded: Long?,
    val downloaded: Long?,
    val activeFlows: Long?,
) {
    data class Peer(
        val publicKey: String,
        val host: String?,
        val port: Int?,
        val allowedIps: List<String>,
        val keepalive: Int?,
        val reserved: JsonElement?,
        val hasPreSharedKey: Boolean,
        /** What the kernel reports while the endpoint runs; null otherwise. */
        val online: Boolean?,
        val lastHandshakeMs: Long?,
        val received: Long?,
        val sent: Long?,
    ) {
        /** `wg.example.com:51820`, or null when the peer connects first. */
        val endpoint: String?
            get() {
                val h = host ?: return null
                val shown = if (':' in h) "[$h]" else h
                return port?.let { "$shown:$it" } ?: shown
            }
    }

    /** How many peers shook hands within a session's lifetime; null until the kernel reports them. */
    val onlinePeers: Int? get() = if (peers.any { it.online != null }) peers.count { it.online == true } else null

    /** Whether it works on this device: nothing missing, and not held back here. */
    val works: Boolean get() = missing.isEmpty() && state != "unavailable"

    val stateText: String
        get() = when {
            !works -> Phrase.bare(Phrase.reason("config.device_identity_missing"))
            state == "running" -> Phrase.word("tailscale_state.running")
            state == "stopped" -> tr(S.stopped)
            state == "draining" -> tr(S.stopping)
            state == null -> tr(S.not_started)
            else -> tr(S.error)
        }

    /** An error the kernel reported, when the state is one. */
    val error: String? get() = state?.takeIf { it !in listOf("running", "stopped", "draining", "unavailable") }

    companion object {
        fun of(component: ConfigSummary.Component, device: JsonElement?, runtime: RuntimeState?, stats: Stats?, facts: ConfigFacts?): WireGuardView {
            val reported = runtime?.components?.firstOrNull { it.kind == "endpoint" && it.name == component.name }
            val live = reported?.peers.orEmpty().associateBy { it.publicKey }
            val identity = DeviceShape.identity(component.name, device)
            val keys = identity["peers"] as? JsonObject
            val peers = component.value["peers"].array.orEmpty().mapNotNull { p ->
                val key = p["public_key"].string ?: return@mapNotNull null
                val now = live[key]
                Peer(
                    publicKey = key, host = p["address"].string, port = p["port"].long?.toInt(),
                    allowedIps = p["allowed_ips"].array.orEmpty().mapNotNull { it.string },
                    keepalive = p["persistent_keepalive_interval"].string?.let { kotlin.time.Duration.parseOrNull(it)?.inWholeSeconds?.toInt() }?.takeIf { it > 0 },
                    reserved = p["reserved"],
                    hasPreSharedKey = !keys[key]["pre_shared_key"].string.isNullOrEmpty(),
                    online = now?.online, lastHandshakeMs = now?.lastHandshakeMs, received = now?.rxBytes, sent = now?.txBytes,
                )
            }
            // Left out while it carried nothing.
            val out = stats?.outbounds?.firstOrNull { it.name == component.name }
            val nothing = stats?.let { 0L }
            return WireGuardView(
                name = component.name, state = reported?.status,
                missing = DeviceShape.missing(component.name, facts).orEmpty(),
                addresses = identity["address"].array.orEmpty().mapNotNull { it.string },
                listenPort = identity["listen_port"].long?.toInt()?.takeIf { it != 0 },
                boundPort = reported?.listenPort,
                publicKey = identity["private_key"].string?.let(WireGuardKey::publicKey),
                peers = peers, uploaded = out?.uploadedBytes ?: nothing, downloaded = out?.downloadedBytes ?: nothing, activeFlows = out?.activeFlows ?: nothing,
            )
        }
    }
}

/** The endpoints in words, for the rows of "网络" and the dot on "更多". */
object EndpointText {
    /** The name of [e] under its type, unless it says the same. */
    fun name(e: ConfigSummary.Component): String? = e.name.takeUnless { it.equals(EndpointKind.title(e.type), ignoreCase = true) }

    /** Whether an endpoint needs the user: one not working here, one the kernel's attention
     * table [held] says waits for a login or an approval, or a failing Tailscale one. */
    fun needsUser(e: ConfigSummary.Component, held: List<Conclusion>, tailscale: List<TailscaleStatus>, runtime: RuntimeState?, facts: ConfigFacts?): Boolean =
        unavailable(e.name, runtime, facts) || failing(e, tailscale) ||
            held.any { it.level == ConclusionLevel.NeedsYou && it.`object`.kind == ConclusionObjectKind.Endpoint && it.`object`.name == e.name }

    /** Whether an endpoint is failing: an error, red, where [needsUser] alone is orange. */
    fun failing(e: ConfigSummary.Component, tailscale: List<TailscaleStatus>): Boolean =
        e.type == EndpointKind.TAILSCALE && tailscale.firstOrNull { it.name == e.name }?.error != null

    /** Whether the endpoint does not work on this device: the kernel holds it back, or it
     * lacks this device's settings. */
    fun unavailable(name: String, runtime: RuntimeState?, facts: ConfigFacts?): Boolean =
        runtime?.components?.any { it.kind == "endpoint" && it.name == name && it.status == "unavailable" } == true ||
            !DeviceShape.missing(name, facts).isNullOrEmpty()

    /** A row's state in a few words: `7 台在线`, `需要登录`, `1 / 2 在线`, `不生效`. */
    fun summary(e: ConfigSummary.Component, tailscale: List<TailscaleStatus>, runtime: RuntimeState?, facts: ConfigFacts?): String? {
        if (unavailable(e.name, runtime, facts)) return tr(S.inactive)
        return when (e.type) {
            EndpointKind.TAILSCALE -> tailscale.firstOrNull { it.name == e.name }?.let { TailscaleText.summary(listOf(it)) }
            EndpointKind.WIREGUARD -> {
                val reported = runtime?.components?.firstOrNull { it.kind == "endpoint" && it.name == e.name }
                val peers = reported?.peers ?: return null
                tr(S.online_fraction, peers.count { it.online }, peers.size)
            }
            else -> null
        }
    }
}
