import Foundation
import RivuletControl

extension ReasonCode {
    public var isDownloadRefusal: Bool { self == .downloadRefused || self == .downloadNotFound }
}

public func cachedDownload(_ code: ReasonCode?, updated: UInt64?, now: Date) -> String? {
    guard code?.isDownloadRefusal == true, let updated else { return nil }
    return TextTable.text(.message, "download.cached", ["time": Format.ago(updated, now: now)])
}

// When something was last as its provider has it. A check that brought nothing new counts:
// whoever asked for it sees that it was done.

extension SubscriptionStatus {
    public var usingCache: Bool { updatedMs != nil && code?.isDownloadRefusal == true }
    public var failed: Bool { !usingCache && (category != nil || code != nil || !(error ?? "").isEmpty) }
    public var currentMs: UInt64? { failed || usingCache ? updatedMs : checkedMs ?? updatedMs }
}

extension ManagedStatus {
    public var usingCache: Bool { updatedAtMs != nil && failure?.code?.isDownloadRefusal == true }
    public var needsRetry: Bool { failure != nil && !usingCache }
    public var currentMs: UInt64? { failure == nil ? checkedAtMs ?? updatedAtMs : updatedAtMs }
}

extension ProfileInfo {
    public var currentMs: UInt64? { checkedAtMs ?? updatedAtMs }
}
