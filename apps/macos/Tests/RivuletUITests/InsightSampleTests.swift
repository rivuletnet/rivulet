import Foundation
import RivuletControl
import Testing

@testable import RivuletKit

/// The connections half on the test VM's real data sample (`apps/fixtures/insight-vm`):
/// the kernel's connections as it listed them.
@Suite struct InsightVMSampleTests {
    static let dir = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
        .appending(path: "../../../fixtures/insight-vm").standardized

    static func read<T: Decodable>(_ name: String, as: T.Type) throws -> T {
        try JSONDecoder().decode(T.self, from: Data(contentsOf: dir.appending(path: "\(name).json")))
    }

    static func rows() throws -> [FlowRow] {
        let active = try read("flows.list.active", as: FlowList.self).flows.map(FlowRow.init(flow:))
        let closed = try read("flows.list.closed", as: FlowList.self).flows.map(FlowRow.init(flow:))
        let rejected = try read("flows.list.rejected", as: FlowList.self).flows.map(FlowRow.init(flow:))
        return active + closed + rejected
    }

    static func row(_ id: UInt64) throws -> FlowRow { try #require(rows().first { $0.id == id }) }

    static func sheet(_ id: UInt64) throws -> FlowFacts.Sheet {
        let r = try row(id)
        let outbounds = try read("insight.outbounds", as: InsightOutbounds.self)
        let role: Catalog.Role = r.outbound == "direct" ? .direct : .node
        return FlowFacts.sheet(r, .init(role: role, outbound: outbounds.outbounds.first { $0.outbound == r.outbound }))
    }

    @Test func aFailureAtTheNodeSaysWhereAndTheKernelsWords() throws {
        let telegram = try Self.sheet(2460)
        #expect(telegram.header.state == .failed)
        #expect(telegram.header.failure?.words == "节点连网站时断开")
        #expect(telegram.header.failure?.raw == "远端 · 下载 · 没有权限")
        #expect(telegram.sections.first { $0.title == "出口" }?.summary == .name("vm-naive-b"))
        let dead = try Self.sheet(2081)
        #expect(dead.header.failure?.words == "连节点时失败")
        // The leg to the node broke, not the handover.
        let first = try #require(dead.sections.first { $0.title == "首字节" })
        #expect(first.rows.map(\.key) == ["到节点"] && first.rows[0].tone == .bad)
    }

    @Test func aVideoConnectionShowsItsLegsAgainstTheUsualAndItsPath() throws {
        let s = try Self.sheet(1959)
        let first = try #require(s.sections.first { $0.title == "首字节" })
        #expect(first.rows.map(\.key) == ["匹配规则", "到节点", "到网站"])
        #expect(first.rows[2].mark == "估算")
        #expect(s.sections.first { $0.title == "出口" }?.rows.first { $0.key == "往返" }?.usual?.hasPrefix("平时 ") == true)
        #expect(s.sections.first { $0.title == "链路" }?.rows.map(\.key) == ["排队", "重传", "乱序"])
        let target = try #require(s.sections.first { $0.title == "目标" })
        #expect(target.summary == .name("www.youtube.com"))
        #expect(target.rows.first { $0.key == "域名来自" }.map { if case .text(let t) = $0.value { t.hasPrefix("FakeIP 反查") } else { false } } == true)
    }

    @Test func aRefusalHasNoFirstByte() throws {
        let refused = try #require(try Self.rows().first { $0.kind == .rejected })
        let s = FlowFacts.sheet(refused, .init(role: nil))
        #expect(s.header.state == .rejected && !s.sections.contains { $0.title == "首字节" })
    }
}
