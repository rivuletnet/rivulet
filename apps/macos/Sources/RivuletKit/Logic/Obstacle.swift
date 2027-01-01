import Foundation
import RivuletControl

/// What went wrong with another device, in the two sentences of the text table: why, and what can be
/// done about it where that is not plain.
public struct Obstacle: Equatable, Sendable {
    public let text: String
    public let next: String?

    public init(_ text: String, next: String? = nil) {
        self.text = text
        self.next = next
    }

    init(_ code: ReasonCode?, _ params: [String: JSONValue], message: String) {
        self.init(ReasonText.text(code, params, message: message), next: ReasonText.next(code, params))
    }

    /// `doing` is what failed, `跟随失败`.
    @MainActor init(_ error: any Error, doing: String? = nil) {
        let refused = error as? RpcError
        self.init(
            [doing, KernelStore.message(error)].compactMap { $0 }.joined(separator: L("：")),
            next: refused.flatMap { ReasonText.next($0.reasonCode, $0.params) })
    }
}
