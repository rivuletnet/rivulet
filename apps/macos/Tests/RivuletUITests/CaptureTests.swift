import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI

@Suite struct CaptureLookTests {
    let proxy = CaptureSettings(inbound: "mixed-in", systemProxy: true)

    @Test func greenWhenTheSystemAgrees() {
        for (systemProxy, tun) in [(false, false), (true, false), (false, true), (true, true)] {
            let desired = CaptureSettings(inbound: systemProxy ? "mixed-in" : nil, systemProxy: systemProxy, tun: tun)
            let look = CaptureLook(SampleKernel.capture(desired: desired))
            #expect(look.matches && look.tag == nil && look.reason == nil)
            #expect(look.systemProxy.on == systemProxy && look.tun.on == tun)
        }
    }

    @Test func aShortTagSaysHowItDiffers() {
        let off = CaptureActual(systemProxy: false, tun: false)
        // The proxy settings no longer point at Rivulet.
        #expect(CaptureLook(SampleKernel.capture(desired: proxy, actual: off)).tag == "外部修改")
        #expect(CaptureLook(SampleKernel.capture(desired: proxy, actual: CaptureActual(tun: false))).tag == "无法读取")
        // TUN with its routes gone, beside a system proxy that is fine.
        var both = proxy
        both.tun = true
        var tun = SampleKernel.capture(desired: both, actual: CaptureActual(systemProxy: true, tun: false))
        tun.tun?.interfacePresent = true
        let look = CaptureLook(tun)
        #expect(look.tag == "路由缺失" && look.mismatched == "TUN")
        #expect(look.systemProxy.matches && !look.tun.matches)
        tun.tun?.interfacePresent = false
        #expect(CaptureLook(tun).tag == "网卡缺失")
        tun.tun = nil
        #expect(CaptureLook(tun).tag == "TUN 未开")
        let left = CaptureLook(SampleKernel.capture(desired: CaptureSettings(), actual: CaptureActual(systemProxy: true, tun: false)))
        #expect(!left.matches && left.tag == "代理未撤下" && left.mismatched == "系统代理" && left.reason != nil)
        let tunLeft = CaptureLook(SampleKernel.capture(desired: CaptureSettings(), actual: CaptureActual(systemProxy: false, tun: true)))
        #expect(tunLeft.tag == "TUN 未撤下")
    }

    @Test func labels() {
        #expect(CaptureLook.label(CaptureSettings()) == "关")
        #expect(CaptureLook.label(proxy) == "系统代理")
        #expect(CaptureLook.label(CaptureSettings(tun: true)) == "TUN")
        #expect(CaptureLook.label(CaptureSettings(systemProxy: true, tun: true)) == "系统代理和 TUN")
        #expect(CaptureLook.label(CaptureActual(systemProxy: true)) == nil)
    }
}

@MainActor @Suite struct CaptureStoreTests {
    @Test func turnsEachSwitchOnItsOwnAndFollowsEvents() async {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.captureLook != nil && !store.summary.proxyInbounds.isEmpty })
        #expect(store.captureLook?.tun.on == true && store.captureLook?.systemProxy.on == false)
        #expect(store.captureLook?.matches == true)
        #expect(kernel.subscriptions.last?.contains(.captureChanged) == true)

        // The system proxy points at the device's local proxy, and TUN stays on.
        store.setSystemProxy(true)
        #expect(await until { store.capture?.desired.systemProxy == true && !store.captureBusy })
        let sent = kernel.sent.last { $0.method == "capture.set" }?.params ?? ""
        #expect(sent.contains("\"inbound\":\"mixed-in\"") && sent.contains("\"system_proxy\":true") && !sent.contains("tun"))
        #expect(store.capture?.desired.tun == true)

        // TUN off on its own.
        store.setTun(false)
        #expect(await until { store.capture?.desired.tun == false && !store.captureBusy })
        let tun = kernel.sent.last { $0.method == "capture.set" }?.params ?? ""
        #expect(tun.contains("\"tun\":false") && !tun.contains("system_proxy"))
        #expect(store.capture?.desired.systemProxy == true)

        // Changed outside Rivulet: yellow, and 恢复 asks for the same again.
        let changed = SampleKernel.capture(desired: CaptureSettings(inbound: "mixed-in", systemProxy: true), actual: CaptureActual(systemProxy: false, tun: false))
        kernel.push(.captureChanged(CaptureChange(external: true, status: changed)))
        #expect(await until { store.captureLook?.matches == false })
        #expect(store.captureLook?.tag == "外部修改")
        store.restoreCapture()
        #expect(await until { store.captureLook?.matches == true })
        let restore = kernel.sent.last { $0.method == "capture.set" }?.params ?? ""
        #expect(restore.contains("\"system_proxy\":true") && restore.contains("\"tun\":false"))
        #expect(kernel.calls.filter { $0 == "capture.set" }.count == 3)
    }

    @Test func enablingTheProxyDuringStartupKeepsTheConfiguredListener() async throws {
        let connection = DelayedReply()
        let store = KernelStore(connection: connection)
        await connection.holdNext(Methods.configGet.name)
        let loading = Task { await store.loadConfig() }
        await connection.waitForRead()
        #expect(store.device != nil && store.summary.proxyInbounds.isEmpty)
        store.setSystemProxy(true)
        #expect(store.captureBusy)
        await connection.release()
        await loading.value
        try #require(await until { !store.captureBusy && !store.deviceBusy })
        #expect(!connection.kernel.calls.contains(Methods.deviceSet.name))
        #expect(store.capture?.desired.inbound == "mixed-in" && store.capture?.desired.tun == true)
    }

    @Test func missingDeviceSettingsNeverCreateADefaultProxy() async throws {
        let kernel = SampleKernel()
        kernel.respond(Methods.deviceGet.name, with: nil)
        let store = KernelStore(connection: kernel)
        store.setSystemProxy(true)
        try #require(await until { !store.captureBusy })
        #expect(store.actionError != nil)
        #expect(!kernel.calls.contains(Methods.deviceSet.name) && !kernel.calls.contains(Methods.captureSet.name))
    }

    @Test(arguments: [false, true])
    func turningTheSystemProxyOnWithoutAnInboundOpensTheLocalProxy(saved: Bool) async {
        let kernel = SampleKernel()
        var settings = SampleKernel.device.settings.objectValue ?? [:]
        settings["proxy"] = saved ? .object(["enabled": .bool(false), "name": .string("local"), "port": .number(7890)]) : nil
        kernel.respond(Methods.deviceGet.name, with: DeviceSettings(generation: 52, settings: .object(settings)))
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.captureLook != nil && store.device != nil })
        #expect(store.summary.proxyInbounds.isEmpty)
        store.setSystemProxy(true)
        #expect(store.captureBusy)
        #expect(await until { kernel.calls.contains("device.set") && !store.captureBusy && !store.deviceBusy })
        let sent = kernel.sent.last { $0.method == "device.set" }?.params ?? ""
        #expect(sent.contains(saved ? "\"port\":7890" : "\"port\":7488"))
        #expect(sent.contains(saved ? "\"inbound\":\"local\"" : "\"inbound\":\"proxy\""))
        #expect(!sent.contains("\"enabled\":false"))
        #expect(sent.contains("\"system_proxy\":true") && sent.contains("\"tun\":true"))
        #expect(!kernel.calls.contains("capture.set"))
    }

    /// Something else may change the configuration between reading the device settings and
    /// writing them, as a subscription does whose first download arrives.
    @Test func theLocalProxyOpensWhileSomethingElseChanges() async {
        let kernel = SampleKernel()
        var settings = SampleKernel.device.settings.objectValue ?? [:]
        settings["proxy"] = nil
        kernel.respond(Methods.deviceGet.name, with: DeviceSettings(generation: 52, settings: .object(settings)))
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.captureLook != nil && store.device != nil })
        kernel.overtakeDevice(2)
        store.setSystemProxy(true)
        #expect(await until { !store.captureBusy && !store.deviceBusy })
        #expect(store.actionError == nil)
        #expect(kernel.calls.filter { $0 == "device.set" }.count == 3)
        // Never without end.
        kernel.overtakeDevice(.max)
        store.setSystemProxy(true)
        #expect(await until { !store.captureBusy && !store.deviceBusy })
        #expect(store.actionError != nil)
    }

    @Test func hiddenWhenThePlatformControlsIt() async {
        let kernel = SampleKernel()
        var status = SampleKernel.capture(desired: SampleKernel.tunOnly)
        status.platformControlled = true
        kernel.respond(Methods.captureGet.name, with: status)
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.capture != nil })
        #expect(store.captureLook == nil)
    }
}
