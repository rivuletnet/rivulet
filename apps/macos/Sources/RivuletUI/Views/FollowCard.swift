import RivuletControl
import SwiftUI

/// The other device's configuration this one follows: whose, how current, why the newest is
/// not in use, and what was added here and has no effect, which opens to be changed.
struct FollowCard: View {
    let store: KernelStore
    let status: FollowStatus
    let open: (FollowLeftOut) -> Void
    let stop: () -> Void

    var body: some View {
        HomeCard {
            HStack(alignment: .top, spacing: 12) {
                GlyphView(.followedConfig).font(.system(size: 20, weight: .medium)).foregroundStyle(Theme.accent)
                    .frame(width: 26, height: 24).accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 5) {
                    Text(TextTable.text(.message, "link_follows", ["profile": DeviceLinks.source(status.source, as: status.name)]))
                        .font(.headline).lineLimit(1).truncationMode(.middle)
                    TimelineView(.everyMinute) { time in
                        ViewThatFits(in: .horizontal) {
                            HStack(spacing: 16) { facts(max(time.date, Date())) }.fixedSize()
                            VStack(alignment: .leading, spacing: 4) { facts(max(time.date, Date())) }
                        }
                    }
                    if let next = DeviceLinks.problem(status)?.next {
                        Text(next).foregroundStyle(Theme.t3).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                    }
                    if let error = store.followError { ProblemLine(error) }
                }
                .font(.system(size: 12.5))
                Spacer(minLength: 8)
                HStack(spacing: 8) {
                    if store.followBusy { ProgressView().controlSize(.small) }
                    Button(L("检查")) { store.updateFollow() }
                    Button(L("停止跟随…"), action: stop)
                }
                .fixedSize().disabled(store.followBusy || !store.status.isOpen)
            }
            if let left = status.leftOut, !left.isEmpty {
                VStack(alignment: .leading, spacing: 0) {
                    Text(L("没生效 %@ 项", left.count)).font(.system(size: 12.5)).foregroundStyle(Theme.temporary).padding(.bottom, 8)
                    ForEach(left, id: \.self) { item in
                        Divider()
                        Button { open(item) } label: { row(item) }.buttonStyle(.plain)
                    }
                }
                .padding(.leading, 38)
            }
        }
    }

    @ViewBuilder private func facts(_ now: Date) -> some View {
        if let problem = DeviceLinks.problem(status) {
            HStack(spacing: 5) {
                if status.state == .waiting { ProgressView().controlSize(.mini) }
                else { Image(systemName: "exclamationmark.triangle.fill").accessibilityHidden(true) }
                Text(problem.text)
            }
            .foregroundStyle(DeviceLinks.quiet(status.state) || status.state == .waiting ? Theme.t2 : Theme.reject)
        } else {
            HStack(spacing: 6) {
                Dot(color: Theme.ok)
                Text(TextTable.text(.word, "follow_state.current")).foregroundStyle(Theme.t2)
            }
        }
        if let version = status.version {
            let ms = version.modifiedAtMs ?? version.receivedAtMs
            Text(L("更新于 %@ · %@", ConclusionWords.clock(ms), Format.ago(ms, now: now))).foregroundStyle(Theme.t3)
        }
        if let checked = status.checkedAtMs { Text(L("检查于 %@", Format.ago(checked, now: now))).foregroundStyle(Theme.t3) }
    }

    private func row(_ item: FollowLeftOut) -> some View {
        HStack(spacing: 8) {
            Text(item.name).lineLimit(1).truncationMode(.middle)
            Text(DeviceLinks.kind(item.kind)).foregroundStyle(Theme.t3).fixedSize()
            Spacer(minLength: 8)
            Text(DeviceLinks.leftOut(item)).foregroundStyle(Theme.t3).lineLimit(1)
            Image(systemName: "chevron.right").font(.system(size: 10, weight: .semibold)).foregroundStyle(Theme.t4).accessibilityHidden(true)
        }
        .font(.system(size: 13)).frame(height: 36).contentShape(Rectangle())
    }
}
