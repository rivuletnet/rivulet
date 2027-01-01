package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.Change
import dev.rivulet.control.ConfigImportFormat
import dev.rivulet.control.ConfigImportStatus
import dev.rivulet.control.HistoryChange
import dev.rivulet.control.HistoryEntry
import dev.rivulet.control.HistoryKind
import dev.rivulet.control.HistoryLayer
import dev.rivulet.control.HistoryRule
import dev.rivulet.control.HistorySource
import dev.rivulet.control.HistoryVerb
import dev.rivulet.control.InvalidConfig
import dev.rivulet.control.ManagedFailure
import dev.rivulet.control.ManagedStatus
import dev.rivulet.control.Plan
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.RpcError
import dev.rivulet.control.array
import dev.rivulet.control.get
import dev.rivulet.control.string
import kotlinx.serialization.ExperimentalSerializationApi
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement

/** The configuration's history, contents and provider in words, for the configuration page
 * (the macOS App's `ConfigText` and `ManagedText`). */
object ConfigText {
    /** What the provider a configuration follows is called everywhere: as it calls itself, else its host. */
    fun provider(m: ManagedStatus): String = m.name ?: ImportPlan.host(m.source)

    /** Where a generation came from: `启动`, `改了配置文件`, `临时修改`. */
    fun source(s: HistorySource?): String = when (s) {
        HistorySource.Startup -> tr(S.start)
        HistorySource.StartupChanged -> tr(S.configuration_changed_at_startup)
        HistorySource.Apply -> tr(S.reload_configuration_file)
        HistorySource.Write -> tr(S.edited_configuration_file)
        HistorySource.Rollback -> tr(S.reverted_to_earlier_version)
        HistorySource.OverlayAdded -> Phrase.word("state_store.overlays")
        HistorySource.OverlayRemoved -> tr(S.undid_temporary_change)
        HistorySource.OverlayExpired -> tr(S.temporary_change_expired)
        HistorySource.ManagedUpdate -> tr(S.subscription_update)
        HistorySource.Takeover -> tr(S.switched_to_custom)
        HistorySource.HandBack -> tr(S.resumed_following_provider)
        HistorySource.FollowUpdate -> tr(S.synced_update)
        HistorySource.Conversion -> tr(S.converted_legacy_format)
        HistorySource.Device -> tr(S.device_settings)
        HistorySource.ProfileSwitch -> tr(S.switch_configuration)
        null -> tr(S.applied)
        else -> s.raw
    }

    /** What a plan changes, in a line: `修改 proxy、新增 hk-2，路由规则变了`. */
    fun changes(p: Plan): String {
        fun named(change: Change) = p.components.filter { it.change == change }.map { it.name }.let { Named(it, it.size) }
        return changes(
            named(Change.Added), named(Change.Modified), named(Change.Removed),
            settings(
                p.routeRulesChanged, p.routeSettingsChanged, p.dnsRulesChanged || p.dnsSettingsChanged,
                p.subscriptionsChanged, p.latencyTestChanged, p.controlChanged,
            ),
        )
    }

    /** A few names out of [count]. */
    private data class Named(val names: List<String>, val count: Int)

    private fun changes(added: Named, modified: Named, removed: Named, settings: List<String>): String {
        return (components(added, modified, removed) + settings).ifEmpty { listOf(NOTHING) }.joinToString(Format.comma)
    }

    private fun components(added: Named, modified: Named, removed: Named): List<String> =
        listOf(Phrase.reason("component.added") to added, tr(S.modify) to modified, tr(S.remove_action) to removed)
            .filter { (_, what) -> what.count > 0 }
            .map { (verb, what) -> "$verb ${what.names.take(3).joinToString(Format.listSeparator)}" + if (what.count > 3) tr(S.and_others_total, what.count) else "" }

    /** What changed besides the components. */
    private fun settings(rules: Boolean, route: Boolean, dns: Boolean, sources: Boolean, latencyTest: Boolean, control: Boolean): List<String> = listOfNotNull(
        tr(S.routing_rules_changed).takeIf { rules },
        tr(S.routing_settings_changed).takeIf { route },
        tr(S.dns_changed).takeIf { dns },
        tr(S.node_sources_changed).takeIf { sources },
        tr(S.latency_test_settings_changed).takeIf { latencyTest },
        tr(S.control_interface_settings_changed).takeIf { control },
    )

    val NOTHING: String get() = tr(S.no_effective_changes)

    /** The versions the history lists: the [current] one, and those that changed something. */
    fun history(entries: List<HistoryEntry>, current: Long?): List<HistoryEntry> =
        entries.filter { it.generation == current || changes(it) != NOTHING }

    /** One of the versions a page lists. */
    data class Listed(
        val entry: HistoryEntry,
        /** What the file is now. */
        val current: Boolean = false,
        /** The file was so, and can be again; a temporary change left it as it was. */
        val kept: Boolean = true,
        /** The one the page was opened for. */
        val marked: Boolean = false,
    )

    /** What the page of a configuration lists of its versions [entries], newest first, with the one
     * it was opened for, [asked], which is listed even if it is none of the file's. */
    fun listed(entries: List<HistoryEntry>, current: Long?, asked: HistoryEntry? = null): List<Listed> {
        // The file's own is numbered as what ran with it.
        val own = asked?.let { a -> entries.firstOrNull { it.generation == a.generation && it.source == a.source && it.appliedAtMs >= a.appliedAtMs } }
        val rows = history(entries, current).toMutableList()
        val mark = own ?: asked
        if (mark != null && mark !in rows) rows.add(rows.indexOfFirst { it.appliedAtMs <= mark.appliedAtMs }.let { if (it < 0) rows.size else it }, mark)
        return rows.map { Listed(it, current = it.generation == current && it in entries, kept = it in entries, marked = it == mark) }
    }

    /** The version that the change with the number [generation] made, of [entries], newest first:
     * changes that say nothing are listed with the next. */
    fun version(entries: List<HistoryEntry>, generation: Long): HistoryEntry? = entries.lastOrNull { it.generation >= generation }

    /** Whether a version made the rules the user's own or the provider's again: its source says
     * that, and more than which of them differ. */
    private fun handsOver(e: HistoryEntry) = e.source == HistorySource.Takeover || e.source == HistorySource.HandBack

    /** What a version changed in the configuration, then what else it changed (`本机设置变了`), in a
     * line. Null when its source has said all of it. */
    fun changes(e: HistoryEntry): String? = lines(e, few = true).ifEmpty { if (handsOver(e)) return null else listOf(NOTHING) }.joinToString(Format.comma)

    /** A change in two lines, what it changed and how it was made: `example.com 改走 直连`,
     * `改了配置文件 · App`. Null when it tells no more than that something was applied. */
    fun told(e: HistoryEntry): Pair<String, String>? {
        if (e.source == HistorySource.Startup || e.source == HistorySource.StartupChanged || e.source == HistorySource.Device) return null
        val changes = changes(e)?.takeIf { it != NOTHING } ?: return null
        val source = source(e.source)
        val (title, how) = when {
            e.switched == true -> changes to source.takeIf { e.source != HistorySource.ProfileSwitch }
            handsOver(e) -> source to changes
            else -> changes to source
        }
        return title to listOfNotNull(how, who(e)?.takeIf { it != source }).joinToString(" · ")
    }

    /** What the kernel keeps of the change that made the [generation], of [history], the oldest
     * first. A later one that changed nothing, or only settings of the device, takes its place under
     * its own number and still says what the first changed. */
    fun made(history: List<HistoryEntry>, generation: Long, source: HistorySource?): HistoryEntry? {
        val at = history.indexOfFirst { it.generation >= generation }
        val e = history.getOrNull(at) ?: return null
        // Before the first, it may be one no longer kept.
        if (at == 0 && e.generation != generation) return null
        return e.takeIf { it.source == source || source == null && it.generation == generation || it.source == HistorySource.HandBack && source == HistorySource.Write }
    }

    /** What a version changed, a line each: `新增 hk-2`, `example.com 改走 直连`; many of a kind share one. */
    fun changeLines(e: HistoryEntry): List<String> = lines(e, few = false).ifEmpty { if (handsOver(e)) emptyList() else listOf(NOTHING) }

    /** Which configuration came into use and what a temporary change is for say more than which
     * parts of it differ. */
    private fun lines(e: HistoryEntry, few: Boolean): List<String> {
        if (e.switched == true) return listOf(e.profile?.let { Phrase.message("history_switched", "profile" to it) } ?: source(HistorySource.ProfileSwitch))
        val notes = when (e.source) {
            HistorySource.OverlayAdded -> listOfNotNull(e.overlays?.lastOrNull()?.note)
            HistorySource.OverlayRemoved, HistorySource.OverlayExpired -> e.ended.orEmpty().mapNotNull { it.note }
            else -> emptyList()
        }
        if (notes.isNotEmpty()) return notes
        val c = e.changes
        val sources = c.items.filter { it.kind == HistoryKind.Subscription }.map(::source)
        val parts = c.items.filter { it.kind != HistoryKind.Rule && it.kind != HistoryKind.Subscription }
        val rules = c.items.filter { it.kind == HistoryKind.Rule }.flatMap { rules(it, if (few) 2 else it.rules.orEmpty().size) } +
            listOfNotNull(Phrase.message("history_rules_moved").takeIf { c.rulesMoved }) +
            c.ruleNotes.orEmpty().map { note ->
                val key = when {
                    note.first == note.last -> "history_rule_note"
                    note.below == true -> "history_rule_footer"
                    else -> "history_rule_heading"
                }
                Phrase.message(key, "first" to (note.first + 1).toString(), "last" to (note.last + 1).toString())
            }
        val target = c.final?.let { Phrase.message("history_final", "outbound" to Labels.outbound(it)) }
        return sources + (if (few) named(parts) else each(parts)) + rules + listOfNotNull(target) + settings(
            c.routeRulesChanged && rules.isEmpty(), c.routeSettingsChanged && target == null, c.dnsRulesChanged || c.dnsSettingsChanged,
            c.subscriptionsChanged && sources.isEmpty(), c.latencyTestChanged, c.controlChanged,
        ) + e.changed.orEmpty().map(::layer)
    }

    private fun named(items: List<HistoryChange>): List<String> {
        fun of(change: HistoryVerb) = items.filter { it.change == change }.let { all -> Named(all.flatMap { it.names }, all.sumOf { it.count }.toInt()) }
        return components(of(HistoryVerb.Added), of(HistoryVerb.Modified), of(HistoryVerb.Removed))
    }

    private fun each(items: List<HistoryChange>): List<String> = items.flatMap { c ->
        val verb = when (c.change) {
            HistoryVerb.Added -> Phrase.reason("component.added")
            HistoryVerb.Removed -> tr(S.remove_action)
            else -> tr(S.modify)
        }
        if (c.count > c.names.size) listOf(tr(S.named_others, verb, c.names.joinToString(Format.listSeparator), c.count)) else c.names.map { "$verb $it" }
    }

    /** `加了「远山网络」的 6 个节点`. */
    private fun source(c: HistoryChange): String {
        val counted = c.nodes != null || c.change == HistoryVerb.Modified
        return Phrase.message("history_source_${c.change.raw}${if (counted) "" else "/unknown"}", "name" to c.names.joinToString(if (dev.rivulet.app.Language.locale.language == "zh") "」「" else Format.listSeparator), "count" to "${c.nodes ?: 0}")
    }

    /** What became of rules: of up to [most] each, of more how many. */
    private fun rules(c: HistoryChange, most: Int): List<String> {
        val rules = c.rules.orEmpty()
        if (rules.isEmpty() || c.count > most) return listOf(Phrase.message("history_rules_${c.change.raw}", "count" to "${c.count}"))
        return rules.map { rule(it, c.change) }
    }

    /** `example.com 改走 直连`. */
    private fun rule(r: HistoryRule, change: HistoryVerb): String {
        val what = "what" to RuleText.brief(r)
        if (change != HistoryVerb.Added && change != HistoryVerb.Modified) return Phrase.message("history_rule_${change.raw}", what)
        if (r.rejects == true || r.to == "block") return Phrase.message("history_rule_blocked", what)
        val to = r.to ?: return Phrase.message("history_rule_modified", what)
        return Phrase.message("history_rule_to", what, "outbound" to Labels.outbound(to))
    }

    private fun layer(l: HistoryLayer): String = when (l) {
        HistoryLayer.Device -> tr(S.device_settings_changed)
        HistoryLayer.Overlays -> tr(S.temporary_changes_updated)
        HistoryLayer.BaseDir -> tr(S.rule_set_directory_changed)
        HistoryLayer.Managed -> tr(S.subscription_url_changed)
        HistoryLayer.Config -> tr(S.configuration_changed)
        is HistoryLayer.Unknown -> l.raw
    }

    /** Who made a version, when that says more than its source: the kernel's own names
     * (`startup`, `expiry`, `rollback to 3`) say nothing the source does not. */
    fun who(e: HistoryEntry): String? {
        val actor = e.actor.orEmpty()
        if (e.account.isNullOrEmpty() && (actor == "startup" || actor == "expiry" || actor.startsWith("rollback to "))) return null
        return LogEvent.who(actor, e.account)
    }

    /** What the kernel found wrong with a configuration's text, and where, both from 1. */
    data class Problem(val line: Int, val column: Int, val message: String)

    /** What [error] says is wrong with a text; empty when it is about something else. */
    fun problems(error: RpcError): List<Problem> {
        val found = error.data?.let { runCatching { RivuletJson.decodeFromJsonElement(InvalidConfig.serializer(), it) }.getOrNull() } ?: return emptyList()
        // In the kernel's own words: the table has one phrase for all of them.
        return found.diagnostics.map { d -> Problem(d.line.toInt(), d.column.toInt(), if (d.path.isEmpty()) d.message else "${d.path}: ${d.message}") }
    }

    /** Where [line] and [column] are in [text], as near as there is. */
    fun offset(text: String, line: Int, column: Int): Int {
        var start = 0
        repeat(line - 1) { start = text.indexOf('\n', start).takeIf { it >= 0 }?.plus(1) ?: return text.length }
        val end = text.indexOf('\n', start).takeIf { it >= 0 } ?: text.length
        return (start + column - 1).coerceIn(start, end)
    }

    /** Whether the file on disk differs from what the kernel loaded; a trailing newline an
     * editor adds or drops is not a change. */
    fun fileChanged(onDisk: String, loaded: String): Boolean = onDisk.trimEnd('\n', '\r') != loaded.trimEnd('\n', '\r')

    @OptIn(ExperimentalSerializationApi::class)
    private val jsonc = Json {
        allowComments = true
        allowTrailingComma = true
    }

    /** JSONC text as a value; null when it does not parse. */
    fun parse(text: String): JsonElement? = runCatching { jsonc.parseToJsonElement(text) }.getOrNull()

    /** What a configuration holds, counted for its overview. */
    data class Contents(
        val sources: Int = 0,
        val nodes: Int = 0,
        val groups: Int = 0,
        val rules: Int = 0,
        val ruleSets: Int = 0,
        val endpoints: Int = 0,
        val dnsServers: Int = 0,
        val sourceNames: List<String> = emptyList(),
        /** The one that supplies the whole of it, a source as well. */
        val provider: String? = null,
        val groupNames: List<String> = emptyList(),
        val endpointNames: List<String> = emptyList(),
        /** Only the host, never an address containing credentials. */
        val managed: String? = null,
    )

    /** [brought] says how many nodes a subscription brought: they are the configuration's as much
     * as those it lists. */
    fun contents(config: JsonElement?, catalog: Catalog, provider: String? = null, brought: (String) -> Int = { 0 }): Contents = Contents(
        sources = (config["subscriptions"].array?.size ?: 0) + if (provider == null) 0 else 1,
        nodes = Profile.nodes(config).count { catalog.role(it["type"].string.orEmpty()) == Catalog.Role.Node } +
            config["subscriptions"].array.orEmpty().mapNotNull(Profile::name).sumOf(brought),
        groups = Profile.groups(config).size,
        rules = Profile.rules(config).size,
        ruleSets = config["rule_sets"].array?.size ?: 0,
        endpoints = Profile.endpoints(config).size,
        dnsServers = config["dns"]["servers"].array?.size ?: 0,
        provider = provider,
        sourceNames = config["subscriptions"].array.orEmpty().mapNotNull(Profile::name),
        groupNames = Profile.groups(config).mapNotNull(Profile::name),
        endpointNames = Profile.endpoints(config).mapNotNull(Profile::name),
        managed = config["managed"]["url"].string?.let(ImportPlan::host),
    )

    /** A provider's format by name. */
    fun format(f: ConfigImportFormat?): String? = when (f) {
        null -> null
        ConfigImportFormat.Rivulet -> "Rivulet"
        ConfigImportFormat.Clash -> "Clash"
        ConfigImportFormat.SingBox -> "sing-box"
        ConfigImportFormat.Surge -> "Surge"
        else -> f.raw
    }

    /** `更新失败：超时 · 4 分钟后重试`. */
    fun managedFailure(f: ManagedFailure, nowMs: Long): String =
        tr(S.update_failed_retrying, RuleSetText.shortError(null, f.category), Format.until(f.nextAttemptMs, nowMs))

    /** Items the provider's profile had that could not be taken. */
    fun skipped(m: ManagedStatus): Int {
        val r = m.report ?: return 0
        return (r.items.filter { it.status == ConfigImportStatus.Skipped }.map { it.location } + r.geoRules.map { it.location }).toSet().size
    }
}
