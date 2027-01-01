package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.DomainSource
import dev.rivulet.control.Flow
import dev.rivulet.control.FlowEnd
import dev.rivulet.control.FlowDetail
import dev.rivulet.control.FlowEndReason
import dev.rivulet.control.FlowOrigin
import dev.rivulet.control.FlowRejection
import dev.rivulet.control.FlowState
import dev.rivulet.control.FlowTarget
import dev.rivulet.control.FlowTiming
import dev.rivulet.control.FlowTraffic
import dev.rivulet.control.FlowTransfer
import dev.rivulet.control.InsightFamily
import dev.rivulet.control.ReasonCode
import dev.rivulet.control.long
import dev.rivulet.control.Network
import dev.rivulet.control.Overlay
import dev.rivulet.control.SiteKey
import dev.rivulet.control.array
import dev.rivulet.control.ProtocolObservation
import dev.rivulet.control.RejectCause
import dev.rivulet.control.RejectMethod
import dev.rivulet.control.SelectorChoice
import dev.rivulet.control.get
import dev.rivulet.control.string
import kotlinx.serialization.json.JsonElement

/** Transfer counters refer to observed bulk runs, never to time spent idle. */
fun transferEvidence(transfer: FlowTransfer?): List<String> = buildList {
    for ((name, direction) in listOf(Phrase.download to transfer?.down, Phrase.upload to transfer?.up)) {
        direction?.slowdown?.let { drop ->
            val before = Format.rate(drop.beforeBps / 8.0)
            val after = Format.rate(drop.afterBps / 8.0)
            add(tr(S.slowed_duration, name, before, after, FlowFacts.duration(drop.durationMs).text))
        }
        if ((direction?.stalls ?: 0) > 0) {
            val duration = direction?.stallMs?.let { tr(S.total, FlowFacts.duration(it).text) }.orEmpty()
            val open = direction?.unrecovered?.takeIf { it > 0 }?.let { tr(S.no_recovery_observed, it) }.orEmpty()
            add(tr(S.stalls, name, direction?.stalls, duration, open))
        }
    }
}

val ProtocolObservation.label: String
    get() = tr(S.ms, protocol?.uppercase() ?: tr(S.unrecognized_status), elapsedMs)

/** Values that many connections have alike, held once: the kernel says them again with each. */
class Alike {
    private val held = HashMap<Any, Any>()

    @Suppress("UNCHECKED_CAST")
    operator fun <T : Any> invoke(value: T): T {
        // Of connections long gone too: it begins again rather than grow with them.
        if (held.size >= MOST) held.clear()
        return held.getOrPut(value) { value } as T
    }

    private companion object {
        const val MOST = 8192
    }
}

/** One connection as the screens show it, from whichever record the kernel gave: an active
 * `Flow`, a `FlowEnd` (with the flow it ended), or a `FlowRejection`. */
data class FlowRow(
    val id: Long,
    val kind: Kind,
    val destination: String,
    val domain: String? = null,
    /** The domain's registrable domain, as the kernel gives it (public suffix list). */
    val registrable: String? = null,
    val domainSource: DomainSource? = null,
    val sniff: ProtocolObservation? = null,
    val process: String? = null,
    /** The service the kernel put it under, and the network it was admitted on. */
    val service: String? = null,
    val networkId: String? = null,
    val network: Network = Network.Tcp,
    val inbound: String = "",
    val source: String = "",
    val outbound: String,
    /** The route's reason as the kernel words it (`rule 4 (AI 服务)`), or the rejection's. */
    val reason: String = "",
    val selectors: List<SelectorChoice> = emptyList(),
    val downRate: Long = 0,
    val upRate: Long = 0,
    val downloaded: Long = 0,
    val uploaded: Long = 0,
    val generation: Long = 0,
    val session: Long = 0,
    val startedMs: Long = 0,
    val endedMs: Long? = null,
    val state: FlowState = FlowState.Established,
    /** Why it ended or was refused, in words. */
    val ending: String? = null,
    /** The same in the kernel's English, when it says more. */
    val endingHelp: String? = null,
    /** The rule that refused it, in words; null to read it from [reason]. */
    val rejectedRule: String? = null,
    /** Why it failed in a word or two (`超时`, `被重置`, `拦截`); null when it worked or ended for
     * another reason, such as the app closing it. */
    val failure: String? = null,
    /** How long each stage of setting it up took, as far as the kernel saw. */
    val timing: FlowTiming? = null,
    val transfer: FlowTransfer? = null,
    /** The package reported by the kernel, independent of the process path. */
    val application: String? = null,
    /** How it ended or why it was refused, as the kernel gave it: the reason code, the end's
     * kind and the kernel's own words (an end's `error`, a refusal's `reason`). */
    val endCode: ReasonCode? = null,
    val endReason: FlowEndReason? = null,
    val endError: String? = null,
    /** Settings the routing decision met that were left implicit or did not apply. */
    val factKeys: List<String> = emptyList(),
    /** The destination's address family, when the kernel recorded it. */
    val destinationFamily: InsightFamily? = null,
    /** Who started it and where it goes, as the kernel groups them; null from older kernels. */
    val origin: FlowOrigin? = null,
    val target: FlowTarget? = null,
    /** What the kernel saw of it: the socket it reached, the process, the handshake, the
     * session, who closed it, its rate curve and where its name came from. */
    val detail: FlowDetail? = null,
    /** Its tries, when it stands for several ([joined]). */
    val tries: List<Try> = emptyList(),
) {
    enum class Kind { Active, Ended, Rejected }

    /** Refused at once for the app to go on over TCP, as QUIC does not get through that way. The app
     * loses nothing, so it is no refusal to the reader. */
    val fellBack: Boolean get() = kind == Kind.Rejected && endCode == ReasonCode.RouteQuicUnreachable

    /** The same, with what other connections have too held in [alike]. */
    fun sharing(alike: Alike) = copy(
        domain = domain?.let { alike(it) }, registrable = registrable?.let { alike(it) }, process = process?.let { alike(it) }, application = application?.let { alike(it) },
        service = service?.let { alike(it) }, networkId = networkId?.let { alike(it) }, inbound = alike(inbound), outbound = alike(outbound), reason = alike(reason),
        selectors = alike(selectors), factKeys = alike(factKeys), origin = origin?.let { alike(it) }, target = target?.let { alike(it) },
        ending = ending?.let { alike(it) }, endError = endError?.let { alike(it) }, endingHelp = endingHelp?.let { alike(it) },
    )

    /** Whether a list of this network has it. One admitted while the kernel was still finding out
     * which network this is has none, and is in every list. */
    fun isOn(network: String): Boolean = networkId == null || networkId == network

    /** The name to show: the domain when known, else the destination's host. */
    val host: String get() = domain ?: HostPort.split(destination).first

    /** The address behind a name that came from elsewhere, else null. */
    val address: String?
        get() {
            val h = HostPort.split(destination).first
            return if (domain != null && domain != h) h else null
        }
    val port: String? get() = HostPort.split(destination).second
    /** The same target for the row, detail, clipboard and search. */
    val targetAddress: String
        get() {
            val (address, port) = HostPort.split(destination)
            val name = domain?.takeIf { it.isNotBlank() } ?: address
            if (port.isNullOrBlank()) return name
            return if (':' in name) "[$name]:$port" else "$name:$port"
        }
    val protocols: String get() = listOfNotNull(network.raw.uppercase(), sniff?.protocol?.uppercase()).joinToString(" · ")
    val rule: String get() = if (kind == Kind.Rejected) rejectedRule ?: reason else ruleFromSummary(reason)

    val ruleCaption: String get() = rule.let { if (it.startsWith(Phrase.rule + " ")) it else "${Phrase.rule} · ${it.ifBlank { "—" }}" }

    /** One word for where it stands: how it failed, else 已结束 once over; while it lasts 建连中, 已丢弃
     * or 活动中, whatever it is moving (the rates say that). */
    val result: String
        get() = failure ?: when {
            kind != Kind.Active -> tr(S.ended)
            state == FlowState.Connecting -> tr(S.establishing)
            state == FlowState.Dropped -> tr(S.dropped)
            else -> tr(S.active_flow)
        }

    /** Prefer a package over a process name, including for flows from a secondary process. */
    val app: String? get() = application?.takeIf { it.isNotBlank() } ?: process?.substringAfterLast('/')?.takeIf { it.isNotBlank() }

    /** The row an active flow becomes when it ends. */
    fun ended(end: FlowEnd, atMs: Long) = copy(
        kind = Kind.Ended, endedMs = atMs, downRate = 0, upRate = 0, downloaded = end.downloadedBytes, uploaded = end.uploadedBytes,
        sniff = end.sniff,
        application = end.app ?: application, process = end.process ?: process,
        domain = end.domain ?: domain, registrable = end.registrableDomain ?: registrable, state = FlowState.Closed,
        service = end.service ?: service,
        ending = endLabel(end.reason, end.error, end.code, end.params),
        endingHelp = end.error?.let { ReasonText.help(end.code, end.params, it) },
        failure = failure(end.reason, end.error, end.code, end.params),
        endCode = end.code, endReason = end.reason, endError = end.error,
        timing = end.timing ?: timing,
        transfer = end.transfer ?: transfer,
        origin = end.origin ?: origin, target = end.target ?: target, detail = end.detail ?: detail,
    )

    /** A second of traffic. A name read from the first data arrives once; the row keeps its
     * place. The stages arrive once, with the second of the first download. */
    fun apply(t: FlowTraffic): FlowRow {
        val named = t.domain != null && domain != t.domain
        return copy(
            sniff = if (network == Network.Udp) t.sniff else sniff,
            application = t.app ?: application, process = t.process ?: process,
            downRate = t.downloadRate, upRate = t.uploadRate, downloaded = t.downloadedBytes, uploaded = t.uploadedBytes,
            domain = if (named) t.domain else domain, registrable = if (named) t.registrableDomain else registrable,
            domainSource = if (named) t.domainSource ?: DomainSource.Sniff else domainSource,
            service = if (t.domain != null) t.service else t.service ?: service,
            timing = t.timing ?: timing,
            origin = t.origin ?: origin, target = t.target ?: target,
        )
    }

    fun matches(query: String): Boolean = matchesConnection(query) ||
        service?.contains(query.trim(), ignoreCase = true) == true

    fun matchesConnection(query: String): Boolean {
        val q = query.trim()
        if (q.isEmpty()) return true
        return listOfNotNull(targetAddress, destination, outbound, rule, inbound, source, network.raw, sniff?.protocol, application, process)
            .any { it.contains(q, ignoreCase = true) } ||
            selectors.any { it.group.contains(q, true) || it.member.contains(q, true) }
    }

    companion object {
        /** By the flow's state; `ended_ms` alone says nothing, since refused flows carry it too. */
        private fun kind(f: Flow): Kind = when (f.state) {
            FlowState.Rejected -> Kind.Rejected
            FlowState.Closed -> Kind.Ended
            FlowState.Connecting, FlowState.Established, FlowState.Dropped -> Kind.Active
            is FlowState.Unknown -> if (f.rejection != null) Kind.Rejected else if (f.end != null || f.endedMs != null) Kind.Ended else Kind.Active
        }

        fun of(f: Flow): FlowRow = FlowRow(
            id = f.id, kind = kind(f),
            destination = f.destination, domain = f.domain, registrable = f.registrableDomain, domainSource = f.domainSource,
            sniff = f.sniff, application = f.app, process = f.process, service = f.service, networkId = f.networkId, network = f.network, inbound = f.inbound,
            source = f.source, outbound = f.route.outbound, reason = f.rejection?.reason ?: f.route.reason, selectors = f.route.selectors,
            downRate = f.downloadRate, upRate = f.uploadRate, downloaded = f.downloadedBytes, uploaded = f.uploadedBytes,
            generation = f.generation, startedMs = f.startedMs, endedMs = f.endedMs, state = f.state, timing = f.timing, transfer = f.transfer,
            ending = f.end?.let { endLabel(it.reason, it.error, it.code, it.params) } ?: f.rejection?.let { rejectLabel(it.cause, it.method, it.code, it.params) },
            endingHelp = f.end?.let { e -> e.error?.let { ReasonText.help(e.code, e.params, it) } } ?: f.rejection?.let { ReasonText.help(it.code, it.params, it.reason) },
            rejectedRule = f.rejection?.let { rejectedRule(it.code, it.params, it.reason) },
            failure = f.end?.let { failure(it.reason, it.error, it.code, it.params) } ?: f.rejection?.let { tr(S.block) },
            endCode = f.end?.code ?: f.rejection?.code, endReason = f.end?.reason, endError = f.end?.error ?: f.rejection?.reason,
            factKeys = f.route.factKeys.orEmpty(), destinationFamily = f.destinationFamily,
            origin = f.origin, target = f.target, detail = f.detail,
        )

        fun of(r: FlowRejection, atMs: Long) = FlowRow(
            id = r.id, kind = Kind.Rejected, destination = r.destination, domain = r.domain, registrable = r.registrableDomain,
            domainSource = r.domainSource, service = r.service,
            sniff = r.sniff, application = r.app, process = r.process, network = r.network, inbound = r.inbound, source = r.source, outbound = "", reason = r.reason, startedMs = atMs,
            endedMs = atMs, state = FlowState.Rejected, ending = rejectLabel(r.cause, r.method, r.code, r.params),
            endingHelp = ReasonText.help(r.code, r.params, r.reason), rejectedRule = rejectedRule(r.code, r.params, r.reason), failure = tr(S.block),
            endCode = r.code, endError = r.reason, origin = r.origin, target = r.target,
        )

        /** Why a flow ended: the reason code's words, or the end's kind (and the kernel's error)
         * from a kernel without codes. */
        fun endLabel(reason: FlowEndReason, error: String?, code: ReasonCode? = null, params: Map<String, JsonElement>? = null): String {
            code?.let { ReasonText.phrase(it, params.orEmpty()) }?.let { return it }
            val base = when (reason) {
                FlowEndReason.Completed -> Phrase.reason("flow.completed")
                FlowEndReason.Error -> tr(S.error)
                FlowEndReason.IdleTimeout -> Phrase.reason("flow.idle_timeout")
                FlowEndReason.Closed -> Phrase.reason("flow.closed")
                FlowEndReason.Reload -> Phrase.reason("flow.reload")
                FlowEndReason.SelectorChanged -> Phrase.reason("flow.selector_changed")
                FlowEndReason.Shutdown -> Phrase.reason("flow.shutdown")
                is FlowEndReason.Unknown -> reason.raw
            }
            return error?.let { "$base${Format.colon}$it" } ?: base
        }

        /** A failed flow's failure in a word or two, for the list; null when it did not fail.
         * Only the far side's failures count: an app resetting its own connection is the app's
         * business. */
        fun failure(reason: FlowEndReason, error: String?, code: ReasonCode? = null, params: Map<String, JsonElement>? = null): String? {
            val p = params.orEmpty()
            return when (code) {
                ReasonCode.OutboundTimeout -> Phrase.timeout
                ReasonCode.TailscalePeerOffline -> tr(S.peer_offline)
                ReasonCode.OutboundConnectRefused -> tr(S.refused)
                ReasonCode.OutboundDnsFailed -> Phrase.reason("outbound.dns_failed")
                ReasonCode.OutboundCertificate -> Phrase.reason("outbound.certificate")
                ReasonCode.OutboundAuth -> Phrase.reason("outbound.auth")
                ReasonCode.OutboundProtocol -> Phrase.reason("outbound.protocol")
                ReasonCode.OutboundRejected, ReasonCode.OutboundDropped -> tr(S.refused)
                ReasonCode.OutboundUnsupported -> Phrase.reason("outbound.unsupported")
                ReasonCode.OutboundIo, ReasonCode.OutboundFailed, ReasonCode.FlowFailed -> ioFailure(p["io_kind"].string) ?: tr(S.failed)
                ReasonCode.FlowRelayFailed -> if (p["peer"].string == "app") null else ioFailure(p["io_kind"].string) ?: tr(S.interrupted)
                null, is ReasonCode.Unknown -> {
                    if (reason != FlowEndReason.Error) return null
                    val e = error.orEmpty().lowercase()
                    if (e.startsWith("app ")) null else ioFailure(e) ?: tr(S.failed)
                }
                else -> null
            }
        }

        /** An I/O error's kind (`io::ErrorKind` as it prints, or an error naming it) in a word. */
        fun ioFailure(kind: String?): String? {
            val k = kind?.lowercase() ?: return null
            return when {
                "timed out" in k || "timeout" in k -> Phrase.timeout
                "reset" in k -> tr(S.reset)
                "refused" in k -> tr(S.refused)
                "unreachable" in k -> Phrase.word("io_kind.host unreachable")
                "broken pipe" in k || "aborted" in k || "end of file" in k -> tr(S.interrupted)
                else -> null
            }
        }

        /** Why a flow was refused, and `（丢弃）` when silently. A rule's refusal says no more than
         * that: the rule is shown on its own. */
        fun rejectLabel(cause: RejectCause, method: RejectMethod, code: ReasonCode? = null, params: Map<String, JsonElement>? = null): String {
            val phrase = code?.let { if (it == ReasonCode.RouteRuleRejected) Phrase.bare(Phrase.reason("route.rule_rejected")) else ReasonText.phrase(it, params.orEmpty()) }
            val why = phrase ?: when (cause) {
                RejectCause.Rule -> Phrase.bare(Phrase.reason("route.rule_rejected"))
                RejectCause.FlowLimit -> Phrase.bare(Phrase.reason("route.flow_limit"))
                RejectCause.Block -> Phrase.reason("outbound.rejected")
                RejectCause.Unsupported -> tr(S.outbound_unsupported)
                RejectCause.Observation -> tr(S.unreachable)
                is RejectCause.Unknown -> cause.raw
            }
            return if (method == RejectMethod.Drop) tr(S.dropped_reason, why) else why
        }

        /** The rule that refused a flow, named as other rules are: its name, its number, `默认`;
         * `—` for a refusal no rule made. Null without a code, to show the kernel's reason. */
        fun rejectedRule(code: ReasonCode?, params: Map<String, JsonElement>?, reason: String): String? = when (code) {
            ReasonCode.RouteRuleRejected -> params?.get("rule_name").string ?: params?.get("rule").long?.let { tr(S.rule, it + 1) } ?: tr(S.default_label)
            ReasonCode.RouteFlowLimit, ReasonCode.RouteNoRoute -> "—"
            null, is ReasonCode.Unknown -> null
            // What no rule did tells its reason in the kernel's own English.
            else -> ruleFromSummary(reason).takeIf { it != reason } ?: "—"
        }

        fun domainSourceLabel(s: DomainSource): String = when (s) {
            DomainSource.Request -> tr(S.from_inbound_label)
            DomainSource.Fakeip -> "FakeIP"
            DomainSource.Reverse -> tr(S.reverse_dns)
            DomainSource.Sniff -> tr(S.detection)
            is DomainSource.Unknown -> s.raw
        }
    }
}

/** The number of a rule the summary names without a name (`rule 4`, not `rule 4 (AI 服务)`),
 * counted from 1. */
fun unnamedRule(reason: String): Int? = Regex("^rule (\\d+)(?![\\d ]*\\()").find(reason)?.groupValues?.get(1)?.toIntOrNull()

/** `rule 4 (AI 服务), 节点选择 selects 东京 01` → `AI 服务`; `rule 4` → `规则 4` (the kernel numbers
 * rules from 1 here); `final` → `默认`. */
fun ruleFromSummary(reason: String): String {
    if (reason.startsWith("inferred route.lan_direct ")) return tr(S.direct_lan)
    if (reason.startsWith("final")) return tr(S.default_label)
    if (reason.startsWith("rule ")) {
        val m = Regex("^rule (\\d+)(?: \\(([^)]*)\\))?").find(reason)
        if (m != null) {
            m.groupValues[2].takeIf { it.isNotEmpty() }?.let { return it }
            m.groupValues[1].toIntOrNull()?.let { return tr(S.rule, it) }
        }
    }
    return reason
}

/** What a rule made from a connection matches and is called. */
object Reroute {
    /** What the rule matches: the host exactly (or the single address), or a whole domain or site. */
    enum class Scope { Exact, Domain }

    /** A site as a whole: the domains of it that connections went to. A rule is called by its
     * [key], which stays; the [name] it gives itself comes and goes. */
    data class Site(val key: String, val name: String, val domains: List<String>) {
        constructor(site: SiteKey, domains: List<String>) : this(site.key, site.name ?: site.key, domains.ifEmpty { listOf(site.key) })
    }

    /** What the temporary rules made here are called by, before what they are for. */
    const val PREFIX = "临时："

    private fun rule(overlay: Overlay): JsonElement? = overlay.ops.array.orEmpty().firstNotNullOfOrNull { op ->
        op["value"]?.takeIf { it["name"].string?.startsWith(PREFIX) == true }
    }

    /** What the temporary rule that [overlay] puts in is for. */
    fun target(overlay: Overlay): String? = rule(overlay)?.get("name").string?.removePrefix(PREFIX)

    /** Where that rule sends it. */
    fun outbound(overlay: Overlay): String? = rule(overlay)?.get("to").string

    /** `base`, or `base 2`, `base 3`… when a route rule already has that name. */
    fun uniqueName(base: String, rules: List<JsonElement>): String {
        val names = rules.mapNotNull { it["name"].string }.toSet()
        if (base !in names) return base
        var n = 2
        while ("$base $n" in names) n += 1
        return "$base $n"
    }

    fun isIP(host: String) = ':' in host || Regex("^[\\d.]+$").matches(host)
}
