import AppKit
import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI

@Suite struct MenuBarTests {
    @Test func lookFollowsTheState() {
        let rule = MenuBarLook.of(connected: true, failed: false, mode: "rule", tailscale: [.running])
        #expect(rule == MenuBarLook(connected: true, attention: false, mark: .none))
        #expect(MenuBarLook.of(connected: true, failed: false, mode: "global", tailscale: []).mark == .global)
        #expect(MenuBarLook.of(connected: true, failed: false, mode: "direct", tailscale: []).mark == .direct)
        // Waiting for a login or an approval needs the user.
        #expect(MenuBarLook.of(connected: true, failed: false, mode: "rule", tailscale: [.running, .needsLogin]).attention)
        #expect(MenuBarLook.of(connected: true, failed: false, mode: "rule", tailscale: [.needsApproval]).attention)
        // A kernel that should run and does not: dimmed, with the badge, and no mode.
        let failed = MenuBarLook.of(connected: false, failed: true, mode: "global", tailscale: [])
        #expect(failed == MenuBarLook(connected: false, attention: true, mark: .none))
        // Stopped on purpose: only dimmed.
        #expect(MenuBarLook.of(connected: false, failed: false, mode: nil, tailscale: [.needsLogin])
            == MenuBarLook(connected: false, attention: false, mark: .none))
        #expect(failed.spoken == "未连接，需要处理")
    }

    @Test func valuesAreWrittenNarrow() {
        #expect(MenuBarSpeed.format(0) == "0KB/s")
        #expect(MenuBarSpeed.format(259_000) == "259KB/s")
        #expect(MenuBarSpeed.format(999_400) == "999KB/s")
        #expect(MenuBarSpeed.format(999_500) == "1.00MB/s")
        #expect(MenuBarSpeed.format(2_640_000) == "2.64MB/s")
        #expect(MenuBarSpeed.format(12_340_000) == "12.3MB/s")
        #expect(MenuBarSpeed.format(99_940_000) == "99.9MB/s")
        #expect(MenuBarSpeed.format(123_400_000) == "123MB/s")
        #expect(MenuBarSpeed.format(1_234_000_000) == "1.23GB/s")
        #expect(MenuBarSpeed.format(-.infinity) == "0KB/s")
    }

    @MainActor @Test func theWidestValueFits() {
        let font = MenuBarImage.font
        for rate in [0.0, 259_000, 999_400, 9_999_000, 99_994_000, 999_900_000, 99_900_000_000] {
            let value = MenuBarSpeed.format(rate) as NSString
            #expect(value.size(withAttributes: [.font: font]).width <= MenuBarImage.textWidth, "\(value)")
        }
        #expect(MenuBarImage.width(.iconAndSpeed) > MenuBarImage.width(.speed))
        #expect(MenuBarImage.width(.speed) > MenuBarImage.width(.icon))
    }

    /// Every state is a template, which the menu bar tints.
    @MainActor @Test func thePictureIsATemplate() {
        for look in [
            MenuBarLook(connected: true, attention: false, mark: .global),
            MenuBarLook(connected: false, attention: true, mark: .none),
        ] {
            for display in MenuBarDisplay.allCases {
                #expect(MenuBarImage.image(display: display, look: look, down: "1KB/s", up: "0KB/s").isTemplate)
            }
        }
    }

    @MainActor @Test func missionControlKeepsTheLastPictureWithoutRequestingTraffic() throws {
        let store = KernelStore(connection: SampleKernel())
        for display in [MenuBarDisplay.speed, .iconAndSpeed] {
            let first = try #require(MenuBarPicture.read(store, display: display, visible: true, tick: 700_000))
            #expect(store.trafficDemand && first.down == "700KB/s" && first.up == "100KB/s")
            #expect(MenuBarPicture.read(store, display: display, visible: false) == nil)
            #expect(!store.trafficDemand)
            let resumed = try #require(MenuBarPicture.read(store, display: display, visible: true, tick: 350_000))
            #expect(store.trafficDemand && resumed.down == "350KB/s" && resumed.up == "50KB/s")
        }
        store.setDemand("popover", true)
        #expect(MenuBarPicture.read(store, display: .speed, visible: false) == nil && store.trafficDemand)
        store.setDemand("popover", false)
        #expect(!store.trafficDemand)
    }

    @MainActor @Test func theOldSpeedSettingCarriesOver() throws {
        let name = "rivulet-menubar-tests-\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: name))
        defer { defaults.removePersistentDomain(forName: name) }
        #expect(AppSettings(defaults: defaults).menuBarDisplay == .iconAndSpeed)
        defaults.set(false, forKey: "showSpeedInMenuBar")
        #expect(AppSettings(defaults: defaults).menuBarDisplay == .icon)
        let settings = AppSettings(defaults: defaults)
        settings.menuBarDisplay = .speed
        #expect(AppSettings(defaults: defaults).menuBarDisplay == .speed)
        #expect(AppSettings(defaults: defaults).speedInMenuBar)
    }
}
