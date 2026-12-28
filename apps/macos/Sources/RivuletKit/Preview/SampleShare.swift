import Foundation
import RivuletControl

/// ``ShareBackend`` without a network: devices that answer each in its way.
public struct SampleShare: ShareBackend {
    /// What is nearby; `offers` one that wants to give a configuration, `withdraws` it after a
    /// moment, or `breaks` off once it was accepted.
    public enum Scenario: String, Sendable { case alone, near, denied, offers, withdraws, breaks }

    public static let passphrase = "k7mp-3xqd-9rwt"
    /// A phone that is not answered, a Mac that takes what it is given, a computer that does not
    /// want it and a phone of another version.
    public static let devices = [
        NearbyDevice(id: "waits", name: "小雨的 iPhone", platform: .ios), NearbyDevice(id: "takes", name: "客厅的 Mac", platform: .macos),
        NearbyDevice(id: "declines", name: "书房电脑", platform: .windows), NearbyDevice(id: "old", name: "旧手机", platform: .android),
    ]
    public static let given = ShareOpened(name: "日常", text: #"{"nodes": [], "final": "direct"}"#)
    public static let offer = NearbyOffer(offer: "sample", device: devices[0].name, platform: .ios, name: given.name, digits: "4821")

    public let scenario: Scenario

    public init(_ scenario: Scenario = .near) { self.scenario = scenario }

    /// Readable without the passphrase: only the sample opens it.
    public static func sealed(_ given: ShareOpened) -> String {
        let json = (try? JSONEncoder().encode([given.name, given.text])) ?? Data()
        return "rivulet-share:\(json.base64EncodedString())."
    }

    public func seal(_ given: ShareOpened) async throws -> ShareSealed {
        ShareSealed(passphrase: Self.passphrase, text: Self.sealed(given))
    }

    public func open(_ text: String, passphrase: String) async throws -> ShareOpened {
        guard let mark = text.range(of: "rivulet-share:") else { throw ShareUnopened.absent }
        guard let end = text[mark.upperBound...].firstIndex(of: "."), let json = Data(base64Encoded: String(text[mark.upperBound..<end])),
              let given = try? JSONDecoder().decode([String].self, from: json) else { throw ShareUnopened.incomplete }
        guard passphrase.lowercased().filter({ $0.isLetter || $0.isNumber }) == Self.passphrase.filter({ $0 != "-" }) else { throw ShareUnopened.passphrase }
        return ShareOpened(name: given[0], text: given[1])
    }

    public func nearby(as name: String) -> (any NearbyLink)? { SampleNearby(scenario) }
}

private final class SampleNearby: NearbyLink {
    let events: AsyncStream<NearbyEvent>
    private let push: AsyncStream<NearbyEvent>.Continuation
    private let scenario: SampleShare.Scenario

    init(_ scenario: SampleShare.Scenario) {
        self.scenario = scenario
        (events, push) = AsyncStream.makeStream()
    }

    private func after(_ seconds: Double, _ event: NearbyEvent) {
        Task { [push] in
            try? await Task.sleep(for: .seconds(seconds))
            push.yield(event)
        }
    }

    func tell(_ command: NearbyCommand) {
        switch command {
        case .show:
            if scenario == .denied { push.yield(.trouble(.denied)) }
            guard [.offers, .withdraws, .breaks].contains(scenario) else { return }
            after(1, .offered(SampleShare.offer))
            if scenario == .withdraws { after(4, .withdrawn(offer: SampleShare.offer.id)) }
        case .look:
            if scenario == .denied { push.yield(.trouble(.denied)) }
            if scenario != .alone, scenario != .denied { after(0.3, .devices(SampleShare.devices)) }
        case .send(to: let id, _):
            after(0.2, id == "old" ? .failed(.version) : .waiting(digits: "4821"))
            if id == "takes" { after(1.5, .sent) }
            if id == "declines" { after(1.5, .declined) }
        case .answer(let offer, true): push.yield(scenario == .breaks ? .withdrawn(offer: offer) : .received(offer: offer, SampleShare.given))
        default: break
        }
    }

    func end() { push.finish() }
}
