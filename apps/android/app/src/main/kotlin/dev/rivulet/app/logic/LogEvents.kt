package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.AttentionItem
import dev.rivulet.control.AttentionResolution
import dev.rivulet.control.BatchSocket
import dev.rivulet.control.CachedResource
import dev.rivulet.control.ConclusionEnd
import dev.rivulet.control.ConclusionObjectKind
import dev.rivulet.control.ConfigProblem
import dev.rivulet.control.ControlProblem
import dev.rivulet.control.Event
import dev.rivulet.control.InsightFinding
import dev.rivulet.control.InsightEnd
import dev.rivulet.control.InsightState
import dev.rivulet.control.Lifecycle
import dev.rivulet.control.LogEntry
import dev.rivulet.control.LogLevel
import dev.rivulet.control.Network
import dev.rivulet.control.ObservationPath
import dev.rivulet.control.Overlay
import dev.rivulet.control.PathFact
import dev.rivulet.control.PathObservation
import dev.rivulet.control.ProfileFallbackCause
import dev.rivulet.control.Reason
import dev.rivulet.control.ReasonCode
import dev.rivulet.control.ResourceProblem
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.RouteInterface
import dev.rivulet.control.RoutesChange
import dev.rivulet.control.RoutesChangeKind
import dev.rivulet.control.RoutingProblem
import dev.rivulet.control.StateProblem
import dev.rivulet.control.StateProblemKind
import dev.rivulet.control.StateStore
import dev.rivulet.control.SystemProblem
import dev.rivulet.control.TextTable
import java.text.SimpleDateFormat
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.util.Date
import java.util.Locale
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * A kernel log line as the page shows it: its kind, a sentence in Chinese with the objects it
 * names, and its fields in Chinese. Read from the event the line carries (`LogEntry.event`, the
 * same event `events.subscribe` sends); a line without one stays as the kernel wrote it, of kind
 * [Kind.Other]. The sentence is the text table's phrase for the event (`apps/text.toml`, family
 * `event`), the objects it names made links; the `when` has no `else`, and `LogEventsTest`
 * renders a sample of each kind.
 */
data class LogEvent(val kind: Kind, val parts: List<Part>, val fields: List<Field> = emptyList(), val raw: Boolean = false) {
    enum class Kind(private val localized: () -> String) {
        Config({ tr(S.configuration) }), Node({ tr(S.nodes_and_selection_groups) }), RuleSet({ TextTable.objectKind.getValue("rule_set") }), Tailscale({ "Tailscale" }), Dns({ "DNS" }),
        System({ tr(S.system_and_services) }), Other({ tr(S.other) });

        val title: String get() = localized()
    }

    /** An object a line names, which the page can open. */
    sealed interface Link {
        /** A node or a group: an outbound by name. */
        data class Outbound(val name: String) : Link
        data class Service(val name: String) : Link
        data class RuleSet(val name: String) : Link

        /** A network by its identifier. */
        data class Network(val id: String) : Link

        /** A Tailscale device by name. */
        data class Peer(val name: String) : Link
    }

    sealed interface Part {
        val text: String

        data class Text(override val text: String) : Part
        data class Linked(override val text: String, val link: Link) : Part
    }

    data class Field(val label: String, val value: String)

    val text: String get() = parts.joinToString("") { it.text }
    val links: List<Link> get() = parts.mapNotNull { (it as? Part.Linked)?.link }

    /** The line with each network it names called by [name] now, as the kernel names it
     * (`network.list`): a rename shows on old lines too. */
    fun named(name: (String) -> String?): LogEvent {
        if (parts.none { it is Part.Linked && it.link is Link.Network }) return this
        return copy(parts = parts.map { p -> if (p is Part.Linked && p.link is Link.Network) name(p.link.id)?.let { p.copy(text = it) } ?: p else p })
    }

    companion object {
        /** The line as the page shows it: from its event, else as written. */
        fun of(entry: LogEntry): LogEvent = entry.event?.let(::render) ?: LogEvent(Kind.Other, listOf(Part.Text(entry.message)), raw = true)

        private fun t(text: String): Part = Part.Text(text)
        private fun out(name: String): Part = Part.Linked(name, Link.Outbound(name))
        private fun ruleSet(name: String): Part = Part.Linked(name, Link.RuleSet(name))
        private fun peer(name: String): Part = Part.Linked(name, Link.Peer(name))
        private fun network(id: String, name: String = id): Part = Part.Linked(name, Link.Network(id))
        private fun service(name: String, called: String?): Part = Part.Linked(called ?: SiteNames.title(name), Link.Service(name))

        private fun f(vararg pairs: Pair<String, String?>): List<Field> = pairs.mapNotNull { (l, v) -> v?.takeIf { it.isNotEmpty() }?.let { Field(l, it) } }

        /** The values of a phrase's placeholders: text, or parts that link. */
        private class Values {
            val map = HashMap<String, List<Part>>()

            operator fun set(name: String, value: String?) {
                if (!value.isNullOrEmpty()) map[name] = listOf(t(value))
            }

            fun part(name: String, value: Part?) {
                if (value != null && value.text.isNotEmpty()) map[name] = listOf(value)
            }

            fun parts(name: String, value: List<Part>) {
                if (value.isNotEmpty()) map[name] = value
            }
        }

        /** [phrase] filled from [values] as parts, the way `TextTable.fill` fills text: a ` · `
         * part with a placeholder that has no value is left out. */
        private fun fill(phrase: String, values: Values): List<Part> {
            val out = mutableListOf<Part>()
            for (segment in phrase.split(TextTable_SEPARATOR)) {
                val parts = mutableListOf<Part>()
                var at = 0
                var complete = true
                while (true) {
                    val open = segment.indexOf('{', at)
                    if (open < 0) break
                    val close = segment.indexOf('}', open)
                    if (close < 0) break
                    val value = values.map[segment.substring(open + 1, close)]
                    if (value == null) {
                        complete = false
                        break
                    }
                    if (open > at) parts += t(segment.substring(at, open))
                    parts += value
                    at = TextTable.after(value.last().text, segment, close + 1)
                }
                if (!complete) continue
                if (at < segment.length) parts += t(segment.substring(at))
                if (out.isNotEmpty()) out += t(TextTable_SEPARATOR)
                out += parts
            }
            // Adjacent text as one part.
            return out.fold(mutableListOf()) { acc, p ->
                val last = acc.lastOrNull()
                if (p is Part.Text && last is Part.Text) acc[acc.size - 1] = t(last.text + p.text) else acc += p
                acc
            }
        }

        private const val TextTable_SEPARATOR = " · "

        /** The event family's phrase for [key], filled. */
        private fun ev(key: String, build: Values.() -> Unit = {}): List<Part> =
            fill(TextTable.event[key] ?: key, Values().apply(build))

        private fun line(kind: Kind, key: String, fields: List<Field> = emptyList(), build: Values.() -> Unit = {}) =
            LogEvent(kind, ev(key, build), fields)

        /** Who did it, as the kernel records it: the apps name themselves `Android App`, the command
         * line `rivulet …` or `SIGHUP`; an account over HTTP is recorded as its own name, kept. */
        fun who(actor: String?): String? {
            // The source says it already: the provider's update brought it.
            if (actor.isNullOrEmpty() || actor == "managed provider") return null
            return when {
                actor == "App" || actor.endsWith(" App") -> "App"
                actor.startsWith("rivulet ") || actor == "SIGHUP" -> tr(S.command_line)
                actor == "startup" -> tr(S.start)
                actor == "expiry" -> tr(S.expiry_label)
                actor.startsWith("rollback to ") -> tr(S.rollback)
                else -> actor
            }
        }

        /** Who did it, for a change that may have come from the HTTP panel: a change made by an
         * account logged in over HTTP is the panel's, the account a field of its own. */
        fun who(actor: String?, account: String?): String? = if (account.isNullOrEmpty()) who(actor) else tr(S.panel)

        /** Where a configuration generation came from: its history source, else who applied it. */
        fun origin(c: dev.rivulet.control.ConfigChange): String? = when (c.source?.raw) {
            "startup", "startup_changed" -> tr(S.start)
            "managed_update" -> TextTable.objectKind["subscription"]
            "conversion" -> tr(S.import_action)
            "device" -> tr(S.device_settings)
            "write" -> who(c.actor, c.account) ?: tr(S.write_to_file)
            "profile_switch" -> tr(S.switch_configuration)
            "rollback" -> tr(S.rollback)
            "takeover", "hand_back" -> ConfigText.source(c.source)
            "overlay_added", "overlay_removed", "overlay_expired" -> TextTable.word["state_store.overlays"]
            else -> who(c.actor, c.account)
        }

        /** What became of a temporary change, by what it is for. */
        private fun temporary(key: String, o: Overlay): List<Part> {
            val note = o.note?.takeIf(String::isNotEmpty) ?: return ev("$key/unnamed") { this["id"] = o.id.toString() }
            if (key != "overlay_added") return ev(key) { this["note"] = note }
            val end = o.expiresAtMs?.takeIf { it > o.createdAtMs } ?: return ev("$key/lasting") { this["note"] = note }
            return ev(key) {
                this["note"] = note
                this["duration"] = duration(end - o.createdAtMs)
            }
        }

        private fun by(actor: String?, account: String?): List<Part> = who(actor, account)?.let { listOf(t(" · $it")) }.orEmpty()

        private fun bytes(n: Long): String = Format.bytes(n.toDouble())

        /** `1 小时 2 分`, `3 分`, `40 秒`. */
        fun duration(ms: Long): String = ConclusionText.duration(ms)

        private fun reason(code: ReasonCode?, params: Map<String, JsonElement>?, message: String) = ReasonText.text(code, params, message)

        private fun reason(r: Reason, message: String = r.code.raw) = ReasonText.text(r.code, r.params, message)

        /** [a] then [b], a space between when [a] ends in a Latin letter, a digit or `_`
         * (`foo_bar 读不了`, `运行状态读不了`). */
        fun glue(a: String, b: String): String {
            val last = a.lastOrNull() ?: return b
            return if (last in 'a'..'z' || last in 'A'..'Z' || last in '0'..'9' || last == '_') "$a $b" else a + b
        }

        /** A flow error's category, as the kernel writes it (`timeout`, `io (connection reset)`),
         * in the words of the outbound reason it stands for. */
        fun errorWord(category: String): String {
            val c = category.split(' ').first()
            val code = when (c) {
                "refused" -> "connect_refused"
                "dns" -> "dns_failed"
                else -> c
            }
            return TextTable.reason["outbound.$code"] ?: category
        }

        /** The stage words of the text table. */
        private fun stage(raw: String): String = TextTable.stage[raw] ?: raw

        /** The sentence for [event]; null for the kinds that never come as a log line. */
        fun render(event: Event): LogEvent? = when (val p = event.payload) {
            is Event.Payload.FakeipChanged -> line(Kind.Dns, "fakeip_changed") { this["reason"] = reason(p.value.code, p.value.params, p.value.code.raw) }
            is Event.Payload.FlowOpened -> p.value.let { flow ->
                line(Kind.Node, "flow_opened", f(tr(S.source) to flow.source, tr(S.inbound) to flow.inbound, tr(S.connections) to "#${flow.id}")) {
                    this["destination"] = flow.destination
                    part("outbound", out(flow.route.outbound))
                }
            }
            is Event.Payload.FlowClosed -> p.value.let { end ->
                val fields = f(
                    ReasonText.word("side", "upload") to bytes(end.uploadedBytes), ReasonText.word("side", "download") to bytes(end.downloadedBytes),
                    tr(S.log_error) to end.error?.let { reason(end.code, end.params, it) },
                )
                line(Kind.Node, "flow_closed", fields) {
                    this["id"] = "${end.id}"
                    part("outbound", out(end.route.outbound))
                }
            }
            is Event.Payload.FlowRejected -> p.value.let { r ->
                line(Kind.Node, "flow_rejected", f(tr(S.source) to r.source, tr(S.inbound) to r.inbound, tr(S.reason) to reason(r.code, r.params, r.reason))) {
                    this["destination"] = r.destination
                }
            }
            is Event.Payload.ConfigApplied -> p.value.let { c ->
                LogEvent(
                    Kind.Config, ev("config_applied") + origin(c)?.let { listOf(t(" · $it")) }.orEmpty(),
                    f(tr(S.initiator) to who(c.actor, c.account), tr(S.log_account) to c.account),
                )
            }
            is Event.Payload.ProfileChanged -> line(Kind.Config, "profile_changed") { this["name"] = p.value.name }
            is Event.Payload.ProfileListChanged -> line(Kind.Config, "profile_list_changed")
            is Event.Payload.AgentChanges -> line(Kind.Config, "agent_changes")
            is Event.Payload.LinkChanged -> line(Kind.Config, "link_changed")
            is Event.Payload.LinkViewed -> line(Kind.Config, "link_viewed") {
                this["device"] = p.value.name
                this["viewer"] = p.value.viewer.orEmpty()
            }
            is Event.Payload.FollowChanged -> p.value.let { s ->
                line(Kind.Config, if (s.problem == null) "follow_changed" else "follow_changed/problem") {
                    this["device"] = s.source.deviceName.orEmpty()
                    this["profile"] = s.source.profile
                    s.problem?.let { this["reason"] = reason(it.code, it.params, it.error) }
                }
            }
            is Event.Payload.ComponentError -> p.value.let { e ->
                val word = errorWord(e.category)
                line(Kind.Node, "component_error", f(tr(S.destination) to e.target, tr(S.reason) to (e.code?.let { ReasonText.phrase(it, e.params.orEmpty()) } ?: word))) {
                    part("name", out(e.name))
                    this["error"] = word
                }
            }
            is Event.Payload.ComponentRebuilt -> p.value.let { r ->
                val why = f(tr(S.reason) to reason(r.code, r.params, r.reason))
                val (kind, name) = when {
                    r.kind == "outbound" -> Kind.Node to out(r.name)
                    r.kind == "rule_set" -> Kind.RuleSet to ruleSet(r.name)
                    r.kind.startsWith("dns") -> Kind.Dns to t(r.name)
                    else -> Kind.System to t(r.name)
                }
                line(kind, "component_rebuilt", why) { part("name", name) }
            }
            is Event.Payload.SelectorChanged -> p.value.let { s ->
                LogEvent(
                    Kind.Node,
                    ev("selector_changed") {
                        part("group", out(s.group))
                        part("member", out(s.member))
                    } + s.replaced?.let { listOf(t(tr(S.no_longer_present_suffix, it))) }.orEmpty(),
                )
            }
            is Event.Payload.GroupSwitched -> p.value.let { s ->
                if (s.network == Network.Udp && s.member == null && s.code != null) {
                    return@let LogEvent(Kind.Node, listOf(t(reason(s.code, s.params, s.group))))
                }
                val parts = ev(if (s.previous != null) "group_switched/from" else "group_switched") {
                    part("group", out(s.group))
                    s.previous?.let { part("previous", out(it)) }
                    part("member", s.member?.let(::out) ?: t("—"))
                    this["reason"] = ReasonText.word("group_switch_reason", s.reason.raw)
                }
                LogEvent(Kind.Node, if (s.network == Network.Udp) parts + t(" · UDP") else parts)
            }
            is Event.Payload.LatencyTested -> p.value.let { r ->
                val e = r.error
                if (e != null) {
                    line(Kind.Node, "latency_tested/failed", f(tr(S.reason) to reason(e.code, e.params, e.message), tr(S.url) to r.url)) { part("outbound", out(r.outbound)) }
                } else {
                    line(Kind.Node, "latency_tested", f(tr(S.new_connection) to r.coldMs?.let { "$it ${Format.millis}" }, tr(S.url) to r.url)) {
                        part("outbound", out(r.outbound))
                        this["latency"] = (r.unifiedMs ?: r.coldMs)?.let { "$it ${Format.millis}" } ?: "—"
                    }
                }
            }
            is Event.Payload.RuleSetUpdated -> line(Kind.RuleSet, "rule_set_updated") { part("tag", ruleSet(p.value)) }
            is Event.Payload.RuleSetFailed -> p.value.let { r ->
                val key = when (r.fallback.raw) {
                    "empty" -> "rule_set_failed/empty"
                    "previous" -> "rule_set_failed/previous"
                    else -> "rule_set_failed"
                }
                line(Kind.RuleSet, key, f(tr(S.reason) to reason(r.code, r.params, r.error))) { part("tag", ruleSet(r.name)) }
            }
            is Event.Payload.SubscriptionUpdated -> p.value.let { c ->
                line(Kind.Node, "subscription_updated") {
                    this["name"] = c.name
                    if (c.added > 0) this["added"] = "${c.added}"
                    if (c.removed > 0) this["removed"] = "${c.removed}"
                    if (c.renamed > 0) this["renamed"] = "${c.renamed}"
                }
            }
            is Event.Payload.SubscriptionFailed ->
                line(Kind.Node, "subscription_failed", f(tr(S.reason) to reason(p.value.code, p.value.params, p.value.error))) { this["name"] = p.value.name }
            is Event.Payload.ManagedFailed -> line(Kind.Config, "managed_failed", f(tr(S.reason) to reason(p.value.code, p.value.params, p.value.error)))
            is Event.Payload.ManagedPending -> line(Kind.Config, "managed_pending", f(tr(S.reason) to reason(p.value.code, p.value.params, p.value.reason)))
            is Event.Payload.ModeChanged -> p.value.let { m ->
                LogEvent(
                    Kind.Config,
                    ev("mode_changed") {
                        this["previous"] = ReasonText.word("mode", m.previous)
                        this["mode"] = ReasonText.word("mode", m.mode)
                    } + by(m.actor, m.account),
                    f(tr(S.log_account) to m.account),
                )
            }
            is Event.Payload.CaptureChanged -> p.value.status.let { s ->
                val have = CaptureText.label(s.actual)
                // Standing by, nothing is wanted.
                val want = have?.takeIf { s.standby } ?: CaptureText.label(s.desired)
                line(Kind.System, if (have == null || have == want) "capture_changed" else "capture_changed/differs", f(tr(S.reason) to s.reason?.let { reason(s.code, s.params, it) })) {
                    this["desired"] = want
                    this["actual"] = have
                }
            }
            is Event.Payload.OverlayAdded -> p.value.let { o ->
                LogEvent(Kind.Config, temporary("overlay_added", o) + by(o.actor, o.account), f(tr(S.log_account) to o.account))
            }
            is Event.Payload.OverlayRemoved -> p.value.let { o ->
                LogEvent(Kind.Config, temporary("overlay_removed", o) + by(o.actor, o.account), f(tr(S.log_account) to o.account))
            }
            is Event.Payload.OverlayExpired -> LogEvent(Kind.Config, temporary("overlay_expired", p.value), f())
            is Event.Payload.OverlayInvalidated -> p.value.let { i ->
                LogEvent(Kind.Config, temporary("overlay_invalidated", i.overlay), f(tr(S.reason) to reason(i.code, i.params, i.reason)))
            }
            is Event.Payload.StateProblem -> state(p.value)
            is Event.Payload.ConfigProblem -> config(p.value)
            is Event.Payload.ResourceProblem -> resource(p.value)
            is Event.Payload.RoutingProblem -> routing(p.value)
            is Event.Payload.SystemProblem -> system(p.value)
            is Event.Payload.ControlProblem -> control(p.value)
            is Event.Payload.RoutesChanged -> routes(p.value)
            is Event.Payload.SocketFailed ->
                LogEvent(Kind.System, p.value.code.let { listOf(t(ReasonText.phrase(it, p.value.params.orEmpty()) ?: TextTable.event.getValue("socket_failed"))) })
            is Event.Payload.SystemResumed -> line(Kind.System, "system_resumed", f(tr(S.previous_sleep) to p.value.shortSleeps.takeIf { it > 0 }?.let { tr(S.attempts_count, it) })) {
                this["slept"] = duration(p.value.sleptMs)
            }
            is Event.Payload.NetworkChanged -> p.value.network?.let { n ->
                line(Kind.System, "network_changed") { part("network", network(n.id, NetworkText.name(n))) }
            } ?: line(Kind.System, "network_changed/offline")
            is Event.Payload.ObservationAdded -> observation(p.value, "observation_added")
            is Event.Payload.ObservationCleared -> observation(p.value, "observation_cleared")
            is Event.Payload.MemoryReclaimed -> line(Kind.System, "memory_reclaimed") { this["freed"] = bytes(p.value.freedBytes) }
            is Event.Payload.InsightFindingStarted -> insight(p.value, ended = false)
            is Event.Payload.InsightFindingEnded -> insight(p.value, ended = true)
            is Event.Payload.AttentionRaised -> attention("attention_raised", said(p.value), null)
            is Event.Payload.AttentionUpdated -> attention("attention_updated", said(p.value), null)
            is Event.Payload.AttentionResolved ->
                attention("attention_resolved", said(p.value), TextTable.conclusionEnd[p.value.ended.raw] ?: p.value.ended.raw)
            is Event.Payload.Lifecycle -> lifecycle(p.value)
            is Event.Payload.TailscaleStatus -> p.value.let { s ->
                line(Kind.Tailscale, "tailscale_status", f(tr(S.log_error) to s.error?.let { reason(s.code, s.params, it) })) {
                    this["name"] = s.name
                    this["state"] = ReasonText.word("tailscale_state", s.state.raw)
                    this["peers"] = "${s.peers.size}"
                }
            }
            is Event.Payload.TaildropReceived -> line(Kind.Tailscale, "taildrop_received", f(tr(S.size) to bytes(p.value.size))) {
                part("from", peer(p.value.from))
                this["filename"] = p.value.filename
            }
            is Event.Payload.TaildropSending -> p.value.let { s ->
                val key = when (s.state.raw) {
                    "done", "failed", "canceled" -> "taildrop_sending/${s.state.raw}"
                    else -> "taildrop_sending"
                }
                line(Kind.Tailscale, key, f(tr(S.size) to bytes(s.size), tr(S.reason) to s.error?.let { reason(s.code, s.params, it) })) {
                    part("target", peer(s.target))
                    this["filename"] = s.filename
                }
            }
            is Event.Payload.ConclusionStarted -> conclusion("conclusion_started", ConclusionText.said(p.value), p.value.`object`.kind)
            is Event.Payload.ConclusionUpdated -> conclusion("conclusion_updated", ConclusionText.said(p.value), p.value.`object`.kind)
            is Event.Payload.ConclusionEnded -> conclusion("conclusion_ended", ConclusionText.said(p.value), p.value.`object`.kind, p.value.ended)
            is Event.Payload.Traffic, is Event.Payload.TrafficTotal, is Event.Payload.Log, is Event.Payload.NetworkNamed,
            is Event.Payload.UpdateChanged, is Event.Payload.Unknown -> null
        }

        /** Which log kind a line about an object of [kind] goes under. */
        private fun category(kind: ConclusionObjectKind): Kind = when (kind) {
            ConclusionObjectKind.Node, ConclusionObjectKind.Group, ConclusionObjectKind.Subscription -> Kind.Node
            ConclusionObjectKind.RuleSet -> Kind.RuleSet
            ConclusionObjectKind.Endpoint -> Kind.Tailscale
            ConclusionObjectKind.Device -> Kind.Config
            else -> Kind.System
        }

        /** A conclusion's headline as parts: the objects it names made links. */
        fun headline(said: ConclusionText.Said): List<Part> {
            val args = said.args
            val words = ConclusionText.args(said.kind, args)
            val values = Values()
            for ((name, value) in words) values[name] = value
            args["outbound"]?.let { values.part("outbound", out(it)) }
            args["group"]?.let { values.part("group", out(it)) }
            args["network"]?.let { values.part("network", network(it)) }
            args["service"]?.let { values.part("service", service(it, args["site_name"])) }
            args["rule_set"]?.let { values.part("rule_set", ruleSet(it)) }
            return fill(TextTable.conclusion[said.key] ?: TextTable.conclusion[said.kind] ?: said.kind, values).ifEmpty { listOf(t(said.kind)) }
        }

        /** A conclusion's line, in the text table's words. */
        private fun conclusion(event: String, said: ConclusionText.Said, objectKind: ConclusionObjectKind, ended: ConclusionEnd? = null): LogEvent =
            LogEvent(category(objectKind), ev(event) {
                parts("headline", headline(said))
                this["ended"] = ended?.let(ConclusionText::end)
            })

        /** The scalar fields of an item's data as text, the way the kernel makes a
         * conclusion's args of them. */
        private fun scalars(data: JsonElement?): Map<String, String> {
            val obj = data as? JsonObject ?: return emptyMap()
            return obj.mapNotNull { (name, value) ->
                when (value) {
                    is JsonPrimitive -> value.content.takeIf { value !is kotlinx.serialization.json.JsonNull }?.let { name to it }
                    is JsonArray -> name to value.mapNotNull { (it as? JsonPrimitive)?.content }.joinToString(", ")
                    else -> null
                }
            }.toMap()
        }

        private fun said(item: AttentionItem): ConclusionText.Said =
            said(item.payload.kind, item.text, RivuletJson.encodeToJsonElement(AttentionItem.serializer(), item))

        private fun said(r: AttentionResolution): ConclusionText.Said =
            said(r.payload.kind, r.text, RivuletJson.encodeToJsonElement(AttentionResolution.serializer(), r))

        private fun said(kind: String, text: String, item: JsonElement) =
            ConclusionText.Said(kind, scalars((item as? JsonObject)?.get("data")), null, ConclusionText.key(kind, text))

        /** An item of the attention table: what it says, as its conclusion says it. */
        private fun attention(event: String, said: ConclusionText.Said, ended: String?): LogEvent {
            val category = when (said.kind) {
                "node_down", "group_down", "node_slow", "subscription_expiring", "subscription_expired", "subscription_quota_low",
                "subscription_used_up" -> Kind.Node
                "rule_set_empty" -> Kind.RuleSet
                "tailscale_needs_login", "tailscale_needs_approval" -> Kind.Tailscale
                "managed_failed" -> Kind.Config
                else -> Kind.System
            }
            return LogEvent(category, ev(event) {
                parts("headline", headline(said))
                this["ended"] = ended
            }, f(tr(S.log_details) to ConclusionText.detail(said)))
        }

        /** The conclusion kind of a fact on a path. */
        private fun factKind(fact: PathFact): String = when (fact) {
            PathFact.Ipv6Unreachable -> "ipv6_unreachable"
            is PathFact.SuspectDns -> "suspect_dns"
            PathFact.QuicUnreachable -> "quic_unreachable"
            PathFact.MtuBlackhole -> "mtu_blackhole"
            is PathFact.CaptivePortal -> "captive_portal"
            is PathFact.Unknown -> fact.kind
        }

        private fun observation(o: PathObservation, event: String): LogEvent {
            val path = o.path
            val fact = headline(ConclusionText.Said(factKind(o.fact), emptyMap(), null))
            val subject = if (path is ObservationPath.Node) listOf(out(path.tag), t(" ")) else emptyList()
            val kind = when {
                o.fact is PathFact.SuspectDns -> Kind.Dns
                path is ObservationPath.Node -> Kind.Node
                else -> Kind.System
            }
            return LogEvent(kind, ev(event) { parts("fact", subject + fact) })
        }

        private fun insight(finding: InsightFinding, ended: Boolean): LogEvent {
            var subject = listOf(t(TextTable.objectKind.getValue("network") + " "), network(finding.network))
            var kind = Kind.System
            finding.cause?.let { cause ->
                when (cause.kind.raw) {
                    "outbound" -> cause.outbound?.let { name ->
                        subject = ConclusionText.cause(finding)?.let { fill(it, Values().apply { part("outbound", out(name)) }) } ?: listOf(out(name))
                        kind = Kind.Node
                    }
                    "service" -> cause.service?.let { subject = listOf(service(it, cause.siteName)) }
                    "local_network" -> subject = listOf(t(tr(S.local_network)))
                    "dns" -> subject = subject + t(" DNS")
                }
            }
            val slower = finding.slowerStages.orEmpty().map { stage(it.raw) }
            val failing = finding.failureStages.orEmpty().map { stage(it.raw) }
            val fields = f(Phrase.conclusion("slower") to slower.joinToString(Format.listSeparator), tr(S.failed) to failing.joinToString(Format.listSeparator), tr(S.evidence) to tr(S.evidence_count, finding.evidence.size))
            if (ended) {
                return LogEvent(kind, ev("insight_finding_ended") {
                    parts("subject", subject)
                    this["end"] = findingEnd(finding)
                }, fields)
            }
            val parts = ev("insight_finding_started") {
                parts("subject", subject)
                this["states"] = finding.states.joinToString(Format.listSeparator) { Phrase.state(it.raw) }
            }
            val at = (slower.ifEmpty { failing }).joinToString(Format.listSeparator)
            return LogEvent(kind, if (at.isEmpty()) parts else parts + t(" · $at"), fields)
        }

        /** How an inference ended: `延迟已恢复`, `失败率样本不足，停止判断`. */
        private fun findingEnd(f: InsightFinding): String {
            val metrics = buildList {
                if (InsightState.Slower in f.states) add(tr(S.latency))
                if (InsightState.FailingMore in f.states) add(tr(S.failure_rate))
                if (InsightState.Lossy in f.states) add(Phrase.state(InsightState.Lossy.raw))
            }
            if (f.ended == InsightEnd.Superseded) return TextTable.conclusionEnd.getValue("superseded")
            return metrics.joinToString(tr(S.and)) + Format.wordSpace + when (f.ended) {
                InsightEnd.Recovered -> TextTable.conclusionEnd["recovered"] ?: "recovered"
                InsightEnd.NoSamples -> tr(S.too_few_samples_to_continue_evaluation)
                else -> tr(S.evaluation_ended_for_an_unknown_reason)
            }
        }

        /** A file in the state directory, as a sentence names it. */
        fun store(s: StateStore, name: String?): String {
            if (name != null && (s == StateStore.SubscriptionRetry || s == StateStore.RuleSetRetry)) {
                val what = TextTable.objectKind[if (s == StateStore.SubscriptionRetry) "subscription" else "rule_set"]
                return tr(S.retry_time_for, what, name)
            }
            return TextTable.word["state_store.${s.raw}"] ?: s.raw
        }

        private fun problem(kind: Kind, event: String, what: String, fields: List<Field> = emptyList()) =
            line(kind, event, fields) { this[if (event == "lifecycle") "step" else "what"] = what }

        private fun state(p: StateProblem): LogEvent {
            val what = store(p.store, p.name)
            val words = when (p.problem) {
                StateProblemKind.Unreadable -> p.entry?.let { tr(S.couldn_t_read_skipped, TextTable.word["state_store.overlays"], it) } ?: glue(what, tr(S.unreadable_skipped))
                StateProblemKind.UnsupportedVersion -> p.version?.let { glue(what, tr(S.format_version_skipped, it)) } ?: glue(what, tr(S.unreadable_skipped))
                StateProblemKind.SaveFailed -> glue(what, tr(S.couldn_t_save))
                is StateProblemKind.Unknown -> "$what${Format.colon}${p.problem.raw}"
            }
            return problem(Kind.System, "state_problem", words, f(tr(S.log_error) to p.error))
        }

        private fun config(p: ConfigProblem): LogEvent {
            fun line(text: String, fields: List<Field> = emptyList()) = problem(Kind.Config, "config_problem", text, fields)
            return when (p) {
                is ConfigProblem.FilesNotReloaded -> line(tr(S.couldn_t_reload_local_file_keeping_previous), f(tr(S.log_error) to p.error))
                is ConfigProblem.ExpiryFailed -> line(tr(S.couldn_t_remove_expired_temporary_changes_will), f(tr(S.log_error) to p.error))
                is ConfigProblem.ProfileFallback -> line(
                    when (val c = p.cause) {
                        ProfileFallbackCause.Unreadable -> tr(S.couldn_t_read_saved_selection_using_default)
                        ProfileFallbackCause.InvalidName -> tr(S.invalid_saved_name_using_default_configuration)
                        ProfileFallbackCause.Missing -> tr(S.configuration_is_gone_using_default_configuration, p.profile?.let { " $it " } ?: "")
                        is ProfileFallbackCause.Unknown -> tr(S.using_default_configuration, c.raw)
                    },
                    f(tr(S.log_error) to p.error, tr(S.delete_failed) to p.removeError),
                )
                is ConfigProblem.ConversionSkipped -> line(tr(S.invalid_jsonc_in_configuration_skipped_during_conversion, p.profile))
                is ConfigProblem.DeviceDiffers -> line(tr(S.device_settings_in_differ_from_and_weren, p.profile, p.selected))
                is ConfigProblem.ServiceDeviceKept -> line(tr(S.kept_device_settings_from_the_service_settings, p.profile))
                is ConfigProblem.Unknown -> line(p.kind)
            }
        }

        private fun resource(p: ResourceProblem): LogEvent {
            val ruleSetWord = TextTable.objectKind.getValue("rule_set")
            fun line(kind: Kind, what: List<Part>, fields: List<Field> = emptyList()) =
                LogEvent(kind, ev("resource_problem") { parts("what", what) }, fields)
            return when (p) {
                is ResourceProblem.RulesSkipped -> line(
                    Kind.RuleSet, listOf(t("$ruleSetWord "), ruleSet(p.name), t(tr(S.skipped_suffix, p.skipped.values.sum()))),
                    f(
                        tr(S.detected) to tr(S.record_count, p.recognized),
                        tr(S.skip) to p.skipped.entries.sortedBy { it.key }.joinToString(Format.listSeparator) { "${it.key} ${it.value}" },
                        tr(S.ignore_no_resolve) to p.noResolve.takeIf { it > 0 }?.toString(),
                    ),
                )
                is ResourceProblem.NodesSkipped ->
                    line(Kind.Node, listOf(t(tr(S.nodes_skipped, TextTable.objectKind["subscription"], p.name, p.count, Cleaning.skipReason(p.cause)))), f(tr(S.example) to p.example))
                is ResourceProblem.CacheUnusable -> {
                    val fields = f(tr(S.reason) to reason(p.reason), tr(S.log_error) to p.error)
                    when (val r = p.resource) {
                        CachedResource.RuleSet -> line(Kind.RuleSet, listOf(t("$ruleSetWord "), ruleSet(p.name.orEmpty()), t(tr(S.cache_unusable_downloading_again_in_full))), fields)
                        CachedResource.ServiceCatalog -> line(Kind.System, listOf(t(tr(S.service_directory_cache_unusable_downloading_again))), fields)
                        is CachedResource.Unknown -> line(Kind.System, listOf(t(glue(r.raw, tr(S.cache_unusable_downloading_again)))), fields)
                    }
                }
                is ResourceProblem.CacheRestored ->
                    line(Kind.RuleSet, listOf(t("$ruleSetWord "), ruleSet(p.name), t(tr(S.downloaded_again_in_full))), f(tr(S.reason) to reason(p.reason)))
                is ResourceProblem.ServiceCatalogFailed -> line(Kind.System, listOf(t(tr(S.service_directory_update_failed_will_retry_later))), f(tr(S.reason) to reason(p.reason, p.error)))
                is ResourceProblem.ServiceCatalogUrl -> line(Kind.System, listOf(t(tr(S.invalid_service_directory_url))), f(tr(S.address) to p.url, tr(S.log_error) to p.error))
                is ResourceProblem.Unknown -> line(Kind.System, listOf(t(p.kind)))
            }
        }

        private fun routing(p: RoutingProblem): LogEvent {
            fun line(kind: Kind, what: List<Part>, fields: List<Field> = emptyList()) =
                LogEvent(kind, ev("routing_problem") { parts("what", what) }, fields)
            return when (p) {
                is RoutingProblem.FlowLimit -> line(Kind.System, listOf(t(tr(S.connection_limit_reached_refusing_new_connections, p.limit))))
                is RoutingProblem.ResolveFailed -> line(Kind.Dns, listOf(t(tr(S.failed_to_resolve_while_routing, p.name))), f(tr(S.reason) to reason(p.reason, errorWord(p.category))))
                is RoutingProblem.UdpUnsupported -> line(Kind.Node, listOf(out(p.outbound), t(tr(S.doesn_t_support_udp_dropping_packets_to, p.destination))))
                is RoutingProblem.UdpFailed -> line(Kind.Node, listOf(t(tr(S.udp_unavailable_dropping_packets_to, p.destination))), f(tr(S.reason) to errorWord(p.category)))
                is RoutingProblem.DirectRetry -> line(
                    Kind.System, listOf(t(tr(S.failed_retrying_directly, p.request))), f(tr(S.reason) to ReasonText.text(ReasonCode.of(p.cause), emptyMap(), p.cause)),
                )
                is RoutingProblem.DnsSelfAnswer -> line(Kind.Dns, listOf(t(tr(S.rejected_tunnel_address_returned_by_the_network, p.address))))
                is RoutingProblem.Unknown -> line(Kind.System, listOf(t(p.kind)))
            }
        }

        private fun system(p: SystemProblem): LogEvent {
            fun line(text: String, fields: List<Field> = emptyList()) = problem(Kind.System, "system_problem", text, fields)
            return when (p) {
                is SystemProblem.LeftoverReverted -> line(tr(S.restored_system_settings_left_by_the_last), f(tr(S.changes) to p.change))
                is SystemProblem.LeftoverFailed -> line(tr(S.couldn_t_restore_system_settings_after_the), f(tr(S.changes) to p.change, tr(S.log_error) to p.error))
                SystemProblem.PfReferenceKept -> line(tr(S.a_pf_reference_may_remain_until_reboot))
                is SystemProblem.SystemProxyFailed -> line(tr(S.couldn_t_set_system_proxy), f(tr(S.log_error) to p.error))
                is SystemProblem.SystemProxyRestoreFailed -> line(tr(S.couldn_t_restore_system_proxy), f(tr(S.log_error) to p.error))
                is SystemProblem.BypassRoutesFailed -> line(tr(S.couldn_t_set_routes_to_bypass_tun), f(tr(S.log_error) to p.error))
                is SystemProblem.BlockWhenDownFailed -> line(tr(S.couldn_t_block_network_access_on_crash), f(tr(S.log_error) to p.error))
                is SystemProblem.RedemptionRoutesFailed -> line(tr(S.couldn_t_update_fakeip_fallback_routes), f(tr(S.log_error) to p.error))
                is SystemProblem.BatchIoDisabled -> {
                    val socket = when (val s = p.socket) {
                        BatchSocket.Tun -> p.`interface`?.takeIf { it.isNotEmpty() } ?: "TUN"
                        BatchSocket.Quic -> "QUIC"
                        is BatchSocket.Unknown -> s.raw
                    }
                    line(tr(S.switched_to_individual_packets, socket), f(tr(S.call) to p.operation, tr(S.log_error) to p.error))
                }
                is SystemProblem.RoutingLoop ->
                    line(tr(S.dropped_own_connection_looping_back_to_tun, p.inbound), f(tr(S.protocol) to p.network.uppercase(), tr(S.source) to p.source, tr(S.destination) to p.destination))
                is SystemProblem.Unknown -> line(p.kind)
            }
        }

        private fun control(p: ControlProblem): LogEvent {
            fun line(text: String, fields: List<Field> = emptyList()) = problem(Kind.System, "control_problem", text, fields)
            return when (p) {
                is ControlProblem.HttpFailed -> line(if (p.kept) tr(S.couldn_t_change_control_http_port_keeping) else tr(S.couldn_t_start_control_http_listener), f(tr(S.log_error) to p.error))
                is ControlProblem.UnixUserUnknown -> line(tr(S.local_user_doesn_t_exist_and_can, p.user), f(tr(S.log_error) to p.error))
                is ControlProblem.CertificateKept -> line(tr(S.couldn_t_read_certificate_for_http_port, p.listen), f(tr(S.log_error) to p.error))
                is ControlProblem.Plaintext -> line(tr(S.http_port_is_exposed_without_tls, p.listen))
                is ControlProblem.Unknown -> line(p.kind)
            }
        }

        /** Addresses for a field: `a、b、全局 IPv6`, or `无`. */
        private fun addresses(list: List<String>?, globalIpv6: Boolean): String =
            (list.orEmpty() + if (globalIpv6) listOf(tr(S.global_ipv)) else emptyList()).joinToString(Format.listSeparator).ifEmpty { tr(S.none_label) }

        private fun routes(r: RoutesChange): LogEvent {
            val closed = tr(S.close_connection) to r.closed.takeIf { it > 0 }?.let { tr(S.record_count, it) }
            val previous: RouteInterface? = r.previous
            val current: RouteInterface? = r.current
            fun line(what: String, fields: List<Field> = emptyList()) = problem(Kind.System, "routes_changed", what, fields)
            return when (r.change) {
                RoutesChangeKind.Interface -> {
                    val text = when {
                        current == null -> previous?.let { tr(S.default_interface_disconnected, it.name) } ?: tr(S.default_interface_lost)
                        previous == null -> tr(S.default_interface_changed_to, current.name)
                        previous.name == current.name -> TextTable.fill(TextTable.event.getValue("routes_changed/gateway"), mapOf("interface" to current.name))
                        else -> tr(S.default_interface_changed_from_to, previous.name, current.name)
                    }
                    line(text, f(tr(S.gateway) to current?.gateway, closed))
                }
                RoutesChangeKind.Address -> line(
                    current?.let { tr(S.address_of_changed, it.name) } ?: tr(S.default_interface_address_changed),
                    f(tr(S.previous) to addresses(r.previousAddresses, r.previousGlobalIpv6), tr(S.now) to addresses(r.addresses, r.globalIpv6), closed),
                )
                RoutesChangeKind.Reported -> line(tr(S.system_reported_a_network_change))
                is RoutesChangeKind.Unknown -> line(r.change.raw)
            }
        }

        private fun lifecycle(step: Lifecycle): LogEvent {
            fun system(text: String, fields: List<Field> = emptyList()) = problem(Kind.System, "lifecycle", text, fields)
            fun config(text: String, fields: List<Field> = emptyList()) = problem(Kind.Config, "lifecycle", text, fields)
            return when (step) {
                is Lifecycle.Started -> system(tr(S.rivulet_started, step.build), f(tr(S.configuration_file) to step.config, tr(S.control_interface) to step.controlSocket))
                is Lifecycle.Stopping -> system(tr(S.received_stopping, step.signal))
                Lifecycle.Stopped -> system(tr(S.stopped))
                is Lifecycle.Draining -> system(tr(S.waiting_for_connections_to_close, step.open), f(tr(S.maximum_wait) to tr(S.duration_seconds, step.timeoutS)))
                is Lifecycle.ClosingFlows -> {
                    val why = when (step.cause.raw) {
                        "timeout" -> tr(S.wait_timed_out)
                        "handover_timeout" -> tr(S.handover_timed_out)
                        else -> step.signal?.let { tr(S.received_signal, it) } ?: tr(S.signal_received)
                    }
                    system(tr(S.closing_remaining_connections, why, step.open))
                }
                Lifecycle.TookOver -> system(tr(S.handover_complete_accepting_connections))
                Lifecycle.HandedOver -> system(tr(S.handover_complete_all_connections_closed))
                Lifecycle.ReloadIgnored -> system(tr(S.handed_over_to_new_process_ignoring_reload))
                is Lifecycle.Reloading -> config(tr(S.reload_configuration), f(tr(S.configuration_file) to step.config))
                is Lifecycle.Reloaded -> config(tr(S.reload_configuration))
                is Lifecycle.ReloadFailed -> {
                    val why = when (step.cause.raw) {
                        "read" -> TextTable.reason.getValue("resource.read")
                        "invalid" -> tr(S.invalid_configuration)
                        else -> tr(S.couldn_t_apply)
                    }
                    val keep = if (step.keeping == null) "" else tr(S.keeping_previous_configuration)
                    config(tr(S.configuration_reload_failed, why, keep), f(tr(S.configuration_file) to step.config, tr(S.log_error) to step.error))
                }
                is Lifecycle.UpgradeStarting -> system(tr(S.starting_upgrade), f(tr(S.new_executable) to step.binary))
                is Lifecycle.UpgradeSpawned -> system(tr(S.new_process_started), f(tr(S.process) to "${step.pid}"))
                is Lifecycle.UpgradeTookOver -> system(
                    tr(S.upgrade_complete, step.build),
                    f(tr(S.elapsed) to "${step.elapsedMs} ${Format.millis}", tr(S.pending_connections) to "${step.draining}", tr(S.including_tun) to "${step.tun}", tr(S.maximum_wait) to tr(S.duration_seconds, step.drainTimeoutS)),
                )
                is Lifecycle.UpgradeFailed -> system(tr(S.upgrade_failed_this_process_will_keep_running), f(tr(S.log_error) to step.error))
                is Lifecycle.ControlStopped -> system(if (step.error == null) tr(S.control_interface_stopped) else tr(S.stopping_due_to_control_interface_error), f(tr(S.log_error) to step.error))
                is Lifecycle.LogLevelChanged -> system(tr(S.log_level_changed_from_to, LogBuffer.label(step.from), LogBuffer.label(step.to)))
                is Lifecycle.NoSleepNotification -> system(tr(S.sleep_notifications_unavailable_using_the_clock), f(tr(S.reason) to step.reason))
                is Lifecycle.NetworkWatchLimited -> system(tr(S.network_changes_can_t_be_detected_without), f(tr(S.reason) to step.error))
                is Lifecycle.HandoverTunMissing -> system(tr(S.inherited_tun_inbound_is_no_longer_configured, step.inbound))
                is Lifecycle.HandoverUnconfirmed -> system(tr(S.couldn_t_notify_old_process_of_completed), f(tr(S.log_error) to step.error))
                Lifecycle.UpgradeResumed -> system(tr(S.upgrade_incomplete_this_process_will_keep_running))
                is Lifecycle.UpdateRestarting -> system(tr(S.new_core_can_t_take_over_in), f(tr(S.reason) to step.error))
                is Lifecycle.Unknown -> system(step.kind)
            }
        }
    }
}

/** One row of the logs page: an event and the entries that said it, a run of the same level,
 * kind and sentence in a row folded into one, shown at the latest. */
data class LogLine(val entries: List<LogEntry>, val event: LogEvent) {
    /** The first entry's: stays while the run grows. */
    val id: Long get() = entries.first().seq
    val last: LogEntry get() = entries.last()
    val count: Int get() = entries.size
    val level: LogLevel get() = last.level

    companion object {
        fun fold(items: List<Pair<LogEntry, LogEvent>>): List<LogLine> {
            val out = ArrayList<LogLine>()
            for ((entry, event) in items) {
                val l = out.lastOrNull()
                if (l != null && l.level == entry.level && l.event.kind == event.kind && l.event.text == event.text) {
                    out[out.size - 1] = LogLine(l.entries + entry, event)
                } else {
                    out += LogLine(listOf(entry), event)
                }
            }
            return out
        }

        /** The kernel's lines, as a reader pastes them: `2026-12-11 15:30:02 WARN …`. */
        fun rawText(entries: List<LogEntry>): String = entries.joinToString("\n", transform = ::raw)

        fun raw(e: LogEntry): String =
            "${SimpleDateFormat("yyyy-MM-dd HH:mm:ss", Locale.ROOT).format(Date(e.timeMs))} ${e.level.raw.uppercase()} ${e.message}"
    }
}

/** The logs page's rows: lines, with a date before the first line of each day other than
 * today's first. */
sealed interface LogRow {
    val key: String

    data class Day(val date: LocalDate) : LogRow {
        override val key: String get() = "d$date"
    }

    data class Line(val line: LogLine) : LogRow {
        override val key: String get() = "l${line.id}"
    }

    companion object {
        fun rows(lines: List<LogLine>, nowMs: Long = System.currentTimeMillis(), zone: ZoneId = ZoneId.systemDefault()): List<LogRow> {
            val out = ArrayList<LogRow>()
            var current: LocalDate? = null
            val today = Instant.ofEpochMilli(nowMs).atZone(zone).toLocalDate()
            for (l in lines) {
                val day = Instant.ofEpochMilli(l.last.timeMs).atZone(zone).toLocalDate()
                if (day != current) {
                    // Today needs no heading unless an earlier day came before it.
                    if (current != null || day != today) out += Day(day)
                    current = day
                }
                out += Line(l)
            }
            return out
        }

        /** `12月10日 星期三`, `今天`. */
        fun title(day: LocalDate, nowMs: Long = System.currentTimeMillis(), zone: ZoneId = ZoneId.systemDefault()): String {
            val today = Instant.ofEpochMilli(nowMs).atZone(zone).toLocalDate()
            if (day == today) return tr(S.today)
            val locale = dev.rivulet.app.Language.locale
            val sameYear = day.year == today.year
            val pattern = when (locale.language) {
                "zh" -> if (sameYear) "M月d日 EEEE" else "yyyy年M月d日 EEEE"
                "ru" -> if (sameYear) "EEEE, d MMMM" else "EEEE, d MMMM yyyy"
                else -> if (sameYear) "EEEE, MMM d" else "EEEE, MMM d, yyyy"
            }
            return day.format(java.time.format.DateTimeFormatter.ofPattern(pattern, locale))
        }
    }
}
