import RivuletControl
import SwiftUI

/// Above the pages while they show a configuration that is not in use: which one, and the
/// ways out of it, which an editor has of its own. Put to use, it says so for a moment more.
struct OtherProfileBar: View {
    let model: WindowModel
    var editing = false

    var body: some View {
        ZStack {
            if model.other != nil || model.switched != nil && !editing { bar.transition(.opacity) }
        }
        // Another page comes at once; only the end of putting one to use fades.
        .animation(.smooth(duration: 0.24), value: model.switched)
    }

    private var bar: some View {
        let store = model.other, name = store?.profile ?? model.switched ?? ""
        return        VStack(spacing: 0) {
            HStack(spacing: 10) {
                Image(systemName: "square.and.pencil").foregroundStyle(Theme.accentText).accessibilityHidden(true)
                if let ended = store?.ended {
                    Text(ended).foregroundStyle(Theme.danger)
                } else if store == nil {
                    Text(name).foregroundStyle(Theme.t1)
                } else {
                    Text(TextTable.text(.message, "profile_editing", ["name": name]) + " · " + TextTable.text(.message, "profile_unused")).foregroundStyle(Theme.t1)
                }
                if let error = store?.actionError {
                    Text(error).foregroundStyle(Theme.danger).truncationMode(.tail).help(error)
                }
                Spacer(minLength: 12)
                if !editing {
                    let busy = store?.managedBusy == true
                    Group {
                        if store?.ended == nil {
                            if busy { ProgressView().controlSize(.small) }
                            UseButton(using: model.switching, used: model.switched != nil) { model.useOther() }
                                .disabled(busy || store?.status.isOpen == false)
                        }
                        Button(L("完成")) { model.finishOther() }.disabled(model.switching || busy).opacity(store == nil ? 0 : 1)
                    }
                    .fixedSize()
                }
            }
            .font(.system(size: 12.5)).lineLimit(1).truncationMode(.middle)
            .controlSize(.small)
            .padding(.horizontal, 18).frame(minHeight: 34)
            Divider()
        }
        .background(Theme.accent.opacity(0.09))
    }
}
