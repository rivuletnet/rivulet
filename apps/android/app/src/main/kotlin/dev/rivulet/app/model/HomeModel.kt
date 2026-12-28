package dev.rivulet.app.model

import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.rivulet.app.logic.HomeData
import dev.rivulet.app.logic.RatePoint
import dev.rivulet.app.logic.Traffic
import dev.rivulet.app.logic.TrafficRange
import dev.rivulet.control.Methods
import dev.rivulet.control.Stats
import dev.rivulet.control.TrafficPoint
import dev.rivulet.control.TrafficQuery
import dev.rivulet.control.TrafficResolution
import dev.rivulet.control.call
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.async
import kotlinx.coroutines.launch

/**
 * The data only the home page shows: traffic history and the kernel's numbers. Created when the page is shown and dropped when it is left, so a
 * hidden page costs nothing (the macOS App's `WindowModel`).
 */
class HomeModel(
    val store: KernelStore,
    private val scope: CoroutineScope,
    private val clock: () -> Long = System::currentTimeMillis,
    private val settings: AppSettings? = null,
) {
    private var unsavedRange by mutableStateOf(TrafficRange.Minute)

    /** The chart's range, kept in [settings] when there are any: the page and the app left and
     * opened again show the same one. */
    var range: TrafficRange
        get() = settings?.trafficRange ?: unsavedRange
        set(value) {
            if (settings != null) settings.trafficRange = value else unsavedRange = value
        }
    var minutes: List<TrafficPoint> by mutableStateOf(emptyList())
        private set
    var quarters: List<TrafficPoint> by mutableStateOf(emptyList())
        private set
    var stats: Stats? by mutableStateOf(null)
        private set

    /** Bumped once per traffic sample, so time-relative views redraw. */
    var tick by mutableIntStateOf(0)
        private set
    private var samplesSinceStats = 0

    /** What the page needs was read from the kernel that runs. */
    var loaded by mutableStateOf(false)
        private set

    /** The page has come in since the VPN is on; it does so once ([ui.HomeEntrance]). */
    var entered by mutableStateOf(false)

    /** The VPN is off: the next time it is on, the page comes in again. */
    fun left() {
        loaded = false
        entered = false
        stats = null
    }

    /** Joins the store and loads the history. */
    fun attach() {
        store.home = this
        scope.launch { reload() }
    }

    fun detach() {
        if (store.home === this) store.home = null
    }

    suspend fun reload() {
        val c = store.connection
        // Quarter hours from a day and a quarter back cover local midnight across DST.
        val since = clock() - 26 * 3_600_000L
        val m = scope.async { runCatching { c.call(Methods.trafficHistory, TrafficQuery(resolution = TrafficResolution.Minute)) }.getOrNull() }
        val q = scope.async {
            runCatching { c.call(Methods.trafficHistory, TrafficQuery(resolution = TrafficResolution.QuarterHour, sinceMs = since)) }.getOrNull()
        }
        m.await()?.let { minutes = it.points }
        q.await()?.let { quarters = it.points }
        if (refreshStats()) loaded = true
    }

    /** One second of traffic from the store's subscription. */
    fun ingest(second: TrafficPoint) {
        minutes = Traffic.accumulate(minutes, second, Traffic.MINUTE_MS, 3_600_000)
        quarters = Traffic.accumulate(quarters, second, Traffic.QUARTER_MS, 48 * 3_600_000L)
        tick += 1
        samplesSinceStats += 1
        // Memory has no event; it is read along with the traffic the page already gets.
        if (samplesSinceStats >= STATS_EVERY) {
            samplesSinceStats = 0
            scope.launch { refreshStats() }
        }
    }

    suspend fun refreshStats(): Boolean {
        stats = runCatching { store.connection.call(Methods.statsGet) }.getOrNull() ?: return false
        return true
    }

    fun rates(range: TrafficRange, nowMs: Long = clock()): List<RatePoint> = when (range) {
        TrafficRange.Minute -> store.seconds.map { Traffic.rate(it, nowMs) }
        TrafficRange.Hour -> minutes.map { Traffic.rate(it, nowMs) }
        TrafficRange.Day -> Traffic.hourlyToday(quarters, nowMs)
    }

    /** The fastest second in the range: the last minute's seconds, the last hour's minutes, or
     * today's quarter hours. */
    fun peak(range: TrafficRange, nowMs: Long = clock()): Pair<Double, Double> = when (range) {
        TrafficRange.Minute -> Traffic.peak(store.seconds)
        TrafficRange.Hour -> Traffic.peak(minutes)
        TrafficRange.Day -> Traffic.localMidnight(nowMs).let { midnight -> Traffic.peak(quarters.filter { it.timeMs >= midnight }) }
    }

    fun today(nowMs: Long = clock()): Pair<Long, Long> = Traffic.todayTotals(quarters, nowMs)

    fun todayDestinations(nowMs: Long = clock()): HomeData.Destinations = Traffic.todayDestinations(quarters, nowMs)

    companion object {
        const val STATS_EVERY = 5
    }
}
