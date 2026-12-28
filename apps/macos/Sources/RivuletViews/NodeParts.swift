import RivuletControl
import RivuletKit
import SwiftUI

public struct ErrorLine: View {
    let text: String

    public init(text: String) {
        self.text = text
    }

    public var body: some View {
        Label(text, systemImage: "xmark.octagon.fill")
            .foregroundStyle(Theme.danger)
            .font(.callout)
            .lineLimit(3)
            .textSelection(.enabled)
    }
}
