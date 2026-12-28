import RivuletControl
import SwiftUI

/// The subscription a configuration follows as a whole: from where and how current.
struct ProviderCard: View {
    let store: KernelStore
    let status: ManagedStatus

    var body: some View {
        HomeCard {
            ManagedRow(name: "", status: status) {
                Group {
                    UpdateButton(updating: store.managedBusy, failed: status.failure != nil) { store.updateManaged() }
                    Button(TextTable.text(.message, "customize")) { store.requestTakeover() }.disabled(store.managedBusy)
                }
                .disabled(!store.status.isOpen)
            }
        }
    }
}
