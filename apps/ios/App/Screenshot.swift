import Foundation
import RivuletControl
import RivuletKit

/// Launch arguments that set up a screenshot (scripts/screenshots.sh): which tab, which
/// editor, which search, scrolled where. Debug builds only (the Simulator builds that take
/// the screenshots are Debug), so a Release build ignores them. Sample data (`-sample`)
/// is not one of them: it also shows what the app looks like without the extension.
enum Screenshot {
    /// `-tab nodes`: the tab to open.
    static var tab: String? { value("tab") }
    /// `-editNode <tag>`: the node or group whose editor opens.
    static var editNode: String? { value("editNode") }
    /// `-editRule <number>`: the rule whose editor opens, counting from 1.
    static var editRule: Int? { value("editRule").flatMap(Int.init) }
    /// `-newRule <field>=<values>;<field>=<values>`: a new rule's editor opens with these
    /// conditions.
    static var newRule: [RuleDraft.Row]? {
        value("newRule")?.split(separator: ";").map {
            let parts = $0.split(separator: "=", maxSplits: 1).map(String.init)
            return RuleDraft.Row(field: parts[0], text: parts.count > 1 ? parts[1] : "")
        }
    }
    /// `-wifiName <name>`: the sample's network goes by this Wi-Fi name; empty when the
    /// system withholds it.
    static var wifiName: String? { value("wifiName") }
    /// `-rulesTab sets`: the rule sets instead of the rules.
    static var ruleSets: Bool { value("rulesTab") == "sets" }
    /// `-ruleQuery <domain or address>`: typed into the rules page's search field.
    static var ruleQuery: String? { value("ruleQuery") }

    /// `-networkMenu open`: every network name's menu drawn open (its stand-in).
    static var networkMenu: Bool { value("networkMenu") == "open" }
    /// `-insightMode links|discoveries`: the insight tab's view.
    static var insightMode: String? { value("insightMode") }
    /// `-range minute|hour|day`: the traffic chart's range, kept as if chosen.
    static var range: String? { value("range") }
    /// `-openObject problems|sites|apps|report` or `-openObject <kind>:<name>`: the page over
    /// the insight tab, as `problem:<id>`, `site:<key>`, `exit:<tag>`, `app:<key>`.
    /// `-insightQuery`: typed into the view's search field.
    static var insightQuery: String? { value("insightQuery") }
    static var openObject: String? { value("openObject") }
    /// `-home <scenario>`, `-insight <scenario>`: the sample kernel's case (`HomeScenario`,
    /// `InsightScenario`), as in the Mac's screenshots.
    static var home: String? { value("home") }
    /// `-conclusions <dir>`: the shared conclusions sample (`apps/fixtures/conclusions`, a
    /// path on the Mac the Simulator runs on) that `-home levels` shows.
    static var conclusions: String? { value("conclusions") }
    static var insight: String? { value("insight") }
    /// `-report slow|calm|many|empty`: the sample's day behind the insight tab (`ReportScenario`).
    static var report: String? { value("report") }
    /// `-openLog <n>`: the log line opened in its sheet, counting from the newest.
    static var openLog: Int? { value("openLog").flatMap(Int.init) }
    /// `-openFlow <n>|id:<n>|failed`: the connection whose detail opens: the n-th by
    /// bytes, the one with that kernel ID, or the first that failed.
    static var openFlow: String? { value("openFlow") }
    /// `-connections <scenario>`: the sample kernel's connections (`ConnectionsScenario`),
    /// with their timing.
    static var connections: String? { value("connections") }
    /// `-realFlows <dir>`: the connections of the real data sample (`apps/fixtures/insight-vm`,
    /// a path on the Mac the Simulator runs on).
    static var realFlows: String? { value("realFlows") }
    /// `-siteIcons <dir>`: the sites' own icons, a file for each named after its domain (a path on
    /// the Mac the Simulator runs on).
    static var siteIcons: String? { value("siteIcons") }
    /// `-reroute YES`: on the open connection, "更改走向…".
    static var reroute: Bool { value("reroute") == "YES" }

    /// `-nodesScope all|provider|<group>|source:<tag>`: the nodes page opens this group's, source's
    /// or every node's tiles.
    static var nodesScope: NodeScope? {
        guard let v = value("nodesScope") else { return nil }
        if v == "all" { return .all }
        if v == "provider" { return .provider }
        if v.hasPrefix("source:") { return .source(String(v.dropFirst(7))) }
        return .group(v)
    }
    /// `-openSource <tag>`: the source's page opens; with `-sourceTab cleaning|settings`.
    static var openSource: String? { value("openSource") }
    static var sourceTab: String? { value("sourceTab") }

    /// `-diagnose <target>`: the diagnose page runs on this target.
    static var diagnose: String? { value("diagnose") }
    /// `-sources refused|several`: the state of the sample's subscriptions.
    static var sources: String? { value("sources") }
    /// `-configTab text`: the configuration's text instead of its overview.
    static var configText: Bool { value("configTab") == "text" }

    /// `-openPeer <number>`: the Tailscale device or WireGuard peer whose detail opens,
    /// counting from 1.
    static var openPeer: Int? { value("openPeer").flatMap(Int.init) }

    /// `-endpoint <name>`: 更多 opens this endpoint's page.
    static var endpoint: String? { value("endpoint") }

    /// `-endpointForm YES`: the endpoint's page opens its form.
    static var endpointForm: Bool { value("endpointForm") == "YES" }

    /// `-addEndpoint <type>`: 更多 opens a new endpoint's form.
    static var addEndpoint: String? { value("addEndpoint") }

    /// `-wireguard working`: the sample's WireGuard endpoint has its keys and runs.
    static var wireGuardWorking: Bool { value("wireguard") == "working" }

    /// `-tailscale login`: the sample's Tailscale endpoint waits for its login.
    static var tailscaleLogin: Bool { value("tailscale") == "login" }
    /// `-tailscale passes`: a login the sample is asked for comes through a little later.
    static var tailscalePasses: Bool { value("tailscale") == "passes" }

    /// `-tailscale two`: the sample is in two tailnets.
    static var twoTailscales: Bool { value("tailscale") == "two" }

    /// `-endpoints none`: the sample's configuration has no endpoints.
    static var noEndpoints: Bool { value("endpoints") == "none" }

    /// `-localProxy YES`: 更多 opens the local proxy's sheet.
    static var localProxy: Bool { value("localProxy") == "YES" }

    /// `-kernel <socket path>`: a kernel run outside the Simulator (`rivulet run`), whose
    /// control socket the app talks to as if the VPN ran; the Simulator has no network
    /// extension. With `-vpn` the app is as opened by the user: the guide without a configuration,
    /// and the VPN off until it is started.
    static var kernelSocket: String? { value("kernel") }

    /// `-links none|paired|asleep|lost|removed|open|viewing|viewed|refusing` and `-follow <case>`
    /// (`SampleKernel.FollowCase`): the sample's paired Mac, away, let in, looking at the
    /// phone beside two more or done with that, or not letting it follow; and a configuration that follows it.
    static var links: String? { value("links") }
    static var follow: String? { value("follow") }
    /// `-device YES`: the paired Mac's page opens over the list (`-tab devices`).
    static var device: Bool { value("device") == "YES" }
    /// `-pair <code>`: the pairing page opens with this code; `YES` for none.
    static var pair: String? { value("pair") }
    /// `-firstRun YES`: the sample without a configuration.
    static var firstRun: Bool { value("firstRun") == "YES" }
    /// `-guide failed|read|connect|later`: the sample's first use with an address that cannot be
    /// downloaded, one that is read, then connected (`-vpn`), or left for the home page.
    static var guide: String? { value("guide") }
    /// `-vpn refused|fails|connects`: what starting the VPN of the sample, or of `-kernel`, comes to.
    static var vpn: String? { value("vpn") }
    /// `-offerNotifications YES`: the home page's offer to tell of trouble, with the sample.
    static var offersNotifications: Bool { value("offerNotifications") == "YES" }
    /// `-profile <name>`: that configuration's page opens over the list.
    static var profile: String? { value("profile") }
    /// `-profilePart rules|sets|nodes`: that part of the configuration of `-profile` opens over it.
    static var profilePart: ConfigTarget? {
        switch value("profilePart") {
        case "rules": .rules(.rules)
        case "sets": .rules(.ruleSets)
        case "nodes": .members(.all)
        case let group?: .members(.group(group))
        case nil: nil
        }
    }
    /// `-camera code|url|refused`: a stand-in for the camera, which the Simulator has not: a tap
    /// reads a pairing code or an address, or the permission is refused.
    static var camera: String? { value("camera") }
    /// `-share alone|near|denied|offers|withdraws|breaks|real`: the devices near the sample
    /// (`SampleShare.Scenario`), or the network's. `-share.nearby YES` is as if it was opened before.
    static var share: String? { value("share") }
    /// `-localNetwork denied|allowed`: what the system says; the Simulator never asks.
    static var localNetwork: String? { value("localNetwork") }

    /// `-<page>Scroll bottom`: the page opens scrolled to its end.
    static func atBottom(_ page: String) -> Bool { value("\(page)Scroll") == "bottom" }

    /// `-<page>Scroll <anchor>`: where the page opens scrolled to, by its own anchor names.
    static func scroll(_ page: String) -> String? { value("\(page)Scroll") }

    /// `-homeOpen reading|network|day|activity|notices`: that figure's sheet, or the notices spread.
    static func opens(_ sheet: String) -> Bool { value("homeOpen") == sheet }
    /// `-notices none|arrive`: nothing holds, and then notices come one after another.
    static var notices: String? { value("notices") }
    /// `-files <n>`: that many files arrive after a moment.
    static var files: Int? { value("files").flatMap(Int.init) }

    /// `-busy <n>`: n lines come to the sample's log each second, and connections open and end.
    static var busy: Int? { value("busy").flatMap(Int.init) }

    /// `-slow <ms>`: how long each answer of the sample kernel takes.
    static var slow: Int? { value("slow").flatMap(Int.init) }

    /// `-refuse <method>`: the sample kernel refuses that call.
    static var refused: String? { value("refuse") }

    static func value(_ key: String) -> String? {
        #if DEBUG
        UserDefaults.standard.string(forKey: key)
        #else
        nil
        #endif
    }
}
