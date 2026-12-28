import RivuletKit
import SwiftUI

extension View {
    /// A page's search field, as iOS lists have one: no autocorrection or capitals (it
    /// matches names, addresses and log text), and dragging the results puts the keyboard
    /// away. A tab's own page shows it under the title until the list scrolls; a page
    /// pushed onto a tab (`pushed`) would hide it until pulled down, so there it stays.
    func pageSearch(_ text: Binding<String>, prompt: String, pushed: Bool = false) -> some View {
        searchable(text: text, placement: .navigationBarDrawer(displayMode: pushed ? .always : .automatic), prompt: prompt)
            // What the page does with the found rows sits in the bar: 测 N 个 while a search is on.
            .searchPresentationToolbarBehavior(.avoidHidingContent)
            .autocorrectionDisabled()
            .textInputAutocapitalization(.never)
            .scrollDismissesKeyboard(.immediately)
    }

    /// ``pageSearch(_:prompt:pushed:)`` only while there is something to search.
    @ViewBuilder
    func pageSearch(_ text: Binding<String>, prompt: String, pushed: Bool = false, when shown: Bool) -> some View {
        if shown { pageSearch(text, prompt: prompt, pushed: pushed) } else { self }
    }

    /// Keeps what is typed into `text`, a search of a page model that lives only while the
    /// page is shown, in `kept`, and puts it back when the page shows again: as with the
    /// other tabs of an iOS app, a search stays when you look elsewhere and come back.
    func keepsSearch(_ text: Binding<String>, in kept: Binding<String>, restore: Bool = true) -> some View {
        onAppear {
            if restore && text.wrappedValue.isEmpty && !kept.wrappedValue.isEmpty { text.wrappedValue = kept.wrappedValue }
        }
        .onChange(of: text.wrappedValue) { _, new in kept.wrappedValue = new }
    }
}

extension AppModel {
    /// The search kept for `page` (``View/keepsSearch(_:in:)``).
    func keptSearch(_ page: Page) -> Binding<String> {
        Binding(get: { self.searches[page] ?? "" }, set: { self.searches[page] = $0 })
    }
}
