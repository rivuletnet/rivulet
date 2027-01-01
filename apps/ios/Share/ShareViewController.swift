import RivuletControl
import RivuletKit
import SwiftUI
import UIKit
import UniformTypeIdentifiers

/// The share extension, "用 Rivulet 发给…": files shared from another app go to a device of
/// the tailnet through Taildrop. It talks to the kernel in the network extension over the
/// control socket in the App Group container, as the app does; the kernel keeps sending
/// after this sheet closes, since it holds the files open.
final class ShareViewController: UIViewController {
    override func viewDidLoad() {
        super.viewDidLoad()
        TextTable.language = PhoneLanguage.current.rawValue
        let model = ShareModel(items: extensionContext?.inputItems as? [NSExtensionItem] ?? []) { [weak self] in
            self?.extensionContext?.completeRequest(returningItems: nil)
        }
        let host = UIHostingController(rootView: SharePicker(model: model).environment(\.locale, PhoneLanguage.locale))
        addChild(host)
        host.view.frame = view.bounds
        host.view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        view.addSubview(host.view)
        host.didMove(toParent: self)
        Task { await model.load() }
    }
}

@MainActor @Observable
final class ShareModel {
    enum Phase: Equatable {
        case loading
        case ready
        case sending(String)
        case failed(String)
    }

    private(set) var phase = Phase.loading
    /// Endpoints with the devices that can take files now.
    private(set) var endpoints: [TailscaleStatus] = []
    private let items: [NSExtensionItem]
    private let done: () -> Void
    private let connection = RPCConnection(transport: UnixSocketTransport(path: SharedPaths.socket.path))

    init(items: [NSExtensionItem], done: @escaping () -> Void) {
        self.items = items
        self.done = done
    }

    var fileCount: Int { items.reduce(0) { $0 + ($1.attachments?.count ?? 0) } }

    func load() async {
        await connection.start()
        do {
            let all = try await withTimeout { [connection] in try await connection.call(Methods.tailscaleStatus, TailscaleQuery()) }
            endpoints = all.filter { $0.state == .running }
            phase = .ready
        } catch {
            phase = .failed(phoneText("Can’t reach Rivulet. Make sure the VPN is running and your configuration includes a Tailscale endpoint."))
        }
    }

    func targets(_ ts: TailscaleStatus) -> [TailscalePeer] {
        ts.peers.filter { $0.taildropTarget == true }.sorted(by: TailscalePeer.listOrder)
    }

    /// Copies the shared files out of the providers (their URLs last only inside the
    /// callback), opens each and hands it to the kernel.
    func send(to peer: TailscalePeer, tag: String) {
        phase = .sending(phoneText("Sending to Rivulet…"))
        Task {
            do {
                let files = try await Self.copies(of: items)
                defer { for f in files { try? FileManager.default.removeItem(at: f) } }
                for (i, file) in files.enumerated() {
                    phase = .sending(phoneText("Sending to Rivulet (\(i + 1)/\(files.count))…"))
                    let handle = try FileHandle(forReadingFrom: file)
                    defer { try? handle.close() }
                    let id = "share-" + UUID().uuidString.replacingOccurrences(of: "-", with: "").prefix(16)
                    _ = try await connection.call(
                        Methods.tailscaleFileSend, TaildropSend(filename: file.lastPathComponent, id: id, name: tag, target: peer.id),
                        passing: handle.fileDescriptor, timeout: .seconds(30))
                }
                await connection.stop()
                done()
            } catch {
                phase = .failed(phoneText("Failed to send: \(error.localizedDescription)"))
            }
        }
    }

    func cancel() {
        Task { await connection.stop() }
        done()
    }

    private static func copies(of items: [NSExtensionItem]) async throws -> [URL] {
        let dir = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        var out: [URL] = []
        for provider in items.flatMap({ $0.attachments ?? [] }) {
            let type = provider.registeredContentTypes.first { $0.conforms(to: .data) || $0.conforms(to: .item) } ?? .item
            let url: URL = try await withCheckedThrowingContinuation { done in
                _ = provider.loadFileRepresentation(for: type, openInPlace: false) { url, _, error in
                    guard let url else {
                        done.resume(throwing: error ?? CocoaError(.fileReadUnknown))
                        return
                    }
                    let copy = dir.appending(path: url.lastPathComponent)
                    do {
                        try FileManager.default.copyItem(at: url, to: copy)
                        done.resume(returning: copy)
                    } catch {
                        done.resume(throwing: error)
                    }
                }
            }
            out.append(url)
        }
        return out
    }

    /// The control socket answers at once when the VPN runs; otherwise the call would wait.
    private func withTimeout<T: Sendable>(_ body: @escaping @Sendable () async throws -> T) async throws -> T {
        try await withThrowingTaskGroup(of: T.self) { group in
            group.addTask { try await body() }
            group.addTask {
                try await Task.sleep(for: .seconds(3))
                throw CancellationError()
            }
            let first = try await group.next()!
            group.cancelAll()
            return first
        }
    }
}

struct SharePicker: View {
    let model: ShareModel

    var body: some View {
        NavigationStack {
            Group {
                switch model.phase {
                case .loading:
                    ProgressView(phoneText("Connecting to Rivulet…"))
                case .sending(let text):
                    ProgressView(text)
                case .failed(let text):
                    ContentUnavailableView(phoneText("Can’t send"), systemImage: "exclamationmark.triangle", description: Text(text))
                case .ready:
                    list
                }
            }
            .navigationTitle(model.fileCount > 1 ? phoneText("Send \(model.fileCount) files to…") : phoneText("Send via Rivulet…"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(phoneText("Cancel")) { model.cancel() }
                }
            }
        }
    }

    @ViewBuilder
    private var list: some View {
        let any = model.endpoints.contains { !model.targets($0).isEmpty }
        if !any {
            ContentUnavailableView(
                phoneText("No devices available"), systemImage: AppObject.device.glyph.symbol ?? "",
                description: Text(phoneText("Only online devices on the same account can receive files.")))
        } else {
            List {
                ForEach(model.endpoints, id: \.name) { ts in
                    Section(model.endpoints.count > 1 ? ts.name : phoneText("Devices")) {
                        ForEach(model.targets(ts), id: \.id) { p in
                            Button {
                                model.send(to: p, tag: ts.name)
                            } label: {
                                Label {
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(shortTailnetName(p.name, suffix: ts.magicDnsSuffix))
                                        Text(PeerText.osName(p.os)).font(.caption).foregroundStyle(.secondary)
                                    }
                                } icon: {
                                    Image(systemName: PeerText.symbol(os: p.os))
                                }
                            }
                            .tint(.primary)
                        }
                    }
                }
            }
        }
    }
}
