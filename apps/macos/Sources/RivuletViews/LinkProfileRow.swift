import RivuletControl
import SwiftUI

/// A configuration of another device: whether that one uses it, what follows it here, or 跟随.
public struct LinkProfileRow: View {
    let profile: LinkProfile
    let busy: Bool
    let fetching: Bool
    let follow: () -> Void

    #if os(iOS)
    private static let spinner = ControlSize.regular
    #else
    private static let spinner = ControlSize.small
    #endif

    public init(profile: LinkProfile, busy: Bool, fetching: Bool, follow: @escaping () -> Void) {
        self.profile = profile
        self.busy = busy
        self.fetching = fetching
        self.follow = follow
    }

    public var body: some View {
        HStack {
            VStack(alignment: .leading, spacing: 2) {
                Text(profile.name).lineLimit(1).truncationMode(.middle)
                if profile.current { Text(L("使用中")).font(.caption).foregroundStyle(.secondary) }
            }
            Spacer(minLength: 8)
            if fetching {
                ProgressView().controlSize(Self.spinner)
            } else if let here = profile.followedBy {
                Text(here == profile.name ? L("已跟随") : L("已跟随 · %@", here)).foregroundStyle(.secondary).lineLimit(1)
            } else {
                Button(L("跟随"), action: follow)
                    #if os(iOS)
                    .buttonStyle(.borderless)
                    #endif
                    .disabled(busy)
                    .accessibilityLabel(TextTable.text(.message, "link_follows", ["profile": profile.name]))
            }
        }
    }
}
