package dev.rivulet.app

import dev.rivulet.app.logic.ExitNodeText
import dev.rivulet.app.logic.PeerPing
import dev.rivulet.app.logic.PeerText
import dev.rivulet.app.logic.Taildrop
import dev.rivulet.app.logic.TailscaleFilter
import dev.rivulet.app.logic.TailscaleMerge
import dev.rivulet.app.logic.TailscaleText
import dev.rivulet.app.logic.shortTailnetName
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.SampleController
import dev.rivulet.app.model.TaildropFiles
import dev.rivulet.app.model.TaildropSource
import dev.rivulet.app.model.TailscaleModel
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.control.Notice
import dev.rivulet.control.TaildropSendState
import dev.rivulet.control.TaildropSending
import dev.rivulet.control.TailscaleExitNode
import dev.rivulet.control.TailscalePath
import dev.rivulet.control.TailscalePeer
import dev.rivulet.control.TailscalePortMapping
import dev.rivulet.control.TailscaleState
import dev.rivulet.control.TailscaleStatus
import dev.rivulet.control.TailscaleStatusUpdate
import java.io.File
import java.io.FileInputStream
import java.io.RandomAccessFile
import kotlin.coroutines.EmptyCoroutineContext
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class TailscaleTextTest {
    private fun peer(id: String, name: String, online: Boolean?, path: TailscalePath = TailscalePath.Idle, relay: String? = null) =
        TailscalePeer(addresses = listOf("100.64.0.$id"), exitNode = false, hostname = name, id = id, name = "$name.example.ts.net", online = online, path = path, relay = relay, subnetsAccepted = false)

    private val base = TailscaleStatus(magicDnsSuffix = "example.ts.net", state = TailscaleState.Running, name = "ts")

    @Test
    fun endpointsInTheMoreRow() {
        val running = base.copy(peers = listOf(peer("1", "a", true), peer("2", "b", false), peer("3", "c", true)))
        assertEquals(null, TailscaleText.summary(emptyList()))
        assertEquals("2 台在线", TailscaleText.summary(listOf(running)))
        assertEquals("3 台在线", TailscaleText.summary(listOf(running, running.copy(name = "ts2", peers = listOf(peer("4", "d", true))))))
        assertEquals("正在连接", TailscaleText.summary(listOf(base.copy(state = TailscaleState.Starting))))
        val login = base.copy(state = TailscaleState.NeedsLogin, name = "ts2")
        assertEquals("需要登录", TailscaleText.summary(listOf(running, login)))
        assertEquals("等待批准", TailscaleText.summary(listOf(base.copy(state = TailscaleState.NeedsApproval))))
    }

    @Test
    fun peersInWords() {
        assertEquals("nas", shortTailnetName("nas.example.ts.net", "example.ts.net"))
        assertEquals("nas.other.net", shortTailnetName("nas.other.net", "example.ts.net"))
        assertEquals("直连", PeerText.reachText(PeerText.reach(peer("1", "a", true, TailscalePath.Direct)), 0))
        assertEquals("中继 · fra", PeerText.reachText(PeerText.reach(peer("1", "a", true, TailscalePath.Relay, "fra")), 0))
        assertEquals("在线", PeerText.reachText(PeerText.reach(peer("1", "a", true)), 0))
        assertEquals("离线", PeerText.reachText(PeerText.reach(peer("1", "a", false, TailscalePath.Direct)), 0))
        assertEquals("状态未知", PeerText.reachText(PeerText.reach(peer("1", "a", null, TailscalePath.Direct)), 0))
        assertEquals("macOS", PeerText.osName("darwin"))
        assertEquals("—", PeerText.osName(""))
        assertTrue(PeerText.matches(peer("7", "nas", true), "64.0.7"))
        assertFalse(PeerText.matches(peer("7", "nas", true), "ipad"))
        val sorted = listOf(peer("1", "b", false), peer("2", "c", true), peer("3", "A", true)).sortedWith(PeerText.listOrder)
        assertEquals(listOf("3", "2", "1"), sorted.map { it.id })
        assertNull(PeerText.latency(peer("1", "a", true), 0))
        val relayed = peer("1", "a", true, TailscalePath.Relay, "fra").copy(latencyMs = 81.25)
        assertEquals(81L, PeerText.latency(relayed, 0)?.coldMs)
        assertEquals("fra", TailscaleText.relayName("fra", relayed, base))
        assertEquals("Frankfurt", TailscaleText.relayName("fra", relayed, base.copy(homeRelay = "fra", homeRelayName = "Frankfurt")))
    }

    @Test
    fun exitNodeMenu() {
        val tokyo = TailscaleExitNode(allowLanAccess = false, chosen = true, peer = "tokyo.example.ts.net", selector = "tokyo", usable = true)
        val peers = listOf(peer("1", "office", true).copy(exitNode = true), peer("2", "tokyo", true).copy(exitNode = true), peer("3", "a", true))
        val s = base.copy(peers = peers)
        assertEquals(listOf("office", "tokyo"), ExitNodeText.options(s).map { it.hostname })
        assertNull(ExitNodeText.current(s))
        assertEquals("2", ExitNodeText.current(s.copy(exitNode = tokyo)))
        // One the list does not have is shown by its selector.
        assertEquals("?vps", ExitNodeText.current(s.copy(exitNode = tokyo.copy(peer = null, selector = "vps"))))
        assertNull(ExitNodeText.current(s.copy(exitNode = tokyo, exitNodeOff = true)))
        // 恢复 only when the app's choice is not the configuration's.
        assertNull(ExitNodeText.restorable(s.copy(exitNode = tokyo)))
        assertEquals("office", ExitNodeText.restorable(s.copy(exitNode = tokyo, configuredExitNode = "office.example.ts.net")))
        assertNull(ExitNodeText.restorable(s.copy(exitNode = tokyo.copy(chosen = null), configuredExitNode = "tokyo")))
        assertEquals("office", ExitNodeText.restorable(s.copy(exitNodeOff = true, configuredExitNode = "office")))
        assertTrue(ExitNodeText.isConfigured(peer("1", "office", true), s.copy(configuredExitNode = "office")))
        assertEquals("NAT-PMP · 203.0.113.5:41641", ExitNodeText.portMapping(TailscalePortMapping(externalAddress = "203.0.113.5:41641", natPmp = true, pcp = false, protocol = "nat-pmp", upnp = false)))
        assertEquals("没有", ExitNodeText.portMapping(TailscalePortMapping(natPmp = false, pcp = false, upnp = false)))
    }

    @Test
    fun deviceLines() {
        val mac = peer("1", "mac", true).copy(os = "macOS", osVersion = "15.2", version = "1.78.1-t0123abcd-g4567")
        assertEquals("macOS 15.2", PeerText.system(mac))
        assertEquals("macOS 15.2 · 100.64.0.1", PeerText.line(mac))
        assertEquals("Linux", PeerText.system(mac.copy(os = "linux", osVersion = null)))
        assertEquals("1.78.1", PeerText.version(mac.version!!))
        assertEquals("离线", PeerText.lastOnline(mac, 0))
        assertEquals("3 小时前在线", PeerText.lastOnline(mac.copy(lastSeenMs = 0), 3 * 3_600_000L))
        assertEquals("刚刚在线", PeerText.lastOnline(mac.copy(lastSeenMs = 0), 1_000))
        assertEquals(listOf(PeerText.Role.ExitInUse, PeerText.Role.Subnet), PeerText.roles(mac.copy(exitNode = true, exitNodeInUse = true, subnets = listOf("10.0.0.0/24"))))
        assertTrue(PeerText.named(mac, "mac") && PeerText.named(mac, "mac.example.ts.net") && PeerText.named(mac, "100.64.0.1"))
        assertFalse(PeerText.named(mac, "macbook"))
        val f = TailscaleFilter(online = true, files = true)
        assertEquals("在线 · 收文件", f.summary)
        assertFalse(f.keeps(mac))
        assertTrue(f.keeps(mac.copy(taildropTarget = true)))
        assertNull(TailscaleFilter().summary)
    }

    @Test
    fun mergesStatusEvents() {
        val current = base.copy(peers = listOf(peer("1", "a", true), peer("2", "b", true), peer("3", "c", false)))
        val update = TailscaleStatusUpdate(peers = listOf(peer("2", "b", false), peer("4", "d", true)), removed = listOf("1"), state = TailscaleState.Running, name = "ts")
        val merged = TailscaleMerge.apply(update, current)
        assertEquals(listOf("2", "3", "4"), merged.peers.map { it.id })
        assertEquals(false, merged.peers.first().online)
        // A complete update replaces the list; top-level fields always come whole.
        val complete = TailscaleMerge.apply(update.copy(complete = true, magicDnsSuffix = null), current)
        assertEquals(listOf("2", "4"), complete.peers.map { it.id })
        assertNull(complete.magicDnsSuffix)
    }

    @Test
    fun transfersInWords() {
        val t = TaildropSending(filename = "a.jpg", id = "x", name = "ts", sent = 25, size = 100, state = TaildropSendState.Sending, target = "nas")
        assertEquals("发送中 25%", Taildrop.progressText(t))
        assertEquals("发送中 100%", Taildrop.progressText(t.copy(size = 0, sent = 0)))
        assertEquals("已发送", Taildrop.progressText(t.copy(state = TaildropSendState.Done)))
    }
}

class TailscaleStoreTest {
    /** Received files written into a directory, as MediaStore would take them. */
    private class DirFiles(val dir: File) : TaildropFiles {
        val announced = mutableListOf<Pair<String, String?>>()

        override fun create(name: String, size: Long): TaildropFiles.Output {
            val file = File(dir, name)
            val raf = RandomAccessFile(file, "rw")
            return object : TaildropFiles.Output {
                override val fd = raf.fd

                override fun finish(): TaildropFiles.Saved {
                    raf.close()
                    return TaildropFiles.Saved(name, file.toURI().toString())
                }

                override fun discard() {
                    raf.close()
                    file.delete()
                }
            }
        }

        override fun announce(saved: TaildropFiles.Saved, from: String?, size: Long) {
            announced += saved.name to from
        }
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun exitNodePingAndFiles() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        val store = KernelStore(sample, backgroundScope)
        val dir = kotlin.io.path.createTempDirectory("taildrop").toFile()
        val files = DirFiles(dir)
        store.taildrop.files = files
        store.taildrop.io = EmptyCoroutineContext
        store.start()
        SampleController(sample).start()
        advanceUntilIdle()
        val model = TailscaleModel(store, backgroundScope)
        val ts = model.status("ts")!!
        assertEquals("ipad", model.shown("ts").first().hostname)
        model.filter = TailscaleFilter(online = true)
        assertEquals(7, model.shown("ts").size)
        model.search = "tokyo"
        assertEquals(listOf("tokyo-vps"), model.shown("ts").map { it.hostname })
        assertEquals("ts" to ts.peers.first { it.hostname == "nas" }.id, model.find("nas"))

        // The configuration names nas; choosing it drops the runtime choice instead.
        val nas = ts.peers.first { it.hostname == "nas" }
        model.useExitNode(nas, ts)
        advanceUntilIdle()
        assertTrue(sample.sent.last().second, sample.sent.last().second == """{"name":"ts"}""")
        assertEquals(nas.id, ExitNodeText.current(model.status("ts")!!))
        assertNull(ExitNodeText.restorable(model.status("ts")!!))
        // None over a configured one is a choice of its own.
        model.chooseExitNode(null, model.status("ts")!!)
        advanceUntilIdle()
        assertEquals(true, model.status("ts")!!.exitNodeOff)
        assertEquals("nas", ExitNodeText.restorable(model.status("ts")!!))

        model.ping(nas, "ts")
        assertEquals(PeerPing.Running, model.pings[nas.id])
        // Work in the background scope does not hold up advanceUntilIdle: move the clock instead.
        advanceTimeBy(500)
        assertTrue(model.pings[nas.id].toString(), model.pings[nas.id] is PeerPing.Answered)

        // A status event: the peer it names is replaced, the removed one dropped.
        sample.push(
            Notice.Payload.TailscaleStatus(
                TailscaleStatusUpdate(peers = listOf(nas.copy(online = false)), removed = listOf("n0"), state = TailscaleState.Running, name = "ts", magicDnsSuffix = "example.ts.net"),
            ),
        )
        assertEquals(9, store.tailscale.first().peers.size)
        assertEquals(false, store.tailscale.first().peers.first { it.id == nas.id }.online)

        // Sending passes the open file; the kernel's events then report it.
        val file = File(dir, "out.bin").apply { writeBytes(ByteArray(1000)) }
        val input = FileInputStream(file)
        var closed = false
        store.taildrop.send(listOf(TaildropSource("out.bin", 1000, input.fd) { closed = true; input.close() }), nas, "ts")
        advanceUntilIdle()
        assertTrue(closed)
        val send = sample.sent.last { it.first == "tailscale.file.send" }.second
        assertTrue(send, send.contains(""""target":"n2"""") && send.contains(""""filename":"out.bin"""") && send.contains(""""name":"ts""""))
        val t = store.taildrop.transferTo(nas, "ts")!!
        assertEquals(TaildropSendState.Sending, t.state)
        sample.push(Notice.Payload.TaildropSending(t.copy(sent = 1000, state = TaildropSendState.Done)))
        assertEquals(TaildropSendState.Done, store.taildrop.transferTo(nas, "ts")!!.state)

        // A file arrives: it is taken into the folder and announced.
        sample.receive("photo.jpg", "macbook", "hello".toByteArray())
        advanceUntilIdle()
        assertEquals("hello", File(dir, "photo.jpg").readText())
        assertEquals(listOf("photo.jpg" to "macbook"), files.announced)
        assertTrue(store.recent.first().text.startsWith("收到文件 photo.jpg"))
        // Kept with its sender, for the device's details.
        val macbook = ts.peers.first { it.hostname == "macbook" }
        assertEquals(listOf("photo.jpg"), store.taildrop.receivedFrom(macbook, "ts").map { it.name })
        assertEquals(emptyList<String>(), store.taildrop.receivedFrom(nas, "ts").map { it.name })
        // A device of the same name in another tailnet has files of its own.
        assertNull(store.taildrop.transferTo(nas, "work"))
        assertEquals(emptyList<String>(), store.taildrop.receivedFrom(macbook, "work").map { it.name })
        sample.receive("plan.pdf", "macbook", "work".toByteArray(), endpoint = "work")
        advanceUntilIdle()
        assertEquals(listOf("plan.pdf"), store.taildrop.receivedFrom(macbook, "work").map { it.name })
        assertEquals(listOf("photo.jpg"), store.taildrop.receivedFrom(macbook, "ts").map { it.name })
        dir.deleteRecursively()
    }
}
