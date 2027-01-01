import Foundation
import RivuletControl

/// A configuration sealed under a passphrase made for it.
public struct ShareSealed: Decodable, Equatable, Sendable {
    /// What opens it, told apart from it: `k7mp-3xqd-9rwt`.
    public let passphrase: String
    /// What is sent: `rivulet-share:….`.
    public let text: String

    public init(passphrase: String, text: String) {
        self.passphrase = passphrase
        self.text = text
    }

    /// Whether a sealed configuration is in `text`, a whole chat message perhaps.
    public static func isIn(_ text: String) -> Bool { text.contains("rivulet-share:") }
}

/// A configuration someone gave.
public struct ShareOpened: Decodable, Equatable, Sendable {
    /// Its name where it comes from; can be empty.
    public let name: String
    public let text: String

    public init(name: String, text: String) {
        self.name = name
        self.text = text
    }
}

/// Why a sealed configuration was not opened.
public enum ShareUnopened: String, Decodable, Error {
    case absent, incomplete, newer, passphrase

    public var words: String {
        switch self {
        case .passphrase: L("口令不对")
        case .absent, .incomplete: L("内容不完整，请对方重发")
        case .newer: L("要更新 Rivulet 才能打开")
        }
    }
}

/// A device nearby that can be given a configuration.
public struct NearbyDevice: Decodable, Identifiable, Equatable, Sendable {
    public let id: String
    public let name: String
    public let platform: LinkPlatform

    public init(id: String, name: String, platform: LinkPlatform) {
        self.id = id
        self.name = name
        self.platform = platform
    }
}

/// What a device nearby asks to give.
public struct NearbyOffer: Decodable, Identifiable, Equatable, Sendable {
    public let offer: String
    public let device: String
    public let platform: LinkPlatform
    public let name: String
    /// The same on both screens.
    public let digits: String
    public var id: String { offer }

    public init(offer: String, device: String, platform: LinkPlatform, name: String, digits: String) {
        self.offer = offer
        self.device = device
        self.platform = platform
        self.name = name
        self.digits = digits
    }

    public var title: String {
        let who = device.last?.isASCII == true ? device + " " : device
        return name.isEmpty ? L("%@想分享一份配置给你", who) : L("%@想分享「%@」给你", who, name)
    }
    public var body: String { L("%@\n和对方屏幕上的数字一样再接收", digits) }
}

/// What the kernel's side of sharing nearby is told, as `rivulet share nearby` reads it.
public enum NearbyCommand: Encodable, Equatable, Sendable {
    case show, hide, look, rest, cancel
    case send(to: String, ShareOpened)
    case answer(offer: String, accept: Bool)

    private enum CodingKeys: String, CodingKey { case what = "do", to, name, text, offer, accept }

    public func encode(to encoder: any Encoder) throws {
        var o = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .show: try o.encode("show", forKey: .what)
        case .hide: try o.encode("hide", forKey: .what)
        case .look: try o.encode("look", forKey: .what)
        case .rest: try o.encode("rest", forKey: .what)
        case .cancel: try o.encode("cancel", forKey: .what)
        case .send(let to, let given):
            try o.encode("send", forKey: .what)
            try o.encode(to, forKey: .to)
            try o.encode(given.name, forKey: .name)
            try o.encode(given.text, forKey: .text)
        case .answer(let offer, let accept):
            try o.encode("answer", forKey: .what)
            try o.encode(offer, forKey: .offer)
            try o.encode(accept, forKey: .accept)
        }
    }

    /// One line of JSON.
    public var line: Data { (try? JSONEncoder().encode(self)) ?? Data() }
}

/// What it tells, as `rivulet share nearby` prints it.
public enum NearbyEvent: Decodable, Equatable, Sendable {
    /// Why devices nearby are neither found nor find this one.
    public enum Trouble: String, Decodable, Sendable { case denied, failed }
    /// Why a configuration did not get through.
    public enum Miss: String, Decodable, Sendable { case unreachable, busy, version, lost }

    /// All that are seen now.
    case devices([NearbyDevice])
    case trouble(Trouble?)
    case waiting(digits: String)
    case declined, sent
    case failed(Miss)
    case offered(NearbyOffer)
    case withdrawn(offer: String)
    case received(offer: String, ShareOpened)

    private enum CodingKeys: String, CodingKey { case event, devices, trouble, digits, why, offer }

    public init(from decoder: any Decoder) throws {
        let o = try decoder.container(keyedBy: CodingKeys.self)
        switch try o.decode(String.self, forKey: .event) {
        case "devices": self = .devices(try o.decode([NearbyDevice].self, forKey: .devices))
        case "trouble": self = .trouble(try o.decodeIfPresent(String.self, forKey: .trouble).map { Trouble(rawValue: $0) ?? .failed })
        case "waiting": self = .waiting(digits: try o.decode(String.self, forKey: .digits))
        case "declined": self = .declined
        case "sent": self = .sent
        case "failed": self = .failed(Miss(rawValue: try o.decode(String.self, forKey: .why)) ?? .lost)
        case "offered": self = .offered(try NearbyOffer(from: decoder))
        case "withdrawn": self = .withdrawn(offer: try o.decode(String.self, forKey: .offer))
        case "received": self = .received(offer: try o.decode(String.self, forKey: .offer), try ShareOpened(from: decoder))
        case let event: throw DecodingError.dataCorruptedError(forKey: .event, in: o, debugDescription: event)
        }
    }

    /// Nil for one this version does not know.
    public init?(line: Data) {
        guard let event = try? JSONDecoder().decode(Self.self, from: line) else { return nil }
        self = event
    }
}
