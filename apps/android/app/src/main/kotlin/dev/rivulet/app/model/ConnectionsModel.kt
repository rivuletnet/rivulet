package dev.rivulet.app.model

import dev.rivulet.app.Language
import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.app.logic.Format
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.rivulet.app.logic.Alike
import dev.rivulet.app.logic.Explanation
import dev.rivulet.app.logic.FlowRecord
import dev.rivulet.app.logic.FlowRow
import dev.rivulet.app.logic.LinkOrder
import dev.rivulet.app.logic.RuleText
import dev.rivulet.app.logic.question
import dev.rivulet.app.logic.record
import dev.rivulet.app.logic.ruleFromSummary
import dev.rivulet.app.logic.unnamedRule
import dev.rivulet.control.CloseFlows
import dev.rivulet.control.CloseSelection
import dev.rivulet.control.ErrorCode
import dev.rivulet.control.EventKind
import dev.rivulet.control.Flow
import dev.rivulet.control.FlowEnd
import dev.rivulet.control.FlowFilter
import dev.rivulet.control.FlowPage
import dev.rivulet.control.FlowRejection
import dev.rivulet.control.FlowScope
import dev.rivulet.control.FlowState
import dev.rivulet.control.FlowTraffic
import dev.rivulet.control.Methods
import dev.rivulet.control.RpcException
import dev.rivulet.control.array
import dev.rivulet.control.call
import dev.rivulet.control.configView
import dev.rivulet.control.flows
import dev.rivulet.control.get
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.JsonElement

private fun FlowRow.idle() = if (downRate == 0L && upRate == 0L) this else copy(downRate = 0, upRate = 0)

/** When it was last there. */
private val FlowRow.lastMs: Long get() = endedMs ?: startedMs

/** The active connections and those that ended or were refused in the last [WINDOW_MS], of every
 * network: read once, then kept up with by events while a page shows them. */
class ConnectionsModel(
    val store: KernelStore,
    private val scope: CoroutineScope,
    private val clock: () -> Long = System::currentTimeMillis,
) {
    var rows: List<FlowRow> by mutableStateOf(emptyList())
        private set

    /** What could not be read, in words. */
    var unavailable by mutableStateOf<String?>(null)
        private set
    var loaded by mutableStateOf(false)
        private set

    /** How many of the period the kernel knows and did not give: more than are kept here. */
    var omitted by mutableStateOf(0L)
        private set

    /** The configuration's route rules, for naming and explaining them. */
    var rules: List<JsonElement> by mutableStateOf(emptyList())
        private set

    /** The configuration they are of. */
    var rulesGeneration by mutableStateOf<Long?>(null)
        private set

    /** The rules of the configurations that made the connections looked at ([recall]), by generation;
     * none for one the kernel no longer has. */
    var pastRules: Map<Long, List<JsonElement>> by mutableStateOf(emptyMap())
        private set

    // During a read the timer can publish these changes, but only the reader may consume
    // them. An end can arrive before we have even seen the active row it belongs to.
    private val pendingRows = mutableMapOf<Long, FlowRow>()
    private val pendingEnds = mutableMapOf<Long, Pair<FlowEnd, Long>>()

    // Keep at most one update per flow, even across a slow, paginated read. The name and
    // timings can arrive just once. Only the latest tick determines which flows are idle.
    private class Read {
        private val updates = mutableMapOf<Long, FlowTraffic>()
        private var moving: Set<Long>? = null

        fun record(tick: Map<Long, FlowTraffic>) {
            moving = tick.keys
            for ((id, t) in tick) {
                val old = updates[id]
                updates[id] = if (old == null) t else t.copy(
                    domain = t.domain ?: old.domain,
                    domainSource = if (t.domain == null) old.domainSource else t.domainSource,
                    registrableDomain = if (t.domain == null) old.registrableDomain else t.registrableDomain,
                    service = if (t.domain == null) t.service ?: old.service else t.service,
                    app = t.app ?: old.app, process = t.process ?: old.process, timing = t.timing ?: old.timing,
                    origin = t.origin ?: old.origin, target = t.target ?: old.target,
                )
            }
        }

        fun applyTo(row: FlowRow): FlowRow {
            val latest = moving ?: return row
            if (row.kind != FlowRow.Kind.Active) return row
            val t = updates[row.id]
            val next = if (t != null && t.downloadedBytes >= row.downloaded && t.uploadedBytes >= row.uploaded) row.apply(t) else row
            return if (row.id in latest) next else next.idle()
        }
    }

    private var reading: Read? = null
    private var recentPoll: Job? = null
    private var closedThrough: Long? = null
    private var readVersion = 0L
    private var activeVerified by mutableStateOf(false)
    private var flushScheduled = false

    /** Refusals the kernel told of whose records are not read yet. */
    private var refusals = 0L

    /** Each active connection's rates, smoothed over a few seconds, which order a list sorted by them. */
    private class Speed(var down: Double, var up: Double)

    private val speeds = mutableMapOf<Long, Speed>()

    /** What the connections have in common. */
    private val alike = Alike()

    private fun row(f: Flow) = FlowRow.of(f).sharing(alike)

    private var users = 0
    private var session = store.connectionEpoch
    private var rowLocale = Language.locale

    private fun resetFeed() {
        readVersion++
        closedThrough = null
        reading = null
        activeVerified = false
        pendingRows.clear()
        pendingEnds.clear()
        refusals = 0
        speeds.clear()
        rows = emptyList()
        omitted = 0
        loaded = false
        unavailable = null
    }

    internal fun disconnected() {
        session = store.connectionEpoch
        // Perhaps another kernel, which counts anew.
        rulesGeneration = null
        pastRules = emptyMap()
        resetFeed()
    }

    /** Every page that shows connections uses the model; it listens while any does. */
    /** What [list] is of was read, or is held: it can be counted. */
    fun known(list: LinkInvestigation): Boolean = loaded || list.paused != null

    fun attach() {
        users += 1
        if (users > 1) return
        if (session != store.connectionEpoch) disconnected()
        if (rowLocale != Language.locale) {
            // Closed rows keep the wording of their end reason until the feed is read again.
            rowLocale = Language.locale
            resetFeed()
        }
        store.connections = this
        store.setPageKinds(KEY, PAGE_KINDS)
        scope.launch { loadRules() }
        retry()
        pollRecent()
    }

    fun detach() {
        users -= 1
        if (users > 0) return
        recentPoll?.cancel()
        if (store.connections === this) store.connections = null
        store.setPageKinds(KEY, emptySet())
    }

    /** Lets go of the connections while no page shows them. */
    fun rest() {
        if (users > 0) return
        resetFeed()
        rules = emptyList()
        rulesGeneration = null
        pastRules = emptyMap()
    }

    /** The connection as it is now. */
    fun row(id: FlowRecord): FlowRow? = rows.firstOrNull { it.id == id.id && it.record == id }

    /** What it moves by, evened out, for the order. */
    fun speed(row: FlowRow, order: LinkOrder): Double {
        val known = speeds[row.id].takeIf { row.kind == FlowRow.Kind.Active }
        return if (order == LinkOrder.UpRate) known?.up ?: row.upRate.toDouble() else known?.down ?: row.downRate.toDouble()
    }

    fun canClose(row: FlowRow): Boolean =
        activeVerified && row.kind == FlowRow.Kind.Active && row.session == store.connectionEpoch && row.id !in pendingEnds &&
            row(row.record)?.kind == FlowRow.Kind.Active

    /** The active connections, and the ended and refused ones of the last 15 minutes (from the
     * state directory when memory no longer has them). */
    suspend fun load(): Boolean {
        readVersion++
        val started = clock()
        val request = Read()
        reading = request
        activeVerified = false
        suspend fun read(page: FlowPage) = runCatching { store.connection.flows(page) }.getOrNull()
        val active = read(FlowPage(limit = 5000, scope = FlowScope.Active))
        val closed = read(FlowPage(limit = KEEP_FINISHED.toLong(), scope = FlowScope.Closed, sinceMs = (started - WINDOW_MS).coerceAtLeast(0)))
        val rejected = read(FlowPage(limit = KEEP_REJECTED, scope = FlowScope.Rejected))
        if (reading !== request) return false
        reading = null
        if (store.connectionEpoch != session || !currentCoroutineContext().isActive) return false
        activeVerified = active != null
        if (closed != null) closedThrough = started
        val missing = listOfNotNull(
            tr(S.active_connections).takeIf { active == null }, tr(S.ended_connections).takeIf { closed == null }, tr(S.blocked_connections).takeIf { rejected == null },
        )
        unavailable = missing.takeIf { it.isNotEmpty() }?.joinToString(Format.listSeparator, postfix = Format.wordSpace + tr(S.temporarily_unavailable))
        if (missing.size == 3) {
            flush()
            return false
        }
        omitted = listOfNotNull(active, closed).sumOf { (it.total - it.flows.size).coerceAtLeast(0) }
        val records = LinkedHashMap<FlowRecord, FlowRow>()
        for (f in active?.flows.orEmpty()) row(f).copy(session = session).let { records[it.record] = it }
        for (f in closed?.flows.orEmpty() + rejected?.flows.orEmpty()) row(f).let { records[it.record] = it }
        // Keep the last known rows of unavailable pages, and a pending end's source even if both
        // pages missed it.
        for (row in rows) {
            val current = records[row.record]
            if (row.kind == FlowRow.Kind.Ended && current?.kind == FlowRow.Kind.Active) {
                records[row.record] = row
            } else if (current == null) {
                val missed = when (row.kind) {
                    FlowRow.Kind.Active -> active == null
                    FlowRow.Kind.Ended -> closed == null
                    FlowRow.Kind.Rejected -> rejected == null
                }
                if (missed || row.id in pendingEnds) records[row.record] = row
            }
        }
        val fresh = mergePending(records, request)
        speeds.clear()
        for (r in fresh) if (r.kind == FlowRow.Kind.Active) speeds[r.id] = Speed(r.downRate.toDouble(), r.upRate.toDouble())
        rows = fresh
        loaded = true
        return true
    }

    /** Dial failures have no close event. Catch up from the previous read's start,
     * overlapping the boundary so a slow read cannot lose an ending. */
    private fun pollRecent() {
        recentPoll?.cancel()
        recentPoll = scope.launch {
            while (isActive) {
                delay(5_000)
                catchUp()
            }
        }
    }

    private suspend fun catchUp() {
        if (reading != null || !loaded || session != store.connectionEpoch) return
        val version = readVersion
        val now = clock()
        val since = maxOf(now - WINDOW_MS, closedThrough?.coerceAtMost(now) ?: 0L)
        val result = runCatching { store.connection.flows(FlowPage(scope = FlowScope.Closed, sinceMs = since, limit = KEEP_FINISHED.toLong())) }.getOrNull()
        if (!currentCoroutineContext().isActive || version != readVersion || session != store.connectionEpoch) return
        if (result == null) {
            if (unavailable == null) unavailable = CATCH_UP_ERROR
            return
        }
        if (unavailable == CATCH_UP_ERROR) unavailable = null
        // A burst can push a failed dial past the end of this page. Reconcile
        // against the active snapshot instead of leaving an actionable stale row.
        if (result.total > result.flows.size && rows.any { it.state == FlowState.Connecting }) {
            load()
            return
        }
        closedThrough = now
        if (result.flows.isEmpty()) {
            flush()
            return
        }
        val records = rows.associateByTo(LinkedHashMap()) { it.record }
        for (flow in result.flows) row(flow).let { if (it.kind == FlowRow.Kind.Ended) records[it.record] = it }
        rows = mergePending(records)
    }

    fun retry() { scope.launch(start = CoroutineStart.UNDISPATCHED) { load() } }

    /** The rule a connection took, as the rules page names it: an unnamed one by its
     * conditions while the configuration is the one that routed it. */
    fun ruleTitle(row: FlowRow): String = if (row.kind == FlowRow.Kind.Rejected) row.rule else titled(row, rules.takeIf { row.generation == rulesGeneration })

    /** The same on a connection's own page, which has the rules of then ([recall]). Its number may be
     * another rule's by now: without those it is all there is to say. */
    fun ruleThen(row: FlowRow): String = titled(row, if (row.generation == rulesGeneration) rules else pastRules[row.generation])

    private fun titled(row: FlowRow, rules: List<JsonElement>?): String {
        val n = ruleNumber(row) ?: return row.rule
        val rule = rules?.getOrNull(n - 1) ?: return row.rule
        return RuleText.title(rule, n - 1)
    }

    /** The number of the rule it went by when that is all its record says. */
    private fun ruleNumber(row: FlowRow): Int? = unnamedRule(row.reason)?.takeIf { row.rule == ruleFromSummary(row.reason) }

    /** Reads the rules that [row] was judged by, when they are not those of now. A list never asks:
     * it would for every configuration its rows are of. */
    suspend fun recall(row: FlowRow) {
        val generation = row.generation
        if (ruleNumber(row) == null || generation == 0L || generation == rulesGeneration || generation in pastRules) return
        val epoch = store.connectionEpoch
        val then = try {
            configView(generation) { store.connection.call(Methods.configGet, it) }.takeIf { it.generation == generation }?.config?.get("rules").array.orEmpty()
        } catch (e: RpcException) {
            if (e.code != ErrorCode.NOT_FOUND) return
            emptyList()
        } catch (_: SerializationException) {
            return
        }
        if (epoch != store.connectionEpoch) return
        pastRules = (if (pastRules.size < KEEP_PAST) pastRules else emptyMap()) + (generation to then)
    }

    suspend fun loadRules() {
        val v = runCatching { store.connection.call(Methods.configGet) }.getOrNull() ?: return
        rules = v.config["rules"].array ?: return
        rulesGeneration = v.generation
    }

    // MARK: Events

    fun opened(f: Flow) {
        val row = row(f).copy(session = session)
        if (pendingRows[f.id]?.kind != FlowRow.Kind.Active) pendingRows[f.id] = row
        scheduleFlush()
    }

    fun closed(end: FlowEnd) {
        pendingEnds.putIfAbsent(end.id, end to clock())
        scheduleFlush()
    }

    fun rejected(r: FlowRejection) {
        refusals += 1
        pendingRows.putIfAbsent(r.id, FlowRow.of(r, clock()))
        scheduleFlush()
    }

    /** Per-flow traffic of one second; flows absent from the sample moved nothing. */
    fun traffic(flows: List<FlowTraffic>) {
        if (reading == null && rows.isEmpty() && pendingRows.isEmpty()) return
        val moved = flows.associateBy { it.id }
        reading?.record(moved)
        fun update(row: FlowRow) = moved[row.id]?.let(row::apply) ?: row.idle()
        pendingRows.replaceAll { _, row -> if (row.kind == FlowRow.Kind.Active) update(row) else row }
        if (rows.isEmpty()) return
        val since = clock() - WINDOW_MS
        rows = rows.mapNotNull { r ->
            if (r.kind != FlowRow.Kind.Active) return@mapNotNull r.takeIf { it.lastMs >= since }
            val next = update(r)
            val speed = speeds.getOrPut(r.id) { Speed(next.downRate.toDouble(), next.upRate.toDouble()) }
            speed.down += SMOOTHING * (next.downRate - speed.down)
            speed.up += SMOOTHING * (next.upRate - speed.up)
            next
        }
    }

    private fun scheduleFlush() {
        if (flushScheduled) return
        flushScheduled = true
        scope.launch {
            delay(1000)
            flushScheduled = false
            flush()
            readRefusals()
        }
    }

    /** What the kernel tells of a refusal lacks its way, its network, its time and mostly its app;
     * its record has them. */
    private suspend fun readRefusals() {
        if (refusals == 0L || reading != null || !loaded || session != store.connectionEpoch) return
        val version = readVersion
        val told = refusals
        refusals = 0
        val result = runCatching { store.connection.flows(FlowPage(limit = told.coerceAtMost(KEEP_REJECTED), scope = FlowScope.Rejected)) }.getOrNull()
        if (version != readVersion || session != store.connectionEpoch) return
        if (result == null) {
            refusals += told
            return
        }
        val found = result.flows.map(::row).filter { it.kind == FlowRow.Kind.Rejected }
        if (found.isEmpty()) return
        val ids = found.mapTo(mutableSetOf()) { it.id }
        val records = rows.filterNot { it.kind == FlowRow.Kind.Rejected && it.generation == 0L && it.id in ids }.associateByTo(LinkedHashMap()) { it.record }
        for (row in found) records[row.record] = row
        rows = mergePending(records)
    }

    /** Apply batched events. Only the rolling window evicts old records. */
    fun flush() {
        if (pendingRows.isEmpty() && pendingEnds.isEmpty()) {
            val since = clock() - WINDOW_MS
            rows = rows.filter { it.kind == FlowRow.Kind.Active || it.lastMs >= since }
            return
        }
        rows = mergePending(rows.associateByTo(LinkedHashMap()) { it.record })
    }

    private fun mergePending(records: MutableMap<FlowRecord, FlowRow>, request: Read? = null): List<FlowRow> {
        // A rejection event lacks the admission identity. Prefer a verified record or
        // its session until flows.list supplies the full rejection.
        if (pendingRows.isNotEmpty()) {
            val ids = records.keys.mapTo(mutableSetOf()) { it.id }
            records.entries.removeAll { (_, old) ->
                old.kind == FlowRow.Kind.Rejected && old.generation == 0L && pendingRows[old.id]?.kind == FlowRow.Kind.Active
            }
            for ((id, row) in pendingRows) {
                if (row.kind == FlowRow.Kind.Rejected && id in ids) continue
                val old = records[row.record]
                if (old == null || old.state == FlowState.Connecting && row.state == FlowState.Established) records[row.record] = row
            }
        }
        if (request != null) records.replaceAll { _, row -> request.applyTo(row) }
        // Of these the refusals are all there is.
        if (pendingEnds.values.any { it.first.onlyRefused == true }) records.entries.removeAll { (_, row) ->
            row.kind == FlowRow.Kind.Active && pendingEnds[row.id]?.first?.onlyRefused == true
        }
        if (pendingEnds.isNotEmpty()) records.replaceAll { _, row ->
            val ending = pendingEnds[row.id]
            if (row.kind == FlowRow.Kind.Active && ending != null) {
                speeds.remove(row.id)
                row.ended(ending.first, ending.second)
            } else row
        }
        if (reading == null) {
            pendingRows.clear()
            pendingEnds.clear()
        }
        val since = clock() - WINDOW_MS
        val (active, finished) = records.values.partition { it.kind == FlowRow.Kind.Active }
        val recent = finished.filter { it.lastMs >= since }
        // More than are kept: the latest ones.
        return active + if (recent.size <= KEEP_FINISHED) recent else recent.sortedByDescending { it.lastMs }.take(KEEP_FINISHED)
    }

    // MARK: One connection

    /** Traffic ticks omit bulk-transfer evidence. Fail closed on a reused id. */
    suspend fun loadTiming(original: FlowRow) {
        if (original.kind != FlowRow.Kind.Active) return
        val page = FlowPage(filter = FlowFilter(id = original.id, networkId = original.networkId), limit = 1, scope = FlowScope.Active)
        val f = runCatching { store.connection.flows(page) }.getOrNull()?.flows?.firstOrNull() ?: return
        if (session != store.connectionEpoch || f.endedMs != null || FlowRow.of(f).record != original.record) return
        rows = rows.map { row ->
            if (row.kind == FlowRow.Kind.Active && row.record == original.record) row.copy(timing = row.timing ?: f.timing, transfer = f.transfer ?: row.transfer) else row
        }
    }

    /** What the rules in effect say of a connection like it. */
    suspend fun explain(row: FlowRow): Result<Explanation> =
        runCatching { Explanation(store.connection.call(Methods.routeExplain, row.question), rules) }

    /** Never act on an ID alone, even if the list has not yet received an event. */
    private suspend fun verify(row: FlowRow): Boolean =
        store.connection.flows(FlowPage(filter = FlowFilter(id = row.id), limit = 10, scope = FlowScope.Active)).flows
            .map(FlowRow::of).any { it.record == row.record && it.destination == row.destination && it.source == row.source }

    fun close(row: FlowRow) {
        scope.launch {
            if (!canClose(row) || !store.status.isOpen) return@launch
            try {
                if (verify(row) && canClose(row)) store.connection.call(Methods.flowsClose, CloseFlows(selection = CloseSelection.FlowId(row.id)))
            } catch (e: Exception) {
                store.actionError = tr(S.couldn_t_close_connection, KernelStore.message(e))
            }
        }
    }

    companion object {
        const val KEY = "connections"
        private val CATCH_UP_ERROR: String get() = tr(S.recently_closed_connections_unavailable_retrying)

        /** How long ended and refused connections stay in the list. */
        const val WINDOW_MS = 15 * 60_000L

        /** The most ended and refused ones kept, and refused ones read at once. */
        const val KEEP_FINISHED = 2000
        private const val KEEP_REJECTED = 500L

        /** Of how many configurations the rules are kept. */
        private const val KEEP_PAST = 16

        /** How much a second of traffic moves an active connection's place. */
        private const val SMOOTHING = 0.5
        val PAGE_KINDS = setOf(EventKind.FlowOpened, EventKind.FlowClosed, EventKind.FlowRejected, EventKind.Traffic)
    }
}
