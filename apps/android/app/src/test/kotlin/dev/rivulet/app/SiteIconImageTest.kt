package dev.rivulet.app

import android.app.Application
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import androidx.compose.ui.graphics.asImageBitmap
import dev.rivulet.app.logic.SiteIconDisk
import dev.rivulet.app.model.SiteIcons
import dev.rivulet.app.system.SiteIconImage
import dev.rivulet.control.InsightIcon
import dev.rivulet.control.InsightServices
import dev.rivulet.control.InsightSite
import dev.rivulet.control.InsightSubjectKind
import dev.rivulet.control.RivuletJson
import java.io.ByteArrayOutputStream
import java.io.File
import java.util.Base64
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(application = Application::class, sdk = [36])
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class SiteIconImageTest {
    @get:Rule val folder = TemporaryFolder()

    private var now = 1_800_000_000_000L
    private val site = InsightSite(listOf("api.example.com"), "example.com", InsightSubjectKind.Domain, "example.com")

    private fun app() = SiteIcons(SiteIconDisk(folder.root), { SiteIconImage.png(it) }, { data ->
        SiteIconImage.bitmap(data)?.let { SiteIcons.Icon(it.asImageBitmap(), SiteIconImage.opaqueCorners(it)) }
    }, { now })

    private fun reply(domain: String, size: Int) =
        InsightIcon(domain, Base64.getEncoder().encodeToString(png(size)), domain, verifiedMs = now)

    @Test
    fun kernelHitsAndStaleFallbacksKeepTheirVerificationAgeAcrossRestarts() = runBlocking {
        val key = site.name
        val verified = now
        val image = reply(key, 32).image
        val hit = RivuletJson.decodeFromString<InsightIcon>(
            """{"domain":"$key","service":"$key","image":"$image","verified_ms":$verified}"""
        )
        now += SiteIconDisk.KEEP_MS - 1
        val icons = app()
        icons.refresh(listOf(site)) { hit }
        val restarted = app()
        restarted.refresh(listOf(site)) { throw AssertionError("still fresh") }
        assertEquals(32, restarted.icon(key)?.image?.width)
        now++
        var attempts = 0
        for (cache in listOf(icons, restarted)) {
            cache.refresh(listOf(site)) { attempts++; hit }
        }
        assertEquals(2, attempts)
        now += SiteIcons.RETRY_MS - 1
        restarted.refresh(listOf(site)) { throw AssertionError("retry too soon") }
        now++
        restarted.refresh(listOf(site)) { attempts++; hit }
        assertEquals(3, attempts)
        now = verified + SiteIconDisk.MAX_AGE_MS - 1
        val disk = SiteIconDisk(folder.root)
        assertEquals(32, restarted.icon(key)?.image?.width)
        assertEquals(verified, disk.read(key, now)?.verifiedMs)
        now++
        assertNull(restarted.icon(key))
        assertNull(disk.read(key, now))
    }

    @Test
    fun missingVerificationAllowsOnlyOneInMemoryRetryInterval() = runBlocking {
        val key = site.name
        val image = reply(key, 32).image
        val legacy = RivuletJson.decodeFromString<InsightIcon>(
            """{"domain":"$key","service":"$key","image":"$image"}"""
        )
        val icons = app()
        icons.refresh(listOf(site)) { legacy }
        assertNull(SiteIconDisk(folder.root).read(key, now))
        now += SiteIcons.RETRY_MS - 1
        icons.refresh(listOf(site)) { throw AssertionError("retry too soon") }
        assertEquals(32, icons.icon(key)?.image?.width)
        now++
        assertNull(icons.icon(key))
        icons.refresh(listOf(site)) { reply(it, 48) }
        assertEquals(48, icons.icon(key)?.image?.width)
    }

    @Test
    fun invalidVerificationTimesCannotSupplyAnImage() = runBlocking {
        val image = reply(site.name, 32)
        for (time in listOf(Long.MIN_VALUE, -1L, 0L, now + 1, Long.MAX_VALUE, now - SiteIconDisk.MAX_AGE_MS)) {
            val icons = app()
            icons.refresh(listOf(site)) { image.copy(verifiedMs = time) }
            assertNull("verified_ms=$time", icons.icon(site.name))
            assertNull(SiteIconDisk(folder.root).read(site.name, now))
        }
    }

    @Test
    fun clockRollbackDoesNotBlockReplacementOrRetry() = runBlocking {
        val key = site.name
        val icons = app()
        icons.refresh(listOf(site)) { reply(it, 32) }
        now -= 60_000
        assertNull(icons.icon(key))
        assertNull(SiteIconDisk(folder.root).read(key, now))
        var attempts = 0
        icons.refresh(listOf(site)) { attempts++; InsightIcon(it) }
        assertEquals(1, attempts)
        now--
        icons.refresh(listOf(site)) { reply(it, 48) }
        assertEquals(48, icons.icon(key)?.image?.width)
    }

    @Test
    fun aFailedRefreshKeepsTheOriginalExpiryAndCanRecover() = runBlocking {
        val key = site.name
        val icons = app()
        icons.refresh(listOf(site)) { reply(it, 32) }
        now += SiteIconDisk.KEEP_MS - 1
        icons.refresh(listOf(site)) { throw AssertionError("early refresh") }
        now++
        icons.refresh(listOf(site)) { reply(it, 48).copy(service = "legacy:example") }
        assertEquals(32, icons.icon(key)?.image?.width)
        icons.refresh(listOf(site)) { throw AssertionError("retry too soon") }
        now += SiteIcons.RETRY_MS
        icons.refresh(listOf(site)) { reply(it, 48) }
        assertEquals(48, icons.icon(key)?.image?.width)
        now += SiteIconDisk.MAX_AGE_MS - 1
        val cold = app()
        cold.refresh(listOf(site)) {
            assertEquals(48, cold.icon(key)?.image?.width)
            reply(it, 36).copy(domain = "api.example.com")
        }
        assertEquals(48, cold.icon(key)?.image?.width)
        now++
        assertNull(cold.icon(key))
        assertNull(SiteIconDisk(folder.root).read(key, now))
    }

    @Test
    fun stalePageDownloadsAndDamagedFilesDoNotSupplyImages() = runBlocking {
        val key = site.name
        folder.root.resolve("$key.png").writeBytes(png(36))
        SiteIconDisk(folder.root).write(key, "broken".toByteArray(), now)
        val icons = app()
        icons.refresh(listOf(site.copy(kind = InsightSubjectKind.Service), site.copy(iconDomain = null))) {
            throw AssertionError("an old service or a host cannot authorize a request")
        }
        assertNull(icons.icon(key))
        icons.refresh(listOf(site)) { reply(it, 48) }
        assertEquals(48, icons.icon(key)?.image?.width)
        assertNull(icons.icon("api.example.com"))
        assertNull(icons.icon("legacy:example"))
    }

    @Test
    fun aFullCachePreservesEveryDomainStillInTheReport() = runBlocking {
        val icons = app()
        val sites = (0..SiteIconDisk.CAPACITY).map { site.copy(name = "d$it.org", iconDomain = "d$it.org") }
        val image = reply(site.name, 32).image
        val disk = SiteIconDisk(folder.root)
        val png = png(32)
        val initial = sites.dropLast(1)
        initial.forEachIndexed { i, source -> disk.write(source.name, png, now - 1000L * (initial.size - i)) }
        icons.refresh(initial) { throw AssertionError("unexpected request for $it") }
        val next = sites.filterIndexed { i, _ -> i != 1 }
        val requests = mutableListOf<String>()
        icons.refresh(next) {
            requests += it
            InsightIcon(it, image, it, verifiedMs = now)
        }
        assertEquals(listOf(sites.last().name), requests)
        assertNull(icons.icon(sites[1].name))
        assertTrue(next.all { icons.icon(it.name) != null })
    }

    /** A page brings dozens of domains nobody went to: only what is on the screen is asked for. */
    @Test
    fun onlySitesAPageShowsAreFetched() = runBlocking {
        val sites = listOf("apple.com", "ads.example", "example.org").map { site.copy(name = it, iconDomain = it) }
        val requests = mutableListOf<String>()
        val fetch: suspend (String) -> InsightIcon = { requests += it; reply(it, 32) }
        val icons = app()
        icons.offer(sites, fetch)
        assertEquals(emptyList<String>(), requests)
        // Shown after the report, then before one.
        icons.show("apple.com")
        assertNotNull(icons.icon("apple.com"))
        val later = app()
        later.show("example.org")
        later.offer(sites, fetch)
        assertNotNull(later.icon("example.org"))
        assertNotNull("kept on this device", later.icon("apple.com"))
        assertNull(later.icon("ads.example"))
        assertEquals(listOf("apple.com", "example.org"), requests)
    }

    @Test
    fun replayDomainSources() = runBlocking {
        val path = System.getenv("RIVULET_INSIGHT_REPLAY")
        org.junit.Assume.assumeNotNull(path)
        val output = File(requireNotNull(System.getenv("RIVULET_INSIGHT_ACK"))).parentFile
        val report = RivuletJson.decodeFromString<InsightServices>(File(requireNotNull(path)).resolveSibling("sites.json").readText())
        val sites = requireNotNull(report.sites)
        // Label the input hosts independently of the kernel's assignments and eligibility.
        val positive = mapOf(
            "youtube.com" to setOf("www.youtube.com"),
            "youtu.be" to setOf("youtu.be"),
            "google.com" to setOf("www.google.com", "play.google.com", "accounts.google.com"),
            "spotify.com" to setOf("edge.spotify.com"),
            "github.com" to setOf("api.github.com"),
            "tenant.github.io" to setOf("tenant.github.io", "cdn.tenant.github.io"),
            "chatgpt.com" to setOf("ws.chatgpt.com", "chatgpt.com"),
            "openai.com" to setOf("chat.openai.com"),
            "example.co.uk" to setOf("www.example.co.uk"),
            "t3.codes" to setOf("clerk.t3.codes", "relay.t3.codes"),
        )
        val negative = mapOf(
            "apple.com" to setOf("api.music.apple.com"),
            "video.test" to setOf("cdn.video.test"),
            "com.example" to setOf("edge.spotify.com.example"),
        )
        assertEquals((positive.keys + negative.keys).sorted(), sites.map { it.name }.sorted())
        for (entry in sites) {
            assertEquals(InsightSubjectKind.Domain, entry.kind)
            assertEquals((positive[entry.name] ?: negative.getValue(entry.name)).sorted(), entry.hosts.sorted())
            assertEquals(entry.name.takeIf { it in positive }, entry.iconDomain)
        }
        val icons = app()
        val requests = mutableListOf<String>()
        val widths = positive.keys.withIndex().associate { it.value to if (it.index == 0) 96 else 24 + it.index }
        icons.refresh(sites) { domain ->
            requests += domain
            reply(domain, widths.getValue(domain))
        }
        assertEquals(positive.keys.sorted(), requests.sorted())
        fun visible(cache: SiteIcons): Int {
            for (domain in negative.keys) assertNull(domain, cache.icon(domain))
            return positive.keys.count { domain ->
                val actual = cache.icon(domain)?.image?.width
                assertEquals(domain, minOf(widths.getValue(domain), 64), actual)
                actual != null
            }
        }
        val shown = visible(icons)
        icons.refresh(sites) { throw AssertionError("unexpected warm request for $it") }
        assertEquals(shown, visible(icons))
        val fresh = app()
        fresh.refresh(sites) { throw AssertionError("unexpected cold request for $it") }
        val kept = visible(fresh)
        assertEquals(10, shown)
        assertEquals(10, kept)
        File(output, "android.icons").writeText("[$shown,$kept]")
    }

    private val seen = hashSetOf<Pair<SiteIcons, String>>()

    /** A report of [sites], every one of them on the screen. */
    private suspend fun SiteIcons.refresh(sites: List<InsightSite>, fetch: suspend (String) -> InsightIcon) {
        for (s in sites) s.iconDomain?.let { if (seen.add(this to it)) show(it) }
        offer(sites, fetch)
    }

    /** A square PNG of [size] px, opaque or a dot with transparent corners. */
    private fun png(size: Int, opaque: Boolean = true, transparent: Boolean = false): ByteArray {
        val b = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888)
        val paint = Paint().apply { color = if (transparent) Color.TRANSPARENT else Color.rgb(230, 25, 25) }
        if (opaque) Canvas(b).drawRect(0f, 0f, size.toFloat(), size.toFloat(), paint) else Canvas(b).drawCircle(size / 2f, size / 2f, size / 4f, paint)
        return ByteArrayOutputStream().also { b.compress(Bitmap.CompressFormat.PNG, 100, it) }.toByteArray()
    }

    private fun width(png: ByteArray) = SiteIconImage.bitmap(png)?.width

    @Test
    fun scaledDownTo64AndNeverUp() {
        assertEquals(64, width(SiteIconImage.png(png(180))!!))
        assertEquals(32, width(SiteIconImage.png(png(32))!!))
        assertNull("an invisible pixel is not a usable icon", SiteIconImage.png(png(1)))
        assertNull("ignore an old one-pixel cache entry", SiteIconImage.bitmap(png(1)))
        assertNull(SiteIconImage.png(png(8)))
        assertNull(SiteIconImage.png(png(32, transparent = true)))
        assertNull(SiteIconImage.png(png(1025)))
        assertNull("a page is not an image", SiteIconImage.png("<html>".toByteArray()))
    }

    /** An `.ico` holding [sizes] as PNG frames. */
    private fun ico(vararg sizes: Int): ByteArray {
        val frames = sizes.map { png(it) }
        val head = java.nio.ByteBuffer.allocate(6 + 16 * sizes.size).order(java.nio.ByteOrder.LITTLE_ENDIAN)
        head.putShort(0).putShort(1).putShort(sizes.size.toShort())
        var offset = 6 + 16 * sizes.size
        sizes.forEachIndexed { i, size ->
            head.put((size % 256).toByte()).put((size % 256).toByte()).put(0).put(0).putShort(1).putShort(32)
            head.putInt(frames[i].size).putInt(offset)
            offset += frames[i].size
        }
        return head.array() + frames.reduce(ByteArray::plus)
    }

    @Test
    fun anIcoGivesItsLargestFrame() {
        assertEquals(48, width(SiteIconImage.png(ico(16, 48, 32))!!))
    }

    @Test
    fun cornersTellAFullIconFromAGlyph() {
        assertTrue(SiteIconImage.opaqueCorners(SiteIconImage.bitmap(png(64))!!))
        assertFalse(SiteIconImage.opaqueCorners(SiteIconImage.bitmap(png(64, opaque = false))!!))
    }
}
