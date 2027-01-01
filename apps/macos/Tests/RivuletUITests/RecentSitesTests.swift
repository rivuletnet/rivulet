import Foundation
import RivuletControl
import Testing

@testable import RivuletKit

@MainActor
@Suite struct RecentSitesTests {
    let now = UInt64(Date().timeIntervalSince1970 * 1000)

    func flow(_ id: UInt64, _ host: String, _ site: String?, bytes: UInt64, ago seconds: UInt64, app: String = "test.browser") -> Flow {
        var f = Flow(
            destination: "192.0.2.1:443", domain: host, generation: 52, id: id, inbound: "mixed-in", network: .tcp,
            route: RouteSummary(outbound: "tokyo-naive", reason: "final"), source: "127.0.0.1:\(id)")
        f.registrableDomain = site
        f.app = app
        f.downloadedBytes = bytes
        f.startedMs = now - seconds * 1000
        return f
    }

    @Test func onlyBrowsersCount() {
        let web = [["CFBundleURLSchemes": ["http", "https"]], ["CFBundleURLSchemes": ["file"]]]
        let handoff = [NSUserActivityTypeBrowsingWeb]
        #expect(RecentSites.isBrowser(["CFBundleURLTypes": web, "NSUserActivityTypes": handoff]))
        // An editor that opens links, an app its own site's links open, and any other.
        #expect(!RecentSites.isBrowser(["CFBundleURLTypes": web]))
        #expect(!RecentSites.isBrowser(["CFBundleURLTypes": [["CFBundleURLSchemes": ["shop"]]], "NSUserActivityTypes": handoff]))
        #expect(!RecentSites.isBrowser([:]))
        let safari = Bundle(url: URL(fileURLWithPath: "/Applications/Safari.app"))
        #expect(RecentSites.isBrowser(safari?.infoDictionary ?? [:]))
    }

    @Test func sitesAreMergedAndOrderedByUse() {
        var address = FlowRow(flow: flow(1, "x", nil, bytes: 9_000_000, ago: 1))
        address.domain = nil
        var refused = FlowRow(flow: flow(2, "ads.test", "ads.test", bytes: 0, ago: 1))
        refused.kind = .rejected
        let sites = RecentSites.rank([
            address, refused,
            // Kept alive with next to nothing, however new.
            FlowRow(flow: flow(3, "ping.test", "ping.test", bytes: 900, ago: 1)),
            // Two hosts of one site outweigh each larger one.
            FlowRow(flow: flow(4, "www.read.test", "read.test", bytes: 600_000, ago: 30)),
            FlowRow(flow: flow(5, "img.read.test", "read.test", bytes: 700_000, ago: 20)),
            FlowRow(flow: flow(6, "one.test", "one.test", bytes: 1_000_000, ago: 20)),
            // Much, but a quarter of an hour ago.
            FlowRow(flow: flow(7, "old.test", "old.test", bytes: 4_000_000, ago: 900)),
            FlowRow(flow: flow(8, "nas.home", nil, bytes: 10_000, ago: 40)),
        ], now: now)
        #expect(sites.map(\.name) == ["read.test", "one.test", "old.test", "nas.home"])
        #expect(sites.first?.row.id == 5 && sites.first?.target == "tokyo-naive")
    }

    @Test func aSiteGoesByItsNameButNotByAnothers() {
        func title(_ key: String, _ name: String?) -> String? {
            var f = flow(1, "www.read.test", "read.test", bytes: 1, ago: 1)
            f.target = FlowTarget(key: "read.test", kind: .domain, site: SiteKey(key: key, name: name))
            return RecentSites.rank([FlowRow(flow: f)], now: now).first?.title
        }
        #expect(title("read.test", "Read") == "Read")
        #expect(title("read.test", nil) == "read.test")
        #expect(title("other.test", "Other") == "read.test")
    }

    @Test func aSiteIsSentElsewhereAsFromAConnection() async throws {
        let kernel = SampleKernel()
        kernel.respond(Methods.flowsList.name, with: FlowList(flows: [
            flow(1, "www.example.com", "example.com", bytes: 5000, ago: 5), flow(2, "other.test", "other.test", bytes: 9000, ago: 5, app: "test.other"),
        ], total: 2))
        kernel.respond("flows.list.closed", with: FlowList(flows: [], total: 0))
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.info != nil && store.runtime != nil })
        let start = kernel.sent.count
        let recent = RecentSites(app: "test.browser", store: store)
        // Nothing is read before it is shown.
        #expect(!kernel.sent.dropFirst(start).contains { $0.method == Methods.flowsList.name })
        await recent.load()
        let pages = try kernel.sent.dropFirst(start).filter { $0.method == Methods.flowsList.name }.map {
            try JSONDecoder().decode(FlowPage.self, from: Data($0.params.utf8))
        }
        #expect(pages.count == 2 && pages.allSatisfy { $0.filter?.app == "test.browser" })
        // The group its rule names, not the member it chose.
        let site = try #require(recent.sites.first)
        #expect(recent.sites.count == 1 && site.name == "example.com" && site.target == "proxy")
        await recent.send(site, to: "proxy")
        #expect(!kernel.calls.contains(Methods.overlayAdd.name))
        await recent.send(site, to: "direct")
        let sent = try #require(kernel.sent.last { $0.method == Methods.overlayAdd.name })
        let overlay = try JSONDecoder().decode(NewOverlay.self, from: Data(sent.params.utf8))
        #expect(overlay.expiresInMs == 3_600_000 && overlay.note == "*.example.com → direct" && overlay.baseGeneration == store.info?.generation)
        // The app would go on over what it has open.
        #expect(overlay.connectionPolicy == .disconnect)
        let op = try #require(try JSONDecoder().decode(JSONValue.self, from: Data(overlay.patch.utf8)).arrayValue?.first)
        // In front of the rule that sends it now.
        #expect(op["before"] == .number(1) && op["value"]?["domain_suffix"] == .array([.string("example.com")]))

        let none = RecentSites(app: "test.none", store: store)
        await none.load()
        #expect(none.sites.isEmpty)
    }
}
