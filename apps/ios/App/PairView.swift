import AVFoundation
import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI
import VisionKit

/// Pairing with the device that shows a code, and to follow it, the configurations it has.
struct PairView: View {
    @Bindable var model: JoinModel
    @Environment(\.dismiss) private var dismiss
    @FocusState private var typing: Bool

    var body: some View {
        NavigationStack {
            WorkspaceForm {
                if let joined = model.joined, model.follows {
                    Section("跟随配置") {
                        if joined.profiles.isEmpty { Text("没有配置").foregroundStyle(.secondary) }
                        ForEach(joined.profiles, id: \.name) { p in
                            LinkProfileRow(profile: p, busy: model.busy, fetching: model.following == p.name) { model.follow(p) }
                        }
                    }
                } else {
                    code
                    Section("这台 \(UIDevice.current.model) 的名字") {
                        TextField("名字", text: $model.name).autocorrectionDisabled().disabled(model.busy)
                            .accessibilityIdentifier("pair-name")
                    }
                }
                if model.error != nil || model.cameraRefused {
                    Section {
                        if model.cameraRefused { ProblemLine(text: "没有相机权限", settings: .app) }
                        if let error = model.error { ProblemLine(error) }
                        if model.localNetworkDenied { ProblemLine(text: TextTable.text(.message, "local_network"), settings: .app) }
                    }
                }
            }
            .workspacePage()
            .navigationTitle(model.joined?.device.name ?? "配对")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("关闭", systemImage: "xmark") { dismiss() } }
                if model.joined == nil {
                    ToolbarItem(placement: .confirmationAction) {
                        if model.busy {
                            ProgressView()
                        } else {
                            Button("配对") {
                                typing = false
                                model.pair()
                            }
                            .disabled(!model.ready)
                        }
                    }
                }
            }
        }
        .interactiveDismissDisabled(model.busy)
    }

    private var code: some View {
        Section {
            if model.scanning {
                CodeScanner(sample: SampleKernel.pairingCode, found: model.scanned) { model.cameraFailed() }
                    .aspectRatio(1, contentMode: .fit)
                    .clipShape(RoundedRectangle(cornerRadius: 12))
                    .listRowInsets(EdgeInsets(top: 12, leading: 12, bottom: 12, trailing: 12))
            } else if let code = model.validCode, !typing {
                // While it is typed the start of a code already looks like one.
                HStack {
                    Label(DeviceLinks.codeDevice(code) ?? "配对码", object: .device).lineLimit(1)
                    Spacer(minLength: 8)
                    Button("清除", systemImage: "xmark.circle.fill") { model.edit("") }
                        .labelStyle(.iconOnly).buttonStyle(.borderless).foregroundStyle(Theme.t3)
                        .disabled(model.busy)
                }
            } else {
                TextField("配对码", text: Binding(get: { model.code }, set: { model.edit($0) }), prompt: Text("rivulet://pair"), axis: .vertical)
                    .lineLimit(1...3).keyboardType(.URL).textInputAutocapitalization(.never).autocorrectionDisabled()
                    .focused($typing).privacySensitive()
                    .accessibilityIdentifier("pair-code")
            }
            HStack(spacing: 12) {
                // The system's: reading the pasteboard any other way asks each time.
                PasteButton(payloadType: String.self) { texts in
                    guard let text = texts.first else { return }
                    Task { @MainActor in
                        typing = false
                        model.stopScanning()
                        model.edit(text)
                    }
                }
                .disabled(model.busy)
                if model.scanning {
                    Button("停止扫码") { model.stopScanning() }
                } else {
                    Button(action: scan) {
                        // A form would set a label's symbol apart.
                        HStack(spacing: 5) {
                            Image(systemName: "qrcode.viewfinder")
                            Text("扫码")
                        }
                    }
                    .disabled(model.busy).accessibilityElement(children: .combine)
                }
                Spacer(minLength: 0)
            }
            .buttonStyle(.borderedProminent).buttonBorderShape(.capsule).labelStyle(.titleAndIcon).tint(Theme.accent)
        } header: {
            Text("配对码")
        } footer: {
            Text("在电脑上打开 Rivulet 的「设置 › 设备」，点「添加设备」里的「显示配对码」。")
        }
    }

    private func scan() {
        typing = false
        if let stand = Screenshot.camera { return model.camera(stand != "refused") }
        Task { model.camera(await AVCaptureDevice.requestAccess(for: .video)) }
    }
}

/// What the back camera sees: the text of each code in it is `found`.
struct CodeScanner: View {
    /// What a tap reads in the Simulator, which has no camera.
    let sample: String
    let found: @MainActor (String) -> Void
    let failed: @MainActor () -> Void

    var body: some View {
        if Screenshot.camera != nil {
            Button { found(sample) } label: { Rectangle().fill(Theme.templateInk) }
                .buttonStyle(.plain).accessibilityLabel("相机")
        } else {
            LiveScanner(found: found, failed: failed)
        }
    }
}

private struct LiveScanner: UIViewControllerRepresentable {
    let found: @MainActor (String) -> Void
    let failed: @MainActor () -> Void

    func makeCoordinator() -> Coordinator { Coordinator(found: found, failed: failed) }

    func makeUIViewController(context: Context) -> DataScannerViewController {
        let scanner = DataScannerViewController(recognizedDataTypes: [.barcode(symbologies: [.qr])], isHighlightingEnabled: true)
        scanner.delegate = context.coordinator
        return scanner
    }

    func updateUIViewController(_ scanner: DataScannerViewController, context: Context) {
        guard !scanner.isScanning, !context.coordinator.failed else { return }
        do {
            guard DataScannerViewController.isSupported else { throw DataScannerViewController.ScanningUnavailable.unsupported }
            try scanner.startScanning()
        } catch { context.coordinator.fail() }
    }

    static func dismantleUIViewController(_ scanner: DataScannerViewController, coordinator: Coordinator) { scanner.stopScanning() }

    @MainActor final class Coordinator: NSObject, DataScannerViewControllerDelegate {
        let found: @MainActor (String) -> Void
        let cannot: @MainActor () -> Void
        private(set) var failed = false

        init(found: @escaping @MainActor (String) -> Void, failed: @escaping @MainActor () -> Void) {
            self.found = found
            cannot = failed
        }

        /// Not while the view is being drawn.
        func fail() {
            failed = true
            Task { cannot() }
        }

        func dataScanner(_ scanner: DataScannerViewController, didAdd added: [RecognizedItem], allItems: [RecognizedItem]) { read(added) }
        func dataScanner(_ scanner: DataScannerViewController, didUpdate updated: [RecognizedItem], allItems: [RecognizedItem]) { read(updated) }
        func dataScanner(_ scanner: DataScannerViewController, becameUnavailableWithError error: DataScannerViewController.ScanningUnavailable) { fail() }

        private func read(_ items: [RecognizedItem]) {
            for case .barcode(let code) in items { if let text = code.payloadStringValue { found(text) } }
        }
    }
}
