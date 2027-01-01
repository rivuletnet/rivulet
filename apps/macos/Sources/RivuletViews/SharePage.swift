import RivuletControl
import RivuletKit
import SwiftUI

/// Gives a configuration away: to a device nearby, or sealed with any other app.
public struct SharePage: View {
    let model: ShareModel
    @Environment(\.dismiss) private var dismiss

    public init(model: ShareModel) { self.model = model }

    public var body: some View {
        page
            .task { await model.appear() }
            .onDisappear { model.disappear() }
    }

    #if os(iOS)
    private var page: some View {
        NavigationStack {
            WorkspaceForm {
                Section(L("附近")) {
                    if model.sharing.trouble != nil { trouble } else if model.sharing.devices.isEmpty { nobody }
                    ForEach(model.sharing.devices) { NearbyRow(model: model, device: $0) }
                }
                Section(L("发到别的 App")) {
                    if let error = model.error { Text(error).foregroundStyle(Theme.danger) } else { passphrase }
                    send.disabled(model.parcel == nil)
                }
            }
            .workspacePage()
            .navigationTitle(model.title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button(L("关闭"), systemImage: "xmark") { dismiss() } }
            }
        }
    }
    #else
    private var page: some View {
        VStack(spacing: 0) {
            HStack(spacing: 9) {
                Image(systemName: "square.and.arrow.up").font(.system(size: 17, weight: .medium)).foregroundStyle(Theme.accentText).accessibilityHidden(true)
                Text(model.title).font(.system(size: 16, weight: .semibold)).lineLimit(1).truncationMode(.middle)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 20).frame(height: 58)
            Divider()
            VStack(alignment: .leading, spacing: 8) {
                caption(L("附近"))
                ScrollView {
                    VStack(spacing: 0) {
                        if model.sharing.trouble != nil { trouble.frame(height: 40) } else if model.sharing.devices.isEmpty { nobody.frame(height: 40) }
                        ForEach(model.sharing.devices) { device in
                            if device.id != model.sharing.devices.first?.id { Divider() }
                            NearbyRow(model: model, device: device).frame(minHeight: 46)
                        }
                    }
                    .padding(.horizontal, 12)
                }
                .scrollBounceBehavior(.basedOnSize)
                .frame(height: 152)
                .background(Theme.fill, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                caption(L("发到别的 App")).padding(.top, 10)
                HStack(spacing: 10) {
                    if let error = model.error { Text(error).foregroundStyle(Theme.danger) } else { passphrase }
                    Spacer(minLength: 8)
                    Button(L("复制")) { if let parcel = model.parcel { copy(parcel) } }.disabled(model.parcel == nil)
                    send.disabled(model.parcel == nil)
                }
            }
            .padding(.horizontal, 20).padding(.vertical, 16)
            .frame(maxWidth: .infinity, alignment: .leading).background(Theme.raised)
            Divider()
            HStack {
                Spacer(minLength: 0)
                Button(L("完成")) { dismiss() }.keyboardShortcut(.cancelAction)
            }
            .padding(.horizontal, 16).frame(height: 54)
        }
        .frame(width: 420)
    }

    private func caption(_ text: String) -> some View { Text(text).font(.system(size: 12)).foregroundStyle(Theme.t3) }

    private func copy(_ parcel: ShareModel.Parcel) {
        switch parcel {
        case .text(let text): RivuletViews.copy([text])
        case .file(let file):
            NSPasteboard.general.clearContents()
            NSPasteboard.general.writeObjects([file as NSURL])
        }
    }
    #endif

    @ViewBuilder private var trouble: some View {
        switch model.sharing.trouble {
        case .denied?: ProblemLine.localNetwork
        case .failed?: ProblemLine(text: L("找不了附近的设备"))
        case nil: EmptyView()
        }
    }

    private var nobody: some View {
        HStack {
            Text(L("让对方在「配置」里点「+」，打开「导入」")).foregroundStyle(Theme.t2)
            Spacer(minLength: 8)
            ProgressView().controlSize(HomeMetrics.compact ? .regular : .small)
        }
    }

    private var passphrase: some View {
        VStack(alignment: .leading, spacing: 4) {
            if let passphrase = model.passphrase { CopyLine(text: passphrase) } else { ProgressView().controlSize(.small).frame(height: 22) }
            Text(L("口令另外告诉对方")).font(.footnote).foregroundStyle(Theme.t3)
        }
    }

    @ViewBuilder private var send: some View {
        switch model.parcel {
        case .file(let file)?: ShareLink(item: file) { sendLabel }
        case .text(let text)?: ShareLink(item: text) { sendLabel }
        case nil: Button {} label: { sendLabel }
        }
    }

    @ViewBuilder private var sendLabel: some View {
        if HomeMetrics.compact { Label(L("发送…"), systemImage: "square.and.arrow.up") } else { Text(L("发送…")) }
    }
}

/// A passphrase that a tap copies.
private struct CopyLine: View {
    let text: String
    @State private var copied = false

    var body: some View {
        Button {
            copy([text])
            copied = true
        } label: {
            HStack(spacing: 8) {
                Text(text).font(HomeMetrics.compact ? .title3.monospaced().weight(.medium) : .system(size: 15, weight: .medium, design: .monospaced))
                    .foregroundStyle(Theme.t1).lineLimit(1).minimumScaleFactor(0.7)
                Image(systemName: copied ? "checkmark" : "doc.on.doc").font(.footnote).foregroundStyle(copied ? Theme.ok : Theme.t3)
                    .accessibilityHidden(true)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(text.map(String.init).joined(separator: " ")).accessibilityIdentifier("share-passphrase")
        .accessibilityHint(L("拷贝"))
        .task(id: copied) {
            guard copied else { return }
            try? await Task.sleep(for: .seconds(1.6))
            copied = false
        }
    }
}

/// A device nearby: a tap asks it, and another takes that back.
private struct NearbyRow: View {
    let model: ShareModel
    let device: NearbyDevice

    var body: some View {
        let delivery = model.sharing.deliveries[device.id]
        Button { model.tap(device) } label: {
            HStack(spacing: 12) {
                Image(systemName: DeviceLinks.symbol(device.platform)).font(HomeMetrics.compact ? .title3 : .system(size: 15, weight: .medium))
                    .foregroundStyle(Theme.accent).frame(width: HomeMetrics.compact ? 28 : 20).accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 2) {
                    Text(device.name).foregroundStyle(Theme.t1).lineLimit(1).truncationMode(.middle)
                    if let words = delivery?.words {
                        Text(words).font(HomeMetrics.compact ? .subheadline : .system(size: 11.5)).foregroundStyle(color(delivery)).lineLimit(2)
                    }
                }
                Spacer(minLength: 8)
                switch delivery {
                case .asking?: ProgressView().controlSize(HomeMetrics.compact ? .regular : .small)
                case .waiting(let digits)?:
                    Text(digits).font(.system(HomeMetrics.compact ? .title2 : .title3, design: .monospaced).weight(.semibold)).foregroundStyle(Theme.t1)
                        .fixedSize()
                    Image(systemName: "xmark.circle.fill").foregroundStyle(Theme.t4).accessibilityHidden(true)
                case .sent?: Image(systemName: "checkmark.circle.fill").foregroundStyle(Theme.ok).accessibilityHidden(true)
                default: EmptyView()
                }
            }
            .padding(.vertical, HomeMetrics.compact ? 2 : 6).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityElement(children: .combine)
        .animation(.snappy, value: delivery)
    }

    private func color(_ delivery: Sharing.Delivery?) -> Color {
        if case .failed? = delivery { Theme.reject } else { Theme.t3 }
    }
}
