package dev.rivulet.app.model

import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.ui.graphics.ImageBitmap
import dev.rivulet.app.logic.SiteIconDisk
import dev.rivulet.app.logic.bytesFor
import dev.rivulet.app.logic.iconSource
import dev.rivulet.control.InsightIcon
import dev.rivulet.control.InsightSite
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withPermit
import kotlinx.coroutines.withContext

/** The icons of sites, from memory to draw: a report brings those kept on this device ([offer]), a
 * row that is on the screen has a missing one fetched ([show]). */
class SiteIcons(
    private val disk: SiteIconDisk,
    private val scale: (ByteArray) -> ByteArray?,
    private val decode: (ByteArray) -> Icon?,
    private val clock: () -> Long = System::currentTimeMillis,
) {
    class Icon(val image: ImageBitmap, val opaqueCorners: Boolean)

    // Track elapsed time so a rollback before the last attempt cancels the wait.
    private class Wait(val start: Long, val duration: Long) {
        fun active(now: Long) = now >= start && now - start in 0 until duration
    }

    private class Loaded(val icon: Icon, val verifiedMs: Long?, val receivedMs: Long) {
        fun usable(now: Long): Boolean {
            if (verifiedMs != null) return SiteIconDisk.usable(verifiedMs, now)
            return now >= receivedMs && now - receivedMs in 0 until RETRY_MS
        }
    }

    private val images = mutableStateMapOf<String, Loaded>()
    private val waits = linkedMapOf<String, Wait>()
    /** How to ask for the icon of each site the reports tell of. */
    private val offered = hashMapOf<String, suspend (String) -> InsightIcon>()
    /** The domains a page has shown. */
    private val shown = hashSetOf<String>()
    private val loading = hashSetOf<String>()
    private val two = Semaphore(2)

    fun icon(domain: String): Icon? =
        images[domain]?.takeIf { it.usable(clock()) }?.icon

    /** The sites of a report. Icons kept on this device are there at once, but only those of sites
     * a page has shown are fetched: one web page brings dozens of domains nobody went to. */
    suspend fun offer(sites: List<InsightSite>, fetch: suspend (String) -> InsightIcon) {
        val sources = sites.asSequence().mapNotNull { it.iconSource() }.distinct().take(SiteIconDisk.CAPACITY).toSet()
        if (offered.size >= SiteIconDisk.CAPACITY * 4) offered.clear()
        for (source in sources) offered[source] = fetch
        // Reserve space for the whole report. Never evict a hot entry to make room for another
        // domain in the same report, regardless of their order.
        val older = (waits.keys - sources).sortedBy { it in shown }
        for (key in older.take((older.size + sources.size - SiteIconDisk.CAPACITY).coerceAtLeast(0))) {
            waits.remove(key)
            images.remove(key)
        }
        // Restore all available images before waiting for any network response.
        for (source in sources) {
            if (source in waits) continue
            val cached = withContext(Dispatchers.IO) {
                val now = clock()
                disk.read(source, now)?.let { entry -> decode(entry.png)?.let { Loaded(it, entry.verifiedMs, now) } }
            }
            if (cached != null && source !in waits) remember(source, cached, fromDisk = true)
        }
        coroutineScope { for (source in sources) if (source in shown) launch { get(source) } }
    }

    /** A page shows the site [domain], which is what has its icon fetched, now or when a report
     * tells of it. */
    suspend fun show(domain: String) {
        if (shown.size >= SiteIconDisk.CAPACITY * 4) shown.clear()
        shown += domain
        get(domain)
    }

    /** Fetches the icon that is due, unless that is under way; two at a time. */
    private suspend fun get(source: String) {
        val fetch = offered[source] ?: return
        if (waits[source]?.active(clock()) == true || !loading.add(source)) return
        try {
            remember(source, two.withPermit { load(source, fetch) })
        } finally {
            loading.remove(source)
        }
    }

    private suspend fun load(source: String, fetch: suspend (String) -> InsightIcon): Loaded? = try {
        val reply = fetch(source)
        withContext(Dispatchers.IO) {
            val png = reply.bytesFor(source)?.let(scale) ?: return@withContext null
            val icon = decode(png) ?: return@withContext null
            val now = clock()
            val verifiedMs = reply.verifiedMs
            if (verifiedMs != null) {
                if (!SiteIconDisk.usable(verifiedMs, now)) return@withContext null
                disk.write(source, png, verifiedMs)
            }
            Loaded(icon, verifiedMs, now)
        }
    } catch (e: CancellationException) {
        throw e
    } catch (_: Exception) {
        null
    }

    private fun remember(source: String, loaded: Loaded?, fromDisk: Boolean = false) {
        waits.remove(source)
        if (loaded != null) images[source] = loaded
        val start = loaded?.receivedMs ?: clock()
        val remaining = loaded?.verifiedMs?.let { SiteIconDisk.KEEP_MS - (start - it) } ?: RETRY_MS
        // Stale disk hits are due immediately. A stale kernel reply gets one retry interval.
        waits[source] = Wait(start, if (!fromDisk && remaining <= 0) RETRY_MS else remaining)
    }

    companion object {
        const val RETRY_MS = 5L * 60 * 1000
        var shared: SiteIcons? = null
    }
}
