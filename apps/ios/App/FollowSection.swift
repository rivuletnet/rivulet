import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI

/// The other device's configuration this one follows: which, how current, why the newest is
/// not in use, what was added here and has no effect, which opens to be changed; 检查 and 停止跟随.
struct FollowSection: View {
    let store: KernelStore
    let status: FollowStatus
    /// Only a kernel that runs asks the other device, or ends it.
    var offline = false
    let open: (FollowLeftOut) -> Void
    let stop: () -> Void

    var body: some View {
        let f = status
        let now = Date()
        Section {
            LabeledContent("来源") {
                Text(DeviceLinks.source(f.source, as: f.name)).lineLimit(1).truncationMode(.middle)
            }
            if let v = f.version {
                let ms = v.modifiedAtMs ?? v.receivedAtMs
                LabeledContent("更新于", value: "\(ConclusionWords.clock(ms)) · \(Format.ago(ms, now: now))")
            }
            if let c = f.checkedAtMs { LabeledContent("检查于", value: Format.ago(c, now: now)) }
            if f.state == .current { LabeledContent("状态", value: TextTable.text(.word, "follow_state.current")) }
            if let problem = DeviceLinks.problem(f) {
                HStack(spacing: 8) {
                    if f.state == .waiting { ProgressView().controlSize(.small) }
                    else { Image(systemName: "exclamationmark.triangle.fill").accessibilityHidden(true) }
                    VStack(alignment: .leading, spacing: 3) {
                        Text(problem.text)
                        if let next = problem.next { Text(next).font(.footnote).foregroundStyle(.secondary).textSelection(.enabled) }
                    }
                }
                .foregroundStyle(DeviceLinks.quiet(f.state) || f.state == .waiting ? Theme.t2 : Theme.reject)
            }
            if let left = f.leftOut, !left.isEmpty {
                Text("没生效 \(left.count) 项").foregroundStyle(Theme.temporary)
                ForEach(left, id: \.self) { l in
                    Button { open(l) } label: {
                        HStack(spacing: 8) {
                            VStack(alignment: .leading, spacing: 2) {
                                HStack(alignment: .firstTextBaseline, spacing: 8) {
                                    Text(l.name).lineLimit(1).truncationMode(.middle)
                                    Text(DeviceLinks.kind(l.kind)).font(.caption).foregroundStyle(.secondary).fixedSize()
                                }
                                Text(DeviceLinks.leftOut(l)).font(.caption).foregroundStyle(.secondary)
                            }
                            Spacer(minLength: 0)
                            Image(systemName: "chevron.right").font(.footnote.weight(.semibold)).foregroundStyle(.tertiary).accessibilityHidden(true)
                        }
                    }
                    .tint(.primary)
                }
            }
            if !offline {
                HStack {
                    Button("检查") { store.updateFollow() }
                    if store.followBusy { ProgressView().controlSize(.small) }
                    Spacer()
                    Button("停止跟随…", action: stop)
                }
                .buttonStyle(.borderless).disabled(store.followBusy)
            }
            if let error = store.followError { ProblemLine(error) }
        } header: {
            Label("跟随", object: .followedConfig)
        }
    }
}
