package dev.rivulet.control

import java.io.File
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/**
 * Responses and events captured from a real `rivulet run`, plus hand-written samples for
 * what a loopback kernel cannot produce. They are the macOS App's fixtures; both apps
 * decode the same messages.
 */
object Fixture {
    val repo = File(System.getProperty("rivulet.repo") ?: "../../..")
    private val dir = File(repo, "apps/macos/Tests/RivuletControlTests/Fixtures")

    fun element(name: String): JsonElement = RivuletJson.parseToJsonElement(File(dir, "$name.json").readText())

    fun <P, R> result(method: RpcMethod<P, R>, name: String): R =
        RivuletJson.decodeFromJsonElement(method.result, element(name)["result"]!!)

    fun handwritten(key: String): JsonElement = element("handwritten")[key]!!

    fun update(message: JsonElement): Update = RivuletJson.decodeFromJsonElement(Update.serializer(), message["params"]!!)
}

class SchemaTest {
    @Test
    fun decodesCapturedResults() {
        val info = Fixture.result(Methods.daemonInfo, "daemon.info")
        assertTrue(info.generation >= 1)
        assertFalse(info.version.isEmpty())
        val withOverlay = Fixture.result(Methods.daemonInfo, "daemon.info.overlay")
        assertEquals(1L, withOverlay.overlays?.count)
        assertNotNull(withOverlay.overlays?.nextExpiryMs)

        val state = Fixture.result(Methods.stateGet, "state.get")
        assertEquals("direct", state.selectors["proxy"])
        assertEquals(listOf("direct", "naive-dead", "block"), state.groups["proxy"]?.members)
        assertEquals(LatencyErrorKind.Blocked, state.latency["block"]?.error?.kind)
        assertNotNull(state.latency["direct"]?.coldMs)

        val stats = Fixture.result(Methods.statsGet, "stats.get")
        assertTrue(stats.residentBytes > 0)
        assertFalse(stats.outbounds.isEmpty())

        for (resolution in listOf("second", "minute", "quarter_hour")) {
            val h = Fixture.result(Methods.trafficHistory, "traffic.history.$resolution")
            assertEquals(TrafficResolution.of(resolution), h.resolution)
        }
        val tests = Fixture.result(Methods.outboundsTest, "outbounds.test")
        assertTrue(tests.any { it.error?.kind == LatencyErrorKind.Connect })

        val config: ConfigView = RivuletJson.decodeFromString(Fixture.result(Methods.configGet, "config.get").text)
        assertTrue(config.config["nodes"].array?.isNotEmpty() == true)
        val history = Fixture.result(Methods.configHistory, "config.history")
        assertEquals(HistorySource.Startup, history.first().source)
        assertEquals(3, history.first().changes.items.size)
        Fixture.result(Methods.ruleSetList, "rule_set.list")
        Fixture.result(Methods.tailscaleStatus, "tailscale.status")
        val flows = Fixture.result(Methods.flowsList, "flows.list")
        assertEquals("direct", flows.flows.first().route.outbound)
        // Closed and rejected flows as a 2026-12 kernel sends them, redacted.
        val closed = Fixture.result(Methods.flowsList, "flows.list.closed")
        assertEquals(1661L, closed.total)
        assertEquals(listOf("example.app", "example.player", null), closed.flows.map { it.app })
        assertEquals(ReasonCode.FlowRelayFailed, closed.flows[0].end?.code)
        assertEquals(true, closed.flows[0].timing?.reused)
        assertTrue(closed.flows[2].rejection != null)
        val logs = Fixture.result(Methods.logsRead, "logs.read")
        assertFalse(logs.entries.isEmpty())
        val overlays = Fixture.result(Methods.overlayList, "overlay.list")
        assertEquals("test", overlays.first().note)
        val added = Fixture.result(Methods.overlayAdd, "overlay.add")
        assertNotNull(added.expiresAtMs)
    }

    @Test
    fun decodesErrors() {
        val e = RivuletJson.decodeFromJsonElement(RpcError.serializer(), Fixture.element("error.unknown_method")["error"]!!)
        assertEquals(-32601, e.code)
        val large = RivuletJson.decodeFromJsonElement(RpcError.serializer(), Fixture.element("error.message_too_large")["error"]!!)
        assertEquals(ErrorCode.MESSAGE_TOO_LARGE, large.code)
        assertEquals(ReasonCode.RpcMessageTooLarge, large.reasonCode)
    }

    @Test
    fun decodesCapturedEvents() {
        val kinds = mutableSetOf<String>()
        for (item in Fixture.element("events") as JsonArray) {
            val update = Fixture.update(item) as? Update.Event ?: continue
            val payload = update.value.payload
            if (payload is Notice.Payload.Unknown) fail("unknown kind ${payload.kind}")
            kinds += payload.kind
        }
        assertTrue(kinds.containsAll(listOf("config_applied", "selector_changed", "latency_tested", "traffic", "flow_opened")))
    }

    @Test
    fun decodesHandwrittenSamples() {
        val ts = RivuletJson.decodeFromJsonElement(Methods.tailscaleStatus.result, Fixture.handwritten("tailscale.status")["result"]!!)
        assertEquals(TailscaleState.Running, ts[0].state)
        assertEquals(3, ts[0].peers.size)
        assertEquals(emptyList<String>(), ts[0].peers[1].tags)
        assertEquals(TailscalePath.Relay, ts[0].peers[2].path)
        assertEquals(TailscaleState.NeedsLogin, ts[1].state)
        assertNotNull(ts[1].loginUrl)

        val sets = RivuletJson.decodeFromJsonElement(Methods.ruleSetList.result, Fixture.handwritten("rule_set.list")["result"]!!)
        assertEquals(RuleSetResult.Failed, sets[1].result)
        assertEquals(RuleSetType.Remote, sets[1].type)

        val updates = (Fixture.handwritten("events") as JsonArray).map(Fixture::update)
        val first = (updates[0] as Update.Event).value
        assertEquals(3L, first.generation)
        val problem = (first.payload as Notice.Payload.RoutingProblem).value
        assertEquals(RoutingProblem.FlowLimit(4096), problem)
        assertEquals(Update.Lost(12), updates[1])
        val future = (updates[4] as Update.Event).value
        val unknown = future.payload as Notice.Payload.Unknown
        assertEquals("a_future_kind", unknown.kind)
        assertEquals(4L, future.generation)
        // A kind this version does not know is sent back as it came.
        val again = RivuletJson.encodeToJsonElement(Notice.serializer(), future) as JsonObject
        assertEquals("a_future_kind", again["kind"].string)
    }

    @Test
    fun unknownEnumValuesSurvive() {
        val value = RivuletJson.decodeFromString(TailscalePath.serializer(), "\"wormhole\"")
        assertEquals(TailscalePath.Unknown("wormhole"), value)
        assertEquals("\"wormhole\"", RivuletJson.encodeToString(TailscalePath.serializer(), value))
        assertEquals(TailscaleState.NeedsApproval, TailscaleState.of("needs_approval"))
        assertEquals("quarter_hour", TrafficResolution.QuarterHour.raw)
    }

    private inline fun <reified T> text(value: T): String =
        sorted(RivuletJson.encodeToJsonElement(kotlinx.serialization.serializer<T>(), value)).toString()

    private fun sorted(e: JsonElement): JsonElement = when (e) {
        is JsonObject -> JsonObject(e.toSortedMap().mapValues { sorted(it.value) })
        is JsonArray -> JsonArray(e.map(::sorted))
        else -> e
    }

    @Test
    fun internallyTaggedValuesRoundTrip() {
        // The kind sits beside each kind's own fields, which may be none.
        val samples = listOf(
            """{"kind":"direct","network":3}""" to ObservationPath.Direct(network = 3),
            """{"kind":"node","instance":7,"tag":"hk"}""" to ObservationPath.Node(instance = 7, tag = "hk"),
        )
        for ((text, value) in samples) {
            assertEquals(value, RivuletJson.decodeFromString(ObservationPath.serializer(), text))
            assertEquals(RivuletJson.parseToJsonElement(text), RivuletJson.encodeToJsonElement(ObservationPath.serializer(), value))
        }
        assertEquals(PathFact.Ipv6Unreachable, RivuletJson.decodeFromString(PathFact.serializer(), """{"kind":"ipv6_unreachable"}"""))
        assertEquals("""{"kind":"ipv6_unreachable"}""", RivuletJson.encodeToString(PathFact.serializer(), PathFact.Ipv6Unreachable))
        assertEquals(PathFact.SuspectDns("example.com"), RivuletJson.decodeFromString(PathFact.serializer(), """{"kind":"suspect_dns","name":"example.com"}"""))
        // A kind from a newer kernel is kept as sent.
        val newer = """{"kind":"tunnel","id":1}"""
        val unknown = RivuletJson.decodeFromString(ObservationPath.serializer(), newer)
        assertEquals("tunnel", unknown.kind)
        assertEquals(RivuletJson.parseToJsonElement(newer), RivuletJson.encodeToJsonElement(ObservationPath.serializer(), unknown))
    }

    @Test
    fun encodesParameters() {
        assertEquals("{}", text(Empty()))
        assertEquals("""{"group":"proxy","member":"a"}""", text(Selection(group = "proxy", member = "a")))
        assertEquals(
            """{"connection_policy":"preserve","group":"proxy","member":"a"}""",
            text(Selection(connectionPolicy = ConnectionPolicy.Preserve, group = "proxy", member = "a")),
        )
        assertEquals("""{"resolution":"minute"}""", text(TrafficQuery(resolution = TrafficResolution.Minute)))
        assertEquals(
            """{"kinds":["traffic","selector_changed"]}""",
            text(Subscribe(kinds = listOf(EventKind.Traffic, EventKind.SelectorChanged))),
        )
        assertEquals("""{"flow_id":7}""", text<CloseSelection>(CloseSelection.FlowId(7)))
        assertEquals(
            """{"destination":"example.com:443","resolve":true}""",
            text(Explain(variant = Explain.Variant.Destination("example.com:443"), resolve = true)),
        )
    }

    @Test
    fun methodCatalogueMatchesSchema() {
        val schema = RivuletJson.parseToJsonElement(File(Fixture.repo, "crates/control/schema/control.json").readText())
        val declared = schema["x-methods"].array!!.mapNotNull { it["name"].string }
        assertEquals(declared.toSet(), Methods.names.toSet())
        assertEquals(Level.ModifyState, Methods.selectorSelect.level)
        assertEquals(Level.TestTraffic, Methods.outboundsTest.level)
    }
}
