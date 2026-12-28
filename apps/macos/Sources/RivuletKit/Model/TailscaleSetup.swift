import Foundation
import Observation
import RivuletControl

/// Setting up Tailscale: its endpoint is added once the user goes on to the login, and taken
/// out again without a question when they turn back before it is done. Being in the browser, or
/// the app ending, is not turning back.
@MainActor @Observable
public final class TailscaleSetup {
    @ObservationIgnored private let store: KernelStore
    @ObservationIgnored private let page: TailscaleModel
    @ObservationIgnored private var defaults: UserDefaults?
    private static let key = "tailscale.pending"

    /// The endpoint added here, until its login came through.
    public private(set) var pending: String?
    /// The one there was before, logged in to here: it stays, however this ends.
    private var existing: String?
    /// The configuration is being written.
    public private(set) var busy = false
    /// The login was asked for; an older failure of something else is not about it.
    private var asked = false
    /// The user turned back, or closed the app.
    @ObservationIgnored private var left = false

    init(store: KernelStore, page: TailscaleModel) {
        self.store = store
        self.page = page
    }

    /// Remembers in `defaults` what waits for its login. What the app left there when it was
    /// closed goes once the kernel says that nobody logged in.
    public func remember(in defaults: UserDefaults) {
        self.defaults = defaults
        guard pending == nil, let name = defaults.string(forKey: Self.key) else { return }
        pending = name
        left = true
    }

    public var status: TailscaleStatus? {
        guard let name = pending ?? existing else { return nil }
        return store.tailscale.first { $0.name == name }
    }

    /// The login page, once the kernel has it.
    public var address: URL? { status?.loginUrl.flatMap(URL.init(string:)) }

    /// Why it does not go on.
    public var problem: String? {
        guard asked, !busy else { return nil }
        return store.actionError ?? status.flatMap { $0.error == nil ? nil : $0.reasonText }
    }

    /// The kernel's own words for ``problem``, for whoever asks.
    public var problemHelp: String? { problem == nil || store.actionError != nil ? nil : status?.reasonHelp }

    /// Whether the login page is on its way.
    public var waiting: Bool {
        busy || (asked && (pending ?? existing) != nil && address == nil && problem == nil)
    }

    /// The endpoint that is logged in now, to go on to.
    public var done: String? { status.flatMap { $0.loggedIn == true ? $0.name : nil } }

    /// Adds an endpoint and goes on to its login: with `reusing`, that of the one there is.
    /// Returns the login page if it has an address already; otherwise it comes with a later
    /// status (``TailscaleModel/continueLogin()``).
    public func login(reusing: Bool = false) async -> URL? {
        guard !busy else { return nil }
        left = false
        asked = true
        let there = store.endpoints.filter { $0.type == EndpointKind.tailscale }.map(\.name)
        if let name = pending.flatMap({ there.contains($0) ? $0 : nil }) ?? (reusing ? there.first : nil) {
            if name != pending { existing = name }
            store.actionError = nil
            // Asked again after a failure.
            page.loggingIn = nil
            page.loggingIn = name
        } else {
            existing = nil
            busy = true
            let name = await store.addTailscale()
            busy = false
            guard let name else { return nil }
            keep(name)
            guard !left else {
                await leave()
                return nil
            }
            page.loggingIn = name
        }
        await store.refreshTailscale()
        return page.continueLogin()
    }

    /// The user turned back.
    public func leave() async {
        left = true
        asked = false
        existing = nil
        guard !busy, let name = pending else { return }
        busy = true
        defer { busy = false }
        if store.status.isOpen { await store.refreshTailscale() }
        var gone = false
        if status?.loggedIn != true, let target = component(name) {
            if page.loggingIn == name { page.loggingIn = nil }
            let removal = EndpointRemoval(store: store, target: target)
            await removal.prepare()
            gone = await removal.remove()
        }
        // What could not be taken out stays until the app is opened anew.
        if gone || status?.loggedIn == true || component(name) == nil { keep(nil) } else { left = false }
    }

    /// Follows the endpoints' states. They may come before the configuration, which says whether
    /// the endpoint is still there.
    public func settle() {
        guard let name = pending, store.configPath != nil else { return }
        // Taken out some other way meanwhile: one of that name added later is not this one.
        if left, !busy, component(name) == nil { return keep(nil) }
        guard let logged = status?.loggedIn else { return }
        if logged { if left { keep(nil) } } else if left, !busy { Task { await leave() } }
    }

    /// It is logged in, and seen to be.
    public func finish() {
        existing = nil
        asked = false
        keep(nil)
    }

    private func component(_ name: String) -> ConfigSummary.Component? {
        store.endpoints.first { $0.name == name }
    }

    private func keep(_ name: String?) {
        pending = name
        if let name { defaults?.set(name, forKey: Self.key) } else { defaults?.removeObject(forKey: Self.key) }
    }
}

extension TailscaleStatus {
    /// Whether this device was ever logged in; nil while a starting endpoint has not said.
    public var loggedIn: Bool? {
        switch state {
        case .needsLogin: loginLapsed == true
        case .running, .needsApproval: true
        default: nil
        }
    }
}
