import RivuletControl
import RivuletKit
import SwiftUI

// The reroute form both apps show.

/// The choices of "更改走向": just this host, the whole domain or the app, the outbound, and how
/// long. The rows of a form; the sheet around them is each app's own.
public struct RerouteFields: View {
    let model: ConnectionsModel
    @Binding var draft: RerouteDraft

    public init(model: ConnectionsModel, draft: Binding<RerouteDraft>) {
        self.model = model
        _draft = draft
    }

    public var body: some View {
        // The whole domain only when the kernel named it, the app only when it saw one.
        if draft.scopes.count > 1 {
            Picker(L("范围"), selection: $draft.scope) {
                ForEach(draft.scopes, id: \.self) { Text(draft.label($0)).tag($0) }
            }
            #if os(macOS)
            .pickerStyle(.radioGroup)
            #else
            .pickerStyle(.inline)
            #endif
        }
        Picker(L("出口"), selection: $draft.outbound) {
            ForEach(model.store.rerouteTargets, id: \.self) { t in
                Text(model.store.outboundName(t)).tag(t)
            }
        }
        Picker(L("有效期"), selection: $draft.duration) {
            ForEach(RerouteDraft.Duration.temporary + (model.canWrite ? [.always] : []), id: \.self) { d in Text(d.label).tag(d) }
        }
    }
}
