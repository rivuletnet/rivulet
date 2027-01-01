package dev.rivulet.app

import android.app.Notification
import android.app.NotificationManager
import android.content.Intent
import android.content.pm.PackageInfo
import android.content.pm.PackageInstaller
import android.content.pm.Signature
import android.content.pm.SigningInfo
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasScrollToNodeAction
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isDialog
import androidx.compose.ui.test.isToggleable
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.test.performTouchInput
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.HomeNotice
import dev.rivulet.app.logic.NoticeArrivals
import dev.rivulet.app.logic.NoticeTone
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.logic.UpdateLook
import dev.rivulet.app.logic.UpdateNotes
import dev.rivulet.app.model.AppPackages
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.LinkCalls
import dev.rivulet.app.model.OfflineLinks
import dev.rivulet.app.model.SampleController
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.app.sample.SampleUpdate
import dev.rivulet.app.system.AttentionNotifier
import dev.rivulet.app.system.SystemPackages
import dev.rivulet.app.vpn.BootReceiver
import dev.rivulet.app.vpn.VpnState
import dev.rivulet.control.AppUpdate
import dev.rivulet.control.Notice
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.UpdatePhase
import java.io.File
import java.security.MessageDigest
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadow.api.Shadow
import org.robolectric.shadows.ShadowSigningInfo
import org.robolectric.shadows.ShadowVpnService

/** What the kernel says of a newer version, as the app has it. */
@OptIn(ExperimentalCoroutinesApi::class)
class UpdateLookTest {
    private val release = SampleUpdate.RELEASE
    private fun status(phase: UpdatePhase, downloaded: Long = 0, path: String? = null, there: Boolean = true) =
        AppUpdate(daily = true, downloaded = downloaded, path = path, phase = phase, release = release.takeIf { there })

    private fun look(s: AppUpdate, app: String = "0.6.0") = UpdateLook.of(s, app)

    @Test
    fun eachStateHasItsWords() {
        assertNull(look(status(UpdatePhase.NoSource)))
        assertNull(look(status(UpdatePhase.Unsupported)))
        assertNull(look(status(UpdatePhase.Unchecked, there = false))!!.text)
        val said = listOf(
            status(UpdatePhase.Checking) to "正在检查", status(UpdatePhase.Current, there = false) to "已是最新版本", status(UpdatePhase.Unpublished, there = false) to "已是最新版本",
            status(UpdatePhase.Available) to "Rivulet 9.1.0 现已可用", status(UpdatePhase.Downloading, release.size / 2) to "正在下载 50%",
            status(UpdatePhase.Ready, release.size, "/x") to "有可用更新", status(UpdatePhase.Failed, there = false) to "检查失败",
            status(UpdatePhase.Failed, 1) to "下载失败",
        )
        for ((s, text) in said) assertEquals(text, look(s)!!.text)
    }

    @Test
    fun theVersionThatRunsIsNotNew() {
        for (phase in listOf(UpdatePhase.Available, UpdatePhase.Downloading, UpdatePhase.Ready)) assertEquals(UpdateLook.Current, look(status(phase, path = "/x"), app = "9.1.0"))
        assertTrue(UpdateLook.newer("0.10.0", "0.9.9") && UpdateLook.newer("1.0.0", "0.9.9"))
        assertFalse(UpdateLook.newer("0.6.0", "0.6.0") || UpdateLook.newer("0.6.0", "0.10.0"))
    }

    @Test
    fun notesArePlainLines() {
        val lines = UpdateNotes.of("## 新增\n\n- 一\n* 二\n看 https://example.com\n#不是标题\n-也不是")
        assertEquals(
            listOf("Heading 新增", "Item 一", "Item 二", "Text 看 https://example.com", "Text #不是标题", "Text -也不是"), lines.map { "${it.kind} ${it.text}" },
        )
    }

    private fun TestScope.store(free: Boolean, reads: KernelStore.Reads = KernelStore.Reads.Pages): Pair<SampleKernel, KernelStore> {
        val sample = SampleKernel(schema = Repo.configSchema, scope = backgroundScope)
        val store = KernelStore(sample, backgroundScope, reads)
        store.appVersion = "0.6.0"
        store.freeNetwork = { free }
        SampleController(sample).start()
        store.start()
        advanceTimeBy(100)
        return sample to store
    }

    /** Where it costs nothing a check goes on to download, and what is told is that it is here. */
    @Test
    fun onAFreeNetworkItIsToldOnceItIsHere() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = store(free = true)
        assertNull("no source", store.update)
        sample.offerUpdate("current")
        advanceTimeBy(10)
        val news = mutableListOf<String?>()
        store.updateSink = { news += it?.version }
        store.checkUpdate()
        assertEquals(UpdateLook.Checking, store.update)
        advanceTimeBy(700)
        assertTrue(store.update is UpdateLook.Downloading)
        assertNull(store.updateNews)
        advanceTimeBy(5000)
        assertTrue(store.update is UpdateLook.Ready)
        assertEquals(listOf<String?>("9.1.0"), news.distinct().filterNotNull())
        assertEquals("9.1.0", news.last())
    }

    /** Where it costs something it waits for the user, and is told of as it is. */
    @Test
    fun elsewhereTheUserIsAsked() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = store(free = false)
        sample.offerUpdate("current")
        store.checkUpdate()
        advanceTimeBy(5000)
        assertTrue(store.update is UpdateLook.Found)
        assertEquals("9.1.0", store.updateNews?.version)
        assertFalse("update.download" in sample.calls)
        store.fetchUpdate()
        advanceTimeBy(1000)
        assertTrue(store.update is UpdateLook.Downloading)
        store.cancelUpdate()
        advanceTimeBy(5000)
        assertTrue("stays stopped", store.update is UpdateLook.Found)
        assertEquals("9.1.0", store.updateNews?.version)
    }

    @Test
    fun theOneOfTheVpnHearsOfIt() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = store(free = false, KernelStore.Reads.Notification)
        assertTrue(dev.rivulet.control.EventKind.UpdateChanged in KernelStore.NOTIFICATION_KINDS)
        var news: String? = null
        store.updateSink = { news = it?.version }
        sample.offerUpdate("available")
        advanceTimeBy(10)
        assertEquals("9.1.0", news)
    }

    /** While no kernel runs the answer comes at the end. A start of the VPN ends the download, which
     * goes on with the kernel. */
    @Test
    fun aStartOfTheVpnGoesFirst() = runTest(StandardTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema, scope = backgroundScope)
        val store = KernelStore(sample, backgroundScope)
        store.appVersion = "0.6.0"
        val answer = status(UpdatePhase.Available)
        val asked = mutableListOf<String>()
        store.stopped = LinkCalls(store, object : OfflineLinks by sample.links {
            override fun answer(method: String, params: String): String {
                if (!method.startsWith("update.")) return sample.links.answer(method, params)
                asked += method
                return """{"result":${RivuletJson.encodeToString(AppUpdate.serializer(), answer)}}"""
            }
        }, StandardTestDispatcher(testScheduler))
        store.start()
        store.loadStopped()
        assertTrue(store.update is UpdateLook.Found)
        store.fetchUpdate()
        runCurrent()
        assertEquals(listOf("update.status", "update.download"), asked)
        assertTrue("not asked for again by itself", store.update is UpdateLook.Found)
        sample.offerUpdate("available")
        SampleController(sample).start()
        advanceTimeBy(1000)
        assertTrue("update.download" in sample.calls)
        assertTrue(store.update is UpdateLook.Downloading)
    }

    @Test
    fun itFloatsOnceTheAppIsInUse() {
        val arrivals = NoticeArrivals()
        val item = HomeNotice("update:9.1.0", NoticeTone.Update, "x", untold = true)
        assertEquals(emptyList<String>(), arrivals.take(listOf(item), 10, null))
        assertEquals(listOf(item.id), arrivals.take(listOf(item), 20, 15))
        assertEquals(emptyList<String>(), arrivals.take(listOf(item), 30, 15))
        assertEquals(emptyList<String>(), arrivals.take(listOf(item.copy(id = "update:9.2.0", untold = false)), 30, 15))
    }
}

/** The pages and the VPN's half with a newer version, on the real activity. */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w360dp-h800dp-xxhdpi")
class UpdatesTest {
    @get:Rule
    val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<TestApplication>()
    private val manager = app.getSystemService(NotificationManager::class.java)
    private val shown get() = manager.activeNotifications.filter { it.tag == AttentionNotifier.UPDATE_TAG }.map { it.notification }

    private fun launch(page: String? = null, open: String? = null, start: Boolean = true, body: (ActivityScenario<MainActivity>) -> Unit) {
        val intent = Intent(app, MainActivity::class.java).putExtra("onboarded", true).putExtra("start", start)
        page?.let { intent.putExtra("page", it) }
        open?.let { intent.putExtra(MainActivity.EXTRA_OPEN, it) }
        ActivityScenario.launch<MainActivity>(intent).use(body)
    }

    private fun await(m: SemanticsMatcher) = compose.waitUntil(5_000) { compose.onAllNodes(m).fetchSemanticsNodes().isNotEmpty() }
    private fun gone(m: SemanticsMatcher) = compose.waitUntil(5_000) { compose.onAllNodes(m).fetchSemanticsNodes().isEmpty() }
    private fun count(m: SemanticsMatcher) = compose.onAllNodes(m).fetchSemanticsNodes().size
    private fun tap(m: SemanticsMatcher) {
        await(m)
        compose.onNode(m).performSemanticsAction(androidx.compose.ui.semantics.SemanticsActions.OnClick)
        compose.waitForIdle()
    }

    private val sheet = hasAnyAncestor(isDialog())
    private val new = hasText(Format.keepParts("Rivulet 9.1.0 现已可用"))
    private val title = hasText("Rivulet 9.1.0") and sheet

    @Test
    fun aBuildWithoutASourceShowsNothing() = launch("Settings") {
        await(hasText("关于"))
        app.updates.show()
        compose.waitForIdle()
        assertEquals(0, count(hasText("自动检查更新")) + count(hasText("检查更新")) + count(title))
        assertNull(app.updates.notice)
        assertNull(manager.getNotificationChannel(Notices.Channel.Update.id))
        // Neither does it ask to install anything.
        val source = File(Repo.root, "crates/engine/src/app_update/source.json").readText().contains(Regex(""""url"\s*:\s*"[^"]"""))
        val asks = app.packageManager.getPackageInfo(app.packageName, android.content.pm.PackageManager.GET_PERMISSIONS).requestedPermissions.orEmpty().filter { "PACKAGES" in it && "QUERY" !in it }
        assertEquals(if (source) 2 else 0, asks.size)
    }

    /** It floats once, waits in the pill, and is put in place from what it brings. */
    @Test
    fun aVersionIsToldOnceAndInstalled() {
        launch { s ->
            compose.waitUntil(5_000) { app.store.loaded }
            app.sample!!.offerUpdate("ready")
            await(new)
            assertEquals("9.1.0", app.settings.updateTold)
            assertTrue("the app is in use", shown.isEmpty())
            assertEquals("9.1.0", app.side.settings.updateNotified)
            tap(new and hasClickAction())
            await(title)
            assertEquals(1, count(hasText("规则页可以按应用搜索")) )
            tap(hasText("以后") and hasClickAction())
            gone(title)
            // The same version again, after the app was left.
            s.moveToState(Lifecycle.State.STARTED)
            app.sample!!.offerUpdate("downloading")
            app.sample!!.offerUpdate("ready")
            s.moveToState(Lifecycle.State.RESUMED)
            compose.waitForIdle()
            assertFalse(app.updates.notice!!.untold)
            assertTrue(shown.isEmpty())

            app.packages.outcome = { throw AppPackages.Refused("存储空间不够") }
            app.updates.show()
            tap(hasText("更新") and hasClickAction() and sheet)
            await(hasText("更新失败：存储空间不够"))
            app.packages.outcome = {}
            tap(hasText("重试") and hasClickAction() and sheet)
            assertEquals(listOf("9.1.0", "9.1.0"), app.packages.installed)
            gone(hasText("更新失败：存储空间不够"))
        }
    }

    /** While the app is not in use a notification without a sound tells, and opens what it brings. */
    @Test
    fun aNotificationTellsWhileTheAppIsAway() = launch { s ->
        compose.waitUntil(5_000) { app.store.loaded }
        s.moveToState(Lifecycle.State.STARTED)
        app.sample!!.offerUpdate("ready")
        compose.waitUntil(5_000) { shown.isNotEmpty() }
        val n = shown.single()
        assertEquals("软件更新" to "Rivulet 9.1.0 现已可用", n.extras.getCharSequence(Notification.EXTRA_TITLE).toString() to n.extras.getCharSequence(Notification.EXTRA_TEXT).toString())
        assertEquals(NotificationManager.IMPORTANCE_LOW, manager.getNotificationChannel(n.channelId).importance)
        val target = shadowOf(n.contentIntent).savedIntent.getStringExtra(MainActivity.EXTRA_OPEN)
        assertEquals("update", target)
        // Swiped away, it stays away.
        manager.cancelAll()
        app.sample!!.offerUpdate("ready")
        compose.waitForIdle()
        assertTrue(shown.isEmpty())
        // In the VPN's end nothing changes about it.
        app.side.settings.updateNotified = ""
        app.sample!!.offerUpdate("ready")
        compose.waitUntil(5_000) { shown.isNotEmpty() }
        app.side.notifier.stopped()
        app.side.notifier.reconcile(emptyList())
        assertEquals(1, shown.size)
        s.onActivity { it.startActivity(Intent(it, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP).putExtra(MainActivity.EXTRA_OPEN, target)) }
        app.updates.show()
        s.moveToState(Lifecycle.State.RESUMED)
        await(title)
        compose.waitUntil(5_000) { shown.isEmpty() }
        assertEquals("does not float as well", 0, count(new))
        app.sample!!.offerUpdate("current")
        gone(title)
    }

    @Test
    fun aNotificationTurnedOffStaysOff() = launch { s ->
        compose.waitUntil(5_000) { app.store.loaded }
        app.link.set(Notices.Channel.Update.id, false)
        s.moveToState(Lifecycle.State.STARTED)
        app.sample!!.offerUpdate("ready")
        compose.waitForIdle()
        assertTrue(shown.isEmpty())
    }

    /** With the VPN off it is told the same way, below the button that starts it. */
    @Test
    fun withTheVpnOffItWaitsBesideTheStart() = launch(start = false) {
        val button = hasContentDescription("启动") or hasText("启动")
        await(button)
        assertEquals("no last hour to open", 0, count(hasContentDescription("近 1 小时")))
        app.sample!!.offerUpdate("ready")
        kotlinx.coroutines.runBlocking { app.store.loadStopped() }
        await(new)
        val start = compose.onAllNodes(button).fetchSemanticsNodes().first().boundsInRoot
        compose.mainClock.advanceTimeBy(1000)
        assertTrue(compose.onNode(new).fetchSemanticsNode().boundsInRoot.top >= start.bottom)
        gone(new)
        tap(hasContentDescription("1 条提醒"))
        await(new)
        assertEquals(0, count(hasText("近 1 小时")))
        tap(new and hasClickAction())
        await(title)
    }

    /** Where it costs something the pill tells of it all the same, and the button says how much. */
    @Test
    fun elsewhereTheUserDownloads() = launch {
        compose.waitUntil(5_000) { app.store.loaded }
        app.store.freeNetwork = { false }
        app.sample!!.offerUpdate("available")
        tap(new and hasClickAction())
        await(title)
        tap(hasText("下载 48.3 MB") and hasClickAction())
        await(hasText("正在下载", substring = true) and sheet)
        tap(hasText("取消") and hasClickAction() and sheet)
        await(hasText("下载 48.3 MB"))
        app.sample!!.offerUpdate("failed")
        await(hasText("下载失败") and sheet)
        await(hasText("重试") and sheet)
    }

    /** One button for what can be done now, and whether the kernel checks by itself. */
    @Test
    fun theSettingsSayHowItIs() = launch("Settings") {
        compose.waitUntil(5_000) { app.store.loaded }
        app.store.freeNetwork = { false }
        app.updates.told()
        app.sample!!.offerUpdate("current")
        await(hasScrollToNodeAction())
        compose.waitUntil(5_000) { app.store.update != null }
        fun row(m: SemanticsMatcher) = compose.onNode(hasScrollToNodeAction()).performScrollToNode(m)
        row(hasText("自动检查更新"))
        val states = listOf("current" to ("已是最新版本" to "检查更新"), "unchecked" to ("检查失败" to "检查更新"), "downloading" to ("正在下载 42%" to "取消"), "failed" to ("下载失败" to "下载"), "ready" to ("有可用更新" to "更新…"))
        for ((case, says) in states) {
            app.sample!!.offerUpdate(case)
            await(hasText(says.first))
            await(hasText(says.second) and hasClickAction())
        }
        tap(hasText("自动检查更新") and isToggleable())
        compose.waitUntil(5_000) { !app.store.updatesDaily }
        tap(hasText("更新…") and hasClickAction())
        await(title)
    }

    /** Changes that are not saved are asked about first; who goes on with them has the page back. */
    @Test
    fun unsavedChangesComeFirst() = launch("Nodes") { s ->
        compose.waitUntil(5_000) { app.store.loaded }
        app.updates.told()
        app.sample!!.offerUpdate("ready")
        await(hasScrollToNodeAction())
        compose.onNode(hasScrollToNodeAction()).performScrollToNode(hasText("订阅来源"))
        compose.onNodeWithText("airport").performTouchInput { longClick() }
        tap(hasText("编辑订阅…"))
        await(hasSetTextAction() and hasText("airport"))
        compose.onNode(hasSetTextAction() and hasText("airport")).performTextReplacement("airport-2")
        for (goOn in listOf(true, false)) {
            s.onActivity { app.updates.show() }
            tap(hasText("更新") and hasClickAction() and sheet)
            await(hasText("放弃修改？"))
            assertTrue(app.packages.installed.isEmpty())
            tap(hasText(if (goOn) "继续编辑" else "放弃"))
            if (goOn) {
                gone(title)
                await(hasSetTextAction() and hasText("airport-2"))
            }
        }
        compose.waitUntil(5_000) { app.packages.installed == listOf("9.1.0") }
    }

    @Test
    fun aRepeatedTapCannotReplaceAPromptWaitingForTheForeground() = launch { s ->
        compose.waitUntil(5_000) { app.store.loaded }
        app.sample!!.offerUpdate("ready")
        compose.waitUntil(5_000) { app.store.updateReady != null }
        app.packages.prompt = Intent("test.confirm.install")
        s.moveToState(Lifecycle.State.STARTED)
        s.onActivity {
            app.updates.install()
            app.updates.install()
        }
        compose.waitUntil(5_000) { app.updates.confirmation != null }
        assertTrue(app.updates.busy)
        assertEquals(listOf("9.1.0"), app.packages.installed)
        s.onActivity { assertNull(shadowOf(it).nextStartedActivity) }
        s.moveToState(Lifecycle.State.RESUMED)
        compose.waitUntil(5_000) { !app.updates.busy }
        s.onActivity { assertEquals("test.confirm.install", shadowOf(it).nextStartedActivity?.action) }
        s.moveToState(Lifecycle.State.STARTED)
        s.moveToState(Lifecycle.State.RESUMED)
        compose.waitForIdle()
        s.onActivity { assertNull(shadowOf(it).nextStartedActivity) }
    }

    @Test
    fun aSingleTapContinuesWhenPermissionBecomesVisibleAtResume() = launch { s ->
        compose.waitUntil(5_000) { app.store.loaded }
        app.packages.allowed = false
        app.packages.prompt = Intent("test.confirm.install")
        app.sample!!.offerUpdate("ready")
        compose.waitUntil(5_000) { app.store.updateReady != null }
        app.updates.show()
        tap(hasText("更新") and hasClickAction() and sheet)
        compose.waitUntil(5_000) { app.updates.asking }
        compose.waitForIdle()
        s.moveToState(Lifecycle.State.STARTED)
        s.onActivity {
            val request = requireNotNull(shadowOf(it).nextStartedActivityForResult)
            it.activityResultRegistry.dispatchResult(request.requestCode, android.app.Activity.RESULT_CANCELED, null)
            assertTrue(app.packages.installed.isEmpty())
            app.packages.allowed = true
        }
        s.moveToState(Lifecycle.State.RESUMED)
        compose.waitUntil(5_000) { app.packages.installed.isNotEmpty() && !app.updates.busy }
        assertEquals(listOf("9.1.0"), app.packages.installed)
        s.onActivity { assertEquals("test.confirm.install", shadowOf(it).nextStartedActivity?.action) }
    }

    /** Without the user's leave to install, the system's page for it comes first; back from there it
     * goes on. */
    @Test
    fun theSystemIsAskedToLetItInstall() = launch { s ->
        compose.waitUntil(5_000) { app.store.loaded }
        app.packages.allowed = false
        app.sample!!.offerUpdate("ready")
        compose.waitUntil(5_000) { app.store.updateReady != null }
        app.updates.show()
        tap(hasText("更新") and hasClickAction() and sheet)
        compose.waitUntil(5_000) { app.updates.asking }
        compose.waitForIdle()
        var there: Intent? = null
        s.onActivity { there = shadowOf(it).nextStartedActivityForResult?.intent }
        assertEquals(android.provider.Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES to "package:${app.packageName}", there?.action to there?.dataString)
        app.updates.answered()
        assertTrue(app.packages.installed.isEmpty())
        app.packages.allowed = true
        app.updates.answered()
        compose.waitUntil(5_000) { app.packages.installed.isNotEmpty() }
    }

    /** What was on before the update is on after it, and nothing else. */
    @Test
    fun theVpnComesBackAfterAnUpdate() {
        val side = app.side
        val updated = Intent(Intent.ACTION_MY_PACKAGE_REPLACED)
        side.settings.startAtBoot = false
        BootReceiver().onReceive(app, updated)
        assertEquals("was off", VpnState.Phase.Stopped, side.runtime.phase)
        side.settings.wantRunning = true
        BootReceiver().onReceive(app, Intent(Intent.ACTION_BOOT_COMPLETED))
        assertEquals("the phone started", VpnState.Phase.Stopped, side.runtime.phase)
        app.paths.config.parentFile!!.mkdirs()
        app.paths.config.writeText("{}")
        ShadowVpnService.setPrepareResult(null)
        side.notifier.update("9.1.0")
        BootReceiver().onReceive(app, updated)
        assertEquals(VpnState.Phase.Starting, side.runtime.phase)
        assertTrue(shown.isEmpty())
        val since = side.runtime.since
        assertEquals("dev.rivulet.app.vpn.RivuletVpnService", shadowOf(app).nextStartedService.component?.className)
        // The system had it back first: one it keeps on.
        while (shadowOf(app).nextStartedService != null) Unit
        BootReceiver().onReceive(app, updated)
        assertNull(shadowOf(app).nextStartedService)
        assertEquals(since, side.runtime.since)
    }

    private val apk by lazy { File(app.cacheDir, "new.apk").apply { writeBytes(ByteArray(300_000) { (it * 7).toByte() }) } }
    private val release get() = SampleUpdate.RELEASE.copy(size = apk.length(), sha256 = MessageDigest.getInstance("SHA-256").digest(apk.readBytes()).toHexString())

    private fun signed(p: PackageInfo, key: String) = p.apply {
        signingInfo = Shadow.newInstanceOf(SigningInfo::class.java).also { Shadow.extract<ShadowSigningInfo>(it).setSignatures(arrayOf(Signature(key))) }
        @Suppress("DEPRECATION")
        signatures = arrayOf(Signature(key))
    }

    private fun archive(name: String = app.packageName, code: Long = BuildConfig.VERSION_CODE + 1L, version: String = "9.1.0", key: String = "aa") {
        val packages = shadowOf(app.packageManager)
        packages.installPackage(signed(packages.getInternalMutablePackageInfo(app.packageName), "aa"))
        packages.setPackageArchiveInfo(apk.path, signed(PackageInfo().apply { packageName = name; longVersionCode = code; versionName = version; applicationInfo = app.applicationInfo }, key))
    }

    private fun refusal(r: dev.rivulet.control.AppRelease = release) =
        assertThrows(AppPackages.Refused::class.java) { runBlocking { SystemPackages(app).install(apk, r) {} } }.message

    @Test
    fun onlyThePackageThatWasPromisedIsHandedOver() {
        archive()
        assertEquals("安装包校验失败", refusal(release.copy(size = release.size + 1)))
        assertEquals("安装包校验失败", refusal(release.copy(sha256 = "0".repeat(64))))
        val wrong = "安装包的签名或版本不符"
        archive(name = "com.example.other")
        assertEquals(wrong, refusal())
        archive(key = "bb")
        assertEquals(wrong, refusal())
        archive(code = BuildConfig.VERSION_CODE.toLong())
        assertEquals(wrong, refusal())
        archive(version = "9.0.0")
        assertEquals(wrong, refusal())
        assertTrue("nothing stays behind", app.packageManager.packageInstaller.mySessions.isEmpty())
        for (status in listOf(PackageInstaller.STATUS_FAILURE, PackageInstaller.STATUS_FAILURE_BLOCKED, PackageInstaller.STATUS_FAILURE_STORAGE, PackageInstaller.STATUS_FAILURE_INCOMPATIBLE)) {
            assertTrue(SystemPackages.reason(status).all { it.code > 127 })
        }
    }
}
