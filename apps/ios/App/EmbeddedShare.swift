import Foundation
import RivuletKit

/// ``ShareBackend`` by the kernel's library in the app.
struct EmbeddedShare: ShareBackend {
    func seal(_ given: ShareOpened) async throws -> ShareSealed {
        await Task.detached {
            let sealed = shareSeal(name: given.name, text: given.text)
            return ShareSealed(passphrase: sealed.passphrase, text: sealed.text)
        }.value
    }

    func open(_ text: String, passphrase: String) async throws -> ShareOpened {
        try await Task.detached {
            do {
                let opened = try shareOpen(text: text, passphrase: passphrase)
                return ShareOpened(name: opened.name, text: opened.text)
            } catch {
                let why: ShareUnopened = switch error as? ShareError {
                case .Passphrase?: .passphrase
                case .Newer?: .newer
                case .Absent?: .absent
                default: .incomplete
                }
                throw why
            }
        }.value
    }

    func nearby(as name: String) -> (any NearbyLink)? { EmbeddedNearby(name) }
}

private final class EmbeddedNearby: NearbyLink {
    /// Called on the kernel's thread, one event at a time.
    private final class Listener: NearbyListener {
        let push: AsyncStream<NearbyEvent>.Continuation

        init(_ push: AsyncStream<NearbyEvent>.Continuation) { self.push = push }

        func happened(eventJson: String) {
            if let event = NearbyEvent(line: Data(eventJson.utf8)) { push.yield(event) }
        }
    }

    let events: AsyncStream<NearbyEvent>
    private let push: AsyncStream<NearbyEvent>.Continuation
    private let nearby: Nearby

    init(_ name: String) {
        (events, push) = AsyncStream.makeStream()
        nearby = Nearby(name: name, listener: Listener(push), finder: nil)
    }

    func tell(_ command: NearbyCommand) { _ = nearby.command(commandJson: String(decoding: command.line, as: UTF8.self)) }

    func end() {
        nearby.end()
        push.finish()
    }
}
