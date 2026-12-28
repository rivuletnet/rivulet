import Foundation
import Observation

/// Putting a configuration to use, as its button tells it: under way for long enough to be
/// seen, then done for a moment. A refusal brings the button back.
@MainActor @Observable
final class ProfileUse {
    /// The one being put to use.
    private(set) var pending: String?
    /// The one that just was.
    private(set) var done: String?
    @ObservationIgnored private var began = ContinuousClock.now
    @ObservationIgnored private var showing: Task<Void, Never>?

    @ObservationIgnored var waitUntil: (ContinuousClock.Instant) async -> Void = { deadline in
        try? await Task.sleep(until: deadline, clock: .continuous)
    }

    func begin(_ name: String) {
        showing?.cancel()
        (pending, done, began) = (name, nil, .now)
    }

    /// Returns once it was under way for long enough.
    func seen() async { await waitUntil(began + .milliseconds(500)) }

    func end(_ succeeded: Bool) {
        (pending, done) = (nil, succeeded ? pending : nil)
        guard succeeded else { return }
        showing = Task { [weak self, waitUntil] in
            await waitUntil(.now + .milliseconds(1200))
            if !Task.isCancelled { self?.done = nil }
        }
    }
}
