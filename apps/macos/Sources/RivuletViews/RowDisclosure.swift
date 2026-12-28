import SwiftUI

/// A disclosure group whose whole row opens it, on the Mac as on a phone: the Mac's own takes a
/// click on its small arrow only. It looks as the system's does where it stands, in a form or
/// in a card. A view and not a style: a sheet does not inherit those of its window.
public struct RowDisclosure<Label: View, Content: View>: View {
    private let given: Binding<Bool>?
    private let content: () -> Content
    private let label: () -> Label
    @State private var own = false

    public init(isExpanded: Binding<Bool>? = nil, @ViewBuilder content: @escaping () -> Content, @ViewBuilder label: @escaping () -> Label) {
        given = isExpanded
        self.content = content
        self.label = label
    }

    public init(_ title: String, isExpanded: Binding<Bool>? = nil, @ViewBuilder content: @escaping () -> Content) where Label == Text {
        self.init(isExpanded: isExpanded, content: content) { Text(title) }
    }

    public var body: some View {
        let open = given ?? $own
        DisclosureGroup(isExpanded: open, content: content) {
            #if os(macOS)
            label()
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
                .onTapGesture { withAnimation { open.wrappedValue.toggle() } }
            #else
            label()
            #endif
        }
    }
}
