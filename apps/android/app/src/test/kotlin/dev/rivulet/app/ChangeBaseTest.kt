package dev.rivulet.app

import dev.rivulet.app.logic.ChangeBase
import dev.rivulet.app.logic.Profile
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.RulesModel
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.control.ConfigView
import dev.rivulet.control.FileLayer
import dev.rivulet.control.Methods
import dev.rivulet.control.Overlay
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.get
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.JsonElement
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** What the sample's provider gave. */
internal val GIVEN: JsonElement = RivuletJson.parseToJsonElement(
    """{
    "nodes": [{"name": "tokyo", "type": "snell", "server": "tokyo.example.com:443", "psk": "a", "version": 6},
              {"name": "osaka", "type": "snell", "server": "osaka.example.com:443", "psk": "b", "version": 6}],
    "groups": [{"name": "choose", "type": "selector", "members": ["tokyo", "osaka", {"subscription": "shop"}]}],
    "subscriptions": [{"type": "remote", "name": "shop", "url": "https://shop.example.com/nodes"}],
    "rule_sets": [{"name": "news", "type": "remote", "url": "https://sets.example.com/news.srs", "format": "binary"}],
    "rules": [{"name": "news", "rule_set": ["news"], "to": "direct"}, {"domain_suffix": ["example.com"], "to": "choose"}],
    "final": "choose"}""",
)

/** What a change to a provider's configuration is made to. */
@OptIn(ExperimentalCoroutinesApi::class)
class ChangeBaseTest {
    private fun json(text: String): JsonElement = RivuletJson.parseToJsonElement(text)

    private fun view(config: String, vararg ops: String, file: String = """{"managed":{"url":"https://shop.example.com/profile"}}""") = ConfigView(
        config = json(config), file = FileLayer(config = json(file), fromFile = true), generation = 7,
        overlays = ops.mapIndexed { i, op -> Overlay(createdAtMs = 0, id = i.toLong(), ops = json("[$op]")) },
    )

    /** Temporary changes are not part of it; where one hides a rule, its place still counts. */
    @Test
    fun aTemporaryRuleIsNoPartOfIt() {
        fun given(op: String, now: String) = ChangeBase(view("""{"managed":{},"rules":$now}""", op)).also { assertTrue(it.rulesKnown && it.provided) }.config
        assertEquals(
            json("""{"rules":[{"to":"p"},{"to":"q"}]}"""),
            given("""{"op":"insert_rule","section":"rules","before":0,"value":{"to":"x"}}""", """[{"to":"x"},{"to":"p"},{"to":"q"}]"""),
        )
        assertEquals(
            json("""{"rules":[null,{"to":"q"}]}"""),
            given("""{"op":"replace_rule","section":"rules","rule":0,"value":{"to":"x"}}""", """[{"to":"x"},{"to":"q"}]"""),
        )
        assertEquals(json("""{"rules":[{"to":"p"},null]}"""), given("""{"op":"remove_rule","section":"rules","rule":1}""", """[{"to":"p"}]"""))
    }

    /** Only a change on top of it is certain to land where it is shown. */
    @Test
    fun aRuleTakenOutByNameLeavesNoPlaceToGoBy() = runTest(UnconfinedTestDispatcher()) {
        val kernel = SampleKernel(schema = Repo.configSchema).also { it.setRunning(true) }
        kernel.provide(null, GIVEN)
        val store = KernelStore(kernel, backgroundScope)
        val gone = store.configView().copy(overlays = view("{}", """{"op":"remove_rule","section":"rules","rule":"gone"}""").overlays)
        assertFalse(ChangeBase(gone).rulesKnown)
        kernel.respond(Methods.configGet.name, gone)
        val rules = RulesModel(store, backgroundScope)
        rules.load()
        rules.beginEdit(0)
        rules.updateDraft { it.copy(outbound = "choose") }
        assertTrue(rules.list.size == 2 && !rules.writable(rules.editing!!) && !rules.removable(rules.list[0]))
        advanceTimeBy(400)
        val asked = kernel.sent.last { it.first == Methods.routePreview.name }.second
        assertTrue(asked, asked.contains(""""target":"overlay""""))
    }

    @Test
    fun aTemporaryNodeIsNoPartOfIt() {
        val config = ChangeBase(
            view(
                RivuletJson.encodeToString(JsonElement.serializer(), GIVEN),
                """{"op":"upsert","section":"nodes","name":"osaka","value":{"name":"osaka"}}""",
                """{"op":"rename","section":"groups","name":"was","to":"choose"}""", """{"op":"set","section":"final","value":"choose"}""",
            ),
        ).config
        assertEquals(listOf("tokyo"), Profile.nodes(config).map(Profile::name))
        assertTrue(Profile.groups(config).isEmpty())
        assertNull(config["final"])
    }

    /** The user's own is its file, whatever is on top. */
    @Test
    fun anOwnConfigurationIsItsFile() {
        val base = ChangeBase(view("""{"nodes":[{"name":"a"}]}""", """{"op":"remove_rule","section":"rules","rule":"gone"}""", file = """{"nodes":[]}"""))
        assertEquals(json("""{"nodes":[]}"""), base.config)
        assertTrue(base.rulesKnown && !base.provided)
    }
}
