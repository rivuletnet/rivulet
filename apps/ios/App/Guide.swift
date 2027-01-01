import Foundation
import NetworkExtension
import RivuletControl
import RivuletKit
import SwiftUI

/// The first use, one step a page: a configuration, the connection, then what else there is.
/// The app holds it, so what was typed and how far it went are there again after another app,
/// or after it was put off.
@MainActor @Observable
final class Guide {
    enum Step: Hashable { case connect, ready }

    /// The steps after the first.
    var path: [Step] = [] {
        didSet {
            guard path != oldValue else { return }
            failure = nil
            if path.isEmpty { source.back() }
        }
    }
    let source: ImportModel
    private(set) var connecting = false
    private(set) var failure: ImportModel.Failure?
    /// The configuration made here, and of what (``ImportModel/origin``). Of another one read the kernel makes one that
    /// takes its place.
    @ObservationIgnored private var made: (name: String, origin: String)?
    @ObservationIgnored private var work: Task<Void, Never>?
    @ObservationIgnored private unowned let app: AppModel

    init(app: AppModel) {
        self.app = app
        source = ImportModel(store: app.store, reader: ConfigFile.reader(sample: app.sample), share: app.window.sharing.backend, fresh: true)
    }

    /// Whether there is something to come back to.
    var begun: Bool { app.hasConfig || source.preview != nil || !source.input.isEmpty }
    var connected: Bool { app.connected }

    /// Where it goes on when it is opened again.
    func resume() {
        if connected { path = [.connect, .ready] }
        else if path.isEmpty, source.preview == nil, app.hasConfig { path = [.connect] }
    }

    /// A configuration came another way: from a paired computer.
    func arrived() {
        source.back()
        path = [.connect]
    }

    /// A device nearby gave one: the guide goes on with it.
    func take(_ given: ShareOpened) {
        path = []
        source.take(given)
    }

    /// Makes what was read a configuration here, once, and starts the VPN on it: the system
    /// asks to allow adding one now and at no other moment.
    func connect() {
        guard !connecting else { return }
        connecting = true
        // The last one goes while it is tried again.
        failure = nil
        work = Task {
            failure = await attempt()
            connecting = false
            if failure == nil, connected { path = [.connect, .ready] }
        }
    }

    func cancel() {
        work?.cancel()
        app.tunnel.stop()
    }

    /// Why it did not connect; nil when it did, or was given up.
    private func attempt() async -> ImportModel.Failure? {
        if let failure = await save() { return failure }
        guard !Task.isCancelled else { return nil }
        return await app.connect().map { .init($0.message, detail: $0.detail) }
    }

    private func save() async -> ImportModel.Failure? {
        guard source.preview != nil, !source.done else { return nil }
        // Gone back and come again with the same.
        if let made, made.origin == source.origin, source.file == nil, app.configInfo?.name == made.name { return nil }
        guard await source.applied(), let name = source.created else {
            return .init(source.error ?? phoneText("Couldn’t save this configuration."), detail: source.detail)
        }
        made = (name, source.origin)
        app.refreshConfig(force: true)
        return nil
    }

    /// The VPN went while the last step showed.
    func lost() {
        guard path.last == .ready else { return }
        path = [.connect]
        if let gone = app.tunnel.failure { failure = .init(gone.message, detail: gone.detail) }
    }
}
