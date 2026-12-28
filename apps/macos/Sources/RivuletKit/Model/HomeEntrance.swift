/// The home page's figures come in once what they show was read, and are then there until the
/// kernel stops: a page left and opened again has them at once.
public enum HomeEntrance: Sendable, Equatable {
    /// No kernel, or one that nothing was heard from yet.
    case waiting
    /// Shown for the first time since it runs.
    case arriving
    case there
}

/// What the home page reads before its figures come in.
struct HomeParts: OptionSet {
    let rawValue: Int
    static let history = HomeParts(rawValue: 1)
    static let stats = HomeParts(rawValue: 2)
    static let reports = HomeParts(rawValue: 4)
    /// The store's own: the network, the groups and what was measured of them, the last minute.
    static let state = HomeParts(rawValue: 8)
    static let all: HomeParts = [.history, .stats, .reports, .state]
}
