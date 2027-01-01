import RivuletControl
import SwiftUI

/// Before Tailscale is there: what it does, and the button to the login. It stays while the user
/// logs in in the browser, and closes by itself then; turning back before leaves nothing behind.
struct TailscaleSetupSheet: View {
    let model: WindowModel
    @Environment(\.dismiss) private var dismiss
    private var setup: TailscaleSetup { model.tailscaleSetup }
    /// The guide goes on to what is there already, and stays.
    private var guide: Bool { model.page == .overview && model.setupGuide != nil }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 9) {
                GlyphView(.tailscale).font(.system(size: 17, weight: .medium)).foregroundStyle(Theme.accentText)
                    .accessibilityHidden(true)
                Text("Tailscale").font(.system(size: 16, weight: .semibold))
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 20).frame(height: 58)
            Divider()
            TailscaleAbout(setup: setup).padding(20).background(Theme.raised)
            Divider()
            HStack(spacing: 10) {
                Spacer(minLength: 0)
                if setup.waiting { ProgressView().controlSize(.small) }
                Button(L("取消")) { dismiss() }.keyboardShortcut(.cancelAction)
                Button(TextTable.text(.button, "login")) {
                    if let address = setup.address { NSWorkspace.shared.open(address) }
                    else { Task { if let url = await setup.login(reusing: guide) { NSWorkspace.shared.open(url) } } }
                }
                .keyboardShortcut(.defaultAction).disabled(setup.waiting)
            }
            .padding(.horizontal, 16).frame(height: 54)
        }
        .frame(width: 380)
        // The login page's address comes after the endpoint.
        .onChange(of: model.store.tailscale) {
            if let url = model.tailscalePage.continueLogin() { NSWorkspace.shared.open(url) }
            guard let name = setup.done else { return }
            setup.finish()
            if !guide { model.open(endpoint: name) }
            dismiss()
        }
        .onDisappear { Task { await setup.leave() } }
        // Its state while the browser is in front.
        .task(id: setup.address) {
            while setup.address != nil, !Task.isCancelled {
                try? await Task.sleep(for: .seconds(3))
                if !Task.isCancelled { await model.store.refreshTailscale() }
            }
        }
    }
}
