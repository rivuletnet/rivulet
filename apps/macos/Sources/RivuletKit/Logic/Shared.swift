/// A value that every copy of its owner shares until one of them changes it: a list of
/// thousands is copied and sorted each second without moving what did not change.
struct Shared<Value> {
    private final class Box {
        var value: Value
        var derived: AnyObject?
        init(_ value: Value) { self.value = value }
    }

    private var box: Box

    init(_ value: Value) { box = Box(value) }

    var value: Value {
        _read { yield box.value }
        _modify {
            if !isKnownUniquelyReferenced(&box) { box = Box(box.value) }
            box.derived = nil
            yield &box.value
        }
    }

    /// Something worked out from the value, kept for every copy until the value changes.
    @MainActor var derived: AnyObject? {
        get { box.derived }
        nonmutating set { box.derived = newValue }
    }
}

extension Shared: Equatable where Value: Equatable {
    static func == (a: Self, b: Self) -> Bool { a.box === b.box || a.box.value == b.box.value }
}

// The value is written to only while a single copy has it, `derived` only on the main actor.
extension Shared: @unchecked Sendable where Value: Sendable {}
