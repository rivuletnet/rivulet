import CoreImage.CIFilterBuiltins
import RivuletControl
import SwiftUI

/// The code a phone scans, until it does; then who it is and what it may do. Whoever shows the sheet closes the model with it.
public struct PairingSheet: View {
    let model: PairingModel
    @State private var devices: DevicesModel
    @State private var copied = false
    @Environment(\.dismiss) private var dismiss

    public init(model: PairingModel) {
        self.model = model
        _devices = State(initialValue: DevicesModel(calls: LinkCalls(computer: model.store)))
    }

    private var code: LinkCode? {
        if case .waiting(let code) = model.phase { return code }
        return nil
    }
    private var paired: Bool {
        if case .paired = model.phase { return true }
        return false
    }

    public var body: some View {
        VStack(spacing: 0) {
            HStack {
                Image(systemName: "qrcode").font(.system(size: 19, weight: .medium)).foregroundStyle(Theme.accentText)
                    .accessibilityHidden(true)
                Text(TextTable.text(.message, "link_add")).font(.system(size: 16, weight: .semibold))
                Spacer()
            }
            .padding(.horizontal, 20).frame(height: 58)
            Divider()
            content.frame(maxWidth: .infinity, maxHeight: .infinity).background(Theme.raised)
            Divider()
            HStack(spacing: 10) {
                if let code {
                    Button(TextTable.text(.message, "link_copy_code"), systemImage: copied ? "checkmark" : "doc.on.doc") {
                        copy([code.code])
                        copied = true
                    }
                    .buttonStyle(.borderless)
                    .task(id: copied) {
                        guard copied else { return }
                        try? await Task.sleep(for: .seconds(1.4))
                        if !Task.isCancelled { copied = false }
                    }
                }
                Spacer(minLength: 0)
                if paired {
                    Button(L("完成")) { dismiss() }.keyboardShortcut(.defaultAction)
                } else {
                    Button(L("取消")) { dismiss() }.keyboardShortcut(.cancelAction)
                }
            }
            .padding(.horizontal, 16).frame(height: 54)
        }
        .frame(width: 340, height: 410)
        .onChange(of: model.store.links) { model.read() }
    }

    @ViewBuilder private var content: some View {
        switch model.phase {
        case .making:
            ProgressView().controlSize(.small)
        case .waiting(let code):
            VStack(spacing: 16) {
                QRCode(text: code.code)
                if let problem = model.store.links?.listener?.problem {
                    Label(problem.text, systemImage: "exclamationmark.triangle").foregroundStyle(Theme.danger)
                } else {
                    TimelineView(.periodic(from: .now, by: 1)) { time in
                        Text(TextTable.text(.word, "link_pairing.waiting", ["left": PairingModel.left(code, now: time.date)]))
                            .monospacedDigit().foregroundStyle(Theme.t2)
                    }
                }
            }
            .font(.system(size: 13))
        case .paired:
            VStack(spacing: 10) {
                Image(systemName: DeviceLinks.symbol(model.device?.platform ?? .ios)).font(.system(size: 52, weight: .light))
                    .foregroundStyle(Theme.t2).frame(height: 68).accessibilityHidden(true)
                if let name = model.device?.name {
                    Text(name).font(.system(size: 16, weight: .semibold)).lineLimit(1).truncationMode(.middle).padding(.horizontal, 20)
                }
                HStack(spacing: 5) {
                    Image(systemName: "checkmark.circle.fill").foregroundStyle(Theme.ok).accessibilityHidden(true)
                    Text(TextTable.text(.word, "link_pairing.paired")).foregroundStyle(Theme.t2)
                }
                .font(.system(size: 13))
                if let device = model.device { permissions(device).padding(.top, 14) }
            }
        case .ended(let ending):
            again(ending.text, icon: "qrcode", color: Theme.t3, button: TextTable.text(.message, "link_new_code"))
        case .failed(let error):
            again(error, icon: "exclamationmark.triangle", color: Theme.danger, button: TextTable.text(.button, "retry_managed"))
        }
    }

    private func permissions(_ device: LinkedDevice) -> some View {
        VStack(spacing: 0) {
            ForEach([DevicesModel.Permission.follow, .look], id: \.self) { permission in
                if permission == .look { Divider() }
                Toggle(isOn: devices.switched(permission, device)) {
                    Text(permission.title).frame(maxWidth: .infinity, alignment: .leading)
                }
                .toggleStyle(.switch).controlSize(.small).frame(height: 38)
            }
            if let refusal = devices.refusal { ProblemLine(refusal).padding(.top, 8) }
        }
        .font(.system(size: 13)).padding(.horizontal, 28)
    }

    private func again(_ text: String, icon: String, color: Color, button: String) -> some View {
        VStack(spacing: 14) {
            Image(systemName: icon).font(.system(size: 40, weight: .light)).foregroundStyle(color).accessibilityHidden(true)
            Text(text).font(.system(size: 13)).foregroundStyle(Theme.t2).multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
            Button(button) { model.make() }
        }
        .padding(.horizontal, 28)
    }
}

/// `text` as a QR code on white, in the dark too: a camera needs the light around it.
struct QRCode: View {
    let text: String
    @State private var drawn: CGImage?
    @Environment(\.displayScale) private var scale

    var body: some View {
        ZStack {
            if let drawn { Image(decorative: drawn, scale: scale) }
        }
        .frame(width: 220, height: 220)
        .background(Theme.codePaper, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(Theme.line, lineWidth: 1))
        .accessibilityElement().accessibilityLabel(L("二维码"))
        .task(id: Drawing(text: text, scale: scale)) { drawn = Self.image(text, fitting: 204 * scale) }
    }

    private struct Drawing: Equatable {
        let text: String
        let scale: CGFloat
    }

    /// The code at most `side` pixels wide, every module the same whole number of them.
    static func image(_ text: String, fitting side: CGFloat) -> CGImage? {
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(text.utf8)
        filter.correctionLevel = "M"
        guard let code = filter.outputImage else { return nil }
        let module = max(1, (side / code.extent.width).rounded(.down))
        let image = code.samplingNearest().transformed(by: CGAffineTransform(scaleX: module, y: module))
        return CIContext().createCGImage(image, from: image.extent)
    }
}
