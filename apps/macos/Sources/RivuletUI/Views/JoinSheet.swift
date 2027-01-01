import RivuletControl
import SwiftUI

/// Pairing with the computer that shows a code, and to follow it, the configurations it has;
/// only those for a computer that was paired before.
public struct JoinSheet: View {
    @Bindable var model: JoinModel
    @Environment(\.dismiss) private var dismiss
    @FocusState private var typing: Bool

    public init(model: JoinModel) { self.model = model }

    private var device: LinkedDevice? { model.joined?.device ?? model.paired }

    public var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 9) {
                Image(systemName: device.map { DeviceLinks.symbol($0.platform) } ?? "link")
                    .font(.system(size: 17, weight: .medium)).foregroundStyle(Theme.accentText).accessibilityHidden(true)
                Text(device?.name ?? TextTable.text(.message, "link_enter_code")).font(.system(size: 16, weight: .semibold))
                    .lineLimit(1).truncationMode(.middle)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 20).frame(height: 58)
            Divider()
            Group {
                if let joined = model.joined, model.follows { profiles(joined.profiles) } else if model.paired != nil { reading } else { code }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity).background(Theme.raised)
            Divider()
            HStack(spacing: 10) {
                if model.busy && model.following == nil && model.paired == nil { ProgressView().controlSize(.small) }
                Spacer(minLength: 0)
                Button(model.joined == nil || model.paired != nil ? L("取消") : L("完成")) { dismiss() }.keyboardShortcut(.cancelAction)
                if device == nil {
                    Button(L("配对")) { model.pair() }.keyboardShortcut(.defaultAction).disabled(!model.ready)
                }
            }
            .padding(.horizontal, 16).frame(height: 54)
        }
        .frame(width: 380, height: 330)
        .interactiveDismissDisabled(model.busy)
    }

    private var code: some View {
        VStack(alignment: .leading, spacing: 18) {
            VStack(alignment: .leading, spacing: 6) {
                Text(L("配对码")).font(.system(size: 12)).foregroundStyle(Theme.t3)
                if let code = model.validCode, !typing {
                    HStack(spacing: 8) {
                        GlyphView(.device).foregroundStyle(Theme.t2).accessibilityHidden(true)
                        Text(DeviceLinks.codeDevice(code) ?? L("配对码")).lineLimit(1).truncationMode(.middle)
                        Spacer(minLength: 8)
                        Button(L("清除"), systemImage: "xmark.circle.fill") { model.edit("") }
                            .labelStyle(.iconOnly).buttonStyle(.borderless).foregroundStyle(Theme.t3).disabled(model.busy)
                    }
                    .font(.system(size: 13)).padding(.horizontal, 10).frame(height: 32)
                    .background(Theme.accent.opacity(0.08), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
                } else {
                    HStack(spacing: 8) {
                        TextField(L("配对码"), text: Binding(get: { model.code }, set: { model.edit($0) }), prompt: Text("rivulet://pair"))
                            .labelsHidden().textFieldStyle(.roundedBorder).autocorrectionDisabled().privacySensitive()
                            .focused($typing).onSubmit { typing = false }
                        // The system's: reading the pasteboard any other way asks each time.
                        PasteButton(payloadType: String.self) { texts in
                            guard let text = texts.first else { return }
                            Task { @MainActor in
                                typing = false
                                model.edit(text)
                            }
                        }
                        .labelStyle(.titleOnly)
                    }
                    .frame(height: 32)
                }
            }
            VStack(alignment: .leading, spacing: 6) {
                Text(L("这台 Mac 的名字")).font(.system(size: 12)).foregroundStyle(Theme.t3)
                TextField(L("这台 Mac 的名字"), text: $model.name).labelsHidden().textFieldStyle(.roundedBorder).disabled(model.busy)
            }
            if let error = model.error { ProblemLine(error).font(.system(size: 13)) }
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 20).padding(.top, 18)
    }

    @ViewBuilder private var reading: some View {
        if let error = model.error {
            VStack(spacing: 14) {
                ProblemLine(error).font(.system(size: 13))
                Button(TextTable.text(.button, "retry_managed")) { model.list() }
            }
            .padding(.horizontal, 28)
        } else {
            ProgressView().controlSize(.small)
        }
    }

    private func profiles(_ list: [LinkProfile]) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                if list.isEmpty { Text(L("没有配置")).foregroundStyle(Theme.t3).padding(.vertical, 12) }
                ForEach(list, id: \.name) { profile in
                    LinkProfileRow(profile: profile, busy: model.busy, fetching: model.following == profile.name) { model.follow(profile) }
                        .frame(minHeight: 46)
                    Divider()
                }
                if let error = model.error { ProblemLine(error).font(.system(size: 13)).padding(.top, 12) }
            }
            .padding(.horizontal, 20).padding(.vertical, 6)
        }
        .scrollBounceBehavior(.basedOnSize)
    }
}
