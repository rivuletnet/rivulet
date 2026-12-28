import Foundation
import Observation
import RivuletControl
import Testing

@testable import RivuletKit

/// Set once what `track` read changes.
final class Seen: @unchecked Sendable {
    var value = false
}

@MainActor
func track(_ read: () -> Void) -> Seen {
    let changed = Seen()
    withObservationTracking(read) { changed.value = true }
    return changed
}

/// Whether reading `read` is invalidated by what `change` does.
@MainActor
func invalidates(_ read: () -> Void, by change: () -> Void) -> Bool {
    let changed = track(read)
    change()
    return changed.value
}

@MainActor @Suite struct LatencyStoreTests {
    /// A result tested now, after the sample's.
    func result(_ tag: String, _ ms: UInt64) -> LatencyResult {
        LatencyResult(outbound: tag, testedAtMs: UInt64(Date().timeIntervalSince1970 * 1000), unifiedMs: ms, url: "u")
    }

    func event(_ r: LatencyResult) -> Notice { Notice(payload: .latencyTested(r), generation: 52) }

    /// A store on the sample kernel, its batches written only when the test says so.
    func store(_ kernel: SampleKernel = SampleKernel()) async -> KernelStore {
        let store = KernelStore(connection: kernel)
        store.latencyBatch = .seconds(60)
        store.start()
        _ = await until { store.runtime != nil }
        return store
    }

    @Test func resultsAreWrittenTogetherAndRedrawOnlyTheirOutbounds() async {
        let store = await store()
        let round = store.latencyRound
        store.apply(event(result("hk-naive", 50)))
        store.apply(event(result("sg-naive", 60)))
        // Waiting for the batch.
        #expect(store.measured("hk-naive")?.unifiedMs == 284)
        let hk = track { _ = store.measured("hk-naive") }
        let tokyo = track { _ = store.measured("tokyo-naive") }
        let structure = track { _ = store.runtime; _ = store.summary }
        store.flushLatency()
        #expect(hk.value)
        #expect(!tokyo.value)
        #expect(!structure.value)
        #expect(store.measured("hk-naive")?.unifiedMs == 50)
        #expect(store.measured("sg-naive")?.unifiedMs == 60)
        // Nothing was being tested: the results end a round at once.
        #expect(store.latencyRound == round + 1)
    }

    @Test func batchesAreWrittenAfterAWhile() async {
        let store = await store()
        store.latencyBatch = .milliseconds(20)
        store.apply(event(result("hk-naive", 50)))
        store.apply(event(result("sg-naive", 60)))
        #expect(store.measured("hk-naive")?.unifiedMs == 284)
        #expect(await until { store.measured("hk-naive")?.unifiedMs == 50 && store.measured("sg-naive")?.unifiedMs == 60 })
    }

    @Test func aStateReadBeforeAResultDoesNotReplaceIt() async {
        let store = await store()
        store.apply(event(result("hk-naive", 50)))
        store.flushLatency()
        // The sample state's result is two minutes old.
        await store.loadState()
        #expect(store.measured("hk-naive")?.unifiedMs == 50)
    }

    @Test func theOrderByLatencyChangesWhenARoundEnds() async {
        let store = await store()
        let round = store.latencyRound
        store.test(["proxy"])
        #expect(store.isTesting("tokyo-naive") && store.isTesting("hk-naive"))
        store.apply(event(result("hk-naive", 5)))
        let sorted = invalidates({ _ = store.arrange(store.members("proxy"), search: "", order: .latency) }) {
            store.flushLatency()
        }
        #expect(!sorted)
        #expect(!store.isTesting("hk-naive"))
        #expect(store.isTesting("tokyo-naive"))
        #expect(store.latencyRound == round)
        // The sample kernel answers the test at once.
        #expect(await until { !store.isTesting("tokyo-naive") })
        #expect(store.latencyRound == round + 1)
        #expect(store.arrange(store.members("proxy"), search: "", order: .latency).first == "hk-naive")
        // Other orders do not follow rounds.
        store.apply(event(result("sg-naive", 1)))
        #expect(!invalidates({ _ = store.arrange(store.members("proxy"), search: "", order: .config) }) { store.flushLatency() })
    }

    @Test func anUnpublishedProbeCannotOverwriteTheCurrentNode() async throws {
        let kernel = SampleKernel()
        let store = await store(kernel)
        let tag = "hk-naive"
        let current = try #require(store.measured(tag))
        let discarded = result(tag, 1)
        kernel.respond(Methods.outboundsTest.name, with: [discarded])
        let cell = track { _ = store.measured(tag) }
        store.test([tag])
        #expect(await until { !store.isTesting(tag) })
        #expect(store.measured(tag) == current)
        #expect(!cell.value)
        store.apply(Notice(payload: .latencyTested(discarded), generation: 51))
        store.flushLatency()
        #expect(store.measured(tag) == current)
    }

    @Test func overlappingTestsKeepTestingUntilBothAreDone() async {
        let store = await store()
        store.test(["proxy"])
        store.test(["tokyo-naive"])
        // The first result answers the older test; the newer one still waits.
        store.apply(event(result("tokyo-naive", 30)))
        store.flushLatency()
        #expect(store.measured("tokyo-naive")?.unifiedMs == 30)
        #expect(store.isTesting("tokyo-naive"))
        #expect(await until { !store.isTesting("tokyo-naive") && !store.isTesting("hk-naive") })
    }

    @Test func cellsOfOutboundsThatAreGoneAreDropped() async {
        let kernel = SampleKernel()
        let store = await store(kernel)
        guard var state = try? await kernel.call(Methods.stateGet) else { return }
        state.groups["airport"]?.members.append("airport/gone")
        kernel.respond(Methods.stateGet.name, with: state)
        await store.loadState()
        _ = store.measured("airport/gone")
        _ = store.measured("tokyo-naive")
        #expect(store.cells["airport/gone"] != nil)
        state.groups["airport"]?.members.removeLast()
        kernel.respond(Methods.stateGet.name, with: state)
        await store.loadState()
        #expect(store.cells["airport/gone"] == nil)
        #expect(store.cells["tokyo-naive"] != nil)
    }

    @Test func nestedGroupsLeadToTheirSelectionsLatency() async {
        let kernel = SampleKernel()
        func manual(_ members: [String]) -> GroupStatus {
            GroupStatus(inUse: true, kind: .selector, manual: true, members: members, tcp: members[0])
        }
        kernel.respond(
            Methods.stateGet.name,
            with: RuntimeState(
                components: [], groups: ["outer": manual(["inner", "a"]), "inner": manual(["b", "c"])],
                latency: ["b": result("b", 80)], mode: "rule", selectors: ["outer": "inner", "inner": "b"]))
        let store = await store(kernel)
        #expect(await until { store.latency("outer")?.unifiedMs == 80 })
        #expect(store.measured("outer") == nil)
        #expect(store.testTargets(["outer"]) == ["b", "c", "a"])
        #expect(Set(store.testTargets([])) == ["a", "b", "c"])
        store.apply(event(result("b", 40)))
        #expect(invalidates({ _ = store.latency("outer") }) { store.flushLatency() })
        #expect(store.latency("outer")?.unifiedMs == 40)
        store.select("inner", "c")
        #expect(store.latency("outer") == nil)
    }

    @Test func theSameStateAgainRedrawsNothing() async {
        let kernel = SampleKernel()
        let store = await store(kernel)
        let round = store.latencyRound
        let changed = track {
            _ = store.runtime
            _ = store.measured("tokyo-naive")
        }
        await store.loadState()
        #expect(!changed.value)
        #expect(store.latencyRound == round)
        // An outbound the kernel no longer has loses its result.
        guard var state = try? await kernel.call(Methods.stateGet) else { return }
        state.latency["hk-naive"] = nil
        kernel.respond(Methods.stateGet.name, with: state)
        await store.loadState()
        #expect(store.measured("hk-naive") == nil)
        #expect(store.runtime?.latency.isEmpty == true)
    }
}
