import RivuletControl
import SwiftUI

/// Keep the subscription and its lifecycle actions outside the toolbar for node operations.
struct SourceSummary: View {
    let model: NodesModel
    let source: SourceOverview
    let width: CGFloat

    var body: some View {
        let quota = Cleaning.allowance(source.status?.userinfo)
        let expiry = Cleaning.expiry(source.status?.userinfo)
        let compact = width < 494
        let updating = source.updating
        let editable = source.editable
        HStack(spacing: compact ? 10 : 14) {
            SourceMark(fraction: quota?.fraction, local: source.local)
                .help(quota.map { L("剩余 %@ / %@", $0.remaining, $0.total) } ?? source.tag)
            VStack(alignment: .leading, spacing: 5) {
                HStack(alignment: .firstTextBaseline, spacing: 9) {
                    Text(source.tag).font(.system(size: 19, weight: .semibold))
                        .lineLimit(1).truncationMode(.middle).help(source.tag)
                    if (quota != nil || expiry != nil), let caption = source.caption {
                        status(caption).fixedSize()
                    }
                }
                if quota != nil || expiry != nil {
                    ViewThatFits(in: .horizontal) {
                        HStack(spacing: 8) {
                            if let quota { remaining(quota.remaining, total: quota.total) }
                            if quota != nil && expiry != nil { Text("·") }
                            if let expiry { Text(L("%@ 到期", expiry)) }
                        }
                        VStack(alignment: .leading, spacing: 3) {
                            if let quota { remaining(quota.remaining, total: quota.total) }
                            if let expiry { Text(L("%@ 到期", expiry)) }
                        }
                    }
                    .font(.system(size: 12)).monospacedDigit().foregroundStyle(Theme.t3)
                } else if let caption = source.caption {
                    status(caption)
                }
            }
            Spacer(minLength: 0)
            HStack(spacing: 3) {
                if !source.local {
                    Button { source.update(model) } label: {
                        SourceRefreshLabel(updating: updating, compact: compact)
                            .padding(.horizontal, 9).frame(height: 28).contentShape(Rectangle())
                    }
                    .help(updating ? L("正在更新订阅") : L("更新订阅"))
                    .disabled(!model.store.status.isOpen)
                    if editable { Divider().frame(height: 13) }
                }
                if editable {
                    Button { source.open(.settings, in: model) } label: {
                        Text(L("编辑订阅")).padding(.horizontal, 9).frame(height: 28).contentShape(Rectangle())
                    }
                }
            }
            .buttonStyle(OverviewButtonStyle(horizontalInset: 0))
            .font(.system(size: 12.5, weight: .medium)).foregroundStyle(Theme.t2)
            .padding(.horizontal, 4).padding(.vertical, 3)
            .workspaceGlass(Capsule())
            .fixedSize()
        }
        .padding(.horizontal, 5).padding(.vertical, 4)
    }

    private func remaining(_ text: String, total: String) -> some View {
        HStack(spacing: 4) {
            Text(L("剩余"))
            Text(text).fontWeight(.medium).foregroundStyle(Theme.t1)
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(L("剩余 %@，总计 %@", text, total))
        .help(L("剩余 %@ / %@", text, total))
    }

    @ViewBuilder private func status(_ caption: String) -> some View {
        if source.failed, let s = source.status {
            Button { source.open(.nodes, in: model) } label: {
                Label(caption, systemImage: "exclamationmark.triangle.fill")
                    .font(.system(size: 11.5)).foregroundStyle(Theme.reject)
            }
            .buttonStyle(.plain).help(RuleSetText.failure(s, category: s.category))
        } else {
            Text(caption).font(.system(size: 11.5)).foregroundStyle(Theme.t3)
        }
    }
}
