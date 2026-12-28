/// What stands for something: a symbol of the system's font, or an outline of the app's own.
public enum Glyph: Hashable, Sendable, ExpressibleByStringLiteral {
    case symbol(String)
    case home, nodes, insight, rules, dns

    public init(stringLiteral name: String) { self = .symbol(name) }

    /// The symbol's name, when it is one.
    public var symbol: String? { if case .symbol(let name) = self { name } else { nil } }
}

/// The things the apps show in more than one place, each with one glyph everywhere: pages,
/// settings, notifications, logs, a configuration's contents.
public enum AppObject: String, CaseIterable, Sendable {
    case home, node, group, rule, ruleSet, subscription, config, followedConfig
    case insight, log, tailscale, wireguard, endpoint, device, dns
    /// A site, and the exit node its traffic leaves by.
    case site
    /// One device that looks at another, or may.
    case looking
    /// A newer version of the app.
    case update
    case capture, settings, notifications, network

    public var glyph: Glyph {
        switch self {
        case .home: .home
        case .node: .nodes
        case .group: "arrow.left.arrow.right"
        case .rule: .rules
        case .ruleSet: "square.stack"
        case .subscription: "cloud"
        case .config: "doc.text"
        // What another device has, so that device's.
        case .followedConfig, .device: "macbook.and.iphone"
        case .insight: .insight
        case .log: "list.bullet.rectangle"
        // Endpoints of any kind stand as the first of them.
        case .tailscale, .endpoint: "network"
        case .wireguard: "lock.shield"
        case .dns: .dns
        case .site: "globe"
        case .looking: "eye"
        case .update: "arrow.down.circle"
        case .capture: "arrow.triangle.swap"
        case .settings: "gearshape"
        case .notifications: "bell.badge"
        case .network: "wifi"
        }
    }
}
