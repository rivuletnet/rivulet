package dev.rivulet.app

import android.app.Application
import android.content.Intent
import android.content.pm.ActivityInfo
import android.content.pm.ApplicationInfo
import android.content.pm.PackageInfo
import android.content.pm.ResolveInfo
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.logic.AppChoices
import dev.rivulet.app.logic.AppScope
import dev.rivulet.app.logic.AppScope.Mode
import dev.rivulet.app.logic.FlowRow
import dev.rivulet.app.logic.InstalledApp
import dev.rivulet.app.logic.RuleDraft
import dev.rivulet.app.logic.RuleText
import dev.rivulet.app.model.AppIdentities
import dev.rivulet.app.model.KernelController
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.RuleEditing
import dev.rivulet.app.model.RulesModel
import dev.rivulet.app.model.SampleController
import dev.rivulet.app.model.VpnAppsModel
import dev.rivulet.app.model.unsaved
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.control.ErrorCode
import dev.rivulet.control.RpcException
import dev.rivulet.control.json
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.JsonNull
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

@OptIn(ExperimentalCoroutinesApi::class)
class AppScopeTest {
    @Test
    fun writesOneListAndKeepsTheRestOfTheTun() {
        val device = json("tun" to json("mtu" to 1400, "exclude_package" to listOf("b")))
        assertEquals(AppScope(Mode.Except, listOf("b")), AppScope.of(device))
        assertEquals(
            mapOf("tun" to json("mtu" to 1400, "include_package" to listOf("a", "c"))),
            AppScope(Mode.Only, listOf("a", "c", "a")).changes(device),
        )
        assertEquals(mapOf("tun" to json("mtu" to 1400)), AppScope(Mode.All, listOf("a")).changes(device))
        // Nothing left of a TUN that had only the list: back to unset.
        assertEquals(mapOf("tun" to JsonNull), AppScope().changes(json("tun" to json("include_package" to listOf("a")))))
        assertEquals(mapOf("tun" to json("include_package" to listOf("a"))), AppScope(Mode.Only, listOf("a")).changes(null))
        assertEquals(AppScope(), AppScope.of(null))
    }

    @Test
    fun aTunAmongTheListenersIsChangedThere() {
        val mixed = json("type" to "mixed", "listen_port" to 1080)
        val device = json("inbounds" to listOf(mixed, json("type" to "tun", "mtu" to 1400, "include_package" to listOf("a"))))
        assertEquals(AppScope(Mode.Only, listOf("a")), AppScope.of(device))
        assertEquals(
            mapOf("inbounds" to json("x" to listOf(mixed, json("type" to "tun", "mtu" to 1400, "exclude_package" to listOf("b"))))["x"]),
            AppScope(Mode.Except, listOf("b")).changes(device),
        )
    }

    @Test
    fun anAppThatIsGoneNeverWidensTheList() {
        val installed = { p: String -> p != "gone" }
        assertEquals(AppScope(Mode.Only, listOf("a")), AppScope(Mode.Only, listOf("a", "gone")).on(installed))
        val none = AppScope(Mode.Only, listOf("gone")).on(installed)
        assertEquals(AppScope(Mode.Only), none)
        assertFalse("no app is not every app", none.same(AppScope()))
        assertTrue(AppScope(Mode.Except, listOf("gone")).on(installed).same(AppScope()))
        assertTrue(AppScope(Mode.Except, listOf("a", "b")).same(AppScope(Mode.Except, listOf("b", "a"))))
        assertEquals(listOf("全部", "全部", "仅 1 个应用", "除了 2 个应用"), listOf(AppScope(), AppScope(Mode.Except), AppScope(Mode.Only, listOf("a")), AppScope(Mode.Except, listOf("a", "b"))).map { it.summary })
    }

    @Test
    fun theChosenComeFirstAndStayPut() {
        val shared = listOf(InstalledApp("s1", "甲"), InstalledApp("s2", "乙"))
        val apps = listOf(
            InstalledApp("mail", "Mail"), InstalledApp("web", "Web"), InstalledApp("sys", "Provider", system = true),
            shared[0].copy(shared = listOf(shared[1])), shared[1].copy(shared = listOf(shared[0])),
        )
        val l = AppChoices.listing(apps, pinned = listOf("web", "gone"), selected = listOf("mail", "gone"), query = "", system = false)
        assertEquals("the one unmarked stays where it was", listOf("web"), l.chosen.map { it.pkg })
        assertEquals(listOf("gone"), l.missing)
        assertEquals(listOf("mail", "s1", "s2"), l.others.map { it.pkg })
        assertEquals(listOf("sys"), AppChoices.listing(apps, emptyList(), emptyList(), "PROV", system = false).others.map { it.pkg })
        assertTrue("a chosen system app always shows", AppChoices.listing(apps, emptyList(), listOf("sys"), "", system = false).others.any { it.pkg == "sys" })
        assertTrue("the system takes both or neither", AppChoices.covers(listOf("s1"), apps[4]))
        assertFalse(AppChoices.covers(listOf("web"), apps[4]))
    }

    private class Vpn(private val sample: SampleController) : KernelController by sample {
        override var apps: AppScope? = AppScope()
        var restarts = 0

        override fun restart() {
            restarts++
        }
    }

    private suspend fun TestScope.model(sample: SampleKernel): Pair<VpnAppsModel, Vpn> {
        val store = KernelStore(sample, backgroundScope)
        store.start()
        val vpn = Vpn(SampleController(sample).also { it.start() })
        advanceUntilIdle()
        return VpnAppsModel(store, vpn, backgroundScope) { it != "gone" } to vpn
    }

    @Test
    fun savingBuildsTheVpnAgainAndSaysSoUntilItIs() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        val (model, vpn) = model(sample)
        assertFalse(model.changed || model.pending)
        model.choose(Mode.Only)
        assertNotNull(model.problem)
        model.set(listOf("gone"), true)
        assertEquals(VpnAppsModel.NONE_INSTALLED, model.problem)
        model.set(listOf("a"), true)
        assertNull(model.problem)
        var done = 0
        model.save { done++ }
        advanceUntilIdle()
        assertEquals(1, done)
        assertEquals(1, vpn.restarts)
        assertEquals(AppScope(Mode.Only, listOf("gone", "a")), model.saved)
        assertTrue(sample.sent.last { it.first == "device.set" }.second.contains(""""include_package":["gone","a"]"""))
        assertTrue("the running one still takes every app", model.pending)
        vpn.apps = AppScope(Mode.Only, listOf("a"))
        assertFalse("the one not installed cannot be in it", model.pending)
    }

    @Test
    fun aRefusedChoiceStaysAndDoesNotReconnect() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        val (model, vpn) = model(sample)
        model.choose(Mode.Except)
        model.set(listOf("a"), true)
        sample.fail("device.set", RpcException(ErrorCode.GENERATION_CONFLICT, "changed"))
        model.save { throw AssertionError("not saved") }
        advanceUntilIdle()
        assertEquals(0, vpn.restarts)
        assertTrue(model.changed)
        assertEquals(AppScope(Mode.Except, listOf("a")), model.shown)
        model.discard()
        assertEquals(AppScope(), model.shown)
    }

    /** In front of the rule that routes the app's connection now. */
    @Test
    fun aRuleForAConnectionsAppTakesItsPlace() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        val store = KernelStore(sample, backgroundScope)
        store.start()
        SampleController(sample).start()
        advanceUntilIdle()
        val rules = RulesModel(store, backgroundScope)
        val flow = FlowRow(id = 100, kind = FlowRow.Kind.Active, destination = "203.0.113.10:443", outbound = "tokyo-naive", application = "com.example.app")
        var ready = 0
        rules.beginForApp("com.example.app", flow) { ready++ }
        advanceUntilIdle()
        assertEquals(1, ready)
        val e = rules.editing!!
        assertEquals(RuleEditing.Kind.New(1), e.kind)
        assertEquals(listOf(RuleDraft.Row(field = "package_name", text = "com.example.app")), e.draft.rows)
        assertTrue("where it goes is still to be picked", e.inPlace && e.draft.outbound.isEmpty() && e.draft.name.isEmpty())
        assertFalse("and nothing is lost by leaving", rules.unsaved)
        assertEquals("应用 例子", RuleText.tokens(e.draft.rule) { "例子" }.single())
    }
}

@RunWith(RobolectricTestRunner::class)
@Config(application = Application::class, sdk = [36])
class InstalledAppsTest {
    private val context = ApplicationProvider.getApplicationContext<Application>()

    private fun install(pkg: String, label: String, uid: Int, system: Boolean = false, launcher: Boolean = false) {
        val pm = shadowOf(context.packageManager)
        pm.installPackage(PackageInfo().apply {
            packageName = pkg
            applicationInfo = ApplicationInfo().apply {
                packageName = pkg
                nonLocalizedLabel = label
                this.uid = uid
                flags = if (system) ApplicationInfo.FLAG_SYSTEM or ApplicationInfo.FLAG_INSTALLED else ApplicationInfo.FLAG_INSTALLED
            }
        })
        if (launcher) pm.addResolveInfoForIntent(
            Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER),
            ResolveInfo().apply { activityInfo = ActivityInfo().apply { packageName = pkg; name = "Main"; applicationInfo = ApplicationInfo().apply { packageName = pkg } } },
        )
    }

    @Test
    fun knowsWhoSharesAUserAndWhatIsTheSystems() = runBlocking {
        install("com.a", "Alpha", 10101, launcher = true)
        install("com.phone", "电话", 1001, system = true, launcher = true)
        install("com.phone.provider", "电话存储", 1001, system = true)
        val apps = AppIdentities.list(context).associateBy { it.pkg }
        assertFalse(context.packageName in apps)
        assertEquals(listOf("com.phone.provider"), apps["com.phone"]!!.shared.map { it.pkg })
        assertTrue(apps["com.a"]!!.shared.isEmpty())
        assertFalse("one with an icon is an app to its user", apps["com.phone"]!!.system)
        assertTrue(apps["com.phone.provider"]!!.system)
        assertEquals("Alpha", AppIdentities.name(context, "com.a"))
        assertNull(AppIdentities.name(context, "com.gone"))
        assertFalse(AppIdentities.installed(context, "com.gone"))
    }
}
