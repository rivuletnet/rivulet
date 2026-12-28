import Foundation
import Observation
import RivuletControl

/// What a list of connections and the parts around it show. It is worked out once for
/// all of them, after whatever changes together has changed, and not while nobody can see it.
/// Each part reads the one property it shows, which changes only when that does.
@MainActor @Observable
package final class LinkBoard {
    package let model: FlowGroupsModel
    package private(set) var listing: LinkListing
    /// Whether that was read once: before that an empty one says nothing.
    package private(set) var loaded = false
    /// It is what it was when its page was left, until the connections are read again.
    package private(set) var rereading = false
    package private(set) var totals: [InsightConnections.Show: Int] = [:]
    /// Whether the count of the failed ones is red.
    package private(set) var troubled = false
    package private(set) var groups: [LinkPool.Group] = []
    package private(set) var counts: [[LinkKey]: Int] = [:]
    /// What the active connections move now.
    package private(set) var moving = LinkInvestigation.Traffic()
    /// The connection at the top.
    package private(set) var first: FlowRecord?
    /// How many there are to list from, and whether some could not be read.
    package private(set) var count = 0
    package private(set) var incomplete = false
    /// Whether the kernel tells which app opened them. A phone's cannot.
    package private(set) var namesApps = false
    /// Whether some are the kernel's own, which only its place among the sources shows.
    package private(set) var hasOwn = false
    /// Told of each listing as it is made: the table takes it without a pass over the views.
    @ObservationIgnored private var follower: ((LinkListing) -> Void)?

    @ObservationIgnored private let state: () -> LinkInvestigation
    @ObservationIgnored private var stale = false
    /// Tells the changes that the listing on hand missed from those it was made after.
    @ObservationIgnored private var turn = 0
    /// Whether someone can see it.
    @ObservationIgnored package var seen = true {
        didSet { if seen, stale { refresh() } }
    }

    package init(_ model: FlowGroupsModel, state: @escaping () -> LinkInvestigation) {
        self.state = state
        self.model = model
        listing = LinkListing(model, state())
        refresh()
    }

    private func refresh() {
        guard seen else { return stale = true }
        stale = false
        let state = state()
        // The chosen connection's details follow it.
        if state.paused == nil, let id = state.inspected?.id, let row = model.flows.row(id) {
            state.refresh(row, model: model, at: InsightInterval.ms(Date()) + 1)
        }
        var next = watched()
        rereading = loaded && model.flows.rereading
        if rereading { return }
        if state.settle(next.pool, model: model, at: next.frame.end) { next = watched() }
        loaded = model.flows.loaded
        listing = next
        totals = next.pool.totals
        troubled = next.pool.troubled
        groups = next.pool.groups
        counts = next.pool.counts
        moving = next.pool.moving
        first = next.pool.visible.first?.id
        count = next.frame.rows.count
        incomplete = next.frame.incomplete
        namesApps = next.frame.rows.contains { $0.poolOrigin.kind == .app }
        hasOwn = next.frame.rows.contains { $0.origin?.kind == .rivulet }
        follower?(next)
    }

    /// Hands over the listing now and after each change, in place of whoever followed before.
    package func follow(_ body: @escaping (LinkListing) -> Void) {
        follower = body
        body(listing)
    }

    /// The listing as it is, made again after anything it was made from changes.
    private func watched() -> LinkListing {
        turn &+= 1
        let mine = turn
        return withObservationTracking {
            _ = (model.flows.loaded, model.flows.rereading)
            return LinkListing(model, state())
        } onChange: { [weak self] in
            Task { @MainActor in
                guard let self, self.turn == mine else { return }
                self.refresh()
            }
        }
    }
}
