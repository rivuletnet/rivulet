import Foundation
import RivuletControl

extension RuleSetText {
    /// A download failure (a rule set's, a node source's, a provider's) in words: the
    /// reason code's phrase, else its kind, else the kernel's words.
    public static func failure(_ r: some KernelReason, category: RuleSetErrorKind?) -> String {
        if let c = r.code, let phrase = ReasonText.phrase(c, r.params ?? [:]) { return phrase }
        if let category { return self.category(category) }
        return r.reasonMessage.isEmpty ? L("原因不明") : r.reasonMessage
    }

    /// ``failure(_:category:)`` without the status in brackets and without what to do about it,
    /// which the phrase says after a dot.
    public static func briefly(_ r: some KernelReason, category: RuleSetErrorKind?) -> String {
        let all = failure(r, category: category)
        return [RivuletLanguage.current == .zh ? "（" : " (", " · "].compactMap { all.range(of: $0)?.lowerBound }.min().map { String(all[..<$0]) } ?? all
    }

    /// Whether the address is what to look at after a failure for `code`.
    public static func blamesAddress(_ code: ReasonCode?) -> Bool {
        switch code {
        case .downloadAddress, .downloadDns, .downloadCertificate, .downloadRefused, .downloadNotFound: true
        default: false
        }
    }

    /// The kernel's English for the tooltip, when ``failure(_:category:)`` showed other words.
    public static func failureHelp(_ r: some KernelReason, category: RuleSetErrorKind?) -> String? {
        let m = r.reasonMessage
        return m.isEmpty || m == failure(r, category: category) ? nil : m
    }

    public static func fallback(_ f: RuleSetFallback) -> String {
        switch f {
        case .cached: L("用缓存")
        case .previous: L("用上次的内容")
        case .empty: L("暂为空")
        case .unknown(let v): v
        }
    }
}
