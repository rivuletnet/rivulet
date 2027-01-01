import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI

/// The catalog read from the kernel's real configuration schema (`crates/config/schema/config.json`).
@Suite struct CatalogTests {
    let catalog = Catalog(schema: SampleKernel.schema)

    var outboundBranches: [JSONValue] {
        ["node", "group"].flatMap { SampleKernel.schema["$defs"]?[$0]?["oneOf"]?.arrayValue ?? [] }
    }

    @Test func streamsLabelsLeaveBooleanChoicesAndUserDataIntact() throws {
        for (language, transport, description, yes, no) in [
            (RivuletLanguage.zh, "传输层", "省略时", "强制使用可靠流", "只用 IP 包"),
            (.en, "Transport", "By default,", "Require reliable streams", "IP packets only"),
            (.ru, "Транспорт", "По умолчанию", "Требовать надёжные потоки", "Только IP-пакеты"),
        ] {
            let local = Catalog(schema: SampleKernel.schema, language: language)
            let spec = try #require(local.spec("tsubasa"))
            let streams = try #require((spec.primary + spec.more).first { $0.name == "streams" })
            #expect((spec.primary + spec.more).first { $0.name == "transport" }?.title == transport)
            #expect(streams.title == "Streams")
            #expect(streams.description.hasPrefix(description))
            #expect(streams.description.contains("TCP"))
            #expect(local.choiceTitle(streams, .bool(true)) == yes)
            #expect(local.choiceTitle(streams, .bool(false)) == no)
            guard case .select(let values) = local.input(streams) else {
                Issue.record("Expected boolean choices")
                continue
            }
            #expect(values == [.bool(true), .bool(false)])
            var node = local.newComponent(spec, name: "只用 IP 包")
            #expect(node["streams"] == nil)
            for value in values {
                node["streams"] = value
                let saved = try JSONDecoder().decode(JSONValue.self, from: JSONEncoder().encode(JSONValue.object(node)))
                #expect(saved["streams"] == value)
                #expect(saved["name"] == .string("只用 IP 包"))
            }
        }
    }

    @Test func everyNodeAndGroupTypeHasItsNameAndRole() throws {
        #expect(!outboundBranches.isEmpty, "the schema is found")
        for b in outboundBranches {
            let type = try #require(b["properties"]?["type"]?["const"]?.stringValue)
            let spec = try #require(catalog.spec(type), "\(type) is in the catalog")
            #expect(spec.title == b["title"]?.stringValue, "\(type)'s display name")
            #expect(spec.role.rawValue == b["x-rivulet-role"]?.stringValue)
            if spec.role == .node {
                #expect(spec.server != nil, "\(type) says where its server is")
                #expect(!spec.primary.isEmpty, "\(type) has primary fields")
            }
        }
        #expect(catalog.label("shadowsocks") == "Shadowsocks" && catalog.label("socks") == "SOCKS5")
        #expect(catalog.role("selector") == .group && catalog.role("direct") == .direct && catalog.role("block") == .block)
        #expect(catalog.role("tailscale") == .endpoint)
        // A type the schema does not know is a node with its own name.
        #expect(catalog.role("future") == .node && catalog.label("future") == "future")
        #expect(catalog.ofRole(.node).map(\.type).first == "naive", "nodes in the schema's order")
    }

    /// Fields of sing-box's that only take their default: false, or left out.
    @Test func aFieldThatCanOnlyBeLeftAloneIsNotShown() throws {
        let tailscale = try #require(catalog.spec("tailscale"))
        #expect(!(tailscale.primary + tailscale.more).contains { ["ssh_server", "on_demand"].contains($0.name) })
    }

    @Test func aFieldWithOneValidValueIsNotShown() throws {
        func tls(_ type: String) throws -> [String] {
            let spec = try #require(catalog.spec(type))
            let field = try #require((spec.primary + spec.more).first { $0.name == "tls" })
            return catalog.subfields(field).map(\.name)
        }
        // Naive, AnyTLS and Hysteria2 always use TLS: nothing to switch on.
        for type in ["naive", "anytls", "hysteria2"] {
            let names = try tls(type)
            #expect(!names.contains("enabled") && names.contains("server_name"), "\(type)")
        }
        #expect(try tls("http").first == "enabled", "HTTP can be HTTPS or not")
    }

    @Test func choicesAndTlsNodesHaveDisplayNamesFromTheSchema() throws {
        let snell = try #require(catalog.spec("snell"))
        let mode = try #require((snell.primary + snell.more).first { $0.name == "mode" })
        let version = try #require((snell.primary + snell.more).first { $0.name == "version" })
        #expect(catalog.choiceTitle(mode, .string("unshaped")) == "不整形")
        #expect(catalog.choiceTitle(version, .number(6)) == "v6")
        let ss = try #require(catalog.spec("shadowsocks"))
        let method = try #require((ss.primary + ss.more).first { $0.name == "method" })
        #expect(catalog.choiceTitle(method, .string("aes-256-gcm")) == nil, "names stay as they are")
        let http: [String: JSONValue] = ["type": .string("http"), "name": .string("h"), "server": .string("a.example.com")]
        #expect(catalog.label(of: .object(http)) == "HTTP")
        var https = http
        https["tls"] = .object(["enabled": .bool(true)])
        #expect(catalog.label(of: .object(https)) == "HTTPS")
    }

    @Test func addresses() {
        let node: JSONValue = .object(["type": .string("anytls"), "server": .string("[2001:db8::1]:443")])
        #expect(catalog.address(node) == "[2001:db8::1]:443" && catalog.host(node) == "2001:db8::1")
        #expect(catalog.address(.object(["type": .string("socks"), "server": .string("h")])) == "h")
        #expect(catalog.host(.object(["type": .string("socks"), "server": .string("h:1080")])) == "h")
        #expect(catalog.address(.object(["type": .string("direct")])) == nil)
    }

    /// Every node type in the sample configuration shows with its schema name, its server,
    /// and its secrets marked as such.
    @Test func everySampleNodeShowsAndHidesItsSecrets() throws {
        let automaticGroups: [JSONValue] = ["urltest", "fallback"].map { type in
            .object(["name": .string(type), "type": .string(type), "members": .array([.string("direct")])])
        }
        // Types the sample kernel has no node of.
        let sampled = Set(SampleKernel.sampleNodes.compactMap { $0["type"]?.stringValue })
        let otherNodes: [JSONValue] = catalog.ofRole(.node).filter { !sampled.contains($0.type) }.map { spec in
            .object([
                "name": .string(spec.type), "type": .string(spec.type), "server": .string("other.example.com:443"),
                "username": .string("alice"), "uuid": .string("12345678-1234-4234-8234-123456789abc"),
                "password": .string("sample"),
            ])
        }
        let config: JSONValue = .object([
            "nodes": .array(SampleKernel.sampleNodes + otherNodes), "groups": .array(SampleKernel.sampleGroups + automaticGroups),
        ])
        let summary = ConfigSummary(config: config, catalog: catalog)
        #expect(summary.groups == ["proxy", "udp", "urltest", "fallback"])
        #expect(summary.component("direct")?.builtin == true && summary.roles["block"] == .block, "built-in targets")
        #expect(summary.types["proxy"] == "selector", "a group without a type is a selector")
        let types = Set(summary.components.map(\.type))
        for b in outboundBranches {
            let type = b["properties"]?["type"]?["const"]?.stringValue ?? ""
            #expect(types.contains(type), "the sample has a \(type)")
        }
        for c in summary.components where summary.roles[c.name] == .node {
            let (primary, more) = NodeDetail.fields(c, catalog: catalog)
            #expect(primary.first?.name == catalog.spec(c.type)?.server, "\(c.name): the server comes first")
            let secrets = (primary + more).filter(\.secret)
            let secretNames = Set(catalog.spec(c.type)!.primary.filter(\.secret).map(\.name))
            #expect(Set(secrets.map(\.name)).isSuperset(of: secretNames.filter { c.value[$0] != nil }), "\(c.name): secrets marked")
            for f in primary + more where !f.secret {
                #expect(!["password", "psk"].contains(f.name), "\(c.name): \(f.name) is a secret")
            }
        }
        let naive = try #require(summary.components.first { $0.name == "tokyo-naive" })
        let (_, more) = NodeDetail.fields(naive, catalog: catalog)
        let tls = try #require(more.first { $0.name == "tls" })
        #expect(tls.title == "TLS" && tls.children.contains { $0.name == "server_name" && $0.value == "cdn.example.com" })
    }
}

@MainActor @Suite struct NodesStoreTests {
    @Test func theStoreReadsTheCatalogAndListsEveryNode() async {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { !store.catalog.isEmpty && !store.summary.components.isEmpty })
        #expect(kernel.calls.filter { $0 == "config.schema" }.count == 1, "read once per build")
        let tags = store.nodes.map(\.name)
        #expect(tags.contains("home-socks") && tags.contains("office-http"), "nodes in no group too")
        #expect(!tags.contains("proxy"), "groups have their own section")
        #expect(tags.last == "block", "direct and reject come last")
        #expect(store.typeLabel("hk-ss") == "Shadowsocks" && store.typeLabel("proxy") == "选择组")
        #expect(store.isDirect("direct") && !store.isDirect("tokyo-naive"))
        #expect(store.memberships("tokyo-snell6").map(\.group) == ["proxy", "udp"])
        #expect(store.memberships("tokyo-snell6").map(\.selected) == [false, true])
    }
}
