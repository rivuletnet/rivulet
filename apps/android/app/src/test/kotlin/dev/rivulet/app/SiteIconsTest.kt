package dev.rivulet.app

import dev.rivulet.app.logic.SiteIconDisk
import dev.rivulet.app.logic.bytesFor
import dev.rivulet.app.logic.iconSource
import dev.rivulet.app.model.SiteIcons
import dev.rivulet.control.InsightIcon
import dev.rivulet.control.InsightSite
import dev.rivulet.control.InsightSubjectKind
import java.util.Base64
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class SiteIconsTest {
    @get:Rule val folder = TemporaryFolder()
    private val site = InsightSite(listOf("api.example.com"), "example.com", InsightSubjectKind.Domain, "example.com")

    @Test
    fun onlyTheExactDomainFromTheReportCanAuthorizeARequest() {
        assertEquals("example.com", site.iconSource())
        assertNull(site.copy(iconDomain = null).iconSource())
        assertNull(site.copy(iconDomain = "api.example.com").iconSource())
        assertNull(site.copy(iconDomain = "EXAMPLE.COM").iconSource())
        assertNull(site.copy(kind = InsightSubjectKind.Service).iconSource())
        assertNull(site.copy(kind = InsightSubjectKind.NoDomain).iconSource())
        for (id in listOf("atlas:example", "legacy:example", "example", "site:example.com", "../example.com",
            "127.0.0.1", "a..com", "example.com.", "https://example.com", "example.com:443", "a".repeat(64) + ".com")) {
            assertNull(id, site.copy(name = id, iconDomain = id).iconSource())
        }
    }

    @Test
    fun checkBothReplyFieldsAndSizeBeforeImageDecoding() {
        val key = site.name
        fun image(bytes: Int) = Base64.getEncoder().encodeToString(ByteArray(bytes))
        val reply = InsightIcon(key, image(131072), key)
        assertEquals(131072, reply.bytesFor(key)?.size)
        assertNull(reply.copy(domain = "api.example.com").bytesFor(key))
        assertNull(reply.copy(service = null).bytesFor(key))
        assertNull(reply.copy(service = "example").bytesFor(key))
        for (invalid in listOf(null, "", "???", image(131073), image(131076))) {
            assertNull(reply.copy(image = invalid).bytesFor(key))
        }
    }

    @Test
    fun overlappingPollsAndScrollingDoNotQueueRequests() = runBlocking {
        val cache = SiteIcons(SiteIconDisk(folder.root), { null }, { null })
        val started = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        val requests = mutableListOf<String>()
        cache.show(site.name)
        val first = launch {
            cache.offer(listOf(site, site)) {
                requests += it
                started.complete(Unit)
                release.await()
                InsightIcon(it, service = it)
            }
        }
        started.await()
        repeat(10) {
            assertNull(cache.icon(site.name))
            cache.show(site.name)
            cache.offer(listOf(site)) { throw AssertionError("duplicate request") }
        }
        release.complete(Unit)
        first.join()
        cache.offer(listOf(site)) { throw AssertionError("miss not throttled") }
        cache.show(site.name)
        assertEquals(listOf(site.name), requests)
    }

    @Test
    fun receiptTimeFromTheOldCacheCannotEstablishVerification() {
        val file = folder.root.resolve("domains-v1/${site.name}")
        file.parentFile!!.mkdirs()
        file.writeBytes(byteArrayOf(1))
        assertNull(SiteIconDisk(folder.root).read(site.name, file.lastModified()))
    }

    @Test
    fun diskDropsTheOldestEntriesAndIgnoresOversizedFiles() {
        val disk = SiteIconDisk(folder.root)
        val now = 1_800_000_000_000L
        for (i in 0..SiteIconDisk.CAPACITY) disk.write("s$i.test", byteArrayOf(1), now + i * 1000)
        assertNull(disk.read("s0.test", now + 200_000))
        assertNotNull(disk.read("s1.test", now + 200_000))
        val file = folder.root.resolve("domains-v3/s1.test")
        file.writeBytes(ByteArray(131073))
        assertNull(disk.read("s1.test", file.lastModified()))
        assertFalse(file.exists())
    }
}
