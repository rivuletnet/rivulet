package dev.rivulet.app

import android.app.NotificationManager
import com.google.zxing.BarcodeFormat
import com.google.zxing.qrcode.QRCodeWriter
import dev.rivulet.app.logic.FollowedFile
import dev.rivulet.app.logic.HomeNotice
import dev.rivulet.app.logic.ImportPlan
import dev.rivulet.app.logic.Links
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.logic.ReasonText
import dev.rivulet.app.logic.changedMs
import dev.rivulet.app.model.ConfigEditor
import dev.rivulet.app.model.ConfigImport
import dev.rivulet.app.model.ConfigModel
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.LinkCalls
import dev.rivulet.app.model.LinkModel
import dev.rivulet.app.model.NodesModel
import dev.rivulet.app.model.PairModel
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.app.sample.SampleLinks
import dev.rivulet.app.system.AttentionActions
import dev.rivulet.app.system.AttentionNotifier
import dev.rivulet.app.system.QrReader
import dev.rivulet.control.Empty
import dev.rivulet.control.FollowSource
import dev.rivulet.control.FollowState
import dev.rivulet.control.LinkState
import dev.rivulet.control.Methods
import dev.rivulet.control.ProfileInfo
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.TextTable
import dev.rivulet.control.array
import dev.rivulet.control.get
import dev.rivulet.control.string
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.delay
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/** Pairing, following and 允许接入, below the pages. */
@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
@Config(application = android.app.Application::class, sdk = [36])
class LinksTest {
    private val allowFollow = TextTable.fill(TextTable.next.getValue("follow.not_allowed"), mapOf("device" to "书房的 Mac", "here_word" to "'Pixel 10'"))
    private fun pairAgain(device: String) = TextTable.fill(TextTable.next.getValue("link.removed"), mapOf("device" to device))

    private fun TestScope.setUp(running: Boolean = true): Pair<SampleKernel, KernelStore> {
        val sample = SampleKernel(schema = Repo.configSchema)
        val store = KernelStore(sample, backgroundScope)
        store.start()
        if (running) sample.setRunning(true)
        advanceUntilIdle()
        return sample to store
    }

    private fun TestScope.calls(sample: SampleKernel, store: KernelStore) = LinkCalls(store, sample.links, UnconfinedTestDispatcher(testScheduler))

    @Test
    fun onlyAPairingCodeIsOne() {
        assertEquals(SampleLinks.CODE, Links.code("  ${SampleLinks.CODE}\n"))
        assertEquals("书房的 Mac", Links.codeDevice(SampleLinks.CODE))
        assertEquals("A+B", Links.codeDevice("rivulet://pair?v=1&n=A+B"))
        assertNull(Links.codeDevice("rivulet://pair?v=1"))
        assertNull(Links.code("https://example.com/sub"))
        assertNull(Links.code("rivulet://pair?v=1 and more"))
    }

    @Test
    fun thePhoneWithoutAConfigurationPairsAndFollowsItsFirst() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = setUp(running = false)
        sample.links.profiles = emptyList()
        val model = PairModel(calls(sample, store), backgroundScope, "Pixel", follow = true)
        assertFalse(model.ready)
        model.edit("https://example.com/sub")
        assertEquals("不是配对码", model.error)
        assertFalse(model.ready)
        model.edit("rivulet://pair?v=1&s=expired&n=Mac")
        assertNull(model.error)
        model.pair()
        advanceUntilIdle()
        assertEquals("配对码过期了", model.error)
        assertNull(model.joined)

        model.edit(SampleLinks.CODE)
        model.pair()
        advanceUntilIdle()
        assertNull(model.error)
        val joined = checkNotNull(model.joined)
        assertEquals("书房的 Mac", joined.device.name)
        assertEquals(listOf("日常", "出差"), joined.profiles.map { it.name })
        model.follow(joined.profiles.first())
        advanceUntilIdle()
        assertEquals(ConfigImport.Result.Imported("日常", vpn = true, from = "书房的 Mac"), model.done)
        // Nothing of it went to a kernel that does not run.
        assertTrue(sample.calls.none { it.startsWith("link.") || it.startsWith("follow.") })
    }

    @Test
    fun aNameThatIsTakenHereGetsAnother() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = setUp()
        sample.links.pair()
        store.loadLinks()
        val result = calls(sample, store).follow(store.links!!.devices.single(), "日常")
        assertEquals("日常 2", result.name)
        val sent = sample.sent.last { it.first == "follow.start" }.second
        assertTrue(sent, "\"select\":true" in sent && "\"profile\":\"日常\"" in sent)
        // The one every device has says nothing of where it is from.
        assertEquals("书房的 Mac", calls(sample, store).follow(store.links!!.devices.single(), "默认").name)
    }

    @Test
    fun eachStateSaysWhyTheNewestIsNotInUse() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = setUp()
        val said = listOf("current", "waiting", "unreachable", "refused", "not_allowed", "gone", "unpaired").associateWith { case ->
            sample.links.follow(case)
            advanceUntilIdle()
            Links.problem(store.follow!!)?.whole
        }
        assertEquals(
            mapOf(
                "current" to null, "waiting" to "等待第一次同步", "unreachable" to "连不上 书房的 Mac\n看看 书房的 Mac 是不是开着、连着网，Rivulet 在运行",
                "not_allowed" to "书房的 Mac 没有打开允许跟随\n$allowFollow",
                "refused" to "引用的文件读不到 · rules/work.json", "gone" to "对方没有配置 日常 了", "unpaired" to "书房的 Mac 移除了这台设备\n${pairAgain("书房的 Mac")}",
            ),
            said,
        )
        assertTrue(Links.quiet(FollowState.Unreachable))
        assertFalse(Links.quiet(FollowState.Refused))
        sample.links.follow("refused")
        advanceUntilIdle()
        assertEquals(listOf("对方没有组 work 了", "名字和对方的重复"), store.follow!!.leftOut!!.map(Links::leftOut))
    }

    @Test
    fun stoppingMakesItThisPhonesOwn() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = setUp()
        sample.links.follow("current")
        store.loadFollow()
        store.loadConfig()
        assertTrue(store.followed)
        assertTrue(store.editable(SampleLinks.ADDED))
        assertFalse(store.editable("tokyo-naive"))
        store.stopFollowing(SampleLinks.PROFILE)
        advanceUntilIdle()
        assertFalse(store.followed)
        assertTrue(store.editable("tokyo-naive"))
        assertTrue(sample.sent.any { it.first == "follow.stop" && "日常" in it.second })
    }

    /** Its file says only whom it follows and what was added here. */
    @Test
    fun aFollowedConfigurationIsShownWhole() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = setUp()
        val model = ConfigModel(store, backgroundScope, UnconfinedTestDispatcher(testScheduler))
        val editor = ConfigEditor(model, backgroundScope)
        model.load()
        editor.open()
        assertNull(model.followedText)
        assertEquals(model.fileText, editor.draft)

        sample.links.follow("current")
        store.loadFollow()
        store.loadConfig()
        model.load()
        editor.open()
        val view = store.configView()
        assertNull(view.file.config["rules"])
        val shown = Json.parseToJsonElement(editor.draft!!)
        assertEquals(view.config["rules"].array!!, shown["rules"].array)
        assertEquals(view.config["nodes"].array!!, shown["nodes"].array)
        assertNull(shown["follow"])
        assertFalse(model.editable)

        store.stopFollowing(SampleLinks.PROFILE)
        advanceUntilIdle()
        model.load()
        editor.open()
        assertNull(model.followedText)
        assertEquals(model.fileText, editor.draft)
        assertTrue(model.editable)
    }

    @Test
    fun theWholeWorksWithoutTheOtherDevice() {
        val effective = Json.parseToJsonElement("""{"follow":{"device":"m","profile":"日常"},"nodes":[{"name":"a"}],"final":"a"}""")
        assertEquals("""{"nodes":[{"name":"a"}],"final":"a"}""", Json.parseToJsonElement(ImportPlan.standalone(effective)).toString())
    }

    /** The time of the file is of what was added here, or of nothing at all. */
    @Test
    fun howOldAFollowedConfigurationIsComesFromItsVersion() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = setUp()
        sample.links.follow("current")
        store.loadFollow()
        val status = store.follow!!
        val profile = store.call(Methods.profileList, Empty()).first { it.current }
        assertNotNull(profile.modifiedAtMs)
        assertEquals(status.version!!.modifiedAtMs, profile.changedMs(status))
        assertEquals(status.version!!.receivedAtMs, profile.changedMs(status.copy(version = status.version!!.copy(modifiedAtMs = null))))
        assertNull(profile.changedMs(status.copy(version = null)))
        assertNull(profile.copy(current = false).changedMs(status))
        assertEquals(profile.modifiedAtMs, profile.copy(follows = null).changedMs(status))
    }

    @Test
    fun aNodeAddedToAFollowedConfigurationIsAllThatIsWritten() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = setUp()
        sample.links.follow("current")
        store.loadFollow()
        store.loadConfig()
        val nodes = NodesModel(store, backgroundScope)
        nodes.load()
        nodes.beginNewNodeLike(SampleLinks.ADDED)
        nodes.update { it.copy(value = it.value + ("name" to JsonPrimitive("mine")), memberOf = mapOf("proxy" to true, "udp" to true)) }
        val ops = nodes.change(nodes.editing!!)!!.write!!
        assertEquals(listOf("nodes" to "mine", "groups" to "proxy", "groups" to "udp"), ops.map { it["section"].string to it["name"].string })
        assertEquals(listOf(SampleLinks.ADDED, "mine"), ops[1]["value"]["members"].array!!.map { it.string })
        assertEquals(setOf("name", "members"), (ops[2]["value"] as JsonObject).keys)
    }

    @Test
    fun onlyWhatWasAddedIsInTheFile() {
        val file = RivuletJson.parseToJsonElement(
            """{"follow":{"device":"m","profile":"日常"},"nodes":[{"name":"mine","type":"socks"}],"subscriptions":[{"name":"sub"}],
               "groups":[{"name":"proxy","members":["mine"]},{"name":"udp","members":["mine",{"subscription":"sub"}]}]}""",
        )
        assertTrue(FollowedFile.follows(file))
        assertEquals(setOf("mine", "sub"), FollowedFile.added(file))
        fun brief(ops: List<kotlinx.serialization.json.JsonElement>) = ops.map { "${it["op"].string} ${it["section"].string} ${it["name"].string}" }
        // Out of a group: it is sent with its name alone, and the kernel, which lets nobody remove
        // a group of the other device, drops the entry.
        val out = FollowedFile.save(file, (file["nodes"].array!![0] as JsonObject), "mine", mapOf("proxy" to false))
        assertEquals(setOf("name"), (out.last()["value"] as JsonObject).keys)
        assertEquals("upsert groups proxy", brief(out).last())
        assertEquals(listOf("remove nodes mine"), brief(FollowedFile.remove(file, "mine")))
        assertEquals(listOf("remove subscriptions sub"), brief(FollowedFile.remove(file, "sub")))
        assertEquals(listOf("upsert subscriptions new", "upsert groups proxy"), brief(FollowedFile.addSource(file, "new", "https://example.com/s", "proxy")))
        assertEquals(listOf("upsert subscriptions new"), brief(FollowedFile.addSource(file, "new", "https://example.com/s", null)))
        val sub = file["subscriptions"].array!![0] as JsonObject
        val moved = FollowedFile.saveSource(file, sub, "sub", mapOf("proxy" to true, "udp" to false))!!
        assertEquals(listOf("upsert groups proxy", "upsert groups udp"), brief(moved))
        assertEquals(listOf("sub"), moved[0]["value"]["members"].array!!.mapNotNull { it["subscription"].string })
        assertEquals(listOf("mine"), moved[0]["value"]["members"].array!!.mapNotNull { it.string })
        assertEquals(setOf("name", "members"), (moved[1]["value"] as JsonObject).keys)
        // A group the other device has no more can still be left.
        val now = RivuletJson.parseToJsonElement("""{"nodes":[{"name":"mine","type":"naive"}],"groups":[{"name":"proxy"}]}""")
        assertEquals(mapOf("proxy" to false, "udp" to true), FollowedFile.memberOf(file, now, "subscriptions", "sub"))
        assertEquals("socks", FollowedFile.node(file, "mine")!!["type"].string)
        assertNull(FollowedFile.node(now, "mine"))
        val nodes = ImportPlan.Nodes.List(listOf(RivuletJson.parseToJsonElement("""{"name":"mine","type":"socks"}""")))
        assertEquals(listOf("upsert nodes mine-2", "upsert groups proxy"), brief(FollowedFile.addNodes(file, nodes, "proxy", setOf("mine"))))
    }

    @Test
    fun theMacLookingIsToldUntilItIsClosed() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = setUp()
        val context = androidx.test.core.app.ApplicationProvider.getApplicationContext<android.app.Application>()
        val manager = context.getSystemService(NotificationManager::class.java)
        fun shown() = manager.activeNotifications.map { it.notification }
        store.conclusionSink = AttentionNotifier(context)
        sample.links.pair()
        val model = LinkModel(calls(sample, store), backgroundScope)
        model.load()
        val mac = model.devices!!.single()
        // That it may look is no news, that it looks is.
        model.letLook(mac.id, true)
        advanceUntilIdle()
        assertNotNull(model.device(mac.id)!!.access)
        assertTrue(shown().isEmpty())

        sample.links.open()
        advanceUntilIdle()
        val note = Notices.note(store.conclusions.single { it.kind.raw == "device_viewing" })
        assertEquals("书房的 Mac 正在查看这台设备", note.title)
        // The system's says it in one line, the app's in two; the button is called the same.
        assertNull(note.body)
        assertEquals("不再允许", note.buttons.single().label)
        fun card(c: dev.rivulet.control.Conclusion) = HomeNotice.of(listOf(c), null).single().let { it.title to it.body }
        val looks = store.conclusions.single { it.kind.raw == "device_viewing" }
        assertEquals("正在查看这台设备" to "书房的 Mac · Rivulet", card(looks))
        assertTrue(HomeNotice.of(listOf(looks), null).single().looking)
        assertEquals("正在查看这台设备" to "书房的 Mac", card(looks.copy(args = looks.args!! - "viewer")))
        assertTrue(note.silent)
        assertEquals(Notices.Target.Device(mac.id), note.target)
        assertEquals(listOf<Notices.Button>(Notices.Button.StopAccess(mac.id)), note.buttons)
        val n = shown().single()
        assertEquals(Notices.Channel.Viewing.id, n.channelId)
        assertTrue(model.viewing(mac.id))
        val close = shadowOf(n.actions.single().actionIntent)
        assertTrue(close.isBroadcast)
        assertEquals(AttentionActions::class.java.name, close.savedIntent.component!!.className)

        // It stopped: told for a while, but it does not look now.
        sample.links.open(lately = true)
        advanceUntilIdle()
        val looked = store.conclusions.single { it.kind.raw == "device_viewing" }
        assertEquals("刚才查看过这台设备" to "书房的 Mac · Rivulet", card(looked))
        assertEquals("书房的 Mac 刚才查看过这台设备", Notices.note(looked).title)
        assertFalse(model.viewing(mac.id))

        store.disallow(mac.id)
        advanceUntilIdle()
        assertNull(model.device(mac.id)!!.access)
        assertFalse(model.viewing(mac.id))
        assertTrue(shown().isEmpty())
    }

    /** Switched while the VPN is off as well, and at once; the last word counts. */
    @Test
    fun accessIsSwitchedWithoutTheKernelRunning() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = setUp(running = false)
        sample.links.pair()
        val model = LinkModel(calls(sample, store), backgroundScope)
        model.load()
        val mac = model.devices!!.single()
        model.letLook(mac.id, true)
        advanceUntilIdle()
        assertNotNull(model.device(mac.id)!!.access)
        assertTrue(sample.calls.none { it.startsWith("link.") })

        val answer = CompletableDeferred<Unit>()
        val slow = LinkModel(LinkCalls(store, sample.links, UnconfinedTestDispatcher(testScheduler)) { answer.await() }, backgroundScope)
        slow.letLook(mac.id, false)
        assertFalse(slow.mayLook(mac.copy(access = dev.rivulet.control.LinkAccess())))
        slow.letLook(mac.id, true)
        assertTrue(slow.mayLook(mac))
        answer.complete(Unit)
        // What waited goes on once the test itself waits.
        delay(1)
        assertNull(store.actionError)
        assertNotNull(slow.device(mac.id)!!.access)
    }

    @Test
    fun aRefusedSwitchGoesBackAndSaysWhy() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = setUp()
        sample.links.pair()
        val model = LinkModel(calls(sample, store), backgroundScope)
        model.load()
        val mac = model.devices!!.single()
        sample.links.refuse = true
        model.letLook(mac.id, true)
        advanceUntilIdle()
        assertFalse(model.mayLook(model.device(mac.id)!!))
        assertEquals("打开失败：没有权限", store.actionError)
    }

    @Test
    fun followedProfilesSurviveAColdStartWithAnotherProfileInUse() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = setUp(running = false)
        val from = FollowSource(device = SampleLinks.MAC, profile = "日常")
        sample.respond(Methods.profileList.name, listOf(
            ProfileInfo(current = true, name = "日常"),
            ProfileInfo(current = false, name = "我的副本", follows = from),
            ProfileInfo(current = false, name = "旅行", follows = from.copy(profile = "出差")),
            ProfileInfo(current = false, name = "其他", follows = from.copy(device = "other")),
        ))
        val model = LinkModel(calls(sample, store), backgroundScope)
        assertEquals(listOf(LinkModel.Followed("日常", "我的副本"), LinkModel.Followed("出差", "旅行")), model.followed(SampleLinks.MAC))
        assertEquals(listOf(LinkModel.Followed("日常", "其他")), model.followed("other"))
        assertTrue(model.followed("unrelated").isEmpty())
    }

    /** Paired for nothing more, nothing of the other device is read. */
    @Test
    fun pairingAloneAsksForNoConfiguration() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = setUp()
        val pairing = PairModel(calls(sample, store), backgroundScope, "Pixel", follow = false)
        pairing.edit(SampleLinks.CODE)
        pairing.pair()
        advanceUntilIdle()
        assertTrue(pairing.joined!!.profiles.isEmpty())
        val sent = sample.sent.single { it.first == "link.join" }.second
        assertFalse(sent, "\"follow\":true" in sent)
        // Its configurations are its own until it says otherwise.
        val model = LinkModel(calls(sample, store), backgroundScope)
        model.loadProfiles(pairing.joined!!.device.id)
        assertEquals("书房的 Mac 没有打开允许跟随", model.profilesProblem!!.text)
        assertEquals(allowFollow, model.profilesProblem!!.next)
    }

    @Test
    fun aDevicesLineSaysHowItStandsAndWhatEachMayDo() {
        val sample = SampleKernel(schema = Repo.configSchema)
        sample.links.pairSeveral()
        val now = System.currentTimeMillis()
        val (mac, server, pc) = (sample.links.call(Methods.linkStatus.name, null) as dev.rivulet.control.LinkStatus).devices
        assertEquals("已连接 · 局域网", Links.line(mac, now))
        assertEquals("正在查看 · 局域网", Links.line(mac, now, viewing = true))
        assertNull(Links.letsLook(mac))
        assertEquals("可以查看", Links.letsLook(server))
        assertEquals("未连接 · 5 小时前", Links.line(pc, now, viewing = true))
        assertEquals("内核停了 · 5 小时前", Links.line(pc.copy(state = LinkState.Stopped), now))
        assertEquals("VPN 关了 · 5 小时前", Links.line(pc.copy(state = LinkState.Stopped, platform = dev.rivulet.control.LinkPlatform.Ios), now))
        // What to do about one that cannot be reached or has removed this phone.
        assertEquals(Links.Problem("连不上 客厅的电脑", "看看 客厅的电脑 是不是开着、连着网，Rivulet 在运行"), Links.problem(pc))
        assertEquals(Links.Problem("机柜 移除了这台设备", pairAgain("机柜")), Links.problem(server.copy(state = LinkState.Removed)))
        assertNull(Links.letsLook(server.copy(state = LinkState.Removed)))
    }

    @Test
    fun aCommandNamesThisPhoneAsOneWord() {
        assertEquals(listOf("Pixel", "'Pixel 10'", "'it'\\''s'", "'-x'", "小米"), listOf("Pixel", "Pixel 10", "it's", "-x", "小米").map(ReasonText::shellWord))
    }

    @Test
    fun aCodeIsReadWhicheverWayThePhoneIsHeld() {
        val side = 480
        val code = QRCodeWriter().encode(SampleLinks.CODE, BarcodeFormat.QR_CODE, side, side)
        // As a camera gives it: rows longer than the picture, the code off the middle, greys.
        val width = 1280
        val height = 720
        val stride = 1344
        fun picture(turned: Boolean, code: com.google.zxing.common.BitMatrix) = ByteArray(stride * height) { 110 }.also { y ->
            for (row in 0 until side) for (column in 0 until side) {
                val dark = if (turned) code[row, side - 1 - column] else code[column, row]
                y[(row + 100) * stride + column + 300] = if (dark) 40 else 200.toByte()
            }
        }
        val reader = QrReader()
        assertEquals(SampleLinks.CODE, reader.read(picture(false, code), stride, width, height))
        assertEquals(SampleLinks.CODE, reader.read(picture(true, code), stride, width, height))
        assertNull(reader.read(ByteArray(stride * height) { 110 }, stride, width, height))
        assertNotNull(Links.code(reader.read(picture(false, code), stride, width, height)!!))
    }
}
