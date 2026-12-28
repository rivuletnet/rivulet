import Foundation
import Observation
import RivuletControl

/// The diagnose page's data: a destination, the transport, and the kernel's answer
/// (`diagnose.run`). Kept while the window is open, so the last result survives a visit
/// to another page.
@MainActor @Observable
public final class DiagnoseModel {
    public var target = ""
    public var network: DiagnoseNetwork = .tcp
    public private(set) var running = false
    public private(set) var result: Diagnosis?
    public private(set) var rows: [DiagnoseRow] = []
    package private(set) var verdict: DiagnoseVerdict?
    public private(set) var error: String?
    /// When the result came, for the timeline's relative times.
    public private(set) var ranAt: Date?
    /// The timeline's groups shown; all when empty.
    public var eventFilter: Set<DiagnoseEventGroup> = []

    /// What the result was asked for, as it was asked.
    @ObservationIgnored private var asked = ""
    @ObservationIgnored public let store: KernelStore

    public init(store: KernelStore) {
        self.store = store
    }

    public var canRun: Bool { !running && !target.trimmingCharacters(in: .whitespaces).isEmpty && store.status.isOpen }

    public func run() { run { true } }

    func run(whileCurrent: @escaping @MainActor () -> Bool) {
        let target = target.trimmingCharacters(in: .whitespaces)
        guard !target.isEmpty, !running else { return }
        running = true
        error = nil
        let request = DiagnoseRequest(network: network, target: target)
        Task {
            defer { running = false }
            guard whileCurrent() else { return }
            do {
                // The probe waits up to the latency test's timeout; leave it room.
                let d = try await store.connection.call(Methods.diagnoseRun, request, timeout: .seconds(45))
                guard whileCurrent() else { return }
                asked = target
                result = d
                rows = DiagnoseRow.rows(d)
                verdict = DiagnoseVerdict(d)
                ranAt = Date()
            } catch {
                if whileCurrent() { self.error = KernelStore.message(error) }
            }
        }
    }

    /// What a test in the last minutes measured of the way to a destination.
    package func way(to target: String, now: Date = Date()) -> InsightSiteOutbound? {
        guard let result, let ranAt, asked == target, result.network == .tcp,
              now.timeIntervalSince(ranAt) < 15 * 60 else { return nil }
        return result.probe.result?.way
    }

    /// The related events, newest first, through the filter.
    public var events: [DiagnoseEvent] {
        let all = (result?.events.result ?? []).reversed()
        guard !eventFilter.isEmpty else { return Array(all) }
        return all.filter { eventFilter.contains(DiagnoseEventGroup.of($0.kind)) }
    }

    /// The groups the events fall into, for the filter.
    public var eventGroups: [DiagnoseEventGroup] {
        let present = Set((result?.events.result ?? []).map { DiagnoseEventGroup.of($0.kind) })
        return DiagnoseEventGroup.allCases.filter(present.contains)
    }
}
