import RivuletControl
import SwiftUI

struct FocusSettings: View {
    @Binding var draft: GroupRevision
    let delete: () -> Void
    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text(L("组设置")).font(.headline)
            Picker(L("策略"), selection: $draft.kind) {
                ForEach(GroupKind.knownCases, id: \.self) { kind in
                    Text(kind.strategyName).tag(kind)
                }
                if case .unknown = draft.kind {
                    Text(draft.kind.strategyName).tag(draft.kind)
                }
            }.labelsHidden().pickerStyle(.segmented)
            HStack {
                Text(L("切换时的已有连接"))
                Spacer()
                Picker(L("切换时的已有连接"), selection: $draft.policy) {
                    Text(draft.manual ? L("默认 · 断开") : L("默认 · 保留")).tag("")
                    Text(L("断开")).tag("disconnect")
                    Text(L("保留")).tag("preserve")
                    Text(L("自然结束")).tag("drain")
                }.labelsHidden().fixedSize()
            }
            if !draft.manual {
                Divider()
                HStack {
                    Text(L("探测间隔"))
                    Spacer()
                    TextField(L("探测间隔"), text: $draft.interval).labelsHidden().frame(width: 96)
                }
                if draft.kind == .urltest {
                    HStack {
                        Text(L("切换阈值（ms）"))
                        Spacer()
                        TextField(L("切换阈值"), value: $draft.tolerance, format: .number).labelsHidden().frame(width: 96)
                    }
                }
                HStack {
                    Text(L("闲置后暂停探测"))
                    Spacer()
                    TextField(L("闲置后暂停探测"), text: $draft.idle).labelsHidden().frame(width: 96)
                }
            }
            if draft.original != nil {
                Divider()
                Button(L("删除组…"), role: .destructive, action: delete).buttonStyle(.borderless)
            }
        }.frame(width: 292).padding(20)
    }
}
