package dev.rivulet.app.model

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.Explanation
import dev.rivulet.app.logic.FlowRow
import dev.rivulet.app.logic.HostPort
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.Reroute
import dev.rivulet.app.logic.RuleDraft
import dev.rivulet.app.logic.RuleOrigin
import dev.rivulet.app.logic.RuleText
import dev.rivulet.control.Explain
import dev.rivulet.control.Methods
import dev.rivulet.control.call

/** A rule put together: what it is about, picked or typed, and where that goes (the macOS App's
 * `RuleAdding`). */
data class RuleAdding(
    val what: What = What.Site,
    val typed: String = "",
    /** It goes before the rule that takes the connections now, wherever that is. */
    val follows: Boolean = true,
    /** It joins the rules above that place and not the ones under it. */
    val under: Boolean = false,
    /** The place that changes nothing else, when it is known; past the end, after all rules. */
    val natural: Int? = null,
    val sites: List<Choice>? = null,
    val apps: List<Choice>? = null,
    /** What was chosen or typed for the others, there again when one of them is turned back to. */
    val aside: Map<What, About> = emptyMap(),
) {
    data class About(val typed: String, val rows: List<RuleDraft.Row>, val at: Int?)

    /** Whether anything was typed, or chosen for one turned away from. */
    val begun: Boolean get() = typed.isNotEmpty() || aside.values.any { about -> about.rows.any { it.values.isNotEmpty() } }

    enum class What(private val localized: () -> String) {
        Site({ Phrase.kind("site") }), App({ Phrase.kind("app") }), RuleSet({ Phrase.kind("rule_set") }), Protocol({ tr(S.protocol) }),

        /** Any conditions at all. */
        Other({ "" });

        val label: String get() = localized()

        companion object {
            /** The usual ones. */
            val usual = listOf(Site, App, RuleSet, Protocol)
        }
    }

    /** Something lately connected, to choose instead of typing it. */
    data class Choice(
        val title: String,
        val value: String,
        /** The first rule its connections took; null for the default. */
        val taken: Int?,
    ) {
        /** What the condition says of it, when that is not the title. */
        val detail: String? get() = value.takeIf { it != title }
    }

    /** A kind of connection people ask for by name. What the kernel cannot tell a connection to be
     * goes by its port, and says so. */
    data class Known(val title: String, val row: RuleDraft.Row) {
        /** `端口 22`. */
        val detail: String? get() = if (row.field == "port") tr(S.port_value, row.values.joinToString(Format.listSeparator)) else null

        companion object {
            val all: List<List<Known>> get() = listOf(
                RuleText.protocols.map { Known(RuleText.shown("protocol", it), RuleDraft.Row(field = "protocol", text = it)) },
                RuleText.networks.map { Known(if (it == "icmp") "ping" else RuleText.shown("network", it), RuleDraft.Row(field = "network", text = it)) },
                listOf("SSH" to "22", tr(S.remote_desktop) to "3389", tr(S.mail) to "25, 110, 143, 465, 587, 993, 995").map { (title, ports) -> Known(title, RuleDraft.Row(field = "port", text = ports)) },
            )
        }
    }
}

/** Opens an empty rule: at [at], or before the rule it takes over from. */
fun RulesModel.add(at: Int? = null, under: Boolean = false) {
    begin(RuleDraft(), at, RuleAdding(follows = at == null, under = under))
    suggest()
}

/** Opens one for what the search looked up, which only lacks where it goes. */
fun RulesModel.addDestination() {
    val target = destination ?: return
    val at = (explanation ?: return).takenAt ?: list.size
    val host = HostPort.split(target).first
    val row = if (Reroute.isIP(host)) RuleDraft.Row(field = "ip_cidr", text = single(host)) else RuleDraft.Row(field = "domain", text = host)
    begin(RuleDraft(rows = listOf(row)), at, RuleAdding(RuleAdding.What.Other, natural = at), RuleEditing.Lookup(target, null))
}

/** Opens one for the app [pkg], before the rule at [at] that has it now. */
fun RulesModel.addApp(pkg: String, at: Int) {
    begin(RuleDraft(rows = listOf(RuleDraft.Row(field = "package_name", text = pkg))), at, RuleAdding(RuleAdding.What.App, natural = at))
    suggest()
}

private fun RulesModel.begin(draft: RuleDraft, at: Int?, adding: RuleAdding, lookup: RuleEditing.Lookup? = null) {
    endDetails()
    this.adding = adding
    original = draft
    editing = RuleEditing(RuleEditing.Kind.New(minOf(at ?: list.size, list.size)), draft, toFile = !store.runs || writes, lookup = lookup, inPlace = true)
    schedulePreview()
}

private fun single(address: String) = if ('/' in address) address else address + if (':' in address) "/128" else "/32"

private fun address(host: String) = Reroute.isIP(host.substringBefore('/'))

/** Hosts as they are pasted, addresses of pages included. */
internal fun hosts(text: String): List<String> = text.lowercase().split(',', '，', '、', ' ', '\n', '\t').mapNotNull { part ->
    val bare = part.substringAfter("://")
    if (Regex("^[\\d.:a-f]+/\\d+$").matches(bare)) return@mapNotNull bare
    HostPort.split(bare.substringBefore('/')).first.trim('.', '*').takeIf { '.' in it || ':' in it }
}

/** Whether what is chosen or typed makes a condition. */
val RulesModel.addable: Boolean get() = adding != null && editing?.draft?.rows.orEmpty().let { rows -> rows.isNotEmpty() && rows.all { it.values.isNotEmpty() } }

/** Takes what is typed for what the rule is about. */
fun RulesModel.type(text: String) {
    val now = adding?.takeIf { !saving && it.typed != text } ?: return
    adding = now.copy(typed = text)
    val rows = when (now.what) {
        RuleAdding.What.Site -> hosts(text).partition(::address).let { (addresses, names) ->
            listOfNotNull(
                names.takeIf { it.isNotEmpty() }?.let { RuleDraft.Row(field = "domain_suffix", text = it.joinToString(", ")) },
                addresses.takeIf { it.isNotEmpty() }?.let { RuleDraft.Row(field = "ip_cidr", text = it.joinToString(", ", transform = ::single)) },
            )
        }
        RuleAdding.What.RuleSet -> listOfNotNull(text.trim().takeIf { it.isNotEmpty() }?.let { RuleDraft.Row(field = "rule_set", text = it) })
        else -> emptyList()
    }
    about(rows)
    if (now.what == RuleAdding.What.Site) ask(rows.firstOrNull()?.values?.firstOrNull())
}

/** Takes something lately connected. */
fun RulesModel.choose(choice: RuleAdding.Choice) {
    val now = adding?.takeIf { !saving } ?: return
    val app = now.what == RuleAdding.What.App
    adding = now.copy(typed = if (app) "" else choice.value)
    about(listOf(RuleDraft.Row(field = if (app) "package_name" else "domain_suffix", text = choice.value)))
    if (now.follows) put(choice.taken)
}

fun RulesModel.choose(known: RuleAdding.Known) {
    if (adding == null || saving) return
    adding = adding?.copy(typed = known.title)
    about(listOf(known.row.copy(id = RuleDraft.Row().id)))
}

fun RulesModel.choose(what: RuleAdding.What) {
    val now = adding?.takeIf { it.what != what && !saving } ?: return
    val back = now.aside[what]
    adding = now.copy(what = what, typed = back?.typed.orEmpty(), aside = now.aside - what + (now.what to RuleAdding.About(now.typed, editing?.draft?.rows.orEmpty(), now.natural)))
    about(back?.rows ?: if (what == RuleAdding.What.Other) listOf(RuleDraft.Row()) else emptyList())
    if (back == null) return
    if (now.follows) put(back.at)
    if (what == RuleAdding.What.Site) ask(back.rows.firstOrNull()?.values?.firstOrNull())
}

/** The condition of the apps chosen, begun when there is none: what the apps' page changes. */
fun RulesModel.appsRow(): Long {
    editing?.draft?.rows?.firstOrNull { it.field == "package_name" }?.let { return it.id }
    val row = RuleDraft.Row(field = "package_name")
    update { it.copy(draft = it.draft.copy(rows = listOf(row))) }
    return row.id
}

/** The apps chosen changed: before the first rule that has one of them now. */
internal fun RulesModel.placeApps() {
    val now = adding?.takeIf { it.follows } ?: return
    val chosen = editing?.draft?.rows.orEmpty().flatMap { it.values }
    put(now.apps.orEmpty().filter { it.value in chosen }.mapNotNull { it.taken }.minOrNull())
}

/** [rows] is what the rule is about: names and addresses side by side take what is either. */
private fun RulesModel.about(rows: List<RuleDraft.Row>) {
    placing?.cancel()
    update { it.copy(draft = it.draft.copy(rows = rows, either = rows.size > 1)) }
    commitError = null
    if (adding?.follows == true) put(null)
}

/** Where it goes to change nothing but what it is about: before the rule that has it now. */
private fun RulesModel.ask(host: String?) {
    if (adding?.follows != true || !store.runs || host == null) return
    val target = host.substringBefore('/')
    // Typed letter by letter, it is asked for once.
    placing = later(250) {
        val destination = if (':' in target) "[$target]:443" else "$target:443"
        val record = runCatching { store.connection.call(Methods.routeExplain, Explain(variant = Explain.Variant.Destination(destination))) }.getOrNull() ?: return@later
        if (adding?.follows == true) put(Explanation(record, list.map { it.rule }).takenAt)
    }
}

private fun RulesModel.put(before: Int?) {
    if (editing?.isNew != true) return
    val at = minOf(before ?: list.size, list.size)
    adding = adding?.let { it.copy(natural = if (it.follows) at else it.natural, under = it.under && before == null && !it.follows) }
    update { it.copy(kind = RuleEditing.Kind.New(at)) }
    schedulePreview()
}

/** Puts it somewhere on purpose. */
fun RulesModel.place(at: Int) {
    placing?.cancel()
    adding = adding?.copy(follows = false)
    put(at)
}

/** `第 4 条「cn sites」前面`, `最后`. */
fun RulesModel.placeText(at: Int, appName: (String) -> String): String = list.getOrNull(at)?.let { tr(S.before_rule, at + 1, ruleTitle(it, appName)) } ?: tr(S.at_the_end)

/** What a rule is called, its name or what it asks for. */
fun ruleTitle(o: RuleOrigin, appName: (String) -> String): String = o.name?.takeIf { it.isNotEmpty() } ?: RuleText.tokens(o.rule, appName = appName).joinToString(" · ")

/** The sites and apps connected lately, the latest first. */
private fun RulesModel.suggest() {
    if (!store.runs || !store.status.isOpen) return
    recentJob?.cancel()
    recentJob = launch(tr(S.read_connections_failure)) {
        val rows = RuleFlows.read(store)
        val now = generation
        /** What [key] names, the latest first, each with the first of the rules that take it: before that one it takes them all. */
        fun choices(limit: Int, title: (FlowRow, String) -> String, key: (FlowRow) -> String?) =
            rows.groupBy(key).entries.filter { it.key != null }.take(limit).map { (value, all) ->
                RuleAdding.Choice(title(all.first(), value!!), value, all.mapNotNull { row -> list.firstOrNull { RuleFlows.took(row, it, now) }?.index }.minOrNull())
            }
        val sites = choices(30, { row, name -> row.target?.site?.takeIf { it.key == name }?.name ?: name }) { row ->
            if (row.domain == null || Reroute.isIP(row.host)) null else row.registrable ?: row.host
        }
        val apps = choices(40, { _, pkg -> pkg }) { it.application }
        adding = adding?.copy(sites = sites, apps = apps)
    }
}
