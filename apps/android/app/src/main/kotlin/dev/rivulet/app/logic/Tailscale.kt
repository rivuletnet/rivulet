package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.LatencyResult
import dev.rivulet.control.TaildropSendState
import dev.rivulet.control.TaildropSending
import dev.rivulet.control.TaildropStatus
import dev.rivulet.control.TailscalePath
import dev.rivulet.control.TailscalePeer
import dev.rivulet.control.TailscalePingResult
import dev.rivulet.control.TailscalePortMapping
import dev.rivulet.control.TailscaleState
import dev.rivulet.control.TailscaleStatus
import dev.rivulet.control.TailscaleStatusUpdate
import java.util.Locale

/** The MagicDNS name without the tailnet suffix, which the page shows once. */
fun shortTailnetName(name: String, suffix: String?): String =
    if (suffix != null && name.endsWith(".$suffix")) name.dropLast(suffix.length + 1) else name

/** A Tailscale peer in words (the macOS App's `PeerText`). */
object PeerText {
    /** How the peer is reached now. */
    sealed interface Reach {
        data object Direct : Reach

        data class Relay(val name: String?) : Reach

        data object Idle : Reach

        data class Offline(val lastSeenMs: Long?) : Reach

        /** The control server is out of reach: nobody says who is online. */
        data object Unknown : Reach
    }

    fun reach(p: TailscalePeer): Reach {
        if (p.online == null) return Reach.Unknown
        if (p.online == false) return Reach.Offline(p.lastSeenMs)
        return when (p.path) {
            TailscalePath.Direct -> Reach.Direct
            TailscalePath.Relay -> Reach.Relay(p.relayName ?: p.relay)
            else -> Reach.Idle
        }
    }

    fun reachText(r: Reach, nowMs: Long): String = when (r) {
        Reach.Direct -> Phrase.direct
        is Reach.Relay -> r.name?.let { tr(S.relay, it) } ?: tr(S.relay_label)
        Reach.Idle -> tr(S.online)
        is Reach.Offline -> r.lastSeenMs?.let { tr(S.offline_since, Format.ago(it, nowMs)) } ?: tr(S.offline)
        Reach.Unknown -> tr(S.unknown_status)
    }

    /** The system's usual name: `macOS`, `iOS`, `Linux`. */
    fun osName(os: String): String = mapOf(
        "macos" to "macOS", "darwin" to "macOS", "ios" to "iOS", "ipados" to "iPadOS", "android" to "Android", "windows" to "Windows",
        "linux" to "Linux", "freebsd" to "FreeBSD", "openbsd" to "OpenBSD", "tvos" to "tvOS",
    )[os.lowercase()] ?: os.ifEmpty { "—" }

    /** `macOS 15.2`, `Linux`: the system and its version (`os_version`). */
    fun system(p: TailscalePeer): String = listOfNotNull(osName(p.os), p.osVersion?.ifEmpty { null }).joinToString(" ")

    /** The grey line under a device's name: `macOS 15.2 · 100.64.0.2`. */
    fun line(p: TailscalePeer): String = listOfNotNull(system(p), p.addresses.firstOrNull()).joinToString(" · ")

    /** `1.78.1` of `1.78.1-t0123abcd-g…`. */
    fun version(v: String): String = v.substringBefore('-')

    /** An offline device's right side: `3 小时前在线`, or `离线`. */
    fun lastOnline(p: TailscalePeer, nowMs: Long): String {
        val seen = p.lastSeenMs ?: return tr(S.offline)
        val ago = Format.ago(seen, nowMs)
        return if (ago == tr(S.just_now)) tr(S.online_just_now) else tr(S.last_online_value, ago)
    }

    /** A role a device has beside its name. */
    enum class Role { Exit, ExitInUse, Subnet }

    /** Its exit node and subnet roles, in that order. */
    fun roles(p: TailscalePeer): List<Role> = buildList {
        if (p.exitNode) add(if (p.exitNodeInUse == true) Role.ExitInUse else Role.Exit)
        if (p.subnets.isNotEmpty()) add(Role.Subnet)
    }

    /** Whether a log's name for a device is this one: its name, its host name, either without
     * the tailnet's suffix, or an address. */
    fun named(p: TailscalePeer, n: String): Boolean {
        fun short(s: String) = s.substringBefore('.')
        return p.name == n || p.hostname == n || short(p.name) == n || short(p.hostname) == n || n in p.addresses
    }

    fun matches(p: TailscalePeer, query: String): Boolean {
        val q = query.trim().lowercase()
        if (q.isEmpty()) return true
        return (listOf(p.hostname, p.name, p.os, p.relay.orEmpty()) + p.addresses + p.subnets + p.tags).any { q in it.lowercase() }
    }

    /** Online peers first, then by name, as the list shows them. */
    val listOrder: Comparator<TailscalePeer> = compareBy<TailscalePeer> { it.online != true }.thenBy { it.name.lowercase() }

    /** `中继 · tok`, `直连`, `空闲`. */
    fun pathLabel(p: TailscalePeer): String = when (p.path) {
        TailscalePath.Direct -> Phrase.direct
        TailscalePath.Relay -> (p.relayName ?: p.relay)?.let { tr(S.relay, it) } ?: tr(S.relay_label)
        else -> tr(S.idle)
    }

    /** The round trip to a peer as `tailscale.status` last reported it, in the shape the latency
     * badge takes; null while the peer is idle. */
    fun latency(p: TailscalePeer, nowMs: Long): LatencyResult? {
        val ms = p.latencyMs ?: return null
        val how = if (p.path == TailscalePath.Relay) tr(S.round_trip_via_relay, (p.relayName ?: p.relay)?.let { " $it" } ?: "") else tr(S.direct_round_trip)
        return LatencyResult(coldMs = ms.toLong().coerceAtLeast(0), outbound = p.name, testedAtMs = nowMs, url = "$how ${String.format(dev.rivulet.app.Language.locale, "%.1f", ms)} ${Format.millis}")
    }

    /** `37.8 ms · 直连`, `182.4 ms · 经中继 Tokyo`. */
    fun pingText(r: TailscalePingResult, relayName: (String) -> String): String =
        "${String.format(dev.rivulet.app.Language.locale, "%.1f", r.latencyMs)} ${Format.millis} · " + (r.relay?.let { tr(S.via_relay_named, relayName(it)) } ?: Phrase.direct)
}

/** A `tailscale.ping` of one peer: running, its answer, or why it failed. */
sealed interface PeerPing {
    data object Running : PeerPing

    data class Answered(val result: TailscalePingResult) : PeerPing

    data class Failed(val message: String) : PeerPing
}

/** The exit node in words (the macOS App's `ExitNodeText`). */
object ExitNodeText {
    /** The devices the exit node menu offers: those offering themselves, by name. */
    fun options(s: TailscaleStatus): List<TailscalePeer> = s.peers.filter { it.exitNode }.sortedBy { it.name.lowercase() }

    /** The device in use as the exit node, by `id`; `?selector` for one not in the list; null for none. */
    fun current(s: TailscaleStatus): String? {
        if (s.exitNodeOff == true) return null
        val exit = s.exitNode ?: return null
        return s.peers.firstOrNull { it.name == exit.peer || PeerText.named(it, exit.selector) }?.id ?: "?${exit.selector}"
    }

    /** The short name of the exit node in this device's settings, when the one chosen in the app is another: what
     * the small 恢复 beside the menu brings back. */
    fun restorable(s: TailscaleStatus): String? {
        val configured = s.configuredExitNode ?: return null
        if (s.exitNodeOff != true && s.exitNode?.chosen != true) return null
        return shortTailnetName(configured, s.magicDnsSuffix)
    }

    /** Whether this device's `exit_node` setting names [peer]. */
    fun isConfigured(peer: TailscalePeer, s: TailscaleStatus): Boolean {
        val c = s.configuredExitNode ?: return false
        return c == peer.name || c == peer.hostname || c in peer.addresses || c == shortTailnetName(peer.name, s.magicDnsSuffix)
    }

    /** `NAT-PMP · 203.0.113.5:41641`, or `没有`. */
    fun portMapping(m: TailscalePortMapping): String {
        val p = m.protocol ?: return tr(S.no_mapping)
        val name = mapOf("nat-pmp" to "NAT-PMP", "pcp" to "PCP", "upnp" to "UPnP")[p] ?: p
        return listOfNotNull(name, m.externalAddress).joinToString(" · ")
    }
}

/** Whether this device was ever logged in; null while a starting endpoint has not said. */
val TailscaleStatus.loggedIn: Boolean?
    get() = when (state) {
        TailscaleState.NeedsLogin -> loginLapsed == true
        TailscaleState.Running, TailscaleState.NeedsApproval -> true
        else -> null
    }

object TailscaleText {
    fun onlinePeers(s: TailscaleStatus): Int = s.peers.count { it.online == true }

    /** All endpoints in a few words, for the row in "更多": `3 台在线`, or what they wait for. */
    fun summary(endpoints: List<TailscaleStatus>): String? = when {
        endpoints.isEmpty() -> null
        endpoints.any { it.state == TailscaleState.NeedsLogin } -> Phrase.word("tailscale_state.needs_login")
        endpoints.any { it.state == TailscaleState.NeedsApproval } -> Phrase.word("tailscale_state.needs_approval")
        endpoints.all { it.state == TailscaleState.Starting } -> tr(S.connecting)
        else -> tr(S.online_count, endpoints.sumOf(::onlinePeers))
    }

    fun directPeers(s: TailscaleStatus): Int = s.peers.count { it.online == true && it.path == TailscalePath.Direct }

    /** A DERP region's name for its code, from [peer] or the home relay. */
    fun relayName(code: String, peer: TailscalePeer?, s: TailscaleStatus): String =
        peer?.relayName?.takeIf { peer.relay == code } ?: s.homeRelayName?.takeIf { s.homeRelay == code } ?: code

    /** The endpoint's Taildrop state in one line. */
    fun taildrop(t: TaildropStatus): String = when {
        !t.enabled -> tr(S.file_sharing_isn_t_enabled_for_this)
        t.toDirectory -> tr(S.received_files_go_directly_to_taildrop_directory)
        t.waiting > 0 -> tr(S.files_waiting_to_be_saved, t.waiting)
        else -> tr(S.ready_to_send_and_receive_files)
    }
}

/** Keeps an endpoint's status current from `tailscale_status` events: top-level fields as they
 * come; the whole peer list when `complete`, otherwise peers replaced or added by `id` and the
 * `removed` ones dropped. */
object TailscaleMerge {
    fun apply(u: TailscaleStatusUpdate, current: TailscaleStatus?): TailscaleStatus {
        val peers = if (u.complete == true || current == null) {
            u.peers
        } else {
            val removed = u.removed.orEmpty().toSet()
            val byId = LinkedHashMap<String, TailscalePeer>()
            current.peers.filter { it.id !in removed }.forEach { byId[it.id] = it }
            u.peers.forEach { byId[it.id] = it }
            byId.values.sortedBy { it.name }
        }
        return TailscaleStatus(
            code = u.code, params = u.params, kernelDecision = current?.kernelDecision,
            configuredExitNode = u.configuredExitNode, error = u.error, exitNode = u.exitNode, exitNodeOff = u.exitNodeOff,
            homeRelay = u.homeRelay, homeRelayName = u.homeRelayName, loginUrl = u.loginUrl, magicDnsSuffix = u.magicDnsSuffix,
            loginLapsed = u.loginLapsed, node = u.node, peers = peers, portMapping = u.portMapping, state = u.state, name = u.name, taildrop = u.taildrop, wakeRelay = u.wakeRelay,
        )
    }
}

/** Files sent between devices (Taildrop). */
object Taildrop {
    /** One line about a transfer, for the peer list. */
    fun progressText(t: TaildropSending): String = when (t.state) {
        TaildropSendState.Sending -> tr(S.sending, if (t.size == 0L) 100 else t.sent * 100 / t.size)
        TaildropSendState.Done -> tr(S.sent_status)
        TaildropSendState.Failed -> Phrase.reason("taildrop.failed")
        TaildropSendState.Canceled -> tr(S.cancel_transfer)
        else -> ""
    }
}

/** The device list's filter menu: online only, exit nodes, devices that take files. */
data class TailscaleFilter(val online: Boolean = false, val exit: Boolean = false, val files: Boolean = false) {
    val isEmpty: Boolean get() = !online && !exit && !files

    fun keeps(p: TailscalePeer): Boolean =
        (!online || p.online == true) && (!exit || p.exitNode) && (!files || p.taildropTarget == true)

    /** What is on, for the menu's label; null when nothing is. */
    val summary: String?
        get() = listOfNotNull(tr(S.online).takeIf { online }, tr(S.exit_node).takeIf { exit }, tr(S.receive_files).takeIf { files }).joinToString(" · ").ifEmpty { null }
}
