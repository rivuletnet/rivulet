import AppKit
import RivuletControl
import SwiftUI

/// A menu item that runs a closure.
@MainActor
final class ClosureMenuItem: NSMenuItem {
    private let run: @MainActor () -> Void

    init(_ title: String, _ run: @escaping @MainActor () -> Void) {
        self.run = run
        super.init(title: title, action: #selector(fire), keyEquivalent: "")
        target = self
    }

    required init(coder: NSCoder) { fatalError("not used") }

    @objc private func fire() {
        run()
    }
}

struct RerouteSheet: View {
    let model: ConnectionsModel
    @State var draft: RerouteDraft
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(L("更改走向")).font(.headline)
            Form {
                RerouteFields(model: model, draft: $draft)
            }
            HStack {
                HelpTip(L("走向因此改变的连接会断开重连。选了时长就是临时修改，不写进配置文件，可以在菜单栏撤销。规则排在%@。", model.placement(draft)))
                Spacer()
                Button(L("取消"), role: .cancel) { model.reroute = nil }
                    .keyboardShortcut(.cancelAction)
                Button(L("更改")) { model.commitReroute(draft) }
                    .keyboardShortcut(.defaultAction)
                    .disabled(draft.outbound == draft.current)
            }
        }
        .padding(20)
        .frame(width: 420)
        // The position arrives once the connection is explained.
        .onChange(of: model.reroute?.position) { _, p in if let p { draft.position = p } }
    }
}
