package dev.rivulet.app.sample

import dev.rivulet.app.logic.HostPort
import dev.rivulet.app.logic.JsonText
import dev.rivulet.app.logic.Profile
import dev.rivulet.app.logic.RuleText
import dev.rivulet.control.ConfigChange
import dev.rivulet.control.ConfigView
import dev.rivulet.control.Empty
import dev.rivulet.control.ErrorCode
import dev.rivulet.control.Explain
import dev.rivulet.control.FindingLevel
import dev.rivulet.control.Flow
import dev.rivulet.control.FlowList
import dev.rivulet.control.FlowScope
import dev.rivulet.control.HistorySource
import dev.rivulet.control.HitCount
import dev.rivulet.control.Methods
import dev.rivulet.control.NewOverlay
import dev.rivulet.control.Notice
import dev.rivulet.control.Overlay
import dev.rivulet.control.OverlayAdded
import dev.rivulet.control.PlanRequest
import dev.rivulet.control.Preview
import dev.rivulet.control.RejectMethod
import dev.rivulet.control.ReasonCode
import dev.rivulet.control.RemoveOverlay
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.Rollback
import dev.rivulet.control.RouteChange
import dev.rivulet.control.RouteHits
import dev.rivulet.control.RouteOutcome
import dev.rivulet.control.RoutePreview
import dev.rivulet.control.RpcException
import dev.rivulet.control.RuleBlock
import dev.rivulet.control.RuleComment
import dev.rivulet.control.RuleFinding
import dev.rivulet.control.RuleHit
import dev.rivulet.control.RuleSetErrorKind
import dev.rivulet.control.RuleSetItems
import dev.rivulet.control.RuleSetResult
import dev.rivulet.control.RuleSetStatus
import dev.rivulet.control.RuleSetType
import dev.rivulet.control.RuleSetUpdate
import dev.rivulet.control.Version
import dev.rivulet.control.WritePatch
import dev.rivulet.control.array
import dev.rivulet.control.get
import dev.rivulet.control.json
import dev.rivulet.control.long
import dev.rivulet.control.string
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * Rules as people have them, and what a kernel does with changes to them (the macOS sample's
 * `SampleRules`): once shown, patches of the file take effect, comments and counts go with their
 * rules, and a version can be gone back to.
 */
internal class SampleRules(private val responses: MutableMap<String, Any>, private val push: (Notice.Payload) -> Unit) {
    /** What the author wrote around a rule. */
    private data class Note(
        /** Begins a block, with this above it. */
        val above: String? = null, val below: String? = null, val beside: String? = null, val parted: Boolean = false,
    )

    private class Line(val name: String?, val note: Note, val hits: Long, val ago: Long?, vararg fields: Pair<String, Any?>) {
        val rule = JsonObject((name?.let { mapOf("name" to JsonPrimitive(it)) }.orEmpty()) + json(*fields))
    }

    enum class Case { Usual, Bare, Notes, Explained, Temporary, Mixed }

    /** Notes and counts by what the rules are, as the kernel keeps them over changes. */
    private var notes = mapOf<String, Note>()
    private val counts = mutableMapOf<String, HitCount>()
    private val versions = mutableMapOf<Long, Pair<ConfigView, Map<String, Note>>>()
    private var on = false

    private var view: ConfigView
        get() = responses[Methods.configGet.name] as ConfigView
        set(value) {
            responses[Methods.configGet.name] = value
        }

    /** Puts these rules in effect, or as many as [count]. */
    fun show(case: Case, count: Int?) {
        on = true
        val lines = if (count != null) many(count) else lines(case)
        val now = System.currentTimeMillis()
        val sets = sets(now)
        val temporary = Line("下载走直连", Note(), 12, 5, "domain_suffix" to listOf("cdn.example.org"), "to" to "direct")
        fun with(config: JsonElement) = JsonObject(
            (config as JsonObject) + ("rule_sets" to JsonArray(sets.map { s ->
                if (s.type == RuleSetType.Local) json("name" to s.name, "type" to "local", "format" to s.format, "path" to s.source)
                else json("name" to s.name, "type" to "remote", "format" to s.format, "url" to s.source, "update_interval" to "24h")
            })) + ("rules" to JsonArray(lines.map { it.rule })),
        )
        responses[Methods.ruleSetList.name] = sets
        for (line in lines + temporary) {
            val key = content(line.rule)
            notes = notes + (key to line.note)
            counts[key] = HitCount(hits = line.hits, lastHitMs = line.ago?.let { now - it * 60_000 - 9_000 }, sinceMs = now - 200 * DAY * 60_000)
        }
        val overlay = Overlay(
            actor = "Android App", createdAtMs = now - 8 * 60_000, expiresAtMs = now + 52 * 60_000 + 30_000, id = 3, note = "下载走直连",
            ops = JsonArray(listOf(json("op" to "insert_rule", "section" to "rules", "before" to 5, "value" to temporary.rule))),
        )
        put(view.copy(file = view.file.copy(config = with(view.file.config))), if (case == Case.Temporary || case == Case.Mixed || count != null) listOf(overlay) else emptyList())
    }

    class Answer(val value: Any?)

    /** What it says to a request about the rules; null for what the sample kernel answers itself. */
    fun answer(method: String, params: Any?): Answer? {
        if (!on) return null
        return when (params) {
            is WritePatch -> params.patch?.let { patch ->
                if (params.baseGeneration != null && params.baseGeneration != view.generation) throw conflict()
                val ops = RivuletJson.parseToJsonElement(patch).array.orEmpty()
                val rules = Profile.rules(view.file.config)
                note(ops, rules)
                sets(ops)
                write(view.copy(file = view.file.copy(config = apply(ops, view.file.config))), overlays().filter { it.id !in params.replacesOverlays.orEmpty() })
            }
            is Rollback -> {
                if (params.baseGeneration != null && params.baseGeneration != view.generation) throw conflict()
                val (then, wrote) = versions[params.generation] ?: throw RpcException(ErrorCode.NOT_FOUND, "no generation ${params.generation}")
                notes = wrote
                write(then.copy(generation = view.generation), overlays())
            }
            is NewOverlay -> {
                val now = System.currentTimeMillis()
                val added = Overlay(
                    actor = params.actor, createdAtMs = now, expiresAtMs = params.expiresInMs?.let { now + it }, id = (overlays().maxOfOrNull { it.id } ?: 0) + 1,
                    note = params.note, ops = RivuletJson.parseToJsonElement(params.patch ?: "[]"),
                )
                put(view.copy(generation = view.generation + 1), overlays() + added)
                push(Notice.Payload.OverlayAdded(added))
                Answer(OverlayAdded(generation = view.generation, id = added.id))
            }
            is RemoveOverlay -> {
                val gone = overlays().firstOrNull { it.id == params.id } ?: throw RpcException(ErrorCode.NOT_FOUND, "no such overlay")
                put(view.copy(generation = view.generation + 1), overlays() - gone)
                push(Notice.Payload.OverlayRemoved(gone))
                Answer(Empty())
            }
            is PlanRequest -> when (method) {
                Methods.routePreview.name -> Answer(preview((params.variant as? PlanRequest.Variant.Patch)?.value ?: "[]"))
                else -> {
                    refuse((params.variant as? PlanRequest.Variant.Patch)?.value)
                    Answer((responses[Methods.configPlan.name] as Preview).copy(baseGeneration = view.generation, findings = findings(), invalidated = emptyList()))
                }
            }
            is Explain -> (params.variant as? Explain.Variant.Destination)?.let { Answer(explain(it.value)) }
            is RuleSetUpdate -> {
                val now = System.currentTimeMillis()
                @Suppress("UNCHECKED_CAST")
                val list = (responses[Methods.ruleSetList.name] as List<RuleSetStatus>).map { s ->
                    if (s.type == RuleSetType.Local || params.names?.contains(s.name) == false) s else if (s.result == RuleSetResult.Failed) s.copy(checkedAtMs = now)
                    else s.copy(checkedAtMs = now, updatedAtMs = now)
                }
                responses[Methods.ruleSetList.name] = list
                Answer(list)
            }
            else -> if (method == Methods.routeHits.name) Answer(hits()) else null
        }
    }

    /** Connections with the rules they took, as the kernel words it. */
    fun placed(list: FlowList, scope: FlowScope?): FlowList {
        if (!on) return list
        val rules = Profile.rules(view.config)
        return list.copy(flows = list.flows.map { f ->
            val at = match(f, rules)
            val reason = at?.let { "rule ${it + 1}" + rules[it]["name"].string?.let { n -> " ($n)" }.orEmpty() } ?: "final"
            f.copy(route = f.route.copy(reason = reason), generation = view.generation, rejection = f.rejection?.copy(reason = reason, code = ReasonCode.RouteRuleRejected))
        }.filter { scope != FlowScope.Rejected || it.rejection != null })
    }

    private fun conflict() = RpcException(ErrorCode.GENERATION_CONFLICT, "the configuration changed")

    private fun overlays() = view.overlays

    private fun write(next: ConfigView, overlays: List<Overlay>): Answer {
        put(next.copy(generation = next.generation.coerceAtLeast(view.generation) + 1), overlays)
        push(Notice.Payload.ConfigApplied(ConfigChange(generation = view.generation, source = HistorySource.Write)))
        return Answer(Version(generation = view.generation))
    }

    private fun put(next: ConfigView, overlays: List<Overlay>) {
        val config = overlays.fold(next.file.config) { c, o -> apply(o.ops.array.orEmpty(), c) }
        responses[Methods.overlayList.name] = overlays
        view = laid(next.copy(config = config, overlays = overlays, file = next.file.copy(fromFile = true, text = JsonText.canonical(next.file.config))))
        versions[view.generation] = view to notes
    }

    /** Rule sets that come and go with the file. */
    @Suppress("UNCHECKED_CAST")
    private fun sets(ops: List<JsonElement>) {
        for (op in ops) if (op["section"].string == "rule_sets") {
            val name = op["name"].string
            val list = responses[Methods.ruleSetList.name] as List<RuleSetStatus>
            val value = op["value"]
            val old = list.firstOrNull { it.name == name }
            responses[Methods.ruleSetList.name] = if (value == null) list - listOfNotNull(old).toSet() else {
                val local = value["type"].string == "local"
                val new = (old ?: RuleSetStatus(entries = 0, format = "binary", name = name.orEmpty(), source = "", type = RuleSetType.Remote)).copy(
                    name = value["name"].string ?: name.orEmpty(), format = value["format"].string ?: "binary",
                    source = (if (local) value["path"] else value["url"]).string.orEmpty(), type = if (local) RuleSetType.Local else RuleSetType.Remote,
                )
                if (old == null) list + new else list.map { if (it == old) new else it }
            }
        }
    }

    private fun apply(ops: List<JsonElement>, config: JsonElement): JsonElement {
        val out = (config as JsonObject).toMutableMap()
        for (op in ops) {
            val section = op["section"].string ?: continue
            val list = out[section].array.orEmpty().toMutableList()
            val value = op["value"]
            fun at(key: String) = find(op[key], list)
            when (op["op"].string) {
                "insert_rule" -> when {
                    op["before"] != null -> list.add(at("before") ?: throw missing(), value!!)
                    op["after"] != null -> list.add((at("after") ?: throw missing()) + 1, value!!)
                    else -> list.add(value!!)
                }
                "replace_rule" -> list[at("rule") ?: throw missing()] = value!!
                "remove_rule" -> list.removeAt(at("rule") ?: throw missing())
                "upsert" -> list.indexOfFirst { Profile.name(it) == op["name"].string }.let { if (it < 0) list.add(value!!) else list[it] = value!! }
                "remove" -> list.removeAll { Profile.name(it) == op["name"].string }
            }
            out[section] = JsonArray(list)
        }
        return JsonObject(out)
    }

    private fun missing() = RpcException(ErrorCode.INVALID_CONFIG, "no such rule")

    private fun find(ref: JsonElement?, rules: List<JsonElement>): Int? =
        (ref.string?.let { name -> rules.indexOfFirst { it["name"].string == name } } ?: ref.long?.toInt())?.takeIf(rules.indices::contains)

    /** A comment that reads as a rule turned off is refused. */
    private fun refuse(patch: String?) {
        if (patch?.contains("\"to\\\":") != true) return
        val found = json("diagnostics" to listOf(json("code" to ReasonCode.RulesCommentedOut.raw, "message" to "m", "column" to 1, "line" to 1, "path" to "/0/above")))
        throw RpcException(dev.rivulet.control.RpcError(code = ErrorCode.INVALID_CONFIG, message = "invalid", reasonCode = ReasonCode.RpcInvalidConfig, data = found))
    }

    /** What the operations of a patch on the file do to the comments, as the kernel keeps them. */
    private fun note(ops: List<JsonElement>, from: List<JsonElement>) {
        refuse(JsonText.canonical(JsonArray(ops)))
        val rules = from.toMutableList()
        val now = rules.map { notes[content(it)] ?: Note() }.toMutableList()
        val carried = mutableMapOf<String, Note>()
        /** Whether the rule at [i] begins a block. */
        fun begins(i: Int) = i <= 0 || i >= now.size || now[i].parted || now[i].above != null || now[i - 1].below != null
        for (op in ops) {
            if (op["section"].string != "rules") continue
            val value = op["value"]
            val comment = op["comment"].string
            when (op["op"].string) {
                "replace_rule" -> {
                    val i = find(op["rule"], rules) ?: throw missing()
                    val (old, new) = content(rules[i]) to content(value!!)
                    if (old != new) counts[old]?.let { counts[new] = it }
                    if (comment != null) {
                        val text = comment.ifEmpty { null }
                        // Where it is written already, or on the rule's own line.
                        val alone = begins(i) && begins(i + 1) && now[i].beside == null
                        now[i] = if (alone && now[i].above != null) now[i].copy(above = text) else if (alone && now[i].below != null) now[i].copy(below = text) else now[i].copy(beside = text)
                    }
                    rules[i] = value
                }
                "remove_rule" -> {
                    val i = find(op["rule"], rules) ?: throw missing()
                    var gone = now[i]
                    if (!begins(i + 1) && begins(i)) {
                        now[i + 1] = now[i + 1].copy(above = gone.above, parted = gone.parted)
                        gone = gone.copy(above = null)
                    } else if (!begins(i) && begins(i + 1)) {
                        now[i - 1] = now[i - 1].copy(below = gone.below)
                        gone = gone.copy(below = null)
                    } else if (begins(i) && i + 1 < now.size && gone.parted) now[i + 1] = now[i + 1].copy(parted = true)
                    now.removeAt(i)
                    carried[content(rules.removeAt(i))] = gone.copy(parted = false)
                }
                "insert_rule" -> {
                    var new = carried[content(value!!)] ?: Note()
                    if (comment != null) new = new.copy(beside = comment.ifEmpty { null })
                    val after = op["after"]?.let { find(it, rules) ?: throw missing() }
                    val before = op["before"]?.let { find(it, rules) ?: throw missing() }
                    val at = after?.plus(1) ?: before ?: rules.size
                    if (after != null && now[after].below != null) {
                        new = new.copy(below = now[after].below)
                        now[after] = now[after].copy(below = null)
                    } else if (before != null && begins(before) && (!begins(before + 1) || now[before].above == null)) {
                        new = new.copy(above = now[before].above ?: new.above, parted = now[before].parted)
                        now[before] = now[before].copy(above = null, parted = false)
                    }
                    now.add(at, new)
                    rules.add(at, value)
                }
                "set_rule_block" -> {
                    val first = op["first"].long!!.toInt()
                    val last = op["last"].long?.toInt() ?: (first until now.size).first { begins(it + 1) }
                    op["above"].string?.let { above ->
                        if (!begins(first)) now[first] = now[first].copy(parted = true)
                        if (!begins(last + 1)) now[last + 1] = now[last + 1].copy(parted = true)
                        now[first] = now[first].copy(above = above.ifEmpty { null })
                    }
                    op["below"].string?.let { now[last] = now[last].copy(below = it.ifEmpty { null }) }
                }
            }
        }
        notes = notes + rules.map(::content).zip(now)
    }

    /** What makes a rule the same one for its count and its comment. */
    private fun content(rule: JsonElement) = JsonText.canonical(JsonObject(rule as JsonObject - "name" - "disabled"))

    /** The blocks and comments of the rules in effect, as the kernel says them. */
    private fun laid(view: ConfigView): ConfigView {
        val now = Profile.rules(view.config).map { notes[content(it)] ?: Note() }
        val firsts = now.indices.filter { it == 0 || now[it].parted || now[it].above != null || now[it - 1].below != null }
        val blocks = firsts.mapIndexed { n, first ->
            val last = (firsts.getOrNull(n + 1) ?: now.size) - 1
            RuleBlock(above = now[first].above, below = now[last].below, first = first.toLong(), spaced = true.takeIf { now[first].parted || first > 0 && now[first - 1].below != null })
        }
        val comments = now.mapIndexedNotNull { i, note ->
            val alone = i in firsts && (i + 1 == now.size || i + 1 in firsts)
            val all = if (alone) listOfNotNull(note.above, note.beside, note.below) else listOfNotNull(note.beside)
            if (all.isEmpty()) null else RuleComment(beside = note.beside, index = i.toLong(), text = all.joinToString("\n"))
        }
        return view.copy(ruleBlocks = blocks.takeIf { it.size > 1 || it.any { b -> b.above != null || b.below != null } }, ruleComments = comments.ifEmpty { null })
    }

    fun matched(rule: JsonElement) {
        val was = counts.getValue(content(rule))
        counts[content(rule)] = was.copy(hits = was.hits + 1, lastHitMs = System.currentTimeMillis())
    }

    private fun hits(): RouteHits {
        val now = System.currentTimeMillis()
        return RouteHits(
            final = HitCount(hits = 4_812, lastHitMs = now - 3_000, sinceMs = now - 200 * DAY * 60_000),
            rules = Profile.rules(view.config).mapIndexed { i, rule ->
                val c = counts.getOrPut(content(rule)) { HitCount(hits = 0, sinceMs = now) }
                RuleHit(hits = c.hits, index = i.toLong(), lastHitMs = c.lastHitMs, name = rule["name"].string, sinceMs = c.sinceMs)
            },
        )
    }

    private fun findings(): List<RuleFinding> {
        val rules = Profile.rules(view.config)
        return rules.mapIndexedNotNull { i, rule ->
            val host = rule["domain"].array?.firstOrNull().string ?: return@mapIndexedNotNull null
            val by = match(host, null, "tcp", rules)?.takeIf { it < i && rule["disabled"] == null } ?: return@mapIndexedNotNull null
            RuleFinding(level = FindingLevel.Warning, message = "rule $i can never match", name = rule["name"].string, policy = "route", rule = i.toLong(), shadowedBy = by.toLong(), shadowedByName = rules[by]["name"].string)
        }
    }

    private fun preview(patch: String): RoutePreview {
        val ops = RivuletJson.parseToJsonElement(patch).array.orEmpty()
        refuse(patch)
        val before = Profile.rules(view.config)
        // Of the file or of what is in effect: whichever has what it names.
        val after = Profile.rules(runCatching { apply(ops, view.config) }.getOrNull() ?: apply(ops, view.file.config))
        fun outcome(at: Int?, rules: List<JsonElement>): RouteOutcome {
            val rule = at?.let(rules::get) ?: return RouteOutcome(outbound = "proxy")
            return if (RuleText.isReject(rule)) RouteOutcome(reject = RejectMethod.Default, rule = at.toLong()) else RouteOutcome(outbound = rule["to"].string, rule = at.toLong())
        }
        val flows = (responses[Methods.flowsList.name] as FlowList).flows
        val changed = flows.mapNotNull { f ->
            val (a, b) = outcome(match(f, before), before) to outcome(match(f, after), after)
            if (a.outbound == b.outbound && a.reject == b.reject) null
            else RouteChange(after = b, before = a, destination = f.destination, domain = f.domain, flow = f.id, network = f.network, process = f.app, scope = FlowScope.Active)
        }
        return RoutePreview(baseGeneration = view.generation, changed = changed, flows = flows.size.toLong())
    }

    private fun explain(destination: String): JsonElement {
        val (host, port) = HostPort.split(destination)
        val rules = Profile.rules(view.config)
        val at = match(host, port, "tcp", rules)
        val rule = at?.let(rules::get)
        val rejected = rule != null && RuleText.isReject(rule)
        val to = rule?.get("to").string ?: "proxy"
        val leaf = (responses[Methods.stateGet.name] as dev.rivulet.control.RuntimeState).selectors[to]
        val missed = (0 until (at ?: rules.size)).map { json("event" to "rule", "rule" to it, "result" to "missed") }
        val matched = at?.let { json("event" to "rule", "rule" to it, "result" to "matched", "name" to rule!!["name"].string) }
        return json(
            "destination" to destination, "mode" to "rule", "network" to "tcp",
            "route" to if (rejected) null else json("outbound" to (leaf ?: to), "chain" to listOfNotNull(to.takeIf { leaf != null }, leaf ?: to)),
            "trace" to json("decision" to json("rule" to at, "action" to if (rejected) json("reject" to "default") else json("route" to to)), "events" to missed + listOfNotNull(matched)),
        )
    }

    private fun match(f: Flow, rules: List<JsonElement>): Int? = HostPort.split(f.destination).let { (host, port) -> match(f.domain ?: host, port, f.network.raw, rules, f.app) }

    private fun match(host: String, port: String?, network: String, rules: List<JsonElement>, app: String? = null): Int? {
        fun holds(rule: JsonElement?): Boolean {
            val fields = (rule as? JsonObject)?.filterKeys { it !in RuleText.ruleFields }?.takeIf { it.isNotEmpty() && rule["disabled"] == null } ?: return false
            return fields.all { (key, value) ->
                val wanted = RuleText.values(value)
                when (key) {
                    "domain" -> host in wanted
                    "domain_suffix" -> wanted.any { host == it || host.endsWith(".$it") }
                    "domain_keyword" -> wanted.any { it in host }
                    "mode" -> "rule" in wanted
                    "network" -> network in wanted
                    "port" -> port in wanted
                    "package_name" -> app in wanted
                    "ip_cidr" -> wanted.any { it == host || it.startsWith("$host/") }
                    "not" -> !holds(value)
                    else -> false
                }
            }
        }
        return rules.indices.firstOrNull { holds(rules[it]) }
    }

    private companion object {
        const val DAY = 1_440L
        val DIRECT = "to" to "direct"
        val REJECT = "action" to "reject"

        val usual = listOf(
            Line(null, Note(), 1_208, 2 * DAY, "mode" to listOf("direct"), DIRECT),
            Line(null, Note(), 386, 14, "network" to listOf("icmp"), DIRECT),
            Line(null, Note(above = "国内直连", parted = true), 9_532, 0, "rule_set" to listOf("cn", "games"), "not" to json("mode" to listOf("global")), DIRECT),
            Line("公司网站", Note(), 2_917, 3, "domain_suffix" to listOf("example.com", "example.org"), DIRECT),
            Line(null, Note(), 4_120, 1, "rule_set" to listOf("cn-ip"), DIRECT),
            Line(null, Note(parted = true), 611, 6, "protocol" to listOf("quic"), REJECT),
            Line(null, Note(), 1_734, 0, "network" to listOf("udp"), "to" to "udp"),
        )

        val written = listOf(
            Line(null, Note(above = "局域网和本机，不走代理"), 386, 1, "ip_is_private" to true, DIRECT),
            Line(null, Note(beside = "打印机"), 27, 2 * DAY, "domain_suffix" to listOf("printer.example.net"), DIRECT),
            Line(null, Note(above = "广告", parted = true), 2_917, 0, "rule_set" to listOf("ads"), REJECT),
            Line("统计", Note(beside = "误伤过天气图标"), 52, 95, "domain_keyword" to listOf("tracker"), REJECT),
            Line(null, Note(above = "国内：域名在前，IP 在后，顺序不要换，换了会让所有没匹配到域名的连接先去解析一次", parted = true), 9_532, 0, "rule_set" to listOf("cn"), DIRECT),
            Line(null, Note(), 4_120, 1, "rule_set" to listOf("cn-ip"), DIRECT),
            Line(null, Note(above = "公司，要先连 VPN"), 418, 6, "any" to listOf(json("domain_suffix" to listOf("corp.example.com")), json("ip_cidr" to listOf("10.20.0.0/16"))), "to" to "wg"),
            Line(null, Note(below = "以上每月看一次"), 88, 20, "domain_suffix" to listOf("wiki.example.net"), "to" to "wg"),
            Line(null, Note(parted = true), 1_734, 0, "network" to listOf("udp"), "to" to "udp"),
        )

        /** Sentences over most rules, with commands in them, and few matches but the default's. */
        val explained = listOf(
            Line(null, Note(above = "`rivulet mode direct` 时全部直连"), 0, null, "mode" to listOf("direct"), DIRECT),
            Line(null, Note(above = "ping 走代理测不出真实延迟", parted = true), 0, null, "network" to listOf("icmp"), DIRECT),
            Line(null, Note(above = "常用的国内网站直连。`rivulet mode global` 时跳过这两条，其余照常", parted = true), 42, 0, "rule_set" to listOf("cn", "games"), "not" to json("mode" to listOf("global")), DIRECT),
            Line("公司网站", Note(), 0, null, "domain_suffix" to listOf("example.com", "example.org"), DIRECT),
            Line(
                null, Note(above = "只看没有域名的连接。有域名的不为这条规则去解析，要不然每次打开网页都会先等一次 DNS；想知道某个网站走了哪条，用 `rivulet why www.example.com` 查", parted = true),
                5, 7, "rule_set" to listOf("cn-ip"), DIRECT,
            ),
            Line(null, Note(beside = "视频卡先 `rivulet rules disable quic`", parted = true), 611, 2, "protocol" to listOf("quic"), REJECT),
            Line(null, Note(below = "以上两条每月看一次"), 2, 15, "network" to listOf("udp"), "to" to "udp"),
            Line("论文", Note(), 1_734, 95, "domain_suffix" to listOf("papers.example.net"), "to" to "hk-naive"),
        )

        val few = listOf(
            Line("公司内网", Note(beside = "VPN 没连上时打不开，先看端点"), 418, 6, "domain_suffix" to listOf("corp.example.com"), "to" to "wg"),
            Line(null, Note(beside = "银行只认国内地址"), 27, 2 * DAY, "domain_suffix" to listOf("bank.example.cn", "pay.example.cn", "card.example.cn"), DIRECT),
            Line("视频", Note(), 1_204, 0, "domain_suffix" to listOf("example.com"), "not" to json("domain" to listOf("mail.example.com")), "to" to "proxy"),
            Line(null, Note(), 386, 1, "ip_is_private" to true, DIRECT),
            Line("广告", Note(beside = "误伤过天气的图标，见下面\n1. weather.example.net 要放在这条前面\n2. 每月看一次列表有没有更新"), 2_917, 0, "rule_set" to listOf("ads"), REJECT),
            Line("国内网站", Note(), 9_532, 0, "rule_set" to listOf("cn"), DIRECT),
            Line("游戏", Note(beside = "UDP 走 Snell"), 611, 95, "network" to listOf("udp"), "not" to json("port" to 53), "to" to "udp"),
            Line("旧博客", Note(), 0, null, "domain" to listOf("www.example.com"), DIRECT),
            Line(null, Note(), 52, 9 * DAY, "domain_keyword" to listOf("tracker"), REJECT, "method" to "drop", "disabled" to true),
            Line(null, Note(beside = "去年出差时用的"), 74, 163 * DAY, "domain_suffix" to listOf("hotel.example.net"), "to" to "hk-naive"),
            Line("会议", Note(), 88, 41 * DAY, "any" to listOf(json("package_name" to listOf("com.example.meeting")), json("ip_cidr" to listOf("203.0.113.0/26"), "port" to 8801)), "to" to "tokyo-snell6"),
        )

        fun lines(case: Case): List<Line> = when (case) {
            Case.Usual, Case.Temporary -> usual
            Case.Bare -> usual.map { Line(it.name, Note(), it.hits, it.ago, *(it.rule - "name").toList().toTypedArray()) }
            Case.Notes -> written
            Case.Explained -> explained
            Case.Mixed -> few
        }

        fun many(count: Int): List<Line> {
            val topics = listOf("视频", "音乐", "论文", "代码", "地图", "购物", "新闻", "天气", "图床", "论坛")
            val ways = listOf("proxy", "direct", "hk-naive", "sg-naive", "udp")
            return few + (few.size until count).map { i ->
                val topic = topics[i % topics.size]
                val hits = i * 37L % 900
                Line(
                    if (i % 3 == 0) null else "$topic ${i / topics.size + 1}", Note(beside = "${topic}的镜像，主站慢时用".takeIf { i % 7 == 0 }), hits, if (hits == 0L) null else i * i * 3L,
                    (if (i % 5 == 0) "domain" else "domain_suffix") to listOf("site$i.example.net"), "to" to ways[i % ways.size],
                )
            }
        }

        fun sets(now: Long): List<RuleSetStatus> {
            fun set(name: String, updated: Long, domains: Long = 0, ips: Long = 0, local: Boolean = false, failed: Boolean = false) = RuleSetStatus(
                category = RuleSetErrorKind.Connect.takeIf { failed }, checkedAtMs = (now - 3_600_000).takeIf { !local }, code = ReasonCode.DownloadConnect.takeIf { failed }, entries = 1,
                error = "connect: connection refused".takeIf { failed }, format = if (local) "source" else "binary",
                items = RuleSetItems(domain = 0, domainKeyword = 0, domainRegex = 0, domainSuffix = domains, ipCidr = ips, sourceIpCidr = 0),
                name = name, nextUpdateMs = (now + 20 * 3_600_000).takeIf { !local }, path = "rules/$name.json".takeIf { local },
                result = if (local) null else if (failed) RuleSetResult.Failed else RuleSetResult.Updated, source = if (local) "rules/$name.json" else "https://example.com/rules/$name.srs",
                type = if (local) RuleSetType.Local else RuleSetType.Remote, updateIntervalMs = 86_400_000L.takeIf { !local }, updatedAtMs = now - updated * 60_000,
            )
            return listOf(
                set("cn", 180, domains = 12_480), set("cn-ip", 180, ips = 8_612), set("games", 3 * DAY, domains = 640),
                set("ads", 2 * DAY, domains = 84_635, failed = true), set("lan", 9 * DAY, ips = 5, local = true),
            )
        }
    }
}
