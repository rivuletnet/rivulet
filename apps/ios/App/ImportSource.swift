import AVFoundation
import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI
import UniformTypeIdentifiers

/// Where a configuration comes from, in the guide and in the import's sheet: an address or
/// text typed, pasted or scanned, a file, or another computer. An address that arrives whole is
/// read at once; what is typed waits for ``ImportBar``.
struct ImportSource: View {
    @Bindable var model: ImportModel
    let sharing: Sharing
    /// Opens the pairing page, with the code that was scanned, if one was.
    let pair: (String) -> Void
    @State private var picking = false
    @FocusState private var typing: Bool

    var body: some View {
        Section {
            if let sealed = model.sealed {
                PassphraseField(Bindable(sealed).passphrase, open: model.previewInput, clear: model.giveUpSealed).frame(minHeight: 32)
            } else {
                AddressInput(title: phoneText("Subscription URL or node link"), text: $model.input, typing: $typing, id: "first-profile-input", found: take)
                    // The keyboard's own paste brings an address in one piece too.
                    .onChange(of: model.input) { old, new in
                        if new.count - old.count > 8, Self.readsAtOnce(new) { read() }
                    }
            }
            if let error = model.sealed?.error ?? model.error { FailureLine(text: error, detail: model.detail) }
        }
        .disabled(model.busy)
        Section {
            row(phoneText("Choose a file"), glyph: "folder") {
                typing = false
                picking = true
            }
            // What another device has is a configuration of its own.
            if model.into == nil {
                row(TextTable.text(.message, "guide_follow"), glyph: AppObject.followedConfig.glyph) {
                    typing = false
                    pair("")
                }
            }
        } footer: {
            if model.into == nil { NearbyLine(sharing) }
        }
        .disabled(model.busy)
        // JSONC has no type of its own, and other clients have names of their own (`.conf`).
        .fileImporter(isPresented: $picking, allowedContentTypes: [.data]) { result in
            if case .success(let file) = result { model.previewFile(file) }
        }
    }

    private func row(_ title: String, glyph: Glyph, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack {
                Label(title, glyph: glyph)
                Spacer(minLength: 8)
                Image(systemName: "chevron.right").font(.footnote.weight(.semibold)).foregroundStyle(.tertiary).accessibilityHidden(true)
            }
            .frame(minHeight: 32).contentShape(Rectangle())
        }
        .tint(.primary)
    }

    private func read() {
        typing = false
        model.previewInput()
    }

    /// What came whole, from the pasteboard or the camera.
    private func take(_ text: String) {
        if DeviceLinks.code(text) != nil { return pair(text) }
        // Changing the field reads an address by itself, unless it was there already.
        let same = model.input == text
        model.input = text
        if same || !model.busy, Self.readsAtOnce(text) { model.previewInput() }
    }

    /// What says by itself what it is.
    private static func readsAtOnce(_ text: String) -> Bool { ImportModel.address(text) != nil || ShareSealed.isIn(text) }
}

/// The system paste button can be in a different language from the scanner button.
struct InputActions<Content: View>: View {
    @ViewBuilder let content: () -> Content

    var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 12, content: content).fixedSize(horizontal: true, vertical: false)
            VStack(alignment: .leading, spacing: 12, content: content)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .buttonStyle(.borderedProminent).buttonBorderShape(.capsule).labelStyle(.titleAndIcon).tint(Theme.accent)
    }
}

/// The address of a subscription wherever one is asked for: in plain sight, typed, pasted or
/// scanned. What comes whole goes to `found`.
struct AddressInput: View {
    let title: String
    @Binding var text: String
    let typing: FocusState<Bool>.Binding
    let id: String
    let found: (String) -> Void
    @State private var scanning = false
    @State private var refused = false
    @State private var cameraFailed = false
    static let sample = "https://sub.example.com/clash"

    var body: some View {
        if scanning {
            CodeScanner(sample: Screenshot.camera == "url" ? Self.sample : SampleKernel.pairingCode, found: scanned) {
                scanning = false
                cameraFailed = true
            }
            .aspectRatio(1, contentMode: .fit)
            .clipShape(RoundedRectangle(cornerRadius: 12))
            .listRowInsets(EdgeInsets(top: 12, leading: 12, bottom: 12, trailing: 12))
        } else {
            TextField(title, text: $text, axis: .vertical)
                .lineLimit(1...5).textInputAutocapitalization(.never).autocorrectionDisabled()
                .keyboardType(.URL).privacySensitive()
                .focused(typing)
                .frame(minHeight: 32)
                .accessibilityIdentifier(id)
        }
        InputActions {
            // The system's: reading the pasteboard any other way asks each time.
            PasteButton(supportedContentTypes: [.url, .plainText]) { providers in
                guard let provider = providers.first else { return }
                Self.text(of: provider) { text in take(text) }
            }
            if scanning {
                Button(phoneText("Stop scanning")) { scanning = false }.fixedSize()
            } else {
                Button(action: scan) {
                    // A form would set a label's symbol apart.
                    HStack(spacing: 5) {
                        Image(systemName: "qrcode.viewfinder")
                        Text(phoneText("Scan QR code"))
                    }
                }
                .fixedSize()
                .accessibilityElement(children: .combine)
            }
        }
        .listRowSeparator(.hidden, edges: .top)
        if refused { ProblemLine(text: phoneText("Camera access denied"), settings: .app) }
        if cameraFailed { ProblemLine(text: phoneText("Can’t open the camera")) }
    }

    private func take(_ text: String) {
        typing.wrappedValue = false
        scanning = false
        found(text)
    }

    private func scanned(_ text: String) {
        guard scanning else { return }
        take(text)
    }

    private func scan() {
        typing.wrappedValue = false
        refused = false
        cameraFailed = false
        if let stand = Screenshot.camera {
            scanning = stand != "refused"
            refused = !scanning
            return
        }
        Task {
            scanning = await AVCaptureDevice.requestAccess(for: .video)
            refused = !scanning
        }
    }

    private static func text(of provider: NSItemProvider, _ found: @escaping @MainActor (String) -> Void) {
        if provider.canLoadObject(ofClass: URL.self) {
            _ = provider.loadObject(ofClass: URL.self) { url, _ in
                guard let text = url?.absoluteString else { return }
                Task { @MainActor in found(text) }
            }
        } else {
            _ = provider.loadObject(ofClass: String.self) { text, _ in
                guard let text else { return }
                Task { @MainActor in found(text) }
            }
        }
    }
}

/// What went wrong in a line, and what the kernel or the system said of it for whoever asks.
struct FailureLine: View {
    let text: String
    var detail: String?

    var body: some View {
        HStack(alignment: .firstTextBaseline) {
            Text(text).foregroundStyle(Theme.danger).fixedSize(horizontal: false, vertical: true)
            if let detail, detail != text {
                Spacer(minLength: 8)
                HelpTip(detail).frame(minWidth: 44, minHeight: 32)
            }
        }
    }
}

/// The one thing to do next, along the foot of the page and over the keyboard. While it is
/// being done it says so in the same place, with the way to give it up.
struct MainButton: View {
    let title: String
    var working: String?
    /// What it came to, once it is done.
    var done: String?
    var enabled = true
    var cancel: (() -> Void)?
    let action: () -> Void

    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let words = done ?? working
        ZStack {
            Button(action: action) {
                ZStack { if words == nil { line { Text(title).fontWeight(.semibold) } } }
                    .frame(maxWidth: .infinity, minHeight: 36).clipped()
            }
            .buttonStyle(.glassProminent).buttonBorderShape(.capsule)
            .disabled(!enabled && words == nil)
            .opacity(words == nil ? 1 : 0).allowsHitTesting(words == nil).accessibilityHidden(words != nil)
            HStack(spacing: 10) {
                ZStack {
                    if let words {
                        line {
                            if done == nil { ProgressView() } else { Image(systemName: "checkmark").fontWeight(.semibold).foregroundStyle(Theme.ok) }
                            Text(words).foregroundStyle(done == nil ? Theme.t2 : Theme.t1)
                        }.id(words)
                    }
                }
                if let cancel {
                    Spacer(minLength: 8)
                    Button(phoneText("Cancel"), action: cancel).font(.body.weight(.medium)).frame(minWidth: 44, minHeight: 44)
                        .contentShape(Rectangle())
                }
            }
            .padding(.horizontal, 20).frame(maxWidth: .infinity, minHeight: 50)
            .clipShape(Capsule())
            .workspaceGlass(Capsule())
            .opacity(words == nil ? 0 : 1).allowsHitTesting(words != nil).accessibilityHidden(words == nil)
        }
        .animation(reduceMotion ? nil : .smooth(duration: 0.24), value: words)
        .frame(maxWidth: 520).padding(.horizontal, 20).padding(.vertical, 8)
        .frame(maxWidth: .infinity)
        // What scrolls under it ends above it, not in the gap below.
        .background {
            let page = Theme.overviewBase
            VStack(spacing: 0) {
                LinearGradient(colors: [page.opacity(0), page], startPoint: .top, endPoint: .bottom).frame(height: 28)
                page
            }
            .padding(.top, -16).ignoresSafeArea().allowsHitTesting(false).accessibilityHidden(true)
        }
    }

    /// One line pushes the other out, so that the two are never read through each other.
    private func line(@ViewBuilder _ content: () -> some View) -> some View {
        HStack(spacing: 10, content: content).lineLimit(1).minimumScaleFactor(0.7).frame(minHeight: 36)
            .transition(.push(from: .bottom))
    }
}

/// What was read, before it is a configuration here: its name, what it holds and what of it is
/// left out.
struct ReadCard: View {
    let object: AppObject
    let name: String
    var contents: String?
    var skipped: [ImportPlan.SkippedLine] = []
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        HStack(spacing: 12) {
            if !typeSize.isAccessibilitySize {
                GlyphView(object).font(.title2).foregroundStyle(Theme.accent).frame(width: 30).accessibilityHidden(true)
            }
            VStack(alignment: .leading, spacing: 3) {
                Text(name).fontWeight(.medium).lineLimit(2).truncationMode(.middle)
                if let contents { Text(contents).font(.subheadline).foregroundStyle(.secondary).monospacedDigit() }
            }
        }
        .padding(.vertical, 6)
        .accessibilityElement(children: .combine)
        if !skipped.isEmpty {
            DisclosureGroup(phoneText("Skipped: \(skipped.count)")) {
                ForEach(skipped.indices, id: \.self) { i in
                    let line = skipped[i]
                    VStack(alignment: .leading, spacing: 2) {
                        Text(line.name).font(.subheadline).lineLimit(2).truncationMode(.middle)
                        Text("\(line.kind) · \(line.reason)").font(.caption).foregroundStyle(.secondary)
                    }
                }
            }
            .tint(Theme.t3)
        }
    }

    init(object: AppObject, name: String, contents: String? = nil, skipped: [ImportPlan.SkippedLine] = []) {
        self.object = object
        self.name = name
        self.contents = contents
        self.skipped = skipped
    }

    init(_ model: ImportModel, _ read: FirstProfile) {
        let address = model.file == nil ? ImportModel.address(model.origin) : nil
        self.init(
            object: address == nil ? .config : .subscription,
            name: read.name ?? model.file?.lastPathComponent ?? address.map(Ownership.host) ?? (read.nodesOnly ? TextTable.text(.objectKind, "node") : phoneText("Configuration")),
            contents: ProfileWords.contents(read, nodesOnly: model.into != nil),
            skipped: ImportPlan.skippedLines(read.preview, nodesOnly: model.into != nil))
    }
}

/// Adding a configuration to those there are, or nodes to one of them.
struct ImportPage: View {
    let app: AppModel
    @Bindable var model: ImportModel
    /// Opens the pairing page once this one is gone.
    let pair: (String) -> Void
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            WorkspaceForm { ImportSource(model: model, sharing: app.window.sharing, pair: pair) }
                .receivesNearby(app.window.sharing, on: model.into == nil)
                .workspacePage()
                .scrollDismissesKeyboard(.interactively)
                .safeAreaInset(edge: .bottom, spacing: 0) {
                    MainButton(
                        title: phoneText("Continue"), working: model.busy ? phoneText("Reading…") : nil, enabled: model.canPreview, cancel: model.cancel, action: model.previewInput)
                }
                .navigationTitle(model.heading)
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) { Button(phoneText("Close"), systemImage: "xmark") { dismiss() } }
                }
                .navigationDestination(isPresented: Binding(get: { model.preview != nil }, set: { if !$0 { model.back() } })) {
                    ImportReview(model: model)
                }
        }
        .overlay(alignment: .bottom) { SaidLayer(said: app.window.said) }
        .interactiveDismissDisabled(model.busy || model.preview != nil)
        .onDisappear { model.cancel() }
        .onChange(of: model.done) { _, done in
            guard done else { return }
            guard let name = model.created, let said = model.said else { return app.window.closeImport() }
            dismiss()
            app.arrived(name, said, over: model.replaced)
        }
    }
}

private struct ImportReview: View {
    @Bindable var model: ImportModel
    /// The page keeps what it says while it slides away.
    @State private var shown: FirstProfile?

    var body: some View {
        WorkspaceForm {
            if let read = model.profile ?? shown {
                Section { ReadCard(model, read) }
                if case .nodes? = model.preview, !model.there {
                    Section {
                        Picker(phoneText("Add to"), selection: $model.group) {
                            ForEach(model.groupChoices, id: \.self) { Text($0).tag($0) }
                        }
                    }
                }
            }
            if let error = model.error { Section { FailureLine(text: error, detail: model.detail) } }
        }
        .disabled(model.busy)
        .workspacePage()
        .safeAreaInset(edge: .bottom, spacing: 0) {
            MainButton(title: model.into == nil ? phoneText("Import") : phoneText("Add node"), working: model.busy ? (model.into == nil ? phoneText("Importing…") : phoneText("Adding…")) : nil, action: model.apply)
        }
        .navigationTitle(model.heading)
        .navigationBarTitleDisplayMode(.inline)
        .navigationBarBackButtonHidden(model.busy)
        .onAppear { shown = model.profile }
        .takeoverConfirmation(store: model.store, sheet: true)
    }
}
