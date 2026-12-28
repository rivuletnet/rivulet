import RivuletKit
import RivuletViews
import SwiftUI

/// Why a destination does or does not work: the Mac's diagnose page (``DiagnosePage``).
struct DiagnoseView: View {
    let app: AppModel

    var body: some View {
        Group {
            DiagnosePage(model: app.window.diagnose)
                .workspacePage()
                .navigationTitle("诊断")
                .navigationBarTitleDisplayMode(.inline)
                .task {
                    guard let target = Screenshot.diagnose else { return }
                    let model = app.window.diagnose
                    model.target = target
                    try? await Task.sleep(for: .seconds(1))
                    if model.canRun { model.run() }
                }
        }
    }
}
