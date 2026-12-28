import Foundation
import RivuletControl
import Testing

@testable import RivuletKit

@MainActor @Suite struct NetworkNamesTests {
    @Test func namesFromTheUserOrTheWifiNameElseInChinese() {
        let home = NetworkIdentity(gateway: "192.168.1.1", id: "a", kind: .wifi, name: "Wi-Fi · 192.168.1.1")
        #expect(NetworkNames.label(home) == "Wi-Fi · 192.168.1.1")
        #expect(NetworkNames.fallback(home) == "Wi-Fi · 192.168.1.1")
        var wired = home
        wired.kind = .wired
        wired.name = "Ethernet · 192.168.1.1"
        #expect(NetworkNames.label(wired) == "有线 · 192.168.1.1")
        #expect(NetworkNames.label(NetworkIdentity(id: "c", kind: .cellular, name: "Cellular")) == "蜂窝")
        #expect(NetworkNames.label(NetworkIdentity(id: "o", kind: .other, name: "utun4")) == "utun4")
        var wifi = home
        wifi.name = "home-5g"
        wifi.nameSource = .wifi
        wifi.wifiName = "home-5g"
        #expect(NetworkNames.label(wifi) == "home-5g")
        #expect(NetworkNames.userName(wifi) == nil)
        var mine = wifi
        mine.name = "家里"
        mine.nameSource = .user
        #expect(NetworkNames.label(mine) == "家里")
        #expect(NetworkNames.userName(mine) == "家里")
        #expect(NetworkNames.fallback(mine) == "home-5g")
        // The user's name can be dropped from the menu, back to the Wi-Fi name, or to the
        // kind and gateway while the Wi-Fi name is unknown.
        #expect(NetworkNames.restoreTitle(mine) == "恢复为「home-5g」")
        mine.wifiName = nil
        #expect(NetworkNames.restoreTitle(mine) == "恢复为「Wi-Fi · 192.168.1.1」")
        #expect(NetworkNames.restoreTitle(wifi) == nil)
        #expect(NetworkNames.restoreTitle(home) == nil)
    }

    @Test func renamingFollowsTheKernel() async {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        var seen: [String?] = []
        store.onNetwork = { seen.append($0?.id) }
        store.start()
        #expect(await until { store.info != nil })
        let before = store.info?.network
        #expect(before != nil)
        guard let id = before?.id else { return }
        #expect(seen.contains(id), "told of the network once known")
        store.renameNetwork(id, "  书房 ")
        #expect(await until { store.networkName(id) == "书房" })
        #expect(kernel.sent.contains { $0.0 == "network.set_name" && $0.1.contains("书房") && !$0.1.contains(" 书房") })
        store.renameNetwork(id, "")
        #expect(await until { store.info?.network?.nameSource != .user })
        // 恢复为「…」 drops it the same way.
        store.renameNetwork(id, "书房")
        #expect(await until { store.info?.network?.nameSource == .user })
        store.renameNetwork(id, nil)
        #expect(await until { store.info?.network?.nameSource != .user })
        #expect(store.wifiNameAccess.canAsk == false, "only macOS's reader sets it")
    }
}
