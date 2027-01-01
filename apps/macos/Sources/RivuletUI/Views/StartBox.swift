import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI

/// The home page's first-use box, while the configuration has no nodes: start from an
/// address, text or a file, or from nothing (空配置 hides it).
struct StartBox: View {
    let model: WindowModel
    let dismiss: () -> Void
    @State private var importer: ImportModel?

    @MainActor
    static func shown(_ store: KernelStore) -> Bool {
        let s = store.summary
        return store.status.isOpen && !store.isManaged && s.subscriptions.isEmpty
            && !s.components.contains { s.roles[$0.name] == .node || s.roles[$0.name] == .group }
    }

    var body: some View {
        GroupBox {
            Group {
                if let importer {
                    ImportView(model: importer)
                }
            }
            .padding(6)
        } label: {
            HStack {
                Text(L("开始"))
                Spacer()
                Button(L("空配置"), action: dismiss)
                    .buttonStyle(.link)
            }
        }
        .onAppear { if importer == nil { importer = ImportModel(store: model.store) } }
    }
}
