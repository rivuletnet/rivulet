import RivuletControl
import SwiftUI
/// The home page's configuration card: whose it is and how current.
struct ConfigCard: View {
    let model: WindowModel

    var body: some View {
        let store = model.store
        GroupBox {
            HStack(spacing: 12) {
                GlyphView(Ownership.object(store))
                    .font(.title2)
                    .foregroundStyle(store.isManaged ? Theme.accent : Theme.t3)
                    .frame(width: 28)
                VStack(alignment: .leading, spacing: 2) {
                    Text(Ownership.label(store)).fontWeight(.semibold).lineLimit(1)
                    Text(detail).font(.caption.monospacedDigit()).foregroundStyle(.secondary).lineLimit(1)
                }
                Spacer(minLength: 8)
                if let m = store.managed {
                    if m.pending != nil {
                        ProgressView().controlSize(.small).help(m.pending?.reasonMessage ?? "")
                    } else if !m.usingCache, let f = m.failure {
                        Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(Theme.reject)
                            .help(ManagedText.failure(f, now: Date()) + "\n" + f.error)
                    }
                    Button(L("更新")) { store.updateManaged() }
                        .disabled(store.managedBusy)
                } else {
                    Button(L("导入…")) { model.beginImport() }
                }
            }
            .padding(6)
        } label: {
            Text(L("配置"))
        }
    }

    private var detail: String {
        let now = Date()
        if let m = model.store.managed {
            if m.pending != nil { return TextTable.text(.reason, "managed.pending") }
            if let note = cachedDownload(m.failure?.code, updated: m.updatedAtMs, now: now) { return note }
            if let f = m.failure { return ManagedText.failure(f, now: now) }
            return ManagedText.updated(m, now: now)
        }
        guard let h = model.lastChange else { return "—" }
        return "\(Format.ago(h.appliedAtMs, now: now)) · \(ConfigText.source(h.source))"
    }
}

/// Things to deal with, above everything else: an icon, a noun phrase and one button.
struct AttentionBar: View {
    let store: KernelStore

    var body: some View {
        if let m = store.managed, m.pending != nil || m.needsRetry {
            HStack(spacing: 10) {
                Image(systemName: m.pending != nil ? "hourglass" : "exclamationmark.triangle.fill")
                    .foregroundStyle(m.pending != nil ? Theme.temporary : Theme.reject)
                Text(m.pending != nil ? L("%@ 首次下载中", ConfigText.provider(m)) : L("%@ 更新失败", ConfigText.provider(m)))
                    .fontWeight(.medium)
                    .help(m.pending?.reasonMessage ?? m.failure.map { RuleSetText.failure($0, category: $0.category) + "\n" + $0.error } ?? "")
                Spacer()
                Button(TextTable.text(.button, "retry_managed")) { store.updateManaged() }
                    .disabled(store.managedBusy)
            }
            .padding(.horizontal, 12).padding(.vertical, 8)
            .background(Theme.temporary.opacity(0.12), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
        }
    }
}
