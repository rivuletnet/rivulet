import Foundation
import Observation
import RivuletControl

/// One pairing, from the code on screen to the device that read it. The code holds only
/// while this is open.
@MainActor @Observable
public final class PairingModel: Identifiable {
    public enum Phase: Equatable {
        case making
        case waiting(LinkCode)
        /// The identifier of the device that read the code.
        case paired(String)
        case ended(Ending)
        case failed(String)
    }

    public enum Ending: Equatable, Sendable {
        case expired, locked
        /// Taken back or replaced by another client, or lost with the kernel that made it.
        case withdrawn

        public var text: String {
            switch self {
            case .expired: TextTable.text(.word, "link_pairing.expired")
            case .locked: TextTable.text(.word, "link_pairing.locked")
            case .withdrawn: TextTable.text(.message, "link_code_withdrawn")
            }
        }
    }

    public private(set) var phase = Phase.making
    @ObservationIgnored public let store: KernelStore
    /// The kernel's status has named this code: from then on, one without it means it is gone.
    @ObservationIgnored private var seen = false
    @ObservationIgnored private var closed = false
    @ObservationIgnored private var expiry: Task<Void, Never>?

    public init(store: KernelStore) {
        self.store = store
        make()
    }

    /// The paired device, once it is in the list.
    public var device: LinkedDevice? {
        guard case .paired(let id) = phase else { return nil }
        return store.links?.devices.first { $0.id == id && $0.role == .guest }
    }

    /// Asks for a code, the first or one after another ended.
    public func make() {
        phase = .making
        seen = false
        expiry?.cancel()
        Task {
            do {
                let code = try await store.connection.call(Methods.linkPair, LinkPair())
                guard !closed else { return await withdraw() }
                phase = .waiting(code)
                expire(code)
                await store.loadLinks()
                read()
            } catch {
                phase = .failed(KernelStore.message(error))
            }
        }
    }

    /// Reads how the code is doing from the store's status, whenever that changes.
    public func read() {
        guard case .waiting(let code) = phase else { return }
        guard let pairing = store.links?.pairing, pairing.expiresMs == code.expiresMs else {
            if seen { phase = .ended(.withdrawn) }
            return
        }
        seen = true
        switch pairing.state {
        case .waiting, .unknown: break
        case .paired: if let id = pairing.device { phase = .paired(id) }
        case .expired: phase = .ended(.expired)
        case .locked: phase = .ended(.locked)
        }
    }

    /// The card is gone: so is a code nobody read, one still being made included.
    public func close() {
        closed = true
        expiry?.cancel()
        if case .waiting = phase { Task { await withdraw() } }
    }

    private func withdraw() async {
        _ = try? await store.connection.call(Methods.linkCancelPairing)
    }

    private func expire(_ code: LinkCode) {
        let left = Double(code.expiresMs) / 1000 - Date().timeIntervalSince1970
        expiry = Task { [weak self] in
            try? await Task.sleep(for: .seconds(max(0, left)))
            guard !Task.isCancelled, let self, self.phase == .waiting(code) else { return }
            self.phase = .ended(.expired)
        }
    }

    /// `4:32`, the time left.
    public static func left(_ code: LinkCode, now: Date) -> String {
        let seconds = Int(max(0, Double(code.expiresMs) / 1000 - now.timeIntervalSince1970).rounded(.up))
        return String(format: "%d:%02d", seconds / 60, seconds % 60)
    }
}
