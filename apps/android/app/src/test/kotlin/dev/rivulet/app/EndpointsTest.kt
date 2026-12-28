package dev.rivulet.app

import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.ComponentNames
import dev.rivulet.app.logic.ConfigSummary
import dev.rivulet.app.logic.DeviceShape
import dev.rivulet.app.logic.EndpointDraft
import dev.rivulet.app.logic.EndpointText
import dev.rivulet.app.logic.FieldInput
import dev.rivulet.app.logic.NumberList
import dev.rivulet.app.logic.WireGuardConf
import dev.rivulet.app.logic.WireGuardKey
import dev.rivulet.app.logic.WireGuardView
import dev.rivulet.app.logic.input
import dev.rivulet.app.model.EndpointModel
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.LinkCalls
import dev.rivulet.app.model.SampleController
import dev.rivulet.app.model.TailscaleModel
import dev.rivulet.app.sample.SampleEndpoints
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.app.sample.SampleLinks
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.Conclusion
import dev.rivulet.control.ComponentStatus
import dev.rivulet.control.ConfigFacts
import dev.rivulet.control.EndpointPeer
import dev.rivulet.control.ErrorCode
import dev.rivulet.control.RpcException
import dev.rivulet.control.OutboundStats
import dev.rivulet.control.RuntimeState
import dev.rivulet.control.Stats
import dev.rivulet.control.TailscaleState
import dev.rivulet.control.TailscaleStatus
import dev.rivulet.control.array
import dev.rivulet.control.get
import dev.rivulet.control.json
import dev.rivulet.control.string
import java.util.Base64
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

class EndpointsTest {
    private val catalog = Catalog.of(Repo.configSchema)
    private val wgFields = DeviceShape.identityFields("wireguard", catalog).toSet()

    @Test
    fun keysAsWgMakesThem() {
        // RFC 7748's test vector: Alice's private key and her public key.
        val alice = hex("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a")
        val expected = hex("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a")
        assertEquals(Base64.getEncoder().encodeToString(expected), WireGuardKey.publicKey(Base64.getEncoder().encodeToString(alice)))
        val generated = WireGuardKey.generate()
        assertEquals(32, Base64.getDecoder().decode(generated).size)
        assertNotNull(WireGuardKey.publicKey(generated))
        assertNull(WireGuardKey.publicKey("not a key"))
        assertNull(WireGuardKey.publicKey(Base64.getEncoder().encodeToString(ByteArray(16))))
        assertEquals("xTIB…8Dg=", WireGuardKey.short(SampleEndpoints.PEER_ONLINE))
    }

    @Test
    fun namesAreNumbered() {
        assertEquals("ts", ComponentNames.unique(ComponentNames.base("tailscale"), setOf("wg")))
        assertEquals("ts-3", ComponentNames.unique("ts", setOf("ts", "ts-2")))
        assertEquals("wg", ComponentNames.base("wireguard"))
        assertEquals("homeoffice", ComponentNames.fromFile("home office!.conf"))
        assertEquals("wg0", ComponentNames.fromFile("wg0.conf"))
        assertNull(ComponentNames.fromFile("！.conf"))
    }

    @Test
    fun draftSplitsByTheSchema() {
        val entry = SampleEndpoints.wireGuard
        val identity = (SampleEndpoints.device(broken = false) as JsonObject)["wg"] as JsonObject
        val d = EndpointDraft.of("wireguard", "wg", entry, identity, wgFields)
        assertEquals(setOf("address", "private_key"), d.device.keys)
        assertTrue("peers" !in d.shared && "name" !in d.shared)
        assertEquals(2, d.peers.size)
        assertEquals("FpCyhws9cxwWoV4xELtfJvjJN+zQVRPISllRWgeopVE=", d.peers[0].preSharedKey)
        // Back together: the entry as configured, the identity as set.
        assertEquals(entry, d.entry)
        assertEquals(identity, JsonObject(d.identity))
        // A field goes where the schema keeps it.
        val changed = d.with("listen_port", JsonPrimitive(51820)).with("mtu", JsonPrimitive(1380))
        assertEquals(JsonPrimitive(51820), changed.device["listen_port"])
        assertEquals(JsonPrimitive(1380), changed.shared["mtu"])
        assertEquals(d.entry, changed.with("mtu", null).entry)
        // A peer without a key drops its pre-shared key from this device.
        val dropped = d.withPeer(0) { it.copy(preSharedKey = null) }
        assertNull(dropped.identity["peers"])
        // What keeps it from being saved.
        assertNull(d.problem(setOf("wg"), isNew = false))
        assertEquals("名字「wg」已经有了", d.problem(setOf("wg"), isNew = true))
        assertEquals("要有名字", d.copy(name = " ").problem(emptySet(), isNew = true))
        assertEquals("对端 3 缺公钥", d.addPeer().problem(emptySet(), isNew = false))
        assertEquals("至少要有一个对端", d.removePeer(0).removePeer(1).problem(emptySet(), isNew = false))
    }

    @Test
    fun theFormStartsWithWhatAnOrdinaryUserChanges() {
        val (primary, more) = EndpointDraft.layout("wireguard", catalog)
        assertEquals(listOf("private_key", "address"), primary)
        assertTrue("mtu" in more && "listen_port" in more && "peers" !in more && "workers" !in more)
        val (tsPrimary, tsMore) = EndpointDraft.layout("tailscale", catalog)
        assertEquals(listOf("hostname", "accept_routes"), tsPrimary)
        assertEquals(tsMore.toSet().size, tsMore.size)
        assertTrue("control_url" in tsMore && "advertise_tags" in tsMore && "state_directory" in tsMore && "taildrop_directory" in tsMore)
        assertEquals(listOf("control_url", "auth_key"), EndpointDraft.layout("tailscale", catalog, ownServer = true).first)
        assertEquals(catalog.deviceEndpointFields()["hostname"], EndpointDraft.field("hostname", "tailscale", catalog))
        assertEquals("control_url", EndpointDraft.field("control_url", "tailscale", catalog)?.name)
    }

    @Test
    fun readsWgQuickFiles() {
        val conf = WireGuardConf.parse(
            """
            [Interface]
            PrivateKey = YNXtAzepDqRv9H52osJVDQnznT5AL11eVtDPP+jdQ2Q=
            Address = 10.8.0.2/24, fd00::2/64
            ListenPort = 51820
            DNS = 1.1.1.1
            MTU = 1380

            [Peer]
            PublicKey = xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=
            PresharedKey = FpCyhws9cxwWoV4xELtfJvjJN+zQVRPISllRWgeopVE=
            AllowedIPs = 0.0.0.0/0, ::/0
            Endpoint = [2001:db8::1]:51820 # home
            PersistentKeepalive = 25
            """.trimIndent(),
        )
        assertEquals(listOf("DNS"), conf.ignored)
        val d = conf.draft("wg0", wgFields)
        assertEquals(JsonPrimitive(51820), d.device["listen_port"])
        assertEquals(JsonArray(listOf(JsonPrimitive("10.8.0.2/24"), JsonPrimitive("fd00::2/64"))), d.device["address"])
        assertEquals(JsonPrimitive(1380), d.shared["mtu"])
        val peer = d.peers.single()
        assertEquals("2001:db8::1", (peer.value["address"] as JsonPrimitive).content)
        assertEquals(JsonPrimitive(51820), peer.value["port"])
        assertEquals(JsonPrimitive("25s"), peer.value["persistent_keepalive_interval"])
        assertTrue(d.identity["peers"].toString().contains("FpCy"))
        assertNull(d.problem(emptySet(), isNew = true))
        assertEquals("host" to 1, WireGuardConf.endpoint("host:1"))
        assertEquals("host" to null, WireGuardConf.endpoint("host"))
        try {
            WireGuardConf.parse("hello")
            fail()
        } catch (e: WireGuardConf.ParseError.Line) {
            assertEquals(1, e.number)
        }
        try {
            WireGuardConf.parse("# nothing\n")
            fail()
        } catch (_: WireGuardConf.ParseError.NotWireGuard) {
        }
    }

    @Test
    fun wireGuardAsItsPageShowsIt() {
        val component = ConfigSummary.Component("wg", "wireguard", Catalog.Kind.Endpoint, SampleEndpoints.wireGuard)
        val runtime = RuntimeState(components = SampleEndpoints.components(1_000_000, broken = false), latency = emptyMap(), mode = "rule", selectors = emptyMap())
        val device = json("endpoints" to SampleEndpoints.device(broken = false))
        val stats = Stats(activeFlows = 1, downloadedBytes = 0, uploadedBytes = 0, outbounds = listOf(OutboundStats(activeFlows = 1, downloadedBytes = 9, name = "wg", uploadedBytes = 3)), residentBytes = 0)
        val wg = WireGuardView.of(component, device, runtime, stats, null)
        assertTrue(wg.works)
        assertEquals("运行中", wg.stateText)
        assertEquals(43117, wg.boundPort)
        assertNull(wg.listenPort)
        assertEquals(1, wg.onlinePeers)
        assertEquals(listOf("10.8.0.2/24"), wg.addresses)
        assertEquals("wg.example.com:51820", wg.peers[0].endpoint)
        assertTrue(wg.peers[0].hasPreSharedKey && !wg.peers[1].hasPreSharedKey)
        assertNull(wg.peers[1].endpoint)
        assertEquals(3L, wg.uploaded)
        // The kernel does not list one that carried nothing.
        assertEquals(0L, WireGuardView.of(component, device, runtime, stats.copy(outbounds = emptyList()), null).uploaded)
        assertNull(WireGuardView.of(component, device, runtime, null, null).uploaded)
        assertEquals("[2001:db8::1]:51820", wg.peers[0].copy(host = "2001:db8::1").endpoint)
        // Not reported yet: no one counted online.
        assertNull(WireGuardView.of(component, device, null, null, null).onlinePeers)
        assertEquals("未启动", WireGuardView.of(component, device, null, null, null).stateText)
        // Held back here: the kernel says what is missing.
        val facts = ConfigFacts(facts = listOf(SampleEndpoints.missingFact()), generation = 1)
        val broken = WireGuardView.of(component, device, runtime.copy(components = SampleEndpoints.components(0, broken = true)), null, facts)
        assertFalse(broken.works)
        assertEquals(listOf("private_key"), broken.missing)
        assertEquals("这台设备上不生效", broken.stateText)
        assertTrue(EndpointText.needsUser(component, emptyList(), emptyList(), null, facts))
        assertFalse(EndpointText.failing(component, emptyList()))
        // Waiting for a login is orange; only an error is red.
        val ts = ConfigSummary.Component("ts", "tailscale", Catalog.Kind.Endpoint, json("name" to "ts", "type" to "tailscale"))
        val login = TailscaleStatus(magicDnsSuffix = "example.ts.net", state = TailscaleState.NeedsLogin, name = "ts")
        val waiting = RivuletJson.decodeFromString(
            Conclusion.serializer(),
            """{"key":"tailscale_needs_login:endpoint:ts","kind":"tailscale_needs_login","object":{"kind":"endpoint","name":"ts"},"level":"needs_you","scope":"device","evidence":{"count":1,"first_ms":1,"last_ms":1},"text":"conclusion.tailscale_needs_login","since_ms":1}""",
        )
        // The kernel says it needs the user.
        assertTrue(EndpointText.needsUser(ts, listOf(waiting), listOf(login), null, null))
        assertFalse(EndpointText.needsUser(ts, emptyList(), listOf(login), null, null))
        assertFalse(EndpointText.failing(ts, listOf(login)))
        assertTrue(EndpointText.failing(ts, listOf(login.copy(state = TailscaleState.Running, error = "control unreachable"))))
        assertEquals("不生效", EndpointText.summary(component, emptyList(), null, facts))
        assertEquals("1 / 2 在线", EndpointText.summary(component, emptyList(), runtime, null))
        assertEquals("出错", wg.copy(state = "bind failed").stateText)
        assertEquals("bind failed", wg.copy(state = "bind failed").error)
        // Peers the kernel counts but the configuration no longer has are not listed.
        val extra = runtime.copy(components = listOf(ComponentStatus(kind = "endpoint", name = "wg", status = "running", peers = listOf(EndpointPeer(publicKey = "gone", online = true, rxBytes = 0, txBytes = 0)))))
        assertEquals(2, WireGuardView.of(component, device, extra, null, null).peers.size)
    }

    @Test
    fun reservedBytesAsALine() {
        val peers = catalog.resolve(catalog.spec("wireguard")!!.primary.first { it.name == "peers" }.schema) as JsonObject
        val reserved = catalog.fields(peers["items"]!!).first { it.name == "reserved" }
        assertEquals(FieldInput.Numbers, catalog.input(reserved))
        assertEquals("0, 0, 0", NumberList.text(JsonArray(List(3) { JsonPrimitive(0) })))
        assertEquals(JsonArray(listOf(JsonPrimitive(1L), JsonPrimitive(2L), JsonPrimitive(3L))), NumberList.parse("1, 2，3"))
        assertNull(NumberList.parse("1, x"))
        assertNull(NumberList.parse(" "))
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun savesEachPartWhereItIsKept() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        val store = KernelStore(sample, backgroundScope)
        store.start()
        SampleController(sample).start()
        advanceUntilIdle()
        val model = EndpointModel(store, backgroundScope)
        assertEquals(listOf("ts", "wg"), model.endpoints.map { it.name })

        // Only this device's part changed: no configuration write.
        val editor = model.edit("wg")
        editor.draft = editor.draft.with("listen_port", JsonPrimitive(51820))
        assertFalse(editor.writesConfig)
        var saved: String? = null
        editor.save { saved = it }
        advanceUntilIdle()
        assertEquals("wg", saved)
        assertFalse(sample.calls.contains("config.write"))
        val set = sample.sent.last { it.first == "device.set" }.second
        assertTrue(set, set.contains(""""listen_port":51820""") && set.contains(""""pre_shared_key""""))

        // A new WireGuard endpoint: its entry upserted, then its keys set with the new generation.
        val adding = model.new("wireguard")
        assertEquals("wg-2", adding.draft.name)
        assertNotNull(WireGuardKey.publicKey((adding.draft["private_key"] as JsonPrimitive).content))
        assertEquals("对端 1 缺公钥", adding.problem)
        adding.draft = adding.draft.withPeer(0) { it.copy(value = mapOf("public_key" to JsonPrimitive("k"), "allowed_ips" to JsonArray(listOf(JsonPrimitive("10.9.0.0/24"))))) }
        adding.save { saved = it }
        advanceUntilIdle()
        assertEquals("wg-2", saved)
        val write = sample.sent.last { it.first == "config.write" }.second
        assertTrue(write, write.contains("upsert") && write.contains("wg-2") && !write.contains("private_key"))
        assertTrue(model.endpoints.any { it.name == "wg-2" })
        assertNotNull(DeviceShape.identity("wg-2", store.device?.settings)["private_key"])

        // Tailscale is written at once, taking the tailnet's subnets, and waits for its login.
        var added: String? = null
        model.addTailscale { added = it }
        advanceUntilIdle()
        assertEquals("ts-2", added)
        assertEquals(listOf("upsert endpoints ts-2"), written(sample).map(::brief))
        assertEquals(RivuletJson.parseToJsonElement("""{"name":"ts-2","type":"tailscale","accept_routes":true}"""), written(sample)[0]["value"])
        assertTrue(store.tailscale.any { it.name == "ts-2" })
    }

    /** The configuration took the endpoint but this device's settings had moved on: the form goes
     * on as an edit of the endpoint just written, and saving again sends only the keys. */
    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun aNewEndpointWrittenBeforeADeviceConflictIsEdited() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        val store = KernelStore(sample, backgroundScope)
        store.start()
        SampleController(sample).start()
        advanceUntilIdle()
        val model = EndpointModel(store, backgroundScope)
        val editor = model.new("wireguard")
        editor.draft = editor.draft.withPeer(0) { it.copy(value = mapOf("public_key" to JsonPrimitive("k"), "allowed_ips" to JsonArray(listOf(JsonPrimitive("10.9.0.0/24"))))) }
        sample.fail("device.set", RpcException(ErrorCode.GENERATION_CONFLICT, "generation changed"))
        var saved: String? = null
        editor.save { saved = it }
        advanceUntilIdle()
        assertNull(saved)
        assertNotNull(editor.error)
        assertFalse(editor.isNew)
        assertNull("its own name is not taken", editor.problem)
        assertTrue(editor.changed)
        assertFalse(editor.writesConfig)

        editor.save { saved = it }
        advanceUntilIdle()
        assertEquals("wg-2", saved)
        assertEquals(1, sample.calls.count { it == "config.write" })
        assertNotNull(DeviceShape.identity("wg-2", store.device?.settings)["private_key"])
    }

    private fun written(sample: SampleKernel): List<JsonElement> {
        val write = RivuletJson.parseToJsonElement(sample.sent.last { it.first == "config.write" }.second)
        return RivuletJson.parseToJsonElement(write["patch"].string!!).array!!
    }

    private fun brief(op: JsonElement) = listOf("op", "section", "name").joinToString(" ") { op[it].string.orEmpty() }

    /** A provider's configuration stays managed: the endpoints are the local file's. */
    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun addingLeavesAManagedConfigurationManaged() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        val store = KernelStore(sample, backgroundScope)
        store.start()
        SampleController(sample).start()
        advanceUntilIdle()
        var added: String? = null
        EndpointModel(store, backgroundScope).addTailscale { added = it }
        advanceUntilIdle()
        assertEquals("ts-2", added)
        assertFalse(sample.calls.contains("config.takeover"))
        // Why it was not added is said.
        sample.fail("config.write", RpcException(ErrorCode.UNSUPPORTED, "read-only"))
        added = null
        EndpointModel(store, backgroundScope).addTailscale { added = it }
        advanceUntilIdle()
        assertNull(added)
        assertTrue(store.actionError.orEmpty(), store.actionError.orEmpty().contains("read-only"))
    }

    /** The other device's endpoints are only read; one's own go into the file and its groups. */
    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun aFollowedConfigurationTakesEndpointsOfItsOwn() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        sample.links.follow("current")
        val store = KernelStore(sample, backgroundScope)
        store.start()
        SampleController(sample).start()
        advanceUntilIdle()
        val model = EndpointModel(store, backgroundScope)
        assertTrue(store.followed)
        val theirs = model.edit("ts")
        assertTrue(theirs.theirs && theirs.removal == null && theirs.memberOf.isEmpty())

        val own = model.edit(SampleLinks.ADDED_ENDPOINT)
        assertFalse(own.theirs || own.changed)
        assertEquals(false, own.memberOf["proxy"])
        own.memberOf += "proxy" to true
        assertTrue(own.changed)
        own.save {}
        advanceUntilIdle()
        assertNull(own.error)
        assertEquals(listOf("upsert groups proxy"), written(sample).map(::brief))
        assertEquals(listOf(SampleLinks.ADDED, "wg"), written(sample)[0]["value"]["members"].array!!.map { it.string })

        model.addTailscale {}
        advanceUntilIdle()
        assertEquals(listOf("upsert endpoints ts-2"), written(sample).map(::brief))
        assertTrue(store.editable("ts-2"))

        val removal = model.edit("wg").removal!!
        removal.prepare()
        assertNull(removal.error)
        assertTrue(removal.remove())
        assertEquals(listOf("remove endpoints wg"), written(sample).map(::brief))
        assertFalse("checked once", removal.remove())
    }

    /** The VPN is off: the files answer, and the login follows once it is on. */
    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun addsWhileNothingRuns() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        val store = KernelStore(sample, backgroundScope)
        store.stopped = LinkCalls(store, sample.links, UnconfinedTestDispatcher(testScheduler))
        store.start()
        store.loadStopped()
        advanceUntilIdle()
        assertFalse(store.status.isOpen)
        val model = EndpointModel(store, backgroundScope)
        assertEquals(listOf("ts", "wg"), model.endpoints.map { it.name })
        var added: String? = null
        model.addTailscale { added = it }
        advanceUntilIdle()
        assertEquals("ts-2", added)
        assertTrue(model.endpoints.any { it.name == "ts-2" })
        val login = TailscaleModel(store, backgroundScope)
        login.added("ts-2")
        assertNull(login.continueLogin())
        val removal = model.edit("ts-2").removal!!
        removal.prepare()
        assertNull(removal.error)
        assertTrue(removal.remove())
        assertFalse(model.endpoints.any { it.name == "ts-2" })
        assertFalse(sample.calls.contains("config.plan"))
    }

    private fun hex(s: String) = ByteArray(s.length / 2) { s.substring(it * 2, it * 2 + 2).toInt(16).toByte() }
}
