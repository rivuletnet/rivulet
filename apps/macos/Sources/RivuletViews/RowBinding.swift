import SwiftUI

extension Binding where Value: MutableCollection, Value.Element: Identifiable {
    /// `row` where it now is in the collection, for the fields of one row. `ForEach($rows)`
    /// binds a position instead: a text field that settles its text as it goes away (an
    /// input method's unfinished word) then reads past the end once the row was removed.
    @MainActor package func row(_ row: Value.Element) -> Binding<Value.Element> {
        Binding<Value.Element>(
            get: { wrappedValue.first { $0.id == row.id } ?? row },
            set: { new in
                guard let i = wrappedValue.firstIndex(where: { $0.id == row.id }) else { return }
                wrappedValue[i] = new
            })
    }
}
