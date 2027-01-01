import Foundation
import RivuletControl

/// The helper prepares a complete configuration. The preview is for display only:
/// rebuilding the file from the fragment would discard comments and endpoints.
public struct FirstProfile: Decodable, Sendable {
    public let configText: String
    public let preview: ConfigImportPreview
    public let nodesOnly: Bool
    /// What the provider calls it, or its host; only for one from an address.
    public var name: String?
    /// What was downloaded, for the service to start with. It may hold secrets.
    public var download: String?

    private enum CodingKeys: String, CodingKey {
        case configText = "config_text", preview, nodesOnly = "nodes_only", name, download
    }
}

#if os(macOS)
extension FirstProfile {
    public enum Source: Sendable {
        case text(String), file(URL), existing(String), example(String)

        var path: String? {
            switch self {
            case .text: nil
            case .file(let url): url.path
            case .existing(let path), .example(let path): path
            }
        }

        /// What a configuration from a file is called.
        var fileName: String? {
            if case .file(let url) = self { return ImportPlan.profileName(for: url, taken: []) }
            return nil
        }

        public var remote: Bool {
            if case .text(let text) = self { return ImportModel.address(text) != nil }
            return false
        }

        func input() throws -> ConfigImportInput {
            switch self {
            case .text(let text):
                if let url = ImportModel.address(text) { return ConfigImportInput(url: url) }
                return ConfigImportInput(text: text)
            default:
                guard let path, let handle = FileHandle(forReadingAtPath: path) else { throw Failure.file }
                defer { try? handle.close() }
                let max = 32 << 20
                guard let data = try handle.read(upToCount: max + 1), data.count <= max,
                    let text = String(data: data, encoding: .utf8) else { throw Failure.file }
                return ConfigImportInput(text: text)
            }
        }
    }

    public enum Failure: LocalizedError {
        case file, helper, invalid
        /// In the words for the kernel's reason.
        case said(String)

        var words: String {
            switch self {
            case .file: L("文件无法读取。请选用不超过 32 MiB 的 UTF-8 文本。")
            case .helper: L("没能运行随 App 安装的程序")
            case .invalid: TextTable.text(.reason, "import.invalid_content")
            case .said(let words): words
            }
        }

        public var errorDescription: String? { words }
    }

    /// Never surface what the helper says as it is: the converted file and parse errors may hold
    /// secrets. The words for the reason it gives name at most a line and a setting.
    public static func read(_ source: Source, kernel: String) async throws -> FirstProfile {
        let run = try await Helper.run(kernel, ["config", "import", "--first-profile", "--json", "-"], input: JSONEncoder().encode(source.input()))
        guard run.succeeded else {
            guard let error = (try? JSONDecoder().decode(Refusal.self, from: run.error))?.error, error.reasonCode != nil else { throw Failure.invalid }
            throw Failure.said(error.reasonText)
        }
        guard let profile = try? JSONDecoder().decode(FirstProfile.self, from: run.output) else { throw Failure.invalid }
        return profile
    }

    /// What the helper prints when it fails.
    private struct Refusal: Decodable { let error: RpcError }

    /// The existing service installer copies a path with the user's rights. Keep
    /// the files private, and only for the duration of that copy.
    @MainActor func withFiles<T>(_ copy: (_ config: String, _ download: String?) async throws -> T) async throws -> T {
        let fm = FileManager.default
        let dir = fm.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try fm.createDirectory(at: dir, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
        defer { try? fm.removeItem(at: dir) }
        func file(_ name: String, _ text: String) throws -> String {
            let path = dir.appendingPathComponent(name).path
            guard fm.createFile(atPath: path, contents: Data(text.utf8), attributes: [.posixPermissions: 0o600])
            else { throw Failure.file }
            return path
        }
        return try await copy(file("config.jsonc", configText), download.map { try file("download.json", $0) })
    }

    /// Keep companion files when adopting an existing native configuration.
    /// Check that the directory still contains the configuration that was reviewed.
    @MainActor public func install(_ source: Source, service: ServiceController) async throws -> Bool {
        guard !service.hasConfig else { throw Failure.file }
        if case .existing(let path) = source, preview.format == .rivulet, !nodesOnly {
            guard try Data(contentsOf: URL(fileURLWithPath: path)) == Data(configText.utf8) else { throw Failure.file }
            return await service.setUpConfig(.directory((path as NSString).deletingLastPathComponent))
        }
        if case .example(let path) = source { return await service.setUpConfig(.example(path)) }
        return try await withFiles { path, download in
            guard service.env.check(path) == nil else { throw Failure.invalid }
            return await service.setUpConfig(.file(path), name: name ?? source.fileName, download: download)
        }
    }
}
#endif
