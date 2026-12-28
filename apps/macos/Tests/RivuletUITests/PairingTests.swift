import AppKit
import CoreImage
import Foundation
import RivuletControl
import SwiftUI
import Testing

@testable import RivuletKit
@testable import RivuletUI

/// Paired devices: their words, the pairing card from its code to its end, renaming and removing.
@MainActor @Suite struct PairingTests {
    static let now = Date(timeIntervalSince1970: 1_766_500_000)

    static func device(_ state: LinkState = .idle, name: String = "iPhone", id: String = "id-1", platform: LinkPlatform = .ios, role: LinkRole = .guest,
                       follows: String? = nil, letsLook: Bool = false) -> LinkedDevice {
        LinkedDevice(
            follows: follows, id: id, lastSeenMs: UInt64(now.timeIntervalSince1970 * 1000) - 180_000, letsLook: letsLook, mayFollow: false, name: name, pairedAtMs: 0, platform: platform, role: role, state: state)
    }

    @Test func saysHowADeviceStands() {
        func words(_ state: LinkState, _ platform: LinkPlatform = .ios) -> String {
            DeviceLinks.state(Self.device(state, platform: platform), now: Self.now)
        }
        #expect(words(.connected) == "已连接")
        var near = Self.device(.connected)
        near.via = .lan
        #expect(DeviceLinks.state(near, now: Self.now) == "已连接 · 局域网")
        near.via = .tailnet
        #expect(DeviceLinks.state(near, now: Self.now) == "已连接 · Tailscale")
        #expect(words(.idle) == "3 分钟前连过")
        #expect(words(.stopped) == "VPN 关了 · 3 分钟前")
        #expect(words(.stopped, .windows) == "内核停了 · 3 分钟前")
        #expect(words(.lost) == "未连接 · 3 分钟前")
        #expect(words(.removed) == "被对方移除")
        #expect(DeviceLinks.tone(.idle) == .idle && DeviceLinks.tone(.removed) == .refused)
    }

    @Test func saysWhoLetsThisComputerLook() {
        #expect(DeviceLinks.access(Self.device(.connected, letsLook: true)) == "可以查看")
        #expect(DeviceLinks.access(Self.device(.stopped, letsLook: true)) == "可以查看")
        #expect(DeviceLinks.access(Self.device(.removed, letsLook: true)) == nil)
        #expect(DeviceLinks.access(Self.device(.connected)) == nil)
    }

    @Test func theCommandNamesTheDevice() {
        func command(_ name: String, id: String = "id-1", others: [LinkedDevice] = [], program: String = "rivulet") -> String {
            let device = Self.device(name: name, id: id)
            return DeviceLinks.command(device, in: RivuletControl.LinkStatus(devices: [device] + others), program: program)
        }
        #expect(command("iPhone") == "rivulet --device iPhone status")
        #expect(command("小米手机") == "rivulet --device 小米手机 status")
        #expect(command("Ann's $(x) phone") == #"rivulet --device 'Ann'\''s $(x) phone' status"#)
        #expect(command("") == "rivulet --device '' status")
        // Two of one name: only the identifier tells them apart, and it can begin with a dash.
        #expect(command("iPhone", id: "-x_1", others: [Self.device(id: "id-2")]) == "rivulet --device=-x_1 status")
        #expect(command("-rf", id: "id-1") == "rivulet --device id-1 status")
        #expect(command("iPhone", program: "/Applications/My App.app/rivulet") == "'/Applications/My App.app/rivulet' --device iPhone status")
    }

    @Test func tellsWhoFollowsAConfiguration() {
        let links = RivuletControl.LinkStatus(devices: [
            Self.device(name: "iPhone", follows: "日常"), Self.device(name: "平板", follows: "日常"), Self.device(name: "旧手机", follows: "测试"),
            // A computer this one follows says nothing about the configurations here.
            Self.device(name: "书房", role: .host, follows: "测试"),
        ])
        func text(_ name: String?) -> String? { DeviceLinks.followed(by: DeviceLinks.followers(of: name, in: links)) }
        #expect(text("日常") == "iPhone、平板 在跟随")
        #expect(text("测试") == "旧手机 在跟随")
        #expect(text("别的") == nil && text(nil) == nil)
        #expect(DeviceLinks.followed(by: links.devices.dropLast() + [Self.device()]) == "4 台设备在跟随")
    }

    /// The code drawn is the code, as a camera reads it.
    @Test func theCodeReadsBack() throws {
        let text = "rivulet://pair?v=1&k=\(String(repeating: "k", count: 43))&s=\(String(repeating: "s", count: 22))&p=27843&a=192.0.2.10,2001:db8::10&n=%E4%B9%A6%E6%88%BF"
        let image = try #require(QRCode.image(text, fitting: 408))
        #expect(image.width <= 408 && image.width > 300)
        let detector = CIDetector(ofType: CIDetectorTypeQRCode, context: nil, options: [CIDetectorAccuracy: CIDetectorAccuracyHigh])
        let found = detector?.features(in: CIImage(cgImage: image)).compactMap { ($0 as? CIQRCodeFeature)?.messageString }
        #expect(found == [text])
    }

    private func opened(_ kernel: SampleKernel) async throws -> KernelStore {
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.links != nil })
        #expect(kernel.subscriptions.last?.contains(.linkChanged) == true)
        return store
    }

    private func waiting(_ store: KernelStore) async throws -> (PairingModel, LinkCode) {
        let model = PairingModel(store: store)
        #expect(model.phase == .making)
        try #require(await until { if case .waiting = model.phase { store.links?.pairing != nil } else { false } })
        guard case .waiting(let code) = model.phase else { throw CancellationError() }
        model.read()
        return (model, code)
    }

    @Test func theCardBecomesTheDevice() async throws {
        let kernel = SampleKernel()
        let store = try await opened(kernel)
        let (model, code) = try await waiting(store)
        #expect(PairingModel.left(code, now: Date(timeIntervalSince1970: Double(code.expiresMs) / 1000 - 271.5)) == "4:32")
        kernel.endPairing(.paired, by: Self.device(name: "新手机", id: "id-new"))
        #expect(await until { store.links?.pairing?.state == .paired })
        model.read()
        #expect(model.phase == .paired("id-new") && model.device?.name == "新手机")
        // A used code needs no taking back.
        model.close()
        try await Task.sleep(for: .milliseconds(50))
        #expect(!kernel.calls.contains("link.cancel_pairing"))
    }

    @Test(arguments: [LinkPairingState.expired, .locked])
    func anEndedCodeMakesRoomForAnother(state: LinkPairingState) async throws {
        let kernel = SampleKernel()
        let store = try await opened(kernel)
        let (model, _) = try await waiting(store)
        kernel.endPairing(state)
        #expect(await until { store.links?.pairing?.state == state })
        model.read()
        #expect(model.phase == .ended(state == .expired ? .expired : .locked))
        model.make()
        #expect(await until { if case .waiting = model.phase { true } else { false } })
        #expect(kernel.calls.filter { $0 == "link.pair" }.count == 2)
    }

    /// A code taken back by another client, or gone with the kernel, does not stay on screen;
    /// and one that merely was not in the status yet does.
    @Test func aCodeTakenBackElsewhereEnds() async throws {
        let kernel = SampleKernel()
        let store = try await opened(kernel)
        let (model, code) = try await waiting(store)
        kernel.changeLinks { $0.pairing = LinkPairing(expiresMs: code.expiresMs + 1, state: .waiting) }
        #expect(await until { store.links?.pairing?.expiresMs == code.expiresMs + 1 })
        model.read()
        #expect(model.phase == .ended(.withdrawn))
        model.close()
        try await Task.sleep(for: .milliseconds(50))
        #expect(!kernel.calls.contains("link.cancel_pairing"), "that is the other client's code")
    }

    /// The code runs out here too when the kernel says nothing.
    @Test func theCodeRunsOutByItself() async throws {
        let kernel = SampleKernel()
        let store = try await opened(kernel)
        kernel.respond(Methods.linkPair.name, with: LinkCode(code: "rivulet://pair?v=1", expiresMs: UInt64(Date().timeIntervalSince1970 * 1000) + 300))
        let model = PairingModel(store: store)
        #expect(await until { model.phase == .ended(.expired) })
    }

    @Test func closingTakesTheCodeBack() async throws {
        let kernel = SampleKernel()
        let store = try await opened(kernel)
        let (model, _) = try await waiting(store)
        model.close()
        #expect(await until { kernel.calls.contains("link.cancel_pairing") && store.links?.pairing == nil })
        // Closed before the code came: it is taken back when it does.
        let other = SampleKernel()
        let hasty = PairingModel(store: try await opened(other))
        hasty.close()
        #expect(await until { other.calls.contains("link.cancel_pairing") })
        #expect(hasty.phase == .making)
    }

    @Test func escapeClosesTheSheetAndTakesTheCodeBack() async throws {
        let kernel = SampleKernel()
        let store = try await opened(kernel)
        let (model, _) = try await waiting(store)
        let window = NSWindow(contentRect: CGRect(x: -6000, y: -6000, width: 600, height: 600), styleMask: [.borderless], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: PairedDevices(store: store, pairing: model))
        window.orderBack(nil)
        defer { window.close() }
        #expect(await until { window.attachedSheet != nil })
        let sheet = try #require(window.attachedSheet)
        let escape = try #require(NSEvent.keyEvent(
            with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: sheet.windowNumber, context: nil,
            characters: "\u{1b}", charactersIgnoringModifiers: "\u{1b}", isARepeat: false, keyCode: 53))
        #expect(await until(.seconds(5)) { sheet.performKeyEquivalent(with: escape) })
        #expect(await until(.seconds(5)) { kernel.calls.contains("link.cancel_pairing") })
    }

    @Test func aKernelThatCannotPairSaysSo() async throws {
        let kernel = SampleKernel()
        kernel.respond(Methods.linkPair.name, with: RpcError(code: ErrorCode.unsupported, message: "not yet"))
        let model = PairingModel(store: try await opened(kernel))
        #expect(await until { if case .failed = model.phase { true } else { false } })
    }

    @Test func renamesAndRemoves() async throws {
        let kernel = SampleKernel()
        let store = try await opened(kernel)
        let devices = DevicesModel(calls: LinkCalls(computer: store))
        devices.rename("id-iPhone", " 主力机 ")
        #expect(await until { !devices.busy && store.links?.devices.first?.name == "主力机" })
        #expect(kernel.sent.last { $0.method == "link.rename" }.map { $0.params.contains(#""name":"主力机""#) } == true)
        devices.remove("id-iPhone")
        #expect(await until { !devices.busy && store.links?.devices.contains { $0.id == "id-iPhone" } == false })
        devices.rename("id-gone", "x")
        #expect(await until { !devices.busy && devices.error?.text.hasPrefix("改名失败") == true })
        devices.remove("id-小米手机")
        #expect(await until { !devices.busy && store.links?.devices.count == 1 })
        #expect(devices.error == nil)
    }

    /// Both are for the device that read the code: 允许跟随 is on when it paired to follow.
    @Test func whatANewDeviceMayDoIsSwitchedOnItsCard() async throws {
        let kernel = SampleKernel()
        let store = try await opened(kernel)
        let (model, _) = try await waiting(store)
        var phone = SampleKernel.newPhone()
        phone.mayFollow = true
        kernel.endPairing(.paired, by: phone)
        #expect(await until { store.links?.pairing?.state == .paired })
        model.read()
        let devices = DevicesModel(calls: LinkCalls(computer: store))
        #expect(try devices.allows(.follow, #require(model.device)) && !devices.allows(.look, #require(model.device)))
        await devices.allow(.follow, phone.id, false).value
        await devices.allow(.look, phone.id, true).value
        #expect(try !devices.allows(.follow, #require(model.device)) && devices.allows(.look, #require(model.device)))
        #expect(kernel.calls.contains("link.disallow_follow") && kernel.calls.contains("link.allow"))
    }

    @Test func aKernelWithoutPairingListsNothing() async throws {
        let kernel = SampleKernel()
        kernel.respond(Methods.linkStatus.name, with: RpcError(code: ErrorCode.unsupported, message: "no such method"))
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.status.isOpen && kernel.calls.contains("link.status") && store.device != nil })
        #expect(store.links == nil)
    }
}
