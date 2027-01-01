import Accessibility
import Observation

/// How something that was asked for went, said at the foot of the page for a moment: for
/// longer with a way to take it back.
@MainActor @Observable
public final class Said {
    public struct Word: Equatable, Sendable {
        public let text: String
        public var failed = false
        /// ``Said/takeBack()`` undoes it.
        public var undoable = false
        /// What the way back is called.
        public var undoing = L("撤销")
    }

    public private(set) var word: Word?
    @ObservationIgnored private var undo: (@MainActor () -> Void)?
    @ObservationIgnored private var saying: Task<Void, Never>?
    /// The configuration that is in use.
    @ObservationIgnored private var using: String?
    /// The one the word says is in use, and whether it was seen to be.
    @ObservationIgnored private var about: (name: String, seen: Bool)?

    /// How long a word with something to do about it stays, and one without.
    @ObservationIgnored var lasts: (undoable: Duration, plain: Duration) = (.seconds(6), .seconds(2.6))

    public init() {}

    /// With the configuration `about` it says is in use, only for as long as that is so.
    public func tell(_ text: String, about name: String? = nil, undo: (@MainActor () -> Void)? = nil, undoing: String = L("撤销")) {
        say(Word(text: text, undoable: undo != nil, undoing: undoing), undo: undo)
        about = name.map { ($0, $0 == using) }
    }

    /// The configuration `name` is in use, as last read or announced.
    func uses(_ name: String?) {
        using = name
        guard let about else { return }
        if about.name == name { self.about?.seen = true } else if about.seen { forget() }
    }

    public func fail(_ text: String) { say(Word(text: text, failed: true), undo: nil) }

    public func takeBack() {
        let undo = undo
        forget()
        undo?()
    }

    private func say(_ word: Word, undo: (@MainActor () -> Void)?) {
        self.word = word
        self.undo = undo
        about = nil
        AccessibilityNotification.Announcement(word.text).post()
        saying?.cancel()
        let lasts = word.failed || word.undoable ? lasts.undoable : lasts.plain
        saying = Task { [weak self] in
            try? await Task.sleep(for: lasts)
            if !Task.isCancelled { self?.forget() }
        }
    }

    private func forget() {
        saying?.cancel()
        (word, undo, about) = (nil, nil, nil)
    }
}
