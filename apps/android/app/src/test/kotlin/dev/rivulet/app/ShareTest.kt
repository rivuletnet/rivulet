package dev.rivulet.app

import android.app.Application
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.net.Uri
import android.provider.Settings
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextReplacement
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.platform.app.InstrumentationRegistry
import dev.rivulet.app.model.NearbyModel
import dev.rivulet.app.sample.SampleSharing
import dev.rivulet.app.system.LocalNetwork
import dev.rivulet.app.system.NsdFinder
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.get
import dev.rivulet.control.string
import java.io.File
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowLooper

/** Giving configurations to someone and taking them, on the real activity; the events of the
 * devices nearby are the ones of `rivulet share nearby`. Each test has classes loaded anew, as in
 * [LinkPagesTest]. */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w411dp-h1600dp-xxhdpi")
class ShareTest {
    @get:Rule
    val compose = createEmptyComposeRule()

    private var scenario: ActivityScenario<MainActivity>? = null
    private val app get() = ApplicationProvider.getApplicationContext<TestApplication>()
    private val sharing get() = app.sharing as SampleSharing

    /** What was asked for nearby so far, by name. */
    private val done get() = sharing.commands.map { if (it == "end") it else RivuletJson.parseToJsonElement(it)["do"].string }

    private fun launch(change: Intent.() -> Unit = {}) {
        scenario = ActivityScenario.launch(Intent(app, MainActivity::class.java).putExtra("onboarded", true).apply(change))
        compose.waitForIdle()
    }

    @After
    fun close() {
        scenario?.takeIf { it.state != Lifecycle.State.DESTROYED }?.close()
    }

    private fun click(text: String) = compose.onNodeWithText(text).performClick().also { compose.waitForIdle() }

    private fun there(text: String) = compose.onAllNodesWithText(text).fetchSemanticsNodes().isNotEmpty()

    private fun wait(text: String) = compose.waitUntil(5_000) {
        compose.waitForIdle()
        there(text)
    }

    private fun happen(event: String) {
        sharing.happen(event)
        compose.waitForIdle()
    }

    /** The page of 日常, which follows a Mac, and 分享 on it. */
    private fun openShare() {
        launch { putExtra("start", true).putExtra("page", "Config").putExtra("follow", "current") }
        compose.waitUntil(5_000) { app.store.follow != null && app.store.summary.components.isNotEmpty() }
        compose.waitForIdle()
        click("日常")
        compose.onNodeWithContentDescription("更多").performClick()
        click("分享")
        wait(SampleSharing.PASSPHRASE)
    }

    @Test
    @Config(instrumentedPackages = ["share.1"])
    fun aDeviceNearbyIsGivenTheWholeConfiguration() {
        openShare()
        compose.onNodeWithText("分享「日常」").assertExists()
        compose.onNodeWithText("让对方在「配置」里点「+」，打开「导入」").assertExists()
        assertEquals("others do not see the one that gives", listOf("look"), done)
        happen("""{"event":"devices","devices":[{"id":"a","name":"客厅的平板","platform":"android"},{"id":"b","name":"Lin","platform":"other"}]}""")
        assertFalse(there("让对方在「配置」里点「+」，打开「导入」"))
        click("客厅的平板")
        val sent = RivuletJson.parseToJsonElement(sharing.commands.last())
        assertEquals("a", sent["to"].string)
        assertEquals("日常", sent["name"].string)
        val text = sent["text"].string.orEmpty()
        assertTrue("tokyo-naive" in text && "\"rules\"" in text && "\"follow\"" !in text)
        happen("""{"event":"waiting","digits":"4821"}""")
        compose.onNodeWithText("等对方接收").assertExists()
        compose.onNodeWithText("4821").assertExists()
        // One that is gone from the network meanwhile is still waited for.
        happen("""{"event":"devices","devices":[]}""")
        compose.onNodeWithText("4821").assertExists()
        compose.onNodeWithContentDescription("收回").performClick()
        compose.waitForIdle()
        assertEquals("cancel", done.last())
        compose.onNodeWithText("让对方在「配置」里点「+」，打开「导入」").assertExists()

        happen("""{"event":"devices","devices":[{"id":"a","name":"客厅的平板","platform":"android"}]}""")
        val ends = mapOf(
            """{"event":"declined"}""" to "对方没有接收", """{"event":"failed","why":"unreachable"}""" to "连不上",
            """{"event":"failed","why":"busy"}""" to "对方正在看别人的分享", """{"event":"failed","why":"version"}""" to "对方的版本不同，更新后再试",
            """{"event":"failed","why":"lost"}""" to "断开了", """{"event":"sent"}""" to "已发给对方",
        )
        for ((event, said) in ends) {
            click("客厅的平板")
            assertEquals("send", done.last())
            happen(event)
            compose.onNodeWithText(said).assertExists()
        }
        // One that left is still told of, until it is back under another id.
        click("客厅的平板")
        happen("""{"event":"devices","devices":[]}""")
        happen("""{"event":"failed","why":"lost"}""")
        compose.onNodeWithText("断开了").assertExists()
        happen("""{"event":"devices","devices":[{"id":"c","name":"客厅的平板","platform":"android"}]}""")
        assertFalse(there("断开了"))
        click("客厅的平板")
        compose.onNodeWithContentDescription("返回").performClick()
        compose.waitForIdle()
        assertEquals(listOf("cancel", "end"), done.takeLast(2))
        assertTrue(app.nearby.outcomes.isEmpty())
    }

    @Test
    @Config(instrumentedPackages = ["share.2"])
    fun whatKeepsDevicesFromBeingFoundIsSaid() {
        openShare()
        happen("""{"event":"trouble","trouble":"failed"}""")
        compose.onNodeWithText("找不了附近的设备").assertExists()
        assertFalse(there("去设置"))
        happen("""{"event":"trouble","trouble":"denied"}""")
        compose.onNodeWithText("不能访问本地网络").assertExists()
        compose.onNodeWithText("去设置").assertExists()
        happen("""{"event":"trouble","trouble":null}""")
        compose.onNodeWithText("让对方在「配置」里点「+」，打开「导入」").assertExists()
    }

    private fun handed(): Intent {
        click("发送…")
        return shadowOf(app as Application).nextStartedActivity.getParcelableExtra(Intent.EXTRA_INTENT, Intent::class.java)!!
    }

    @Test
    @Config(instrumentedPackages = ["share.3"])
    fun anotherAppIsGivenItSealed() {
        openShare()
        compose.onNodeWithText("口令另外告诉对方").assertExists()
        click(SampleSharing.PASSPHRASE)
        assertEquals(SampleSharing.PASSPHRASE, app.getSystemService(ClipboardManager::class.java).primaryClip!!.getItemAt(0).text.toString())
        // Too long for a message.
        val long = handed()
        assertEquals("application/octet-stream", long.type)
        assertNull(long.getStringExtra(Intent.EXTRA_TEXT))
        val uri = long.getParcelableExtra(Intent.EXTRA_STREAM, Uri::class.java)!!
        assertEquals("日常.rivulet", uri.lastPathSegment)
        val sealed = app.contentResolver.openInputStream(uri)!!.use { it.readBytes().decodeToString() }
        assertTrue(sealed.startsWith("rivulet-share:日常|"))
    }

    @Test
    @Config(instrumentedPackages = ["share.4"])
    fun aShortOneIsAMessageThatSaysWhereItGoes() {
        launch { putExtra("start", true).putExtra("page", "Config") }
        compose.waitUntil(5_000) { compose.waitForIdle(); there("机场A") }
        click("机场A")
        compose.waitUntil(5_000) { compose.waitForIdle(); app.sample!!.calls.contains("config.history") }
        compose.onNodeWithContentDescription("更多").performClick()
        wait("分享")
        click("分享")
        wait(SampleSharing.PASSPHRASE)
        val short = handed()
        assertEquals("text/plain", short.type)
        val message = short.getStringExtra(Intent.EXTRA_TEXT)!!
        assertEquals("用 Rivulet 打开：复制整段，粘贴到「导入」", message.lines().first())
        assertTrue(message.lines()[1].startsWith("rivulet-share:机场A|"))
        assertTrue(message.length <= 3_000)
    }

    private val offered = """{"event":"offered","offer":"o1","device":"iPhone","platform":"ios","name":"日常","digits":"0317"}"""

    @Test
    @Config(instrumentedPackages = ["share.5"])
    fun whatIsAcceptedIsKeptBesideTheOneInUse() {
        launch { putExtra("start", true) }
        openImport()
        assertEquals(app.nearby.offer, null)
        happen(offered)
        compose.onNodeWithText("iPhone 想分享「日常」给你").assertExists()
        compose.onNodeWithText("0317").assertExists()
        compose.onNodeWithText("和对方屏幕上的数字一样再接收").assertExists()
        click("接收")
        assertFalse(there("0317"))
        assertTrue(""""accept":true""" in sharing.commands.last() && """"offer":"o1"""" in sharing.commands.last())
        happen("""{"event":"received","offer":"o1","name":"日常","text":"{ \"rules\": [] }"}""")
        wait("已存为「日常 2」")
        assertNull("the page has done its part", app.importing)
        assertEquals("end", done.last())
        val made = app.sample!!.sent.single { it.first == "profile.create" }.second
        assertTrue(made, """"name":"日常 2"""" in made && """"select":true""" !in made)
        assertFalse(app.sample!!.calls.contains("profile.switch"))
        click("使用")
        compose.waitUntil(5_000) { app.sample!!.sent.any { it.first == "profile.switch" && "日常 2" in it.second } }
    }

    @Test
    @Config(instrumentedPackages = ["share.6"])
    fun anOfferTakenBackGoesAwayAndOneCutOffIsTold() {
        launch { putExtra("start", true) }
        openImport()
        happen("""{"event":"offered","offer":"o1","device":"iPhone","platform":"ios","name":"","digits":"0317"}""")
        compose.onNodeWithText("iPhone 想分享一份配置给你").assertExists()
        happen("""{"event":"withdrawn","offer":"o1"}""")
        assertFalse(there("0317"))
        assertNull(app.store.actionError)
        happen(offered)
        click("不要")
        assertTrue(""""accept":false""" in sharing.commands.last())
        assertFalse(there("0317"))
        happen(offered)
        click("接收")
        happen("""{"event":"withdrawn","offer":"o1"}""")
        compose.onNodeWithText("没收完，请对方再发一次").assertExists()
    }

    @Test
    @Config(instrumentedPackages = ["share.7"])
    fun theFirstConfigurationComesToTheGuideAndIsUsed() {
        launch { putExtra("onboarded", false).putExtra("empty", true) }
        assertEquals("the step that adds one shows the phone", listOf("show"), done)
        happen(offered)
        click("接收")
        happen("""{"event":"received","offer":"o1","name":"日常","text":"{ \"rules\": [] }"}""")
        wait("连接网络")
        assertEquals(listOf("日常"), app.sample!!.links.names())
        assertNull(app.nearby.saved)
    }

    private val seen = "附近的人可以分享给这台设备"

    private fun openImport() {
        scenario!!.onActivity { app.openImport() }
        compose.waitForIdle()
    }

    /** Only on the page that brings one in, and while it is in front. */
    @Test
    @Config(instrumentedPackages = ["share.8"])
    fun othersSeeThePhoneOnlyWhereOneIsBroughtIn() {
        launch { putExtra("start", true) }
        assertEquals(emptyList<String>(), done)
        openImport()
        assertEquals(listOf("show"), done)
        assertEquals(Settings.Global.getString(app.contentResolver, Settings.Global.DEVICE_NAME) ?: android.os.Build.MODEL, sharing.shownAs)
        assertTrue(there(seen))
        happen("""{"event":"trouble","trouble":"failed"}""")
        assertFalse(there(seen))
        happen("""{"event":"trouble","trouble":"denied"}""")
        compose.onNodeWithText("不能访问本地网络").assertExists()
        compose.onNodeWithText("去设置").assertExists()
        happen("""{"event":"trouble","trouble":null}""")
        assertTrue(there(seen))
        happen(offered)
        scenario!!.moveToState(Lifecycle.State.CREATED)
        assertEquals(listOf("show", "end"), done)
        assertNull(app.nearby.offer)
        // What an ended one still says is nobody's.
        happen(offered)
        assertNull(app.nearby.offer)
        scenario!!.moveToState(Lifecycle.State.RESUMED)
        assertEquals(listOf("show", "end", "show"), done)
        scenario!!.recreate()
        compose.waitForIdle()
        assertEquals("turning the phone goes on", listOf("show", "end", "show"), done)
        compose.onNodeWithContentDescription("关闭").performClick()
        compose.waitForIdle()
        assertEquals(listOf("show", "end", "show", "end"), done)
        // Nodes for a configuration there is: a whole one has no place there.
        scenario!!.onActivity { app.openAdding(app.store) }
        compose.waitForIdle()
        assertEquals("end", done.last())
        assertFalse(there(seen))
    }

    /** The page left before the answer takes it back; after it, what is on its way still comes. */
    @Test
    @Config(instrumentedPackages = ["share.14"])
    fun whatIsAcceptedComesThoughThePageIsLeft() {
        launch { putExtra("start", true) }
        openImport()
        happen(offered)
        scenario!!.onActivity { app.closeImport() }
        compose.waitForIdle()
        assertNull(app.nearby.offer)
        assertEquals("end", done.last())
        openImport()
        happen(offered)
        click("接收")
        scenario!!.onActivity { app.closeImport() }
        compose.waitForIdle()
        assertEquals("answer", done.last())
        // The page of something else open meanwhile is not closed by it.
        scenario!!.onActivity { app.openAdding(app.store) }
        compose.waitForIdle()
        happen("""{"event":"received","offer":"o1","name":"日常","text":"{ \"rules\": [] }"}""")
        compose.waitUntil(5_000) {
            compose.waitForIdle()
            done.last() == "end"
        }
        assertEquals("日常 2", app.nearby.saved)
        assertTrue(app.importing != null)
        // Cut off instead.
        openImport()
        happen(offered)
        click("接收")
        scenario!!.onActivity { app.closeImport() }
        compose.waitForIdle()
        happen("""{"event":"withdrawn","offer":"o1"}""")
        assertEquals("没收完，请对方再发一次", app.store.actionError)
        assertEquals("end", done.last())
    }

    @Test
    @Config(instrumentedPackages = ["share.9"])
    fun leavingTheAppEndsWhatWaits() {
        openShare()
        happen("""{"event":"devices","devices":[{"id":"a","name":"Mac","platform":"macos"}]}""")
        click("Mac")
        scenario!!.moveToState(Lifecycle.State.CREATED)
        scenario!!.moveToState(Lifecycle.State.RESUMED)
        compose.waitForIdle()
        assertEquals(listOf("send", "end", "look"), done.takeLast(3))
        happen("""{"event":"devices","devices":[{"id":"a","name":"Mac","platform":"macos"}]}""")
        compose.onNodeWithText("断开了").assertExists()
    }

    private val message = "用 Rivulet 打开：复制整段，粘贴到「导入」\nrivulet-share:旅行|{ \"nodes\": [], \"rules\": [] }."

    /** From another app. */
    private fun arrive(intent: Intent) {
        scenario!!.onActivity { InstrumentationRegistry.getInstrumentation().callActivityOnNewIntent(it, intent) }
        compose.waitForIdle()
    }

    private fun unseal() {
        val phrase = compose.onNode(hasText("口令") and hasSetTextAction())
        phrase.performTextReplacement("k7mp-3xqd-0000")
        click("继续")
        wait("口令不对")
        phrase.performTextReplacement("K7MP 3XQD 9RWT")
        assertFalse(there("口令不对"))
        click("继续")
        wait("导入")
        compose.onNodeWithText("旅行").assertExists()
    }

    @Test
    @Config(instrumentedPackages = ["share.10"])
    fun aSealedMessageAsksForItsPassphrase() {
        launch { putExtra("start", true) }
        app.openImport()
        compose.waitForIdle()
        app.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("", message.dropLast(1)))
        click("粘贴")
        compose.onNode(hasText("口令") and hasSetTextAction()).performTextReplacement(SampleSharing.PASSPHRASE)
        click("继续")
        wait("内容不完整，请对方重发")
        app.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("", message))
        click("粘贴")
        unseal()
        click("导入")
        compose.waitUntil(5_000) { app.sample!!.sent.any { it.first == "profile.create" && """"name":"旅行"""" in it.second } }
    }

    @Test
    @Config(instrumentedPackages = ["share.11"])
    fun aMessageFromAnotherAppIsReadAsIfPasted() {
        launch { putExtra("start", true) }
        arrive(Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, message))
        unseal()
    }

    @Test
    @Config(instrumentedPackages = ["share.12"])
    fun aSealedFileAsksForItsPassphrase() {
        val file = File(app.cacheDir, "旅行.rivulet").apply { writeText(message.lines()[1]) }
        launch { putExtra("start", true) }
        arrive(Intent(Intent.ACTION_VIEW).setDataAndType(Uri.fromFile(file), "application/octet-stream"))
        wait("旅行.rivulet")
        unseal()
    }

    @Test
    @Config(instrumentedPackages = ["share.13"])
    fun theSystemIsAskedForTheLocalNetworkOnce() {
        val access = LocalNetwork(app, app.settings, { null }, {}, demanded = true)
        val nearby = NearbyModel(app.store, app.scope, sharing, app.importer, access, { "Phone" }, { true }, {}, {})
        nearby.front(true)
        assertFalse("the app opened says nothing of why", access.asking)
        nearby.show(this)
        assertTrue(access.asking)
        assertEquals(listOf("show"), done)
        access.answered(canAskAgain = true)
        nearby.hide(this)
        nearby.look()
        assertFalse("asked once; the page's button asks again", access.asking)

        val said = mutableListOf<String?>()
        val finder = NsdFinder(app, { access.granted }, object : NsdFinder.Finds {
            override fun saw(instance: String, addresses: List<String>, port: Int, txt: Map<String, String>) = error(instance)

            override fun lost(instance: String) = error(instance)

            override fun trouble(why: String?) {
                said += why
            }
        })
        finder.show(1234u, emptyMap())
        finder.look()
        ShadowLooper.idleMainLooper()
        assertEquals(listOf<String?>("denied"), said)
        finder.end()
    }
}
