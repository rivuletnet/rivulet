import Testing

@testable import RivuletControl

@Suite struct RuntimeStateTests {
    @Test func aWholeSubscriptionAmongTheMembersIsItsNodes() {
        func nodes(_ names: [String]) -> [SubscriptionNode] { names.map { SubscriptionNode(name: $0, protocol: "http") } }
        func group(_ members: [String], _ whole: [WholeSubscription]?) -> GroupStatus {
            GroupStatus(inUse: false, kind: .selector, manual: true, members: members, subscriptions: whole)
        }
        let state = RuntimeState(
            components: [],
            groups: [
                "mixed": group(["x", "y", "z"], [WholeSubscription(at: 1, name: "a"), WholeSubscription(at: 2, name: "b")]),
                "all": group([], [WholeSubscription(at: 0, name: "b"), WholeSubscription(at: 0, name: "a")]), "plain": group(["x"], nil),
            ],
            mode: "rule", selectors: [:], subscriptions: ["a": nodes(["a/1", "a/2"]), "b": nodes(["b/1"])])
        let groups = state.expanded().groups
        #expect(groups["mixed"]?.members == ["x", "a/1", "a/2", "y", "b/1", "z"])
        #expect(groups["all"]?.members == ["b/1", "a/1", "a/2"])
        #expect(groups["plain"]?.members == ["x"])
        #expect(groups.values.allSatisfy { $0.subscriptions == nil })
    }
}
