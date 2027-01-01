package dev.rivulet.app

import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.ComponentChange
import dev.rivulet.app.logic.ComponentRemoval
import dev.rivulet.app.logic.ComponentCheck
import dev.rivulet.app.logic.FieldInput
import dev.rivulet.app.logic.GroupRows
import dev.rivulet.app.logic.PatchChange
import dev.rivulet.app.logic.Profile
import dev.rivulet.app.logic.choiceTitle
import dev.rivulet.app.logic.input
import dev.rivulet.app.logic.newComponent
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.NodesModel
import dev.rivulet.app.model.SampleController
import dev.rivulet.app.model.inventory
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.control.ErrorCode
import dev.rivulet.control.Methods
import dev.rivulet.control.PlanRequest
import dev.rivulet.control.PlanTarget
import dev.rivulet.control.RpcException
import dev.rivulet.control.Takeover
import dev.rivulet.control.array
import dev.rivulet.control.get
import dev.rivulet.control.json
import dev.rivulet.control.string
import dev.rivulet.control.toJson
import java.io.File
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class NodeEditTest {
    private val catalog = Catalog.of(Repo.configSchema)
    private val config = json("nodes" to SampleKernel.SAMPLE_NODES, "groups" to SampleKernel.SAMPLE_GROUPS)

    private fun field(type: String, name: String): Catalog.Field = catalog.spec(type)!!.let { it.primary + it.more }.first { it.name == name }

    @Test
    fun inputKindsComeFromTheSchema() {
        assertEquals(FieldInput.Text, catalog.input(field("naive", "server")))
        assertEquals(FieldInput.Number, catalog.input(field("anytls", "min_idle_session")))
        assertEquals(FieldInput.Secret, catalog.input(field("naive", "password")))
        assertEquals(FieldInput.Reference, catalog.input(field("naive", "detour")))
        val tls = catalog.input(field("naive", "tls")) as FieldInput.Nested
        assertTrue(tls.fields.any { it.name == "server_name" })
        val method = catalog.input(field("shadowsocks", "method")) as FieldInput.Select
        assertEquals(JsonPrimitive("2022-blake3-aes-128-gcm"), method.choices.first())
        assertEquals(FieldInput.Secret, catalog.input(field("snell", "psk")))
    }

    @Test
    fun choicesAndTlsNodesHaveDisplayNamesFromTheSchema() {
        assertEquals("不整形", catalog.choiceTitle(field("snell", "mode"), JsonPrimitive("unshaped")))
        assertEquals("v6", catalog.choiceTitle(field("snell", "version"), JsonPrimitive(6)))
        assertNull(catalog.choiceTitle(field("shadowsocks", "method"), JsonPrimitive("aes-256-gcm")))
        val http = json("type" to "http", "name" to "h", "server" to "a.example.com")
        assertEquals("HTTP", catalog.labelOf(http))
        assertEquals("HTTPS", catalog.labelOf(JsonObject(http + ("tls" to json("enabled" to true)))))
    }

    @Test
    fun newComponentsStartUsable() {
        val ss = catalog.newComponent(catalog.spec("shadowsocks")!!, "x")
        assertEquals("a required choice starts at the first", JsonPrimitive("2022-blake3-aes-128-gcm"), ss["method"])
        assertTrue(ss["name"] == JsonPrimitive("x") && ss["server"] == null && ss["password"] == null)
        assertEquals("填上服务器", ComponentCheck.problem(ss, null, emptySet(), catalog))
        val filled = ss.toMutableMap()
        filled["server"] = JsonPrimitive("h.example.com:8388")
        assertEquals("填上密码", ComponentCheck.problem(filled, null, emptySet(), catalog))
        filled["password"] = JsonPrimitive("p")
        assertNull(ComponentCheck.problem(filled, null, emptySet(), catalog))
        assertEquals("已经有一个叫「x」的出口", ComponentCheck.problem(filled, null, setOf("x"), catalog))
        val anytls = filled + mapOf("type" to JsonPrimitive("anytls"), "min_idle_session" to JsonPrimitive("five"))
        assertTrue(ComponentCheck.problem(anytls, null, emptySet(), catalog)!!.contains("数字"))
        assertEquals("naive-3", ComponentCheck.uniqueName("naive", setOf("naive", "naive-2")))
    }

    @Test
    fun savingRenamesInGroups() {
        val value = json("name" to "tokyo", "type" to "snell", "server" to "h:1")
        val text = PatchChange.json(
            ComponentChange.save(value, Catalog.Kind.Node, "tokyo-snell6", mapOf("proxy" to true, "udp" to false), config, catalog),
        )
        assertTrue(text, text.contains("""{"name":"tokyo-snell6","op":"rename","section":"nodes","to":"tokyo"}"""))
        assertFalse(text, text.contains(""""op":"remove""""))
        assertTrue(text.contains("""{"name":"tokyo","op":"upsert","section":"nodes""""))
        // Proxy gets the new name from the kernel; it leaves udp.
        assertFalse(text, text.contains(""""name":"proxy","op":"upsert""""))
        assertTrue(text.contains(""""members":["direct"]"""))
        assertTrue(text.contains(""""name":"udp","op":"upsert","section":"groups""""))
        // Unchanged memberships leave groups alone.
        val same = ComponentChange.save(json("name" to "hk-ss", "type" to "shadowsocks"), Catalog.Kind.Node, "hk-ss", emptyMap(), config, catalog)
        assertEquals(1, same.size)
    }

    /** A subscription's nodes among the members stay before what they were before. */
    @Test
    fun aSubscriptionsNodesStayInPlace() {
        val sub = json("subscription" to "airport")
        val old = toJson(listOf("mine", sub, "direct"))
        fun after(vararg names: String) = Profile.members(names.toList(), old)
        assertEquals(listOf(JsonPrimitive("mine"), sub, JsonPrimitive("direct"), JsonPrimitive("new")), after("mine", "direct", "new").toList())
        assertEquals(listOf(sub, JsonPrimitive("direct")), after("direct").toList())
        assertEquals(listOf(JsonPrimitive("mine"), sub), after("mine").toList())
        assertEquals(listOf<JsonElement>(sub), after().toList())
        val file = json("nodes" to listOf(json("name" to "mine")), "groups" to listOf(json("name" to "pick", "default" to "hk", "members" to old)))
        val group = ComponentRemoval("mine", "nodes", file, catalog).ops.last()
        assertEquals(json("name" to "pick", "default" to "hk", "members" to listOf(sub, "direct")), group["value"])
    }

    /** The cases that every client keeps to. */
    @Test
    fun deletingTakesWhatIsLeftWithNothingWithIt() {
        val file = generateSequence(File("").absoluteFile) { it.parentFile }.map { File(it, "cases/removals.json") }.first { it.exists() }
        val cases = Json.parseToJsonElement(file.readText())["cases"].array!!
        assertTrue(cases.isNotEmpty())
        for (c in cases) {
            val name = c["name"].string
            val removal = ComponentRemoval(c["remove"].string!!, c["section"].string!!, c["config"]!!, catalog)
            assertEquals(name, c["ops"].array!!.toList(), removal.ops)
            assertEquals(name, c["places"].array!!.map { it.string }, removal.places)
            assertEquals(name, c["says"].string, removal.says)
        }
    }

    @Test
    fun whatGoesThroughANodeHasToBeChangedBeforeItGoes() {
        val nodes = json("nodes" to SampleKernel.SAMPLE_NODES + json("name" to "via", "type" to "socks", "server" to "h", "detour" to "hk-naive"))
        assertEquals(listOf("「via」的经过的出站是「hk-naive」"), ComponentRemoval("hk-naive", "nodes", nodes, catalog).places)
        assertTrue(ComponentRemoval("direct", "nodes", config, catalog).places.isEmpty())
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun editWriteNewGroupAndDelete() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        val store = KernelStore(sample, backgroundScope)
        store.start()
        SampleController(sample).start()
        advanceUntilIdle()
        assertEquals("tokyo-naive", store.inventory.all.first())
        // Going out directly and blocking are ways, not nodes.
        val roles = store.summary.roles
        assertTrue(roles.values.containsAll(listOf(Catalog.Role.Direct, Catalog.Role.Block)))
        assertEquals(emptyList<String>(), store.inventory.all.filter { roles[it] == Catalog.Role.Direct || roles[it] == Catalog.Role.Block })
        val nodes = NodesModel(store, backgroundScope)
        nodes.load()
        nodes.beginEdit("tokyo-naive")
        val e = nodes.editing!!
        assertTrue(e.original == "tokyo-naive" && e.memberOf["proxy"] == true)
        assertNull("nothing changed yet", nodes.change(e))
        nodes.setField("password", JsonPrimitive("new"))
        advanceTimeBy(500)
        assertNotNull(nodes.plan)
        assertTrue(sample.sent.last { it.first == "config.plan" }.second.contains(""""target":"write""""))
        nodes.update { it.copy(toFile = false) }
        assertNull(nodes.plan)
        advanceTimeBy(500)
        assertTrue(sample.sent.last { it.first == "config.plan" }.second.contains(""""target":"overlay""""))
        nodes.update { it.copy(toFile = true) }
        var done = false
        nodes.commit { done = true }
        advanceUntilIdle()
        assertTrue(done)
        val written = sample.sent.last { it.first == "config.write" }.second
        assertTrue(written.contains("upsert") && written.contains("new"))
        // Saved at once after switching back: planned for the file first.
        val planned = sample.sent.indexOfLast { it.first == "config.plan" }
        assertTrue(sample.sent[planned].second.contains(""""target":"write""""))
        assertTrue(planned < sample.sent.indexOfLast { it.first == "config.write" })

        nodes.beginNewNode("anytls")
        assertEquals("填上服务器", nodes.problem(nodes.editing!!))
        nodes.setType("socks")
        assertEquals("the name stays", "anytls", nodes.editing!!.name)
        nodes.beginNewNode("tsubasa")
        nodes.setField("obfs", JsonPrimitive(true))
        nodes.setType("hysteria2")
        assertNull(nodes.editing!!.value["obfs"])
        nodes.setField("obfs", json("type" to "salamander", "password" to "private"))
        nodes.setType("tsubasa")
        assertEquals(JsonPrimitive(true), nodes.editing!!.value["obfs"])
        // A new group of another type keeps its members when the type changes.
        val types = nodes.groupTypes.map { it.type }
        assertTrue(types.toString(), types.size >= 2)
        nodes.beginNewGroup(types[1], listOf("hk-ss"))
        assertEquals(types[1], nodes.editing!!.type)
        nodes.setType(types[0])
        assertEquals(types[0], nodes.editing!!.type)
        assertEquals(JsonArray(listOf<JsonElement>(JsonPrimitive("hk-ss"))), nodes.editing!!.value["members"])
        assertNull(nodes.problem(nodes.editing!!))
        // Another type tapped and the first again, a group is as it was, and what was changed stays.
        nodes.beginEdit("proxy")
        nodes.setField("default", JsonPrimitive("hk-ss"))
        val was = nodes.editing!!.value
        val own = nodes.editing!!.type
        for (type in types - own) nodes.setType(type)
        assertNull(nodes.editing!!.value["default"])
        nodes.setField("name", JsonPrimitive("renamed"))
        nodes.setType(own)
        assertEquals(was + ("name" to JsonPrimitive("renamed")), nodes.editing!!.value)
        nodes.beginNewGroup(types[0], listOf("hk-ss"))
        nodes.update { it.copy(toFile = false) }
        val group = nodes.editing!!.name
        nodes.commit {}
        advanceUntilIdle()
        val request = sample.sent.last { it.first == "overlay.add" }.second
        assertEquals("+ $group", Json.parseToJsonElement(request)["note"].string)
        assertTrue(nodes.removal("us-naive").places.isEmpty())
        nodes.delete("us-naive", write = true) {}
        advanceUntilIdle()
        assertTrue(sample.sent.any { it.first == "config.write" && it.second.contains("remove") })
    }

    /** The first change to a provider's group goes with making the configuration one's own: after
     * it, the group would have the nodes there were by their names, and get no new ones. */
    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun theFirstChangeOfAProvidersGroupGoesWithTheTakeover() = runTest(UnconfinedTestDispatcher()) {
        for (profile in listOf(null, "机场A")) {
            val kernel = SampleKernel(schema = Repo.configSchema).also { it.setRunning(true) }
            kernel.provide()
            val live = KernelStore(kernel, backgroundScope).also { it.start() }
            advanceUntilIdle()
            val store = if (profile == null) live else KernelStore(profile, live, backgroundScope)
            store.loadConfig()
            store.loadManaged()
            assertNotNull(store.managed)
            val nodes = NodesModel(store, backgroundScope)
            nodes.load()
            fun plans() = kernel.sent.filter { it.first == Methods.configPlan.name }.map { Json.decodeFromString(PlanRequest.serializer(), it.second) }
            nodes.beginEdit(nodes.groupTags.first())
            nodes.update { e -> e.copy(value = GroupRows(e.value).let { it.members(it.members.takeLast(1), false) }.value, toFile = true) }
            var saved = false
            nodes.commit { saved = true }
            advanceUntilIdle()
            val patch = PatchChange.json(nodes.change(nodes.editing!!)!!.write!!)
            assertEquals("what it asks about is what it does", PlanRequest.Variant.Patch(patch), plans().last().variant)
            assertEquals(PlanTarget.Takeover, plans().last().target)
            // Refused by the kernel, it is said where it was made, and nothing is lost.
            kernel.fail(Methods.configTakeover.name, RpcException(ErrorCode.UNSUPPORTED, "没有权限"))
            store.takeoverRequest!!.answer(true)
            advanceUntilIdle()
            assertTrue(nodes.commitError.orEmpty(), nodes.commitError.orEmpty().contains("没有权限"))
            assertFalse(saved)
            assertNotNull(store.managed)

            nodes.commit { saved = true }
            advanceUntilIdle()
            store.takeoverRequest!!.answer(true)
            advanceUntilIdle()
            val sent = Json.decodeFromString(Takeover.serializer(), kernel.sent.last { it.first == Methods.configTakeover.name }.second)
            assertEquals(patch, sent.patch)
            assertEquals(profile, sent.profile)
            assertNotNull(sent.baseGeneration)
            assertTrue(saved)
            assertFalse("nothing is left to write", Methods.configWrite.name in kernel.calls)
        }
    }

    /** So does deleting a provider's node: once it only comes from a subscription, the file has none to take out. */
    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun aProvidersNodeIsDeletedWithTheTakeover() = runTest(UnconfinedTestDispatcher()) {
        val kernel = SampleKernel(schema = Repo.configSchema).also { it.setRunning(true) }
        val live = KernelStore(kernel, backgroundScope).also { it.start() }
        advanceUntilIdle()
        val store = KernelStore("机场A", live, backgroundScope)
        store.loadConfig()
        store.loadManaged()
        val nodes = NodesModel(store, backgroundScope)
        nodes.load()
        val node = Profile.nodes(nodes.effective).firstNotNullOf(Profile::name)
        var gone = false
        nodes.delete(node, write = true) { gone = true }
        advanceUntilIdle()
        store.takeoverRequest!!.answer(false)
        advanceUntilIdle()
        assertFalse(gone)
        nodes.delete(node, write = true) { gone = true }
        advanceUntilIdle()
        store.takeoverRequest!!.answer(true)
        advanceUntilIdle()
        assertTrue(gone)
        val sent = Json.decodeFromString(Takeover.serializer(), kernel.sent.last { it.first == Methods.configTakeover.name }.second)
        assertTrue(sent.patch.orEmpty(), ComponentChange.op("remove", "nodes", node) in Json.parseToJsonElement(sent.patch!!) as JsonArray)
        assertFalse(Methods.configWrite.name in kernel.calls)
    }
}
