import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI

/// The newer version that is here: what changed in it, and putting it in place.
struct UpdateSheet: View {
    let model: WindowModel
    /// As it was when opened, for when it leaves the list while the sheet goes away.
    @State private var release: AppRelease?
    @State private var height: CGFloat = 0
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        let update = model.softwareUpdate
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 14) {
                RivuletAppIcon(size: 44)
                Text("Rivulet \(release?.version ?? "")").font(.title2.weight(.semibold)).monospacedDigit()
            }
            .padding(.horizontal, 24).padding(.top, 22).padding(.bottom, 16)
            ScrollView {
                VStack(alignment: .leading, spacing: 9) {
                    ForEach(Array(UpdateNotes(release?.summary ?? "").lines.enumerated()), id: \.offset) { i, line in
                        row(line).padding(.top, line.kind == .heading && i > 0 ? 7 : 0)
                    }
                }
                .textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 24).padding(.bottom, 20)
                .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height = $0 }
            }
            .frame(height: min(height, 300)).scrollBounceBehavior(.basedOnSize)
            Divider()
            HStack(spacing: 10) {
                if update.busy { ProgressView().controlSize(.small) }
                if let error = update.error {
                    Text(L("更新失败：%@", error)).font(.callout).foregroundStyle(Theme.danger).lineLimit(2)
                }
                Spacer(minLength: 0)
                Button(L("以后")) { dismiss() }.keyboardShortcut(.cancelAction).disabled(update.busy)
                Button(L("更新")) { model.installUpdate() }.keyboardShortcut(.defaultAction)
                    .disabled(update.busy || !ready)
            }
            .padding(18)
        }
        .frame(width: 440)
        .interactiveDismissDisabled(update.busy)
        .onChange(of: model.store.updateReady, initial: true) { _, now in if let now { release = now } }
        .onDisappear { if !update.busy { update.forgetError() } }
    }

    /// The kernel gives the package away only while nothing else goes on with it.
    private var ready: Bool {
        if case .ready? = model.store.update { model.store.status.isOpen } else { false }
    }

    @ViewBuilder private func row(_ line: UpdateNotes.Line) -> some View {
        switch line.kind {
        case .heading: Text(verbatim: line.text).font(.headline)
        case .text: Text(verbatim: line.text).font(.system(size: 13))
        case .item:
            HStack(alignment: .firstTextBaseline, spacing: 9) {
                Text(verbatim: "•").foregroundStyle(Theme.t3).accessibilityHidden(true)
                Text(verbatim: line.text)
            }
            .font(.system(size: 13))
        }
    }
}
