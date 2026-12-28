package dev.rivulet.app

import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.DeviceShape
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.SampleController
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.control.json
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import dev.rivulet.control.ConfigFact
import dev.rivulet.control.ConfigFacts
import dev.rivulet.control.Empty
import dev.rivulet.control.FactScope
import dev.rivulet.control.FactSource
import dev.rivulet.control.FactStatus
import dev.rivulet.control.Reason
import dev.rivulet.control.ReasonCode
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class DeviceTest {
    @Test
    fun everythingIsOffUntilSet() {
        val empty = JsonObject(emptyMap())
        assertNull(DeviceShape.proxyPort(empty))
        assertEquals(7488, DeviceShape.proxyPort(JsonObject(DeviceShape.proxy(true, empty))))
    }

    @Test
    fun changesReplaceOneItemAndKeepTheRest() {
        val d = json("proxy" to json("name" to "mixed-in", "port" to 7488))
        assertEquals(mapOf("proxy" to json("name" to "mixed-in", "port" to 1080)), DeviceShape.proxy(null, d, 1080))
        val edited = JsonObject(DeviceShape.proxy(null, d, 1080))
        val off = JsonObject(DeviceShape.proxy(false, edited))
        assertNull(DeviceShape.proxyPort(off))
        assertEquals(1080, DeviceShape.savedProxyPort(off))
        assertEquals(edited, JsonObject(DeviceShape.proxy(true, off)))
        assertEquals(mapOf("endpoints" to JsonObject(mapOf("wg" to JsonNull))), DeviceShape.identity("wg", emptyMap()))
    }

    @Test
    fun missingIdentityComesFromTheKernel() {
        fun fact(key: String, status: FactStatus) =
            ConfigFact(key = key, scope = FactScope.Shared, source = FactSource.Default(Reason(ReasonCode.ConfigDefault, emptyMap())), status = status)
        val missing = Reason(ReasonCode.ConfigDeviceIdentityMissing, mapOf("fields" to JsonArray(listOf(JsonPrimitive("private_key"), JsonPrimitive("address")))))
        val facts = ConfigFacts(
            facts = listOf(
                fact("endpoints.wg%2Ehome.type", FactStatus.Unavailable(missing)),
                fact("endpoints.ts.type", FactStatus.Active(Empty())),
            ),
            generation = 1,
        )
        assertEquals(listOf("private_key", "address"), DeviceShape.missing("wg.home", facts))
        assertNull(DeviceShape.missing("ts", facts))
        assertNull(DeviceShape.missing("wg.home", null))
        assertEquals("自动", DeviceShape.placeholder("listen_port"))
        assertNull(DeviceShape.placeholder("hostname"))
        val catalog = Catalog.of(Repo.configSchema)
        // The schema says which endpoint types keep which fields here; fields with one
        // allowed value (sing-box's) and the per-peer keys are not listed.
        assertEquals(listOf("address", "listen_port", "private_key"), DeviceShape.identityFields("wireguard", catalog))
        val ts = DeviceShape.identityFields("tailscale", catalog)
        assertTrue(ts.containsAll(listOf("hostname", "auth_key", "exit_node", "advertise_tags", "ephemeral", "taildrop_directory", "listen_port")))
        assertFalse("system_interface_name" in ts || "private_key" in ts || "peers" in ts)
        assertEquals(emptyList<String>(), DeviceShape.identityFields("socks", catalog))
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun readsAndWritesWithTheGeneration() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        val store = KernelStore(sample, backgroundScope)
        store.start()
        SampleController(sample).start()
        advanceUntilIdle()
        val device = store.device!!
        assertEquals(7488, DeviceShape.proxyPort(device.settings))
        store.setDevice(DeviceShape.proxy(false, device.settings))
        advanceUntilIdle()
        assertFalse(store.deviceBusy)
        val sent = sample.sent.last { it.first == "device.set" }.second
        assertTrue(sent, sent.contains(""""base_generation":52""") && sent.contains(""""enabled":false"""))
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun leavingTheSheetAndSwitchingOffConsumeEachDraftOnce() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        val store = KernelStore(sample, backgroundScope)
        store.start()
        SampleController(sample).start()
        advanceUntilIdle()
        store.proxyDraft = "8130"
        store.finishProxy()
        store.finishProxy()
        advanceUntilIdle()
        assertEquals(8130, DeviceShape.proxyPort(store.device!!.settings))
        store.proxyDraft = "8131"
        store.finishProxy(false)
        store.finishProxy()
        advanceUntilIdle()
        assertNull(DeviceShape.proxyPort(store.device!!.settings))
        assertEquals(8131, DeviceShape.savedProxyPort(store.device!!.settings))
        assertEquals(2, sample.calls.count { it == "device.set" })
        store.finishProxy(true)
        advanceUntilIdle()
        store.proxyDraft = "65536"
        store.finishProxy()
        assertNull(store.proxyDraft)
        assertEquals(8131, DeviceShape.proxyPort(store.device!!.settings))
        assertEquals(3, sample.calls.count { it == "device.set" })
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun closingDuringAWriteUsesTheReloadedDevice() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        val store = KernelStore(sample, backgroundScope)
        store.start()
        SampleController(sample).start()
        advanceUntilIdle()
        sample.answersAfterMs = 20
        store.proxyDraft = "8132"
        store.setDevice(mapOf("proxy" to json("name" to "new", "port" to 7488)))
        assertTrue(store.deviceBusy)
        store.finishProxy()
        advanceTimeBy(3000)
        assertFalse(store.deviceBusy)
        val sent = sample.sent.filter { it.first == "device.set" }
        assertEquals(2, sent.size)
        assertTrue(sent.last().second.contains(""""base_generation":53"""))
        assertTrue(sent.last().second.contains(""""name":"new""""))
        assertEquals(8132, DeviceShape.proxyPort(store.device!!.settings))
    }

    /** What the kernel last said stays readable, but nothing can be switched until it answers again. */
    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun settingsAreNotEditableWithoutTheKernel() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        val store = KernelStore(sample, backgroundScope)
        store.start()
        assertFalse(store.deviceEditable)
        val controller = SampleController(sample)
        controller.start()
        advanceUntilIdle()
        assertTrue(store.deviceEditable)
        controller.stop()
        advanceUntilIdle()
        assertFalse(store.deviceEditable)
        assertNotNull(store.device)
        store.setDevice(DeviceShape.proxy(false, store.device!!.settings))
        advanceUntilIdle()
        assertFalse(sample.calls.contains("device.set"))
        assertNull(store.deviceError)
        controller.start()
        advanceUntilIdle()
        assertTrue(store.deviceEditable)
    }
}
