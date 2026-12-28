package dev.rivulet.app

import dev.rivulet.app.logic.LogEvent
import dev.rivulet.app.logic.NetworkText
import dev.rivulet.app.logic.WifiName
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.SampleController
import dev.rivulet.app.model.WifiNameAccess
import dev.rivulet.app.sample.SampleInsight
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.app.sample.SampleNetworks
import dev.rivulet.control.Event
import dev.rivulet.control.LogEntry
import dev.rivulet.control.LogLevel
import dev.rivulet.control.NetworkChangeKind
import dev.rivulet.control.NetworkChanged
import dev.rivulet.control.NetworkIdentity
import dev.rivulet.control.NetworkKind
import dev.rivulet.control.NetworkNameSource
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class NetworkNamesTest {
    private val wifi = NetworkIdentity(id = "w", kind = NetworkKind.Wifi, name = "Wi-Fi · 192.168.1.1", gateway = "192.168.1.1")

    @Test
    fun namesComeFromTheUserTheWifiOrTheKindAndGateway() {
        assertEquals("Wi-Fi · 192.168.1.1", NetworkText.name(wifi))
        assertEquals("家里", NetworkText.name(wifi.copy(name = "家里", nameSource = NetworkNameSource.User)))
        assertEquals("home-5g", NetworkText.name(wifi.copy(name = "home-5g", nameSource = NetworkNameSource.Wifi, wifiName = "home-5g")))
        assertEquals("有线 · 10.0.0.1", NetworkText.name(NetworkIdentity(id = "e", kind = NetworkKind.Wired, name = "Ethernet · 10.0.0.1", gateway = "10.0.0.1")))
        assertEquals("蜂窝", NetworkText.name(NetworkIdentity(id = "c", kind = NetworkKind.Cellular, name = "Cellular")))
        assertEquals("utun4", NetworkText.name(NetworkIdentity(id = "o", kind = NetworkKind.Other, name = "utun4")))
        assertEquals("Wi-Fi", NetworkText.name(wifi.copy(gateway = null)))

        // Renaming starts from the user's name, over what it is called without one.
        val named = wifi.copy(name = "家里", nameSource = NetworkNameSource.User, wifiName = "home-5g")
        assertEquals("家里", NetworkText.userName(named))
        assertEquals("home-5g", NetworkText.fallback(named))
        assertNull(NetworkText.userName(wifi))
        assertEquals("Wi-Fi · 192.168.1.1", NetworkText.fallback(named.copy(wifiName = null)))
        // The user's name can be dropped from the menu, back to the Wi-Fi name, or to the
        // kind and gateway while the Wi-Fi name is unknown.
        assertEquals("恢复为「home-5g」", NetworkText.restoreTitle(named))
        assertEquals("恢复为「Wi-Fi · 192.168.1.1」", NetworkText.restoreTitle(named.copy(wifiName = null)))
        assertNull(NetworkText.restoreTitle(wifi))
    }

    @Test
    fun wifiNamesAreReadAndReportedOnlyWhenThereIsOne() {
        assertEquals("home-5g", WifiName.ssid("\"home-5g\""))
        assertEquals("raw", WifiName.ssid("raw"))
        assertNull(WifiName.ssid("<unknown ssid>"))
        assertNull(WifiName.ssid("\"\""))
        assertNull(WifiName.ssid(null))

        assertEquals("home-5g", WifiName.report(wifi, "home-5g"))
        // Already known, unread (hidden in the background), or not Wi-Fi: nothing to report.
        assertNull(WifiName.report(wifi.copy(wifiName = "home-5g"), "home-5g"))
        assertNull(WifiName.report(wifi.copy(wifiName = "home-5g"), null))
        assertNull(WifiName.report(wifi.copy(kind = NetworkKind.Cellular), "home-5g"))
        assertNull(WifiName.report(null, "home-5g"))
    }

    @Test
    fun theWifiNameItemFollowsWhatTheSystemAllows() {
        // Granted: nothing to ask; with location off, its settings.
        assertNull(WifiName.offer(granted = true, refused = false, locationOn = true))
        assertEquals(WifiNameAccess.Offer.TurnOnLocation, WifiName.offer(granted = true, refused = false, locationOn = false))

        // Not granted while the system still asks: never asked, a one-time grant expired, refused once.
        assertEquals(WifiNameAccess.Offer.Ask, WifiName.offer(granted = false, refused = false, locationOn = true))
        assertEquals(WifiNameAccess.Offer.Ask, WifiName.offer(granted = false, refused = false, locationOn = false))

        // Refused for good: the system shows no request, so neither does the menu.
        assertNull(WifiName.offer(granted = false, refused = true, locationOn = true))

        // Which answers refuse for good: only a denial the system will not ask again.
        assertEquals(false, WifiName.refused(granted = true, canAskAgain = false))
        assertEquals(false, WifiName.refused(granted = false, canAskAgain = true))
        assertEquals(true, WifiName.refused(granted = false, canAskAgain = false))
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun aRenameShowsEverywhereTheNetworkIsNamed() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        sample.useInsight(SampleInsight.Case.Calm)
        val store = KernelStore(sample, backgroundScope)
        store.start()
        SampleController(sample).start()
        advanceUntilIdle()
        assertEquals("家里", store.networkName("n-home"))
        assertEquals("Wi-Fi · 10.20.0.1", store.networkName("n-office"))
        assertNull(store.networkName("n-unknown"))

        store.renameNetwork("n-office", "  公司 ")
        advanceUntilIdle()
        assertEquals("公司", store.networkName("n-office"))
        assertEquals(NetworkNameSource.User, store.network("n-office")?.nameSource)

        // The current one: its name dropped falls back to its Wi-Fi name, in the daemon's
        // information too.
        store.renameNetwork("n-home", "")
        advanceUntilIdle()
        assertEquals("home-5g", store.networkName("n-home"))
        assertEquals("home-5g", store.info?.network?.let(NetworkText::name))

        // A reported Wi-Fi name shows while the user has not named the network.
        store.reportWifiName("n-home", "AndroidWifi")
        advanceUntilIdle()
        assertEquals("AndroidWifi", store.networkName("n-home"))
        store.renameNetwork("n-home", "家里")
        advanceUntilIdle()
        assertEquals("AndroidWifi", store.network("n-home")?.wifiName)
        // 恢复为「…」: back to the Wi-Fi name.
        store.renameNetwork("n-home", null)
        advanceUntilIdle()
        assertEquals("AndroidWifi", store.networkName("n-home"))

        // Log lines written before say the name now.
        val arrived = Event(Event.Payload.NetworkChanged(NetworkChanged(change = NetworkChangeKind.Started, network = SampleNetworks.office)))
        val line = LogEvent.of(LogEntry(event = arrived, level = LogLevel.Info, message = "network: office", seq = 1, timeMs = 0))
        assertEquals("网络换成 Wi-Fi · 10.20.0.1", line.text)
        assertEquals("网络换成 公司", line.named(store::networkName).text)
    }
}
