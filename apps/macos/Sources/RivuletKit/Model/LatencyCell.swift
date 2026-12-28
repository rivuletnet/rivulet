import Observation
import RivuletControl

/// One outbound's latency as views show it. Each is observed on its own, so a result
/// redraws what shows that outbound, not every view that shows a latency.
@MainActor @Observable
final class LatencyCell {
    var result: LatencyResult?
    var testing: Bool

    init(result: LatencyResult?, testing: Bool) {
        self.result = result
        self.testing = testing
    }
}
