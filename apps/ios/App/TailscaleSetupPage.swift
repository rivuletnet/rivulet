import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI

/// Before Tailscale is there: what it does, and the button to its login, which adds it. The page
/// stays while the user logs in in the browser, and closes by itself then; turning back before
/// leaves nothing behind.
struct TailscaleSetupPage: View {
    let app: AppModel
    /// The VPN is being started, or the endpoint added.
    @State private var work: Task<Void, Never>?
    @State private var connecting = false
    @State private var failure: VPNFailure?
    @Environment(\.dismiss) private var dismiss
    @Environment(\.openURL) private var openURL

    private var setup: TailscaleSetup { app.window.tailscaleSetup }
    /// The guide goes on to the one there is, and stays.
    private var guide: Bool { app.showFirstRun }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 20) {
                    GlyphView(.tailscale).font(.system(size: 40, weight: .medium)).foregroundStyle(Theme.accentText)
                        .accessibilityHidden(true)
                    TailscaleAbout(setup: setup)
                    if let failure { FailureLine(text: failure.message, detail: failure.detail) }
                    if let address = setup.address {
                        Button(phoneText("Copy link")) { copy([address.absoluteString]) }.frame(minHeight: 32)
                    }
                }
                .padding(.horizontal, 24).padding(.top, 24)
                .frame(maxWidth: 520, alignment: .leading).frame(maxWidth: .infinity)
            }
            .safeAreaInset(edge: .bottom, spacing: 0) {
                MainButton(
                    title: app.connected ? TextTable.text(.button, "login") : TextTable.text(.message, "tailscale_start_login"),
                    working: connecting ? phoneText("Starting…") : work != nil || setup.waiting ? phoneText("Opening sign-in page…") : nil, action: login)
            }
            .workspacePage()
            .navigationTitle("Tailscale")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .cancellationAction) { Button(phoneText("Cancel")) { dismiss() } } }
        }
        // The login page's address comes after the endpoint.
        .onChange(of: app.store.tailscale) {
            if let url = app.window.tailscalePage.continueLogin() { openURL(url) }
        }
        .onChange(of: setup.done) { _, name in
            guard let name else { return }
            setup.finish()
            dismiss()
            if !guide { Task { await app.openSoon(endpoint: name) } }
        }
        .onDisappear(perform: leave)
        // Its state while the browser is in front.
        .task(id: setup.address) {
            while setup.address != nil, !Task.isCancelled {
                try? await Task.sleep(for: .seconds(3))
                if !Task.isCancelled { await app.store.refreshTailscale() }
            }
        }
    }

    /// Nothing is added before the VPN runs: without it there is no login to go on to.
    private func login() {
        if let address = setup.address { return openURL(address) }
        failure = nil
        work = Task {
            defer { work = nil }
            if !app.connected {
                connecting = true
                failure = await app.connect()
                connecting = false
                guard app.connected, !Task.isCancelled else { return }
            }
            let url = await setup.login(reusing: guide)
            app.refreshConfig()
            if let url, !Task.isCancelled { openURL(url) }
        }
    }

    private func leave() {
        work?.cancel()
        if connecting { app.tunnel.stop() }
        Task {
            await setup.leave()
            app.refreshConfig()
        }
    }
}
