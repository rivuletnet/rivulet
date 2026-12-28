package dev.rivulet.app

import android.net.Uri
import dev.rivulet.app.logic.CleaningStep
import dev.rivulet.app.logic.ImportPlan
import dev.rivulet.app.model.ImportFiles
import dev.rivulet.app.model.ImportModel
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.NodesModel
import dev.rivulet.app.model.RuleSetEditor
import dev.rivulet.app.model.RulesModel
import dev.rivulet.app.model.SourcesModel
import dev.rivulet.app.model.providerNodes
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.app.ui.MembersRoute
import dev.rivulet.app.ui.NodeScope
import dev.rivulet.app.ui.source
import dev.rivulet.control.ConfigImportInput
import dev.rivulet.control.ErrorCode
import dev.rivulet.control.Methods
import dev.rivulet.control.PlanRequest
import dev.rivulet.control.PlanTarget
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.RpcException
import dev.rivulet.control.Takeover
import dev.rivulet.control.array
import dev.rivulet.control.get
import dev.rivulet.control.string
import java.io.File
import java.nio.file.Files
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.junit.runners.Parameterized

/** The first change to a provider's configuration goes along with making it the user's own,
 * wherever it is made: afterwards the kernel does not know a single node of it by name. */
@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(Parameterized::class)
class FirstChangeTest(
    private val entry: Entry,
    /** The configuration's name, or null for the one in use. Nodes are imported into that one only. */
    private val profile: String?,
) {
    /** One place a change is made from, open on what it changes. */
    internal class Form(
        /** Why it was refused, where that is said. */
        val error: () -> String?,
        /** What was typed is still there; nothing is for a button in a list. */
        val kept: () -> Boolean = { true },
        /** The button, pressed; it calls back once the change is in. */
        val save: (done: () -> Unit) -> Unit,
    )

    internal class Page(val store: KernelStore, val scope: TestScope, val folder: File) {
        val rules = RulesModel(store, scope.backgroundScope)
        val nodes = NodesModel(store, scope.backgroundScope)
        val sources = SourcesModel(store, scope.backgroundScope)

        fun rule(begin: () -> Unit): Form {
            begin()
            assertTrue("into the file unless told otherwise", rules.editing!!.toFile && rules.writable(rules.editing!!))
            scope.advanceTimeBy(400)
            assertNull(rules.previewError)
            return Form({ rules.commitError }, { rules.editing != null }) { rules.commit(it) }
        }

        /** A button in a list: there is nothing to keep, and the page says what went wrong. */
        fun button(press: () -> Unit) = Form({ store.actionError }) { done ->
            press()
            scope.advanceUntilIdle()
            if (store.actionError == null && store.takeoverRequest == null) done()
        }

        fun sources(kept: () -> Boolean = { true }, save: (() -> Unit) -> Unit) = Form({ sources.error ?: sources.settingsError }, kept, save)
    }

    /** Where a change is made from, and what is sent, as `op section`. */
    enum class Entry(vararg val ops: String, internal val open: Page.() -> Form) {
        EditRule("replace_rule rules", open = {
            rule {
                rules.beginEdit(1)
                rules.updateDraft { it.copy(outbound = "osaka") }
            }
        }),
        MoveRule("remove_rule rules", "insert_rule rules", open = { rule { rules.beginMove(0, 1) } }),
        AddRule("insert_rule rules", open = {
            rule {
                rules.beginNew(1)
                rules.updateDraft { it.copy(rows = listOf(it.rows[0].copy(text = "video.example.com")), outbound = "osaka") }
            }
        }),
        RemoveRule("remove_rule rules", open = {
            assertTrue(rules.removable(rules.list[1]))
            button { rules.remove(rules.list[1], write = true) }
        }),
        DisableRule("replace_rule rules", open = { button { rules.setEnabled(rules.list[1], false) } }),
        SaveNode("upsert nodes", open = {
            nodes.beginEdit("tokyo")
            nodes.setField("server", JsonPrimitive("tokyo2.example.com:443"))
            assertTrue(nodes.editing!!.toFile && nodes.writable(nodes.editing!!))
            Form({ nodes.commitError }, { nodes.editing!!.changed }) { nodes.commit(it) }
        }),
        DeleteNode("remove nodes", "upsert groups", open = {
            assertTrue(nodes.canWriteDelete("osaka"))
            Form({ store.actionError }) { nodes.delete("osaka", write = true, done = it) }
        }),
        AddSource("upsert subscriptions", "upsert groups", open = { adding("https://more.example.com/nodes") }),
        AddNodes("upsert nodes", "upsert nodes", "upsert groups", open = { adding("ss://a@x:1#HK\ntrojan://b@y:2#JP") }),
        SaveSource("upsert subscriptions", open = {
            sources.open("shop", SourcesModel.Tab.Settings, fresh = true)
            sources.setSetting("update_interval", "6h")
            sources({ sources.settingsEdited }) { done ->
                sources.saveSettings()
                scope.advanceUntilIdle()
                if (!sources.settingsEdited) done()
            }
        }),
        DeleteSource("upsert groups", "remove subscriptions", open = { sources { sources.deleteSource("shop", it) } }),
        SaveCleaning("upsert subscriptions", open = {
            sources.open("shop", SourcesModel.Tab.Cleaning, fresh = true)
            sources.editCleaning(listOf(CleaningStep(CleaningStep.Kind.Exclude, pattern = "JP")))
            sources({ sources.cleaningEdited }) { done ->
                sources.saveCleaning()
                scope.advanceUntilIdle()
                if (!sources.cleaningEdited) done()
            }
        }),
        AddRuleSet("upsert rule_sets", open = {
            ruleSet(null) {
                it.pick(RuleSetEditor.Picked("video.json", "{}".toByteArray()))
            }
        }),
        RemoveRuleSet("remove rule_sets", open = { ruleSet("news") }),
        ImportNodes("upsert nodes", "upsert nodes", "upsert groups", "insert_rule rules", open = { importing("ss://a@x:1#HK\ntrojan://b@y:2#JP", null) }),
        ;

        companion object {
            private fun Page.importing(text: String, into: String?): Form {
                val model = ImportModel(store, NoFiles, scope.backgroundScope, UnconfinedTestDispatcher(scope.testScheduler), into = into)
                model.edit(text)
                model.read()
                scope.advanceUntilIdle()
                // The one in use has the sample's own groups in its state.
                if (into == null || store.runs) model.group = "choose" else assertEquals("where nodes are picked", "choose", model.group)
                return Form({ model.error?.text }, { model.preview != null }) { done ->
                    model.apply()
                    scope.advanceUntilIdle()
                    if (model.done != null) done()
                }
            }

            /** The nodes page's ＋. */
            private fun Page.adding(text: String) = importing(text, store.profile ?: "日常")

            private fun Page.ruleSet(name: String?, edit: (RuleSetEditor) -> Unit = {}): Form {
                val editor = RuleSetEditor(rules, name, scope.backgroundScope, UnconfinedTestDispatcher(scope.testScheduler))
                editor.load()
                scope.advanceUntilIdle()
                assertTrue(editor.error.orEmpty(), editor.ready)
                edit(editor)
                return Form({ editor.error }, { File(folder, "rule-sets").list().orEmpty().isEmpty() && (name != null || editor.changed) }) { done -> editor.save(removing = name != null) { _, _ -> done() } }
            }
        }
    }

    private object NoFiles : ImportFiles {
        override fun readText(uri: Uri) = error("no files here")
        override fun check(name: String, text: String) = error("not checked")
        override fun convert(input: ConfigImportInput) = error("the kernel runs")
    }

    /** [entry] opened in a configuration still its provider's, in use or not. */
    private suspend fun TestScope.opened(): Triple<SampleKernel, Page, Form> {
        val kernel = SampleKernel(schema = Repo.configSchema).also { it.setRunning(true) }
        val folder = Files.createTempDirectory("first").toFile()
        kernel.provide(profile, GIVEN, File(folder, "config.jsonc").path)
        val live = KernelStore(kernel, backgroundScope).also { it.start() }
        advanceUntilIdle()
        val store = if (profile == null) live else KernelStore(profile, live, backgroundScope)
        store.loadConfig()
        store.loadManaged()
        assertNotNull(store.managed)
        val page = Page(store, this, folder)
        page.rules.load()
        page.nodes.load()
        page.sources.load()
        assertEquals(2, page.rules.list.size)
        return Triple(kernel, page, entry.open(page))
    }

    /** The provider followed as a whole is a source of nodes, with nothing to change by itself. */
    @Test
    fun theProviderIsASource() = runTest(UnconfinedTestDispatcher()) {
        val (_, page) = opened()
        val store = page.store
        val source = store.source(NodeScope.Provider)!!
        assertEquals(store.managed!!.name ?: ImportPlan.host(store.managed!!.source), source.name)
        assertEquals(store.providerNodes.size, source.count)
        assertTrue(store.providerNodes.isNotEmpty() && !source.editable && !source.local)
        assertEquals(NodeScope.Provider, MembersRoute(NodeScope.Provider, null).scope)
    }

    @Test
    fun theFirstChangeIsOneStep() = runTest(UnconfinedTestDispatcher()) {
        val (kernel, page, form) = opened()
        val store = page.store
        var done = false

        // Turned down, nothing has changed.
        form.save { done = true }
        advanceUntilIdle()
        assertNotNull("asks first, ${form.error()}", store.takeoverRequest)
        assertFalse(Methods.configTakeover.name in kernel.calls)
        store.takeoverRequest!!.answer(false)
        advanceUntilIdle()
        assertTrue(form.kept() && form.error() == null && !done && !store.managedBusy)
        assertNotNull(store.managed)

        // Refused by the kernel, neither: what was typed is there, with the reason.
        kernel.fail(Methods.configTakeover.name, RpcException(ErrorCode.UNSUPPORTED, "没有权限"))
        form.save { done = true }
        advanceUntilIdle()
        store.takeoverRequest!!.answer(true)
        advanceUntilIdle()
        assertTrue(form.error().orEmpty(), form.error().orEmpty().contains("没有权限"))
        assertTrue(form.kept() && !done && store.managed != null)

        // The same button again, and the change is in the user's own configuration.
        store.actionError = null
        form.save { done = true }
        advanceUntilIdle()
        store.takeoverRequest!!.answer(true)
        advanceUntilIdle()
        assertNull(form.error())
        assertNull(store.managed)
        val sent = kernel.sent.filter { it.first == Methods.configTakeover.name }.map { RivuletJson.decodeFromString(Takeover.serializer(), it.second) }
        assertFalse("nothing is left to write", Methods.configWrite.name in kernel.calls || Methods.overlayAdd.name in kernel.calls)
        assertEquals(profile, sent.last().profile)
        assertEquals(if (profile == null) 52L else 7L, sent.last().baseGeneration)
        val ops = RivuletJson.parseToJsonElement(sent.last().patch!!).array!!
        assertEquals(entry.ops.sorted(), ops.map { "${it["op"].string} ${it["section"].string}" }.sorted())
        // What it was checked with is what is sent.
        for ((method, params) in kernel.sent) {
            if (method != Methods.configPlan.name && method != Methods.routePreview.name) continue
            val asked = RivuletJson.decodeFromString(PlanRequest.serializer(), params)
            val patch = (asked.variant as PlanRequest.Variant.Patch).value
            if (patch != "[]") assertEquals(sent.last().patch to PlanTarget.Takeover, patch to asked.target)
        }
        page.folder.deleteRecursively()
    }

    companion object {
        @JvmStatic
        @Parameterized.Parameters(name = "{0}, {1}")
        fun places(): List<Array<Any?>> =
            Entry.entries.map { arrayOf<Any?>(it, null) } + (Entry.entries - Entry.ImportNodes).map { arrayOf<Any?>(it, "机场A") }
    }
}
