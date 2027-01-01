import RivuletControl
import RivuletKit
import SwiftUI

/// The rule a connection took then, and what the configuration would do with it now.
package struct LinkRuleCheck: View {
    let window: WindowModel
    let model: FlowGroupsModel
    let trace: LinkTrace
    @State private var explanation: Explanation?
    @State private var error: String?

    package init(window: WindowModel, model: FlowGroupsModel, trace: LinkTrace) {
        self.window = window
        self.model = model
        self.trace = trace
    }

    package var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text(L("当时命中  ") + model.rule(trace).title + " → " + trace.exit.title)
                .foregroundStyle(Theme.t2).padding(16)
            Divider()
            if let explanation {
                RuleQueryCard.trace(explanation, title: L("当前配置试算 · ") + trace.host.title)
            } else if let error {
                Text(error).foregroundStyle(Theme.danger).padding()
            } else {
                ProgressView().controlSize(.small).padding()
            }
        }
        #if os(macOS)
        .frame(width: 360)
        #endif
        .task {
            let row = trace.row
            let params = Explain(variant: .destination(row.targetAddress ?? row.destination),
                                 inbound: row.inbound, network: row.network, resolve: false)
            do {
                let record = try await window.store.connection.call(Methods.routeExplain, params)
                explanation = Explanation(record: record, rules: model.flows.rules)
            } catch {
                self.error = KernelStore.message(error)
            }
        }
    }
}
