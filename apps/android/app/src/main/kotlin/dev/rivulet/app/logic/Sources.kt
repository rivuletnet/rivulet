package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.app.quantity
import dev.rivulet.app.R
import dev.rivulet.control.ConfigFact
import dev.rivulet.control.ConfigFacts
import dev.rivulet.control.ConfigImportFragment
import dev.rivulet.control.ConfigImportItem
import dev.rivulet.control.ConfigImportPreview
import dev.rivulet.control.ConfigImportStatus
import dev.rivulet.control.FactDocument
import dev.rivulet.control.FactSource
import dev.rivulet.control.FactStatus
import dev.rivulet.control.ProcessEffect
import dev.rivulet.control.ProcessStep
import dev.rivulet.control.RenameRule
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.RuleSetType
import dev.rivulet.control.Skip
import dev.rivulet.control.SkipReason
import dev.rivulet.control.SortOrder
import dev.rivulet.control.SubscriptionChange
import dev.rivulet.control.TextTable
import dev.rivulet.control.UserInfo
import dev.rivulet.control.array
import dev.rivulet.control.get
import dev.rivulet.control.string
import java.net.URI
import kotlin.math.ceil
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put

/**
 * A node source's cleaning step (`process`) as the 清洗 tab edits it, beside what each did to
 * the last content. The kernel runs the steps; this only reads, edits and writes their
 * configuration (the macOS App's `CleaningStep`).
 */
data class CleaningStep(
    val kind: Kind,
    /** The regular expression of `include` and `exclude`. */
    val pattern: String = "",
    val renames: List<Pair<String, String>> = if (kind == Kind.Rename) listOf("" to "") else emptyList(),
    val order: SortOrder = SortOrder.Name,
) {
    enum class Kind(private val localized: () -> String) {
        Include({ tr(S.keep) }), Exclude({ tr(S.remove_action) }), Rename({ tr(S.rename_action) }), Dedupe({ tr(S.deduplicate) }), Sort({ tr(S.sort) });

        val title: String get() = localized()
    }

    val step: ProcessStep
        get() = when (kind) {
            Kind.Include -> ProcessStep.Include(pattern)
            Kind.Exclude -> ProcessStep.Exclude(pattern)
            Kind.Rename -> ProcessStep.Rename(renames.map { RenameRule(pattern = it.first, replace = it.second) })
            Kind.Dedupe -> ProcessStep.Dedupe(true)
            Kind.Sort -> ProcessStep.Sort(order)
        }

    /** It as another [kind], and as it was once that is taken back. */
    fun of(kind: Kind): CleaningStep = copy(kind = kind, renames = renames.ifEmpty { CleaningStep(kind).renames })

    /** What stops the step from being written, in a word. */
    val problem: String?
        get() = when (kind) {
            Kind.Include, Kind.Exclude -> if (pattern.isEmpty()) tr(S.missing_regex) else null
            Kind.Rename -> if (renames.isEmpty() || renames.any { it.first.isEmpty() }) tr(S.missing_regex) else null
            Kind.Dedupe, Kind.Sort -> null
        }

    companion object {
        fun of(step: ProcessStep): CleaningStep = when (step) {
            is ProcessStep.Include -> CleaningStep(Kind.Include, pattern = step.value)
            is ProcessStep.Exclude -> CleaningStep(Kind.Exclude, pattern = step.value)
            is ProcessStep.Rename -> CleaningStep(Kind.Rename, renames = step.value.map { it.pattern to it.replace })
            is ProcessStep.Dedupe -> CleaningStep(Kind.Dedupe)
            is ProcessStep.Sort -> CleaningStep(Kind.Sort, order = step.value)
        }
    }
}

/** What a source's edited steps did to its last content, as the kernel previewed them. */
data class CleaningPreview(val name: String, val steps: List<ProcessStep>, val effects: List<ProcessEffect>)

object Cleaning {
    /** A source in a configuration, by name. */
    fun source(name: String, config: JsonElement?): JsonElement? = config["subscriptions"].array?.firstOrNull { Profile.name(it) == name }

    /** A source's steps as configured. */
    fun steps(source: JsonElement?): List<ProcessStep> {
        val list = source["process"] as? JsonArray ?: return emptyList()
        return runCatching { RivuletJson.decodeFromJsonElement(ListSerializer(ProcessStep.serializer()), list) }.getOrDefault(emptyList())
    }

    /** [config] with the source's steps replaced; null when the source is not in it. */
    fun replacing(steps: List<ProcessStep>, name: String, config: JsonElement): JsonElement? {
        val o = config as? JsonObject ?: return null
        val subs = o["subscriptions"].array ?: return null
        val i = subs.indexOfFirst { Profile.name(it) == name }
        if (i < 0) return null
        val s = (subs[i] as? JsonObject)?.toMutableMap() ?: return null
        if (steps.isEmpty()) s.remove("process") else s["process"] = RivuletJson.encodeToJsonElement(ListSerializer(ProcessStep.serializer()), steps)
        val next = subs.toMutableList().also { it[i] = JsonObject(s) }
        return JsonObject(o + ("subscriptions" to JsonArray(next)))
    }

    /** What a step did, in a few words: `去掉 4`, `改名 12`, `移动 3`. */
    fun effect(e: ProcessEffect): String = when (e) {
        is ProcessEffect.Include -> tr(S.remove_count, e.value)
        is ProcessEffect.Exclude -> tr(S.remove_count, e.value)
        is ProcessEffect.Dedupe -> tr(S.remove_count, e.value)
        is ProcessEffect.Rename -> Phrase.part(TextTable.event["subscription_updated"], "renamed", "${e.value.changed.size}") + if (e.value.errors > 0) tr(S.skip_count_suffix, e.value.errors) else ""
        is ProcessEffect.Sort -> tr(S.move, e.value.moved)
    }

    /** The names before and after a rename step. */
    fun renamed(e: ProcessEffect?): List<Pair<String, String>> =
        (e as? ProcessEffect.Rename)?.value?.changed?.map { it.before to it.after }.orEmpty()

    /** Effects line up with steps while the steps are as the kernel last ran them; a step that
     * differs, and every step after it, has no effect to show. */
    fun effects(saved: List<ProcessStep>, draft: List<CleaningStep>, effects: List<ProcessEffect>): List<ProcessEffect?> {
        var same = true
        return draft.mapIndexed { i, d ->
            same = same && i < saved.size && saved[i] == d.step
            if (same && i < effects.size) effects[i] else null
        }
    }

    /** What is left of the provider's quota: in words, and as a share of the total. */
    fun allowance(u: UserInfo?): Pair<String, Double>? {
        val total = u?.total?.takeIf { it > 0 } ?: return null
        val used = (u.upload ?: 0) + (u.download ?: 0)
        val left = if (total > used) total - used else 0
        return Format.plan(left) to left.toDouble() / total
    }

    fun expiry(u: UserInfo?): String? = u?.expire?.takeIf { it > 0 }?.let { Format.date(it * 1000) }

    /** Says so of a provider whose subscription ran out by [now]. */
    fun expired(u: UserInfo?, now: Long = System.currentTimeMillis()): String? =
        u?.expire?.takeIf { it in 1..now / 1000 }?.let { Phrase.message("import_expired") }

    /** Used quota (0 to 1) and `剩余 12 GB · 到期 2026-12-31`, from the provider's quota header. */
    fun quota(u: UserInfo?): Pair<Double, String>? {
        val (left, share) = allowance(u) ?: return null
        return 1 - share to listOfNotNull(tr(S.left, left), expiry(u)?.let { tr(S.expiry_date, it) }).joinToString(" · ")
    }

    /** `2027-06-03 到期`, near as `4 天后到期` in the week before; that it is over after it. */
    fun ending(u: UserInfo?, now: Long): Pair<String, Boolean>? {
        expired(u, now)?.let { return it to true }
        val end = (u?.expire?.takeIf { it > 0 } ?: return null) * 1000
        val days = (end - now) / 86_400_000.0
        if (days >= 7) return tr(S.expires, expiry(u)) to false
        val at = if (days < 1) Format.until(end, now) else quantity(R.plurals.days_left, ceil(days).toInt())
        return TextTable.fill(TextTable.attention.getValue("subscription_expiring"), mapOf("expire_day" to at)) to true
    }

    /** Why nodes were skipped, in a few words. */
    fun skipReason(r: SkipReason): String = when (r) {
        SkipReason.UnsupportedType -> Phrase.bare(Phrase.reason("subscription.unsupported_type"))
        SkipReason.UnsupportedField -> Phrase.bare(Phrase.reason("subscription.unsupported_option"))
        SkipReason.InvalidField -> Phrase.bare(Phrase.reason("subscription.invalid_field"))
        is SkipReason.Unknown -> r.raw
    }

    /** A source's kind in a word. */
    fun kind(t: RuleSetType?): String = when (t) {
        RuleSetType.Local -> tr(S.local)
        RuleSetType.Remote -> tr(S.remote)
        is RuleSetType.Unknown -> t.raw
        null -> tr(S.node_sources)
    }

    /** What the last update changed: `新增 3 · 去掉 1 · 改名 2`, or `没有变化`. */
    fun change(c: SubscriptionChange): String =
        listOfNotNull(
            c.added.takeIf { it > 0 }?.let { Phrase.part(TextTable.event["subscription_updated"], "added", "$it") },
            c.removed.takeIf { it > 0 }?.let { tr(S.remove_count, it) },
            c.renamed.takeIf { it > 0 }?.let { Phrase.part(TextTable.event["subscription_updated"], "renamed", "$it") },
        ).joinToString(" · ").ifEmpty { tr(S.no_changes) }

    /** A source's node without the `source/` prefix. */
    fun short(tag: String, source: String): String = if (tag.startsWith("$source/")) tag.substring(source.length + 1) else tag

    /** An exact pattern for a node's name. */
    fun exact(name: String): String = "^" + escapeRegex(name) + "$"

    private fun escapeRegex(s: String): String = s.replace(Regex("""[\\^$.|?*+()\[\]{}]""")) { "\\" + it.value }
}

/** Changing a node source in the configuration file. The macOS App's `SourceEdit`. */
object SourceEdit {
    /** The operations that put [value] in the place of the source [name], which may give it
     * another name; none when nothing changes. Null when the source is not in [config]. */
    fun replacing(name: String, value: JsonObject, config: JsonElement): List<JsonElement>? {
        val source = Cleaning.source(name, config) ?: return null
        return if (source == value) emptyList() else ComponentChange.put(value, "subscriptions", name, config)
    }
}

/**
 * A change to the configuration file as patch operations (`config.write` with `patch`), which
 * the kernel applies to the file's text in place: comments and key order stay. The macOS App's
 * `ConfigPatch`.
 */
object ConfigPatch {
    private val named = listOf("nodes", "groups", "endpoints", "subscriptions")
    private val whole = listOf("rules", "final", "rule_sets", "dns")

    /** The operations that turn the file [from] into [to], for the sections these changes touch. */
    fun ops(from: JsonElement, to: JsonElement): List<JsonElement> {
        val ops = mutableListOf<JsonElement>()
        for (section in named) {
            val before = from[section].array.orEmpty()
            val after = to[section].array.orEmpty()
            val old = before.mapNotNull { v -> Profile.name(v)?.let { it to v } }.toMap()
            val kept = after.mapNotNull(Profile::name).toSet()
            for (v in before) Profile.name(v)?.takeIf { it !in kept }?.let { ops += ComponentChange.op("remove", section, it) }
            for (v in after) Profile.name(v)?.takeIf { old[it] != v }?.let { ops += ComponentChange.op("upsert", section, it, v) }
        }
        for (section in whole) {
            val a = present(from[section])
            val b = present(to[section])
            if (a == b) continue
            val rules = a.array.orEmpty().takeIf { section == "rules" && it.isNotEmpty() }
            if (rules != null && b.array.orEmpty().drop(1) == rules) {
                ops += buildJsonObject { put("op", "insert_rule"); put("section", section); put("before", 0); put("value", b.array!!.first()) }
                continue
            }
            ops += if (b != null) {
                buildJsonObject { put("op", "set"); put("section", section); put("value", b) }
            } else {
                buildJsonObject { put("op", "remove_section"); put("section", section) }
            }
        }
        return ops
    }

    private fun present(v: JsonElement?): JsonElement? = v?.takeIf { it !is JsonNull }
}

/** New configurations and node sources made from the file in use. The macOS App's `ImportPlan`. */
object ImportPlan {
    /** 粘贴 with an empty clipboard. */
    val NOTHING_PASTED: String get() = tr(S.clipboard_is_empty)

    /** The sections a provider supplies; a managed file must not have them. */
    val providerSections = listOf("nodes", "groups", "subscriptions", "rules", "final", "rule_sets", "dns")

    /** A new, empty configuration: the endpoints and latency settings of [file] and nothing that
     * decides where traffic goes, which goes direct; as JSON text. */
    fun blankProfile(file: JsonElement): String {
        val o = (file as? JsonObject).orEmpty().toMutableMap()
        (providerSections + listOf("managed", "\$schema")).forEach(o::remove)
        o["final"] = JsonPrimitive("direct")
        return JsonText.pretty(JsonObject(o))
    }

    /** A name for a node source not taken by anything else: what its provider calls it ([called]),
     * or from its address the host's main label (`airport` for `sub.airport.example`) or the IP
     * address. */
    fun sourceName(url: String, taken: Set<String>, called: String? = null): String {
        // The kernel's names have 64 bytes at most.
        if (!called.isNullOrEmpty()) {
            var name: String = called
            while (name.toByteArray().size > 60) name = name.substring(0, name.offsetByCodePoints(name.length, -1))
            return numbered(name, taken)
        }
        val host = runCatching { URI(url).host }.getOrNull().orEmpty().removeSurrounding("[", "]")
        val labels = host.split('.').filter { it.isNotEmpty() }
        val address = ':' in host || labels.lastOrNull()?.all(Char::isDigit) == true
        val base = if (address) host else if (labels.size >= 2) labels[labels.size - 2] else labels.firstOrNull() ?: "source"
        return numbered(base.ifEmpty { "source" }, taken)
    }

    /** As the kernel numbers a subscription whose name is taken. */
    private fun numbered(base: String, taken: Set<String>): String =
        if (base in taken) generateSequence(2) { it + 1 }.map { "$base ($it)" }.first { it !in taken } else base

    /** Whether the configuration of [file] follows the one at the address [url] as a whole. */
    fun follows(url: String, file: JsonElement?): Boolean = file["managed"]["url"].string == url

    /** The subscription in [file] that is from the address [url] already. */
    fun sourceFrom(url: String, file: JsonElement?): String? =
        file["subscriptions"].array.orEmpty().firstOrNull { it["url"].string == url }?.let(Profile::name)

    /** What a converted configuration holds. */
    data class Counts(val nodes: Int = 0, val groups: Int = 0, val sources: Int = 0, val rules: Int = 0, val skipped: Int = 0)

    /** Nodes, groups, node sources, rules and skipped items of a converted configuration. */
    fun counts(p: ConfigImportPreview, catalog: Catalog): Counts = Counts(
        nodes = p.fragment.nodes.count { catalog.role(it["type"].string.orEmpty()).let { r -> r != Catalog.Role.Direct && r != Catalog.Role.Block } },
        groups = p.fragment.groups.size,
        sources = p.fragment.subscriptions.size,
        rules = p.fragment.rules.size,
        skipped = skippedItems(p).size + p.report.geoRules.size,
    )

    /** Only nodes: nothing decides where traffic goes, so the user picks the group. */
    fun nodesOnly(c: Counts): Boolean = c.rules == 0 && c.groups == 0 && (c.nodes > 0 || c.sources > 0)

    /** A skipped item: its name, or where it is in the source without one; what it is, why; the
     * kernel's words when they say more. */
    data class SkippedLine(val name: String, val kind: String, val reason: String, val help: String? = null)

    /** Skipped items without the ones also listed as geographic rules, which carry more. */
    private fun skippedItems(p: ConfigImportPreview): List<ConfigImportItem> {
        val geo = p.report.geoRules.map { it.location }.toSet()
        return p.report.items.filter { it.status == ConfigImportStatus.Skipped && it.location !in geo }
    }

    /** What could not be taken; [nodesOnly] leaves out what is no node, where only those are asked for. */
    fun skippedLines(p: ConfigImportPreview, nodesOnly: Boolean = false): List<SkippedLine> =
        if (nodesOnly) skippedItems(p).filter { it.kind == "node" }.map(::skippedLine)
        else skippedItems(p).map(::skippedLine) + p.report.geoRules.map { SkippedLine(it.location, it.rule, ReasonText.text(it.code, it.params, it.reason), ReasonText.help(it.code, it.params, it.reason)) }

    private fun skippedLine(it: ConfigImportItem) = SkippedLine(it.name ?: it.location, kindLabel(it.kind), ReasonText.text(it.code, it.params, it.reason), ReasonText.help(it.code, it.params, it.reason))

    /** Nodes a list could not take: their names or numbers, and why. */
    fun skippedLines(skipped: List<Skip>): List<SkippedLine> =
        skipped.map { SkippedLine(it.name ?: "#${it.index}", kindLabel("node"), ReasonText.text(it.code, it.params, Cleaning.skipReason(it.reason)), it.example) }

    fun kindLabel(kind: String): String = when (kind) {
        "node" -> Phrase.kind("node")
        "group" -> tr(S.group)
        "rule" -> Phrase.rule
        "subscription" -> tr(S.node_sources)
        "setting" -> tr(S.settings)
        "rule_set", "rule-provider" -> Phrase.kind("rule_set")
        "dns" -> "DNS"
        else -> kind
    }

    /** The configuration in effect of a profile that follows another device, as one that works
     * where that device is unknown; as JSON text. */
    fun standalone(effective: JsonElement): String = JsonText.pretty(JsonObject((effective as? JsonObject).orEmpty() - "follow"))

    /** [file] with the converted sections in place of its own, and no provider. */
    fun importOnce(file: JsonElement, fragment: ConfigImportFragment): JsonElement {
        val o = (file as? JsonObject).orEmpty().toMutableMap()
        o.remove("managed")
        fun list(k: String, a: List<JsonElement>) {
            if (a.isEmpty()) o.remove(k) else o[k] = JsonArray(a)
        }
        list("nodes", fragment.nodes)
        list("groups", fragment.groups)
        list("subscriptions", fragment.subscriptions)
        list("rules", fragment.rules)
        list("rule_sets", fragment.ruleSets)
        o["final"] = JsonPrimitive(fragment.final)
        val dns = fragment.dns?.takeIf { it !is JsonNull }
        if (dns != null) o["dns"] = dns else o.remove("dns")
        return JsonObject(o)
    }

    /** Where the nodes of a nodes-only import come from. */
    sealed interface Nodes {
        /** A node source to download (`subscriptions`, type `remote`). */
        data class Source(val name: String, val url: String) : Nodes

        /** Nodes converted from text, added to `nodes`. */
        data class List(val nodes: kotlin.collections.List<JsonElement>) : Nodes
    }

    /** The name of a new group that takes nodes from text. */
    const val NEW_GROUP = "导入的节点"

    /** The name of the rule that sends private addresses direct. */
    const val PRIVATE_RULE = "私有地址"

    /** Reserve the group before numbering duplicates, without taking a name from a link. */
    private fun groupName(name: String, added: Nodes.List, taken: Set<String>) =
        ComponentCheck.uniqueName(name, taken + added.nodes.mapNotNull(Profile::name))

    /**
     * Adds nodes to [base], what a change is made to ([ChangeBase]): they
     * go into [group] (an existing group, the new source's own group, or a new one), all traffic
     * goes to it, and private addresses go direct. Unless it [routes], where traffic goes stays as
     * it is.
     */
    fun addNodes(base: JsonElement, nodes: Nodes, group: String, catalog: Catalog, routes: Boolean = true): JsonElement {
        val o = (base as? JsonObject).orEmpty().toMutableMap()
        o.remove("managed")
        val list = Profile.nodes(base).toMutableList()
        val groups = Profile.groups(base).toMutableList()
        val subscriptions = base["subscriptions"].array.orEmpty().toMutableList()
        val taken = Profile.names(base).toMutableSet()
        val members = mutableListOf<String>()
        val i = groups.indexOfFirst { Profile.name(it) == group }
        val target = if (i < 0 && nodes is Nodes.List) groupName(group, nodes, taken).also { taken += it } else group
        when (nodes) {
            is Nodes.Source -> {
                subscriptions += JsonObject(mapOf("type" to JsonPrimitive("remote"), "name" to JsonPrimitive(nodes.name), "url" to JsonPrimitive(nodes.url)))
                taken += nodes.name
            }
            is Nodes.List -> for (n in nodes.nodes) {
                val obj = n as? JsonObject ?: continue
                val name = ComponentCheck.uniqueName(obj["name"].string ?: "node", taken)
                taken += name
                list += JsonObject(obj + ("name" to JsonPrimitive(name)))
                members += name
            }
        }
        if (i >= 0) {
            val g = groups[i] as JsonObject
            groups[i] = when (nodes) {
                is Nodes.Source -> JsonObject(GroupRows(g).join(nodes.name).value)
                is Nodes.List -> JsonObject(g + ("members" to JsonArray(g["members"].array.orEmpty() + members.map(::JsonPrimitive))))
            }
        } else if (nodes is Nodes.List) {
            // A group without `type` is a manual selector, as a new group on the nodes page.
            groups += JsonObject(mapOf("name" to JsonPrimitive(target), "members" to JsonArray(members.map(::JsonPrimitive))))
        }
        if (list.isEmpty()) o.remove("nodes") else o["nodes"] = JsonArray(list)
        if (groups.isEmpty()) o.remove("groups") else o["groups"] = JsonArray(groups)
        if (subscriptions.isEmpty()) o.remove("subscriptions") else o["subscriptions"] = JsonArray(subscriptions)
        if (!routes) return JsonObject(o)
        // `direct` is built in unless something else took the name.
        val direct = list.firstOrNull { catalog.role(it["type"].string.orEmpty()) == Catalog.Role.Direct }?.let(Profile::name)
            ?: "direct".takeIf { it !in taken }
        val rules = Profile.rules(base).toMutableList()
        if (direct != null && rules.none { it["ip_is_private"] == JsonPrimitive(true) }) {
            rules.add(0, JsonObject(mapOf("name" to JsonPrimitive(PRIVATE_RULE), "ip_is_private" to JsonPrimitive(true), "to" to JsonPrimitive(direct))))
        }
        if (rules.isEmpty()) o.remove("rules") else o["rules"] = JsonArray(rules)
        o["final"] = JsonPrimitive(target)
        return JsonObject(o)
    }

    /** The groups nodes can go into: the new source's own group first (or a new group for nodes
     * from text), then the existing ones. */
    fun groupChoices(nodes: Nodes, existing: List<String>, taken: Set<String>): List<String> = when (nodes) {
        is Nodes.Source -> listOf(nodes.name) + existing.filter { it != nodes.name }
        is Nodes.List -> listOf(groupName(NEW_GROUP, nodes, taken + existing)) + existing
    }

    private val WHOLE_ADDRESS = Regex("""https?://(?:[^\s/?#@]*@)?(?:\[[0-9a-f:.]+]|[^\s/?#@:\[\]]+)(?::\d{1,5})?(?:[/?#]\S*)?""", RegexOption.IGNORE_CASE)
    private val DOMAIN_FIRST = Regex("""(?:[\p{L}\p{N}](?:[\p{L}\p{N}-]*[\p{L}\p{N}])?\.)+(?:\p{L}{2,}|xn--[a-z0-9-]+)(?::\d{1,5})?(?:[/?#]\S*)?""", RegexOption.IGNORE_CASE)
    private val IP_FIRST = Regex("""(?:\d{1,3}(?:\.\d{1,3}){3}|\[[0-9a-f:.]+]|localhost)(?::\d{1,5})?(?:[/?#]\S*)?""", RegexOption.IGNORE_CASE)

    /** What stands before and after `://`, however that was mistyped. */
    private val START = Regex("""([a-z][a-z0-9+.\-]*)(?:[:;：；][/／\\]{0,2}|[/／\\]{2})(\S*)""", RegexOption.IGNORE_CASE)
    private val WEB = listOf("http", "https")
    private val NO_HOST: String get() = tr(S.missing_domain_after_https)

    /** `htp`, `ttps`, `httsp`: whether one letter more, less or other, or two swapped, makes [scheme] one of [WEB]. */
    private fun nearlyWeb(scheme: String): Boolean = WEB.any { web ->
        val head = scheme.commonPrefixWith(web).length
        val tail = minOf(scheme.commonSuffixWith(web).length, minOf(scheme.length, web.length) - head)
        val (x, y) = listOf(scheme, web).map { it.substring(head, it.length - tail) }
        maxOf(x.length, y.length) <= 1 || x.length == 2 && x == y.reversed()
    }

    /** The scheme of [t] in lower case and what follows it. */
    private fun start(t: String): Pair<String, String>? = START.matchEntire(t)?.destructured?.let { (scheme, rest) -> scheme.lowercase() to rest }

    /** The `http(s)://` address [text] is, trimmed; one that starts with a domain name gets its
     * `https://`, and what was mistyped after `http` is put right. Null for anything else: a
     * node's link, a configuration, an IP address that may as well be `http://`. */
    fun address(text: String): String? {
        val t = text.trim()
        if (WHOLE_ADDRESS.matches(t)) return t
        val (scheme, rest) = START.matchEntire(t)?.destructured ?: return "https://$t".takeIf { DOMAIN_FIRST.matches(t) }
        return "$scheme://$rest".takeIf { scheme.lowercase() in WEB && WHOLE_ADDRESS.matches(it) } ?: "https://$t".takeIf { DOMAIN_FIRST.matches(t) }
    }

    /** What keeps [text] from being an address, in the words of the other apps; null for one that
     * is good or only begun. */
    fun addressProblem(text: String): String? {
        val t = text.trim()
        if (address(t) != null || listOf("https://", "http://").any { it.startsWith(t, ignoreCase = true) }) return null
        if (t.any(Char::isWhitespace)) return tr(S.address_contains_spaces_or_line_breaks)
        if (IP_FIRST.matches(t)) return tr(S.missing_https_or_http_prefix)
        val (scheme, rest) = start(t)?.takeIf { (scheme, _) -> scheme in WEB || nearlyWeb(scheme) || "://" in t } ?: return Phrase.reason("import.invalid_url")
        if (scheme !in WEB) return tr(S.start_with_https_or_http)
        return if (rest.isEmpty() || rest.first() in "/?") NO_HOST else tr(S.invalid_address)
    }

    /** [addressProblem] of what can only be meant as an address, where a node's link or a whole
     * configuration may stand too. */
    fun brokenAddress(text: String): String? {
        val t = text.trim()
        val meant = t.none(Char::isWhitespace) && (start(t)?.first?.let { it in WEB || nearlyWeb(it) } == true || IP_FIRST.matches(t))
        return if (!meant || address(t) != null) null else addressProblem(t) ?: NO_HOST
    }

    /** The host of an address, for a line that names a provider. */
    fun host(url: String): String = runCatching {
        URI(url).takeIf { it.scheme?.lowercase() in setOf("http", "https") }?.host
    }.getOrNull() ?: tr(S.subscription_url)

    /** A configuration's name is 1 to 100 bytes, without / \ : and not starting with a dot, and
     * not what the kernel calls the file it is started with while that has no name. */
    fun validProfileName(name: String): Boolean {
        val t = name.trim()
        return t.isNotEmpty() && !t.startsWith(".") && t.none { it in "/\\:" } && t.toByteArray().size <= 100 && t != "默认"
    }

    /** A configuration's name from a file's: no extension, none of / \ : or a leading dot, not
     * one of [taken]. */
    fun profileName(file: String, taken: Set<String>): String {
        var base = file.substringBeforeLast('.').filter { it !in "/\\:\n\r" }.trim().trimStart('.')
        while (base.toByteArray().size > 90) base = base.dropLast(1)
        if (base.isEmpty() || base == "默认") base = "导入的配置"
        var name = base
        var n = 2
        while (name in taken) name = "$base ${n++}"
        return name
    }
}

/**
 * Why a manual group (a node source's too) has the member it has, from the kernel's facts
 * (`config.facts`, the `<section>.<group>.selected` fact): the choice kept from before, the
 * group's default, or its first member; and the member chosen before when it is gone.
 */
data class SelectionWhy(
    /** `沿用之前的选择`, `组的默认成员`, `第一个成员`. */
    val text: String,
    /** The member chosen before that is no longer there. */
    val lost: String? = null,
) {
    companion object {
        /** The key's segment for a name: `%` and `.` escaped. */
        fun segment(tag: String): String = tag.replace("%", "%25").replace(".", "%2E")

        fun of(group: String, facts: ConfigFacts?): SelectionWhy? {
            val f = facts?.facts ?: return null
            val seg = segment(group)
            val fact = f.firstOrNull { it.key == "groups.$seg.selected" || it.key == "subscriptions.$seg.selected" } ?: return null
            return of(fact)
        }

        fun of(fact: ConfigFact): SelectionWhy {
            val text = when (val s = fact.source) {
                is FactSource.Explicit -> if (s.value.document == FactDocument.RuntimeState) tr(S.previous_selection) else tr(S.group_default)
                is FactSource.Derived, is FactSource.Default -> tr(S.first_member)
            }
            val lost = (fact.status as? FactStatus.Invalid)?.value?.params?.get("member")?.string
            return SelectionWhy(text, lost)
        }
    }
}

/** Pretty JSON text for a new configuration file. */
fun JsonText.pretty(e: JsonElement): String = PRETTY.encodeToString(JsonElement.serializer(), e) + "\n"

private val PRETTY = kotlinx.serialization.json.Json { prettyPrint = true }
