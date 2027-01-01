package dev.rivulet.app.model

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.app.logic.Format
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.rivulet.app.logic.BoundPatch
import dev.rivulet.app.logic.ChangeBase
import dev.rivulet.app.logic.ComponentChange
import dev.rivulet.app.logic.Duration
import dev.rivulet.app.logic.Explanation
import dev.rivulet.app.logic.FirstConnection
import dev.rivulet.app.logic.FlowRow
import dev.rivulet.app.logic.HostPort
import dev.rivulet.app.logic.JsonText
import dev.rivulet.app.logic.PatchChange
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.Profile
import dev.rivulet.app.logic.Reroute
import dev.rivulet.app.logic.RuleDraft
import dev.rivulet.app.logic.RuleLayout
import dev.rivulet.app.logic.RuleNoting
import dev.rivulet.app.logic.RuleOps
import dev.rivulet.app.logic.RuleOrigin
import dev.rivulet.app.logic.RuleText
import dev.rivulet.app.logic.SingleNode
import dev.rivulet.app.logic.question
import dev.rivulet.control.ErrorCode
import dev.rivulet.control.Explain
import dev.rivulet.control.FlowPage
import dev.rivulet.control.FlowScope
import dev.rivulet.control.FlowSort
import dev.rivulet.control.InsightSiteQuery
import dev.rivulet.control.Methods
import dev.rivulet.control.PlanRequest
import dev.rivulet.control.PlanTarget
import dev.rivulet.control.RegistrableRequest
import dev.rivulet.control.RemoveOverlay
import dev.rivulet.control.RouteHits
import dev.rivulet.control.RoutePreview
import dev.rivulet.control.RpcException
import dev.rivulet.control.RuleFinding
import dev.rivulet.control.RuleHit
import dev.rivulet.control.RuleSetMatch
import dev.rivulet.control.RuleSetMatchRequest
import dev.rivulet.control.RuleSetStatus
import dev.rivulet.control.RuleSetType
import dev.rivulet.control.RuleSetUpdate
import dev.rivulet.control.SiteKey
import dev.rivulet.control.array
import dev.rivulet.control.call
import dev.rivulet.control.get
import dev.rivulet.control.string
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject

/** A rule being added, edited or moved, and whether it goes into the file or for how long;
 * [lookup] when it is to send one destination elsewhere. */
data class RuleEditing(
    val kind: Kind, val draft: RuleDraft, val baseline: String = "", val duration: Duration = Duration.Hour, val toFile: Boolean = true,
    val lookup: Lookup? = null,
    /** In the rule's own page, which goes on showing it once it is saved ([RulesModel.open], [RulesModel.add]). */
    val inPlace: Boolean = false,
) {
    val isNew: Boolean get() = kind is Kind.New

    /** The destination (`host:port`) whose route is being changed, the way it goes now, and what it
     * is part of: its registrable domain as the kernel gives it, or a site with several. */
    data class Lookup(val destination: String, val outbound: String?, val registrable: String? = null, val site: Reroute.Site? = null) {
        val host: String get() = HostPort.split(destination).first

        /** The scopes to choose from: a whole domain only when one is known, or both would make the
         * same rule. An address has none. */
        val scopes: List<Reroute.Scope> get() = if (Reroute.isIP(host) || registrable == null && site == null) listOf(Reroute.Scope.Exact) else Reroute.Scope.entries

        fun condition(scope: Reroute.Scope): RuleDraft.Row = when {
            Reroute.isIP(host) -> RuleDraft.Row(field = "ip_cidr", text = if (':' in host) "$host/128" else "$host/32")
            scope == Reroute.Scope.Exact || scope !in scopes -> RuleDraft.Row(field = "domain", text = host)
            else -> RuleDraft.Row(field = "domain_suffix", text = site?.domains?.joinToString(", ") ?: registrable.orEmpty())
        }

        /** What a rule with the condition [row] is for. */
        fun target(row: RuleDraft.Row?): String = if (row?.field != "domain_suffix") host else site?.key ?: "*.$registrable"
    }

    /** The draft as it is applied: a temporary change of a route is called by what it is for, so
     * that it is found again to be taken back. */
    fun named(rules: List<JsonElement>): RuleDraft =
        if (lookup == null || inPlace || toFile || draft.name.isNotBlank()) draft
        else draft.copy(name = Reroute.uniqueName(Reroute.PREFIX + lookup.target(draft.rows.firstOrNull()), rules))

    sealed interface Kind {
        data class New(val at: Int) : Kind

        data class Edit(val index: Int) : Kind

        data class Move(val from: Int, val to: Int) : Kind
    }

    /** The edit after the rules in effect went from [before] to [after]: at the rule it is of, or
     * null when that rule is no longer there. */
    fun moved(before: List<RuleOrigin>, after: List<RuleOrigin>): RuleEditing? {
        fun now(i: Int): Int? = before.getOrNull(i)?.let { o ->
            after.indices.filter { after[it].rule == o.rule }.minByOrNull { kotlin.math.abs(it - i) }
        }
        return when (kind) {
            is Kind.New -> copy(kind = Kind.New(minOf(kind.at, after.size)))
            is Kind.Edit -> now(kind.index)?.let { copy(kind = Kind.Edit(it)) }
            is Kind.Move -> now(kind.from)?.let { copy(kind = Kind.Move(it, kind.to.coerceIn(after.indices))) }
        }
    }
}

/** Whether a destination has answered since its route was changed. */
data class Verification(val target: String, val since: Long, val checking: Boolean = false, val looked: Boolean = false, val outbound: String? = null)

/**
 * The rules page's data (the macOS App's `RulesModel`): the rules in effect and where each comes
 * from, their counts, the kernel's findings, the rule sets, the search and its answer, and the
 * rule being edited.
 */
class RulesModel(val store: KernelStore, private val scope: CoroutineScope, private val clock: () -> Long = System::currentTimeMillis) {
    var list: List<RuleOrigin> by mutableStateOf(emptyList())
        private set

    /** The rules as the file lays them out, by the position in effect. */
    var layout: RuleLayout by mutableStateOf(RuleLayout())
        private set

    /** A rule was moved here and the kernel has not said so yet: this is the generation it had before. */
    private var moving: Long? by mutableStateOf(null)

    /** Another can be moved once the last one is. */
    val still: Boolean get() = moving == null

    /** `route.final`. */
    var final: String? by mutableStateOf(null)
        private set
    var hits: RouteHits? by mutableStateOf(null)
        private set

    /** What is known of each rule goes with it when rules move, until the kernel says it anew: by
     * what the rule is, see [RuleLayout.ids]. */
    private var counts: Map<Int, RuleHit> by mutableStateOf(emptyMap())
    private var found: Map<Int, RuleFinding> by mutableStateOf(emptyMap())

    /** The most any rule matched. */
    var topHits by mutableLongStateOf(1)
        private set

    /** Rules the kernel says can never match, by effective position. */
    val shadowed: Map<Int, RuleFinding> get() = layout.ids.withIndex().mapNotNull { (i, id) -> found[id]?.let { i to it } }.toMap()
    var ruleSets: List<RuleSetStatus> by mutableStateOf(emptyList())
        private set
    var updating: Set<String> by mutableStateOf(emptySet())
        private set
    var loaded by mutableStateOf(false)
        private set

    /** When the counts and countdowns were last read. */
    var now by mutableLongStateOf(clock())
        private set

    var search by mutableStateOf("")
        private set

    /** The search as a destination, what the kernel says about it and which rule sets have it. */
    var destination: String? by mutableStateOf(null)
        private set
    var explanation: Explanation? by mutableStateOf(null)
        private set
    var inSets: RuleSetMatch? by mutableStateOf(null)
        private set
    var queryError: String? by mutableStateOf(null)
        private set

    /** The file's, or what a provider's will have once it is the user's own ([ChangeBase]). */
    private var file: JsonElement = JsonNull
    internal val fileRules: List<JsonElement> get() = file["rules"].array.orEmpty()
    private var effective: JsonElement = JsonNull
    private var provided = false

    /** Whether a rule can be changed there. */
    var fromFile by mutableStateOf(false)
        private set
    internal var generation: Long? by mutableStateOf(null)
        private set

    var editing: RuleEditing? by mutableStateOf(null)
        internal set
    var preview: RoutePreview? by mutableStateOf(null)
        private set
    var previewError: String? by mutableStateOf(null)
        private set
    var committing by mutableStateOf(false)
        internal set
    var commitError: String? by mutableStateOf(null)
        internal set

    /** The rule set being added or edited. */
    var setEditor: RuleSetEditor? by mutableStateOf(null)
        internal set

    // The page of one rule, see RuleDetails.kt, RuleComments.kt and RuleAddition.kt.

    /** The draft as it was opened. */
    var original: RuleDraft? by mutableStateOf(null)
        internal set

    /** The rule as it was when its page opened. */
    internal var opened: RuleOrigin? = null

    /** The rule was changed elsewhere while it was here: what is typed cannot be saved over that. */
    var stale by mutableStateOf(false)
        internal set

    /** What was saved here is being taken back. */
    internal var takingBack = false

    /** The changes were given up a moment ago. */
    var restored by mutableStateOf(false)
        internal set

    /** The latest connections that went by the rule that shows; null until read. */
    var recent: List<FlowRow>? by mutableStateOf(null)
        internal set

    /** A comment above or below rules, while it is written. */
    var noting: RuleNoting? by mutableStateOf(null)
        internal set
    var notingBusy by mutableStateOf(false)
        internal set

    /** The rule being added, while it is put together. */
    var adding: RuleAdding? by mutableStateOf(null)
        internal set

    /** Asks whether to save what is changed; what goes on once that is said. */
    var leaving: (() -> Unit)? by mutableStateOf(null)
        internal set

    /** What goes on once it is saved. */
    internal var after: (() -> Unit)? = null

    /** The rule matches everything that reaches it: saving waits for a yes. */
    var confirmingAll: Saving? by mutableStateOf(null)
        internal set

    /** What was just done, told once at the foot of the page. */
    var said: Said? by mutableStateOf(null)

    /** What the system kept of a page when it ended the app ([pack]), until the rules are known. */
    internal var kept: KeptRule? by mutableStateOf(null)
    internal var recentJob: Job? = null
    internal var placing: Job? = null
    internal var restoring: Job? = null

    /** The destination last sent elsewhere, and what a new connection to it showed. */
    var verification: Verification? by mutableStateOf(null)
        private set

    private var queryJob: Job? = null
    private var previewJob: Job? = null

    /** What [preview] is of. */
    private var previewed: BoundPatch? = null

    suspend fun load() {
        val sets = scope.async { loadRuleSets() }
        // Counts and findings are by position: the rules they are of come first.
        loadConfig()
        listOf(scope.async { loadHits() }, scope.async { loadFindings() }, sets).forEach { it.await() }
        loaded = true
        if (destination != null) query()
    }

    internal suspend fun loadConfig() {
        // Nothing else reads a configuration that is not in use for its store.
        if (!store.runs) store.loadConfig()
        val v = runCatching { store.connection.call(Methods.configGet) }.getOrNull() ?: return
        if (v.generation == moving) return
        val before = list
        val old = generation
        val base = ChangeBase(v)
        list = RuleOrigin.list(v.config, base.config, v.overlays)
        file = base.config
        effective = v.config
        provided = base.provided
        fromFile = v.file.fromFile && base.rulesKnown
        generation = v.generation
        final = v.config["final"].string
        val laid = RuleLayout(RuleLayout.identify(list, before, layout.ids), v.ruleBlocks.orEmpty(), v.ruleComments.orEmpty(), layout)
        if (laid != layout || laid.ids != layout.ids) layout = laid
        if (old != v.generation) editing?.let { if (!it.inPlace) editing = it.moved(before, list) else if (!committing) settle() }
        settleNote()
        kept?.let(::restore)
        setEditor?.settle()
        if (!store.runs) ruleSets = declared(v.config)
    }

    /** Shows a rule at its new place, until the kernel says the same. */
    internal fun arrange(from: Int, to: RuleLayout.Place) {
        moving = generation
        layout = layout.moving(from, to)
        list = list.toMutableList().apply { add(minOf(to.at, size - 1), removeAt(from)) }.mapIndexed { i, o -> o.copy(index = i) }
    }

    /** The kernel has moved it, or has not. */
    internal suspend fun arranged() {
        moving = null
        load()
    }

    /** The rule sets a configuration that is not in use names: none is loaded for it. */
    private fun declared(config: JsonElement): List<RuleSetStatus> = config["rule_sets"].array.orEmpty().mapNotNull { set ->
        RuleSetStatus(
            entries = 0, format = set["format"].string.orEmpty(), name = Profile.name(set) ?: return@mapNotNull null,
            source = (set["url"].string ?: set["path"].string).orEmpty(), type = RuleSetType.of(set["type"].string ?: "remote"),
        )
    }

    /** Keeps read what moves while the configuration stays, for the list and for the page of one
     * rule alike: the counts, every few seconds. The rule sets say by an event that they changed,
     * which none hears whose app was away. */
    suspend fun follow() {
        if (!store.runs) return
        loadRuleSets()
        while (true) {
            loadHits()
            delay(HITS_EVERY_MS)
        }
    }

    suspend fun loadHits() {
        if (!store.runs) return
        val before = shown?.let(::hit)?.hits
        // Older kernels have no counts; the rows stay without them.
        runCatching { store.connection.call(Methods.routeHits) }.getOrNull()?.let { h ->
            // A rule's count is by its name, which follows it, or by its position when it has none.
            val named = h.rules.asReversed().filter { it.name != null }.associateBy { it.name }
            val placed = h.rules.asReversed().filter { it.name == null }.associateBy { it.index.toInt() }
            counts = list.zip(layout.ids).mapNotNull { (o, id) -> (if (o.name != null) named[o.name] else placed[o.index])?.let { id to it } }.toMap()
            topHits = maxOf(1, h.final.hits, h.rules.maxOfOrNull { it.hits } ?: 0)
            hits = h
            // What it matched since stands under the count.
            if (recent != null && shown?.let(::hit)?.hits != before) loadRecent(again = true)
        }
        now = clock()
    }

    /** An empty patch checks the configuration as it is: what is left are its findings. */
    private suspend fun loadFindings() {
        val p = runCatching { store.connection.call(Methods.configPlan, PlanRequest(variant = PlanRequest.Variant.Patch("[]"), target = if (store.runs) null else PlanTarget.Write)) }.getOrNull() ?: return
        found = p.findings.filter { it.policy == "route" }.mapNotNull { f -> layout.ids.getOrNull(f.rule.toInt())?.let { it to f } }.toMap()
    }

    private suspend fun loadRuleSets() {
        if (!store.runs) return
        runCatching { store.connection.call(Methods.ruleSetList) }.getOrNull()?.let {
            ruleSets = it
            store.readRuleSets(it)
        }
        now = clock()
    }

    // MARK: Reading

    /** The rule's count. */
    fun hit(o: RuleOrigin): RuleHit? = layout.ids.getOrNull(o.index)?.let(counts::get)

    /** The rows shown: every rule, or those whose text has the search in it. A destination does not
     * filter; it marks the rule it reaches. */
    val visible: List<RuleOrigin>
        get() {
            val q = search.trim().lowercase()
            if (q.isEmpty() || destination != null) return list
            return list.filter { "${it.name.orEmpty()} ${RuleText.conditions(it.rule)} ${RuleText.target(it.rule)} ${layout.comment(it.index).orEmpty()}".lowercase().contains(q) }
        }

    /** The rule the searched destination reaches; null for `route.final` or no search. */
    val matchedIndex: Int? get() = explanation?.matched?.index

    // MARK: Searching

    fun search(text: String) {
        if (text == search) return
        search = text
        // Where a destination goes, only the one in use says.
        destination = if (store.runs) RuleText.destination(text) else null
        explanation = null
        inSets = null
        queryError = null
        queryJob?.cancel()
        resolving = false
        submitted = false
        if (destination != null) {
            queryJob = scope.launch {
                delay(250)
                query()
            }
        }
    }

    /** A rule asks for the addresses of the searched name, which only [resolveSearch] looks up. */
    val needsResolution: Boolean get() = (explanation?.verdict as? Explanation.Verdict.Pending)?.need == "resolve"

    /** The searched name is being looked up. */
    var resolving by mutableStateOf(false)
        private set

    /** Submitted before it was known whether the name has to be looked up. */
    private var submitted = false
    private var queries = 0

    /** Goes on past the rule that needs addresses. Typing sends no DNS query, this does. */
    fun resolveSearch() {
        if (destination == null || resolving) return
        if (!needsResolution) {
            submitted = explanation == null
            return
        }
        queryJob?.cancel()
        resolving = true
        queryJob = scope.launch { query(resolve = true) }
    }

    private suspend fun query(resolve: Boolean = false) {
        val d = destination ?: return
        // The latest question's answer stands, whichever comes last.
        val mine = ++queries
        val host = HostPort.split(d).first
        val answer = runCatching { store.connection.call(Methods.routeExplain, Explain(variant = Explain.Variant.Destination(d), resolve = true.takeIf { resolve })) }
        currentCoroutineContext().ensureActive()
        if (mine != queries || destination != d) return
        resolving = false
        queryError = answer.exceptionOrNull()?.let(KernelStore::message)
        answer.onSuccess { explanation = Explanation(it, list.map { o -> o.rule }) }
        val again = submitted && needsResolution
        submitted = false
        if (again) return resolveSearch()
        val sets = runCatching { store.connection.call(Methods.ruleSetMatch, RuleSetMatchRequest(target = host)) }.getOrNull()
        if (mine == queries && destination == d) inSets = sets
    }

    // MARK: Actions

    /** Takes back the temporary modification that put this rule here. */
    fun revoke(o: RuleOrigin) {
        val overlay = o.overlay ?: return
        scope.launch {
            try {
                store.connection.call(Methods.overlayRemove, RemoveOverlay(actor = KernelStore.ACTOR, id = overlay.id))
            } catch (e: Exception) {
                store.actionError = tr(S.undo_failed_reason, KernelStore.message(e))
            }
        }
    }

    fun editSet(name: String?) {
        setEditor = RuleSetEditor(this, name, scope)
    }

    /** Asks the kernel to download these rule sets again; all remote ones when null. */
    fun update(tags: List<String>?) {
        val names = tags ?: ruleSets.filter { it.type == RuleSetType.Remote }.map { it.name }
        updating = updating + names
        scope.launch {
            try {
                ruleSets = store.connection.call(Methods.ruleSetUpdate, RuleSetUpdate(names = tags))
            } catch (e: Exception) {
                store.actionError = tr(S.rule_set_update_failed, KernelStore.message(e))
            }
            updating = updating - names.toSet()
            now = clock()
        }
    }

    // MARK: Editing

    /** What the configuration itself has to send connections to: the groups, then the rest by name. */
    val outbounds: List<String> get() = store.groups.let { groups -> groups + store.summary.types.keys.filter { it !in groups }.sorted() }

    /** Where a rule can send connections: those, then the nodes of each subscription. */
    val exits: List<Pair<String, List<String>>>
        get() {
            val own = outbounds
            val (groups, others) = own.partition(store.groups::contains)
            return listOf(GROUPS to groups, OTHERS to others) +
                store.summary.subscriptions.map { s -> s to store.nodesOf(s).filter { it !in own } }.filter { it.second.isNotEmpty() }
        }

    /** [draft]'s rule as [place] puts it into the configuration, along with the group it goes to
     * when the file has none: the one a node of a subscription needs, or a temporary one. */
    private fun placed(draft: RuleDraft, place: (JsonElement) -> PatchChange): PatchChange {
        if (draft.action != RuleDraft.Action.Route) return place(draft.rule)
        val tag = draft.outbound
        val node = store.sourceOf(tag)?.takeIf { tag !in store.summary.types && tag !in store.groups }?.let { SingleNode(tag, it) }
        val to = if (node == null) tag else node.existing(file) ?: node.existing(effective)
            ?: node.name(store.summary.types.keys + store.groups + store.summary.subscriptions.flatMap { store.nodesOf(it) + it })
        val missing = to !in Profile.groups(file).map(Profile::name)
        // Also for a temporary change: another one that has the group may be taken back first.
        val group = if (!missing) null else node?.group(to) ?: Profile.group(to, effective)?.let { ComponentChange.op("upsert", "groups", to, it) }
        val change = place(draft.copy(outbound = to).rule)
        return if (group == null) change else PatchChange(listOf(group) + change.overlay, change.write?.let { listOf(group) + it })
    }

    /** A new rule at [at], by default at the end: first match wins, so a rule at
     * the end changes nothing above it. */
    fun beginNew(at: Int? = null) {
        val d = RuleDraft(rows = listOf(RuleDraft.Row()), outbound = store.directOutbound.orEmpty())
        start(RuleEditing(RuleEditing.Kind.New(minOf(at ?: list.size, list.size)), d, JsonText.canonical(d.rule)))
    }

    /**
     * A new rule for the app [pkg], seen in the connection [row]: in front of the rule that routes
     * the connection now, or it would change nothing. [ready] is called with the draft in place.
     */
    fun beginForApp(pkg: String, row: FlowRow, ready: () -> Unit) {
        scope.launch {
            // The rules page may not have been open yet, or the rules have changed since.
            loadConfig()
            val now = runCatching { Explanation(store.connection.call(Methods.routeExplain, row.question), list.map { it.rule }) }.getOrNull()
            addApp(pkg, before(now))
            ready()
        }
    }

    /**
     * Sends the connection [row]'s destination elsewhere: a rule for its host in front of the one
     * that routes it now, for a while unless the file is picked. [ready] is called with the draft in
     * place.
     */
    fun beginReroute(row: FlowRow, ready: () -> Unit) {
        scope.launch {
            loadConfig()
            val now = runCatching { Explanation(store.connection.call(Methods.routeExplain, row.question), list.map { it.rule }) }.getOrNull()
            reroute(RuleEditing.Lookup(row.targetAddress, row.outbound.ifEmpty { null }, row.registrable ?: registrable(row.targetAddress)), now)
            ready()
        }
    }

    /** The same for the searched destination, whose route the page shows. */
    fun beginReroute(ready: () -> Unit) {
        val e = explanation ?: return
        val target = destination ?: return
        scope.launch {
            reroute(RuleEditing.Lookup(target, (e.verdict as? Explanation.Verdict.Route)?.outbound, registrable(target)), e)
            ready()
        }
    }

    // MARK: A site another way

    /** The site or host [site], called [name], was just sent another way: to the outbound [to],
     * or blocked with none, for the [duration], or for good. [rule] is what its temporary rule is
     * found by ([Reroute.target]). */
    data class Sent(val site: String, val name: String, val to: String?, val duration: Duration?, val rule: String = site) {
        fun said(outbound: (String) -> String): String = when {
            to == null && duration == null -> Phrase.message("reroute_blocked_always", "target" to name)
            to == null -> Phrase.message("reroute_blocked", "target" to name, "duration" to duration!!.label)
            duration == null -> Phrase.message("rerouted_always", "target" to name, "outbound" to outbound(to))
            else -> Phrase.message("rerouted", "target" to name, "outbound" to outbound(to), "duration" to duration.label)
        }
    }

    /** Told once, with the way back from a temporary one. */
    var sent: Sent? by mutableStateOf(null)

    /** The site being sent another way, or back. */
    var sending: String? by mutableStateOf(null)
        private set

    /** Whether a site can be sent another way: by the rules of now, which are ours to change. */
    val sends: Boolean get() = store.runs && store.status.isOpen && !store.followed

    /**
     * Sends all of [site] by [to] for an hour, in place of what sent it another way before: the
     * temporary rule [beginReroute] would make, in front of the one that routes it now. [row] is a
     * connection to it, [domains] what it is known to use, which else the kernel is asked for.
     */
    fun send(site: SiteKey, to: String, domains: List<String>? = null, row: FlowRow? = null) = moving(site.key, tr(S.couldn_t_change_route)) {
        val all = domains ?: runCatching { store.connection.call(Methods.insightSite, InsightSiteQuery(site = site.key)) }.getOrNull()?.domains.orEmpty()
        val whole = Reroute.Site(site, all)
        takeBack(site.key)
        val destination = row?.targetAddress ?: "${whole.domains.first()}:443"
        val lookup = RuleEditing.Lookup(destination, null, site = whole)
        val question = row?.question ?: Explain(variant = Explain.Variant.Destination(destination))
        val draft = RuleDraft(rows = listOf(lookup.condition(Reroute.Scope.Domain)), outbound = to)
        anew {
            val now = runCatching { Explanation(store.connection.call(Methods.routeExplain, question), list.map { it.rule }) }.getOrNull()
            val e = RuleEditing(RuleEditing.Kind.New(before(now)), draft, toFile = false, lookup = lookup)
            store.apply(bound(change(e)!!, false), e.duration, note(e.copy(draft = draft.copy(name = whole.name))))
        }
        sent = Sent(site.key, site.name ?: site.key, to, Duration.Hour)
    }

    /** Has the site go as the rules say again, without the temporary [rule] for it. */
    fun sendBack(site: String, rule: String = site) = moving(site, tr(S.couldn_t_switch_back)) { takeBack(rule) }

    /** Has the way that [overlay] gave a site stay: its rule goes into the configuration in place of
     * the temporary one, in one change. */
    fun keep(overlay: Long, site: SiteKey) = moving(site.key, tr(S.not_written_to_configuration)) {
        var to = ""
        val kept = anew {
            val o = list.firstOrNull { it.overlay?.id == overlay && it.name?.startsWith(Reroute.PREFIX) == true } ?: return@anew false
            if (!fromFile) error(tr(S.can_t_edit_this_configuration))
            val draft = RuleDraft.of(o.rule).copy(name = Reroute.uniqueName(o.name!!.removePrefix(Reroute.PREFIX), list.map { it.rule }))
            to = draft.outbound
            // One of the same conditions, kept earlier, goes there now instead of being hidden.
            fun conditions(rule: JsonElement) = JsonObject((rule as JsonObject) - "name" - "to")
            val same = list.getOrNull(o.index + 1)?.takeIf { it.fileIndex != null && !it.disabled && conditions(it.rule) == conditions(o.rule) }
            if (same == null) store.apply(bound(placed(draft) { RuleOps.insert(list, fileRules, o.index, it) }, true), note = tr(S.add_named_rule, draft.name), replaces = overlay)
            else store.apply(bound(placed(RuleDraft.of(same.rule).copy(outbound = to)) { RuleOps.replace(list, fileRules, same.index, it) }, true), note = tr(S.edit_rule, same.name ?: draft.name), replaces = overlay)
        }
        if (kept) sent = Sent(site.key, site.name ?: site.key, to, null)
    }

    private fun moving(site: String, failed: String, change: suspend () -> Unit) {
        if (sending != null) return
        sending = site
        scope.launch {
            try {
                change()
                loadConfig()
            } catch (e: Exception) {
                store.actionError = "$failed${Format.colon}${KernelStore.message(e)}"
            }
            sending = null
        }
    }

    /** Makes a change of the configuration as it is now, and once more when that has just changed. */
    private suspend fun anew(change: suspend () -> Boolean): Boolean {
        loadConfig()
        return try {
            change()
        } catch (e: RpcException) {
            if (e.code != ErrorCode.GENERATION_CONFLICT) throw e
            loadConfig()
            change()
        }
    }

    private suspend fun takeBack(site: String) =
        store.connection.call(Methods.overlayList).filter { Reroute.target(it) == site }.forEach { remove(it.id) }

    /** One that is gone already is as good: making a provider's configuration the user's own ends them. */
    private suspend fun remove(overlay: Long) {
        try {
            store.connection.call(Methods.overlayRemove, RemoveOverlay(actor = KernelStore.ACTOR, id = overlay))
        } catch (e: RpcException) {
            if (e.code != ErrorCode.NOT_FOUND) throw e
        }
    }

    /** The registrable domain of a destination no connection told it for, from the kernel. */
    private suspend fun registrable(destination: String): String? {
        val host = HostPort.split(destination).first
        if (Reroute.isIP(host)) return null
        return runCatching { store.connection.call(Methods.domainRegistrable, RegistrableRequest(listOf(host))) }.getOrNull()?.firstOrNull()?.registrableDomain
    }

    /** The place in front of what decides [now], and of every rule when that is not known. */
    private fun before(now: Explanation?): Int = minOf(now?.takenAt ?: if (now?.matched == null) 0 else list.size, list.size)

    private fun reroute(lookup: RuleEditing.Lookup, now: Explanation?) {
        val direct = store.directOutbound.orEmpty()
        val d = RuleDraft(
            rows = listOf(lookup.condition(Reroute.Scope.Exact)),
            outbound = if (lookup.outbound != direct) direct else final?.takeIf { it != direct } ?: store.groups.firstOrNull() ?: direct,
        )
        start(RuleEditing(RuleEditing.Kind.New(before(now)), d, JsonText.canonical(d.rule), toFile = false, lookup = lookup))
    }

    /** Looks for a new connection to [verification]'s destination that got an answer. */
    fun verify() {
        val v = verification?.takeIf { !it.checking } ?: return
        verification = v.copy(checking = true)
        scope.launch {
            val found = listOf(FlowPage(limit = 100, scope = FlowScope.Active, sort = FlowSort.Rate), FlowPage(limit = 100, scope = FlowScope.Closed, sinceMs = v.since))
                .firstNotNullOfOrNull { page ->
                    runCatching { store.connection.call(Methods.flowsList, page) }.getOrNull()?.let { FirstConnection.observed(it.flows, v.since, v.target) }
                }
            if (verification?.since == v.since) verification = v.copy(looked = true, outbound = found?.route?.outbound)
        }
    }

    fun beginEdit(index: Int) {
        val o = list.getOrNull(index) ?: return
        val d = RuleDraft.of(o.rule)
        start(RuleEditing(RuleEditing.Kind.Edit(index), d, JsonText.canonical(d.rule)))
    }

    fun beginMove(from: Int, to: Int) {
        val o = list.getOrNull(from) ?: return
        if (!removable(o) || from == to || to !in list.indices) return
        start(RuleEditing(RuleEditing.Kind.Move(from, to), RuleDraft.of(o.rule)))
    }

    private fun start(e: RuleEditing) {
        endDetails()
        editing = e
        commitError = null
        schedulePreview()
    }

    fun update(transform: (RuleEditing) -> RuleEditing) {
        val e = editing ?: return
        val next = transform(e)
        editing = next
        if (next.draft != e.draft || next.toFile != e.toFile) schedulePreview()
    }

    fun updateDraft(transform: (RuleDraft) -> RuleDraft) {
        val before = editing?.draft
        update { it.copy(draft = transform(it.draft)) }
        if (editing?.draft != before) {
            restored = false
            commitError = null
            if (adding?.what == RuleAdding.What.App && editing?.draft?.rows != before?.rows) placeApps()
        }
    }

    /** The change being edited, or null while there is none. */
    fun change(e: RuleEditing): PatchChange? = when (val k = e.kind) {
        is RuleEditing.Kind.New -> placed(e.named(list.map { it.rule })) { RuleOps.insert(list, fileRules, k.at, it, e.draft.comment.ifBlank { null }, adding?.under == true) }
        is RuleEditing.Kind.Edit -> {
            val comment = e.draft.comment.takeIf { e.inPlace && it != original?.comment }
            if (k.index !in list.indices || JsonText.canonical(e.draft.rule) == e.baseline && comment == null) null
            else placed(e.draft) { RuleOps.replace(list, fileRules, k.index, it, comment) }
        }
        is RuleEditing.Kind.Move -> RuleOps.move(list, fileRules, k.from, k.to)
    }

    /** Whether leaving would lose something typed: a new or edited rule whose draft differs from
     * what it started as. A move is only confirmed here, so leaving it loses nothing. */
    fun unsaved(e: RuleEditing): Boolean = e.kind !is RuleEditing.Kind.Move && JsonText.canonical(e.draft.rule) != e.baseline

    /** What is wrong with the draft, in words. */
    fun problem(e: RuleEditing): String? {
        if (e.kind is RuleEditing.Kind.Move) return null
        store.ended?.let { if (e.inPlace) return it }
        if (stale) return tr(S.rule_changed_elsewhere)
        val others = list.mapNotNull { it.name }.toMutableList()
        (e.kind as? RuleEditing.Kind.Edit)?.let { k -> list.getOrNull(k.index)?.name?.let(others::remove) }
        return e.draft.problem(others)
    }

    /** Whether the change can go into the file: the kernel runs from one and the file has the
     * rule. */
    fun writable(e: RuleEditing): Boolean = (if (e.inPlace) writes else fromFile) && change(e)?.write != null

    /** Whether the file has the rule [o]. */
    fun removable(o: RuleOrigin): Boolean = fromFile && o.fileIndex != null

    /** What applying the edit sends now, or null while there is nothing to apply. */
    private fun patch(e: RuleEditing): BoundPatch? = if (problem(e) != null) null else change(e)?.let { bound(it, e.toFile) }

    internal fun bound(c: PatchChange, toFile: Boolean): BoundPatch = c.bound(toFile && fromFile, generation, provided)

    /** The edit changed: ask the kernel again which connections would change route. */
    internal fun schedulePreview() {
        previewJob?.cancel()
        preview = null
        previewError = null
        previewed = null
        if (editing?.let(::patch) == null) return
        previewJob = scope.launch {
            delay(300)
            runPreview()
        }
    }

    /** Previews what applying the edit would send. When the configuration has moved on, it is
     * read again and the change made anew against it. */
    private suspend fun runPreview() {
        repeat(2) {
            val patch = editing?.let(::patch) ?: return
            try {
                val request = PlanRequest(variant = PlanRequest.Variant.Patch(patch.json), target = patch.target)
                // No connection went by the rules of a configuration that is not in use.
                val p = if (store.runs) store.connection.call(Methods.routePreview, request) else null
                val base = p?.baseGeneration ?: store.connection.call(Methods.configPlan, request).baseGeneration
                if (editing?.let(::patch) != patch) return
                if (base == patch.generation) {
                    preview = p
                    previewed = patch
                    return
                }
            } catch (ex: CancellationException) {
                throw ex
            } catch (ex: Exception) {
                previewError = refusal(ex)
                return
            }
            loadConfig()
        }
        previewError = CHANGED
    }

    /** Applies the change being edited, as previewed: into the file or for a while. */
    fun commit(done: () -> Unit) {
        val e = editing ?: return
        if (committing || patch(e) == null) return failed()
        committing = true
        commitError = null
        scope.launch {
            var saved = false
            try {
                if (previewed != editing?.let(::patch)) {
                    previewJob?.cancel()
                    runPreview()
                }
                val patch = previewed?.takeIf { it == editing?.let(::patch) }
                val made = if (patch != null) store.made(patch, e.duration, note(e)) else null
                if (made != null && e.inPlace) {
                    saved = true
                    verification = e.lookup?.let { Verification(it.destination, clock()) }
                    load()
                    committing = false
                    savedInPlace(e)
                    tell(if (e.isNew) tr(S.added) else tr(S.saved_status), patch?.generation, made)
                } else if (made != null) {
                    e.lookup?.let { told(e, it) }
                    editing = null
                    load()
                    done()
                }
            } catch (ex: Exception) {
                if (ex is RpcException && ex.code == ErrorCode.GENERATION_CONFLICT) {
                    // Read again: what is applied next is previewed against the new one.
                    loadConfig()
                    schedulePreview()
                }
                commitError = refusal(ex)
            }
            committing = false
            if (!saved) failed()
        }
    }

    /** A destination was sent another way: said, shown where the site is, and checked on. */
    private fun told(e: RuleEditing, lookup: RuleEditing.Lookup) {
        verification = Verification(lookup.destination, clock())
        val whole = e.draft.rows.firstOrNull()?.field == "domain_suffix"
        val site = if (!whole) lookup.host else lookup.site?.key ?: lookup.registrable ?: lookup.host
        val to = e.draft.outbound.takeIf { e.draft.action == RuleDraft.Action.Route }
        val temporary = !(e.toFile && fromFile)
        val rule = e.named(list.map { it.rule }).name.removePrefix(Reroute.PREFIX)
        sent = Sent(site, if (whole) lookup.site?.name ?: site else site, to, e.duration.takeIf { temporary }, rule)
    }

    /** The history's note for a change: `新增规则「x」`. */
    private fun note(e: RuleEditing): String {
        val label = e.draft.name.trim().ifEmpty { RuleText.conditions(e.draft.rule) }
        return when (val k = e.kind) {
            is RuleEditing.Kind.New -> if (e.lookup != null && !e.inPlace) tr(S.change_route_for, label) else tr(S.add_named_rule, label)
            is RuleEditing.Kind.Edit -> tr(S.edit_rule, label)
            is RuleEditing.Kind.Move -> tr(S.move_rule_to_position, label, k.to + 1)
        }
    }

    /** Turns a rule of the file on or off, written straight into the file. */
    fun setEnabled(o: RuleOrigin, on: Boolean) {
        if (!removable(o) || o.disabled != on) return
        press(o, tr(S.action_failed, if (on) tr(S.enable) else tr(S.disable)), told = if (on) tr(S.enabled_status) else tr(S.disabled_status)) { bound(RuleOps.replace(list, fileRules, o.index, RuleDraft.of(o.rule).copy(disabled = !on).rule), true) }
    }

    /** Removes a rule: from the file, or for a while as a temporary modification. */
    fun remove(o: RuleOrigin, write: Boolean, duration: Duration = Duration.Hour, done: () -> Unit = {}) =
        press(o, tr(S.delete_failed), duration, tr(S.remove_rule, o.name ?: RuleText.conditions(o.rule)), tr(S.deleted).takeIf { write }, done) { bound(RuleOps.remove(list, fileRules, o.index), write) }

    /** Applies the change a button in the list makes to the rule [o]; [failed] starts why not,
     * [told] says it is done, with the way back. */
    private fun press(o: RuleOrigin, failed: String, duration: Duration = Duration.Hour, note: String? = null, told: String? = null, done: () -> Unit = {}, change: () -> BoundPatch) {
        scope.launch {
            try {
                if (list.getOrNull(o.index) != o) error(CHANGED)
                val patch = change()
                store.made(patch, duration, note)?.let {
                    done()
                    load()
                    if (told != null) tell(told, patch.generation, it)
                }
            } catch (e: Exception) {
                store.actionError = "$failed${Format.colon}${KernelStore.message(e)}"
            }
        }
    }

    internal fun launch(failed: String, body: suspend () -> Unit) = scope.launch {
        try {
            body()
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            store.actionError = "$failed${Format.colon}${KernelStore.message(e)}"
        }
    }

    internal fun later(ms: Long, body: suspend () -> Unit): Job = scope.launch {
        delay(ms)
        body()
    }

    internal fun time(): Long = clock()

    companion object {
        val CHANGED: String get() = tr(S.configuration_just_changed_retry)
        private const val HITS_EVERY_MS = 5_000L

        /** What a rule can go to, as the nodes page has it. */
        val GROUPS: String get() = tr(S.groups)
        val OTHERS: String get() = tr(S.other_outbounds)
    }
}
