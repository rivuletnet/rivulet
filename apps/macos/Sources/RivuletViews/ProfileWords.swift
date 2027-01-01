import Foundation
import RivuletControl
import RivuletKit
import SwiftUI

/// A configuration in a few words, for the lists and cards of both apps.
public enum ProfileWords {
    public static func object(_ profile: ProfileInfo?) -> AppObject {
        if profile?.follows != nil { return .followedConfig }
        return profile?.source != nil ? .subscription : .config
    }

    /// 订阅 · 2 小时前; `follows` words the device another one is of, and of a `closed` one it
    /// is not known what it is. When one that follows changed only `follow` tells, for the one
    /// in use: its file is of the additions made here.
    public static func detail(_ p: ProfileInfo, closed: Bool = false, follow: FollowStatus? = nil, now: Date = Date(), follows: (FollowSource) -> String) -> String {
        let kind = closed ? nil : p.follows.map(follows) ?? TextTable.text(.message, p.source != nil ? "profile_provider" : "profile_own")
        let version = p.current ? follow?.version : nil
        let changed = p.follows != nil ? version.map { $0.modifiedAtMs ?? $0.receivedAtMs } : p.currentMs ?? p.modifiedAtMs
        return [kind, changed.map { Format.ago($0, now: now) }].compactMap { $0 }.joined(separator: " · ")
    }

    /// Clash · 7 个节点 · 48 条规则, of what was read before it is a configuration here; with
    /// `nodesOnly`, of what only the nodes are taken from.
    public static func contents(_ read: FirstProfile, nodesOnly: Bool = false) -> String? {
        let fragment = read.preview.fragment
        var parts = [Ownership.format(read.preview.format)].compactMap { nodesOnly || read.nodesOnly ? nil : $0 }
        if !fragment.nodes.isEmpty { parts.append(RivuletLanguage.current.count(.nodes, fragment.nodes.count)) }
        if !nodesOnly, !fragment.rules.isEmpty { parts.append(RivuletLanguage.current.count(.rules, fragment.rules.count)) }
        if let expired = Cleaning.expired(read.preview.userinfo) { parts.append(expired) }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }
}

/// 启动配置 日常 ›, on a home page without figures: what it starts on, and the way to the others.
public struct StartupLabel: View {
    let name: String

    public init(name: String) { self.name = name }

    public var body: some View {
        HStack(spacing: 8) {
            Text(L("启动配置")).foregroundStyle(OverviewCaption())
            Text(name).foregroundStyle(Theme.t1).lineLimit(1).truncationMode(.middle)
            Image(systemName: "chevron.forward").font(.caption2.weight(.semibold)).foregroundStyle(.tertiary)
        }
        .padding(.horizontal, 6)
        .accessibilityElement(children: .combine)
    }
}
