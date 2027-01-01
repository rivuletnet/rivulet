import Foundation
import RivuletControl
import RivuletKit

/// The configuration in the App Group container, which the extension runs: what it is,
/// whether the kernel accepts it, and adding one from Files or another app.
/// The extension starts the kernel on ``anchor``; the kernel reads the configuration
/// switched to last instead (``inUse()``), so that is the file shown.
/// The kernel library is linked into the app for the check (the same checks as starting,
/// through `tunPlan`), as on Android.
enum ConfigFile {
    /// What the kernel says about a configuration.
    enum Check: Equatable, Sendable {
        /// It starts; `vpn` says whether it has a `tun` inbound (without one the VPN has
        /// no interface).
        case ok(vpn: Bool, dns: String? = nil)
        case invalid(String)
    }

    /// The file the VPN starts from: where it is, its configuration's name, size and
    /// modification time.
    struct Info: Equatable {
        var file: URL
        var name: String
        var size: Int
        var modified: Date
        /// The paired device's configuration this one follows.
        var follows: FollowSource?
    }

    /// How an import went.
    enum Result: Equatable, Identifiable {
        case imported(name: String)
        case invalid(name: String, reason: String)

        var id: String {
            switch self {
            case .imported(let name), .invalid(let name, _): name
            }
        }
    }

    /// Larger than any configuration.
    static let limit = 16 << 20

    /// The file the extension passes to the kernel.
    static var anchor: URL { SharedPaths.config }

    /// The file the kernel starts from: the configuration switched to last, else ``anchor``.
    static func inUse() -> URL {
        (try? selectedConfig(configPath: anchor.path)).map { URL(fileURLWithPath: $0) } ?? anchor
    }

    /// The app can afford the memory for password derivation. The tunnel can
    /// read the protected cache after the first unlock, including on demand.
    static func prepareKeys() {
        var dir = SharedPaths.cache.appending(path: "tsubasa")
        let fm = FileManager.default
        let attributes: [FileAttributeKey: Any] = [
            .posixPermissions: 0o700, .protectionKey: FileProtectionType.completeUntilFirstUserAuthentication
        ]
        do {
            try fm.createDirectory(at: dir, withIntermediateDirectories: true, attributes: attributes)
            try fm.setAttributes(attributes, ofItemAtPath: dir.path)
            var values = URLResourceValues()
            values.isExcludedFromBackup = true
            try dir.setResourceValues(values)
            prepareVpnKeys(configPath: anchor.path, stateDir: SharedPaths.state.path, cacheDir: SharedPaths.cache.path)
        } catch {
            // Missing keys affect only their nodes. The VPN can still start.
            return
        }
    }

    /// A configuration's name from its file, as the kernel lists it: ``anchor`` comes first and
    /// can have any name.
    static func name(of file: URL) -> String {
        let named = file.standardizedFileURL == anchor.standardizedFileURL ? names().first : nil
        return named ?? file.deletingPathExtension().lastPathComponent
    }

    static func info() -> Info? {
        let file = inUse()
        guard let a = try? FileManager.default.attributesOfItem(atPath: file.path) else { return nil }
        // Reading a large configuration takes a while: only one that may follow.
        let text = (try? String(contentsOf: file, encoding: .utf8)).flatMap { $0.contains("\"follow\"") ? $0 : nil }
        let follow = text.flatMap(ConfigText.parse)?["follow"]
        return Info(
            file: file, name: name(of: file), size: (a[.size] as? Int) ?? 0, modified: (a[.modificationDate] as? Date) ?? .distantPast,
            follows: follow?["device"]?.stringValue.map { FollowSource(device: $0, profile: follow?["profile"]?.stringValue ?? "") })
    }

    /// The configurations there are, as the kernel lists them.
    private static func names() -> [String] { (try? profileNames(configPath: anchor.path)) ?? [] }

    /// Checks the file at `url` with the kernel; the message names it `name`. Blocking.
    static func check(_ file: URL, name: String) -> Check {
        do {
            let state = SharedPaths.state.path
            let vpn = try tunPlan(configPath: file.path, stateDir: state) != nil
            let notice = try checkNetworkDns(configPath: file.path, stateDir: state, hasServerAddresses: false,
                                             supportsQuery: true, hasPhysicalPath: !PhysicalInterfaces.upInterfaces().isEmpty)
            let warning = notice.map { n in
                let reason = ReasonText.text(.dnsSystemResolverUnavailable, ["cause": .string(n.cause)], message: n.code)
                return "\(reason) [\(n.code)] · \(n.facts.joined(separator: PhoneLanguage.listSeparator))"
            }
            return .ok(vpn: vpn, dns: warning)
        } catch {
            if case .Refused? = error as? EmbedError { return .invalid(failure(error).message) }
            // The kernel names the file it read, which may be a scratch copy.
            return .invalid(kernelWords(error).replacingOccurrences(of: file.path, with: name))
        }
    }

    /// A configuration read from Files, a share or AirDrop and checked by the kernel.
    enum Loaded: Sendable {
        /// `skipped`: the parts of another client's configuration that have no counterpart.
        case ok(data: Data, vpn: Bool, skipped: Int)
        case invalid(String)
    }

    /// Reads `source`, converts another client's format, and checks a scratch copy with the
    /// kernel. Blocking.
    static func load(_ source: URL) -> Loaded {
        do {
            let text = try text(of: source)
            if case let ours = checked(Data(text.utf8), name: source.lastPathComponent), case .ok = ours { return ours }
            let profile = try converted(ConfigImportInput(text: text))
            return checked(Data(profile.configText.utf8), name: source.lastPathComponent, skipped: ImportPlan.skippedLines(profile.preview).count)
        } catch {
            return .invalid(failure(error).message)
        }
    }

    /// The text of a file the user chose. Blocking.
    static func text(of source: URL) throws -> String {
        let scoped = source.startAccessingSecurityScopedResource()
        defer { if scoped { source.stopAccessingSecurityScopedResource() } }
        let handle: FileHandle
        do { handle = try FileHandle(forReadingFrom: source) } catch { throw ImportModel.Failure(phoneText("Can’t read the file: \(error.localizedDescription)")) }
        defer { try? handle.close() }
        guard let data = try handle.read(upToCount: limit + 1), data.count <= limit else {
            throw ImportModel.Failure(phoneText("This file is over 16 MB. Choose a smaller configuration file."))
        }
        guard let text = String(data: data, encoding: .utf8) else { throw ImportModel.Failure(phoneText("This isn’t a UTF-8 text file.")) }
        return text
    }

    /// A text or address as a complete configuration of ours, whatever client it is for.
    /// Blocking; an address is downloaded.
    static func converted(_ input: ConfigImportInput) throws -> FirstProfile {
        let payload = try JSONEncoder().encode(input)
        let json = try firstProfile(inputJson: String(decoding: payload, as: UTF8.self))
        let profile = try JSONDecoder().decode(FirstProfile.self, from: Data(json.utf8))
        guard profile.configText.utf8.count <= limit else { throw CocoaError(.fileReadTooLarge) }
        return profile
    }

    /// The words for why `error` stopped a configuration from being read, with the kernel's or
    /// the system's beside them.
    static func failure(_ error: any Error) -> ImportModel.Failure {
        if let failure = error as? ImportModel.Failure { return failure }
        if case .Refused(let json)? = error as? EmbedError,
           let said = try? JSONDecoder().decode(RpcError.self, from: Data(json.utf8)), said.reasonCode != nil {
            return .init(said.reasonText, detail: said.reasonHelp)
        }
        return .init(TextTable.text(.reason, "import.invalid_content"), detail: kernelWords(error))
    }

    /// What the import reads with. The sample downloads nothing: an address with `fail` in it
    /// cannot be reached, any other gives the sample's.
    static func reader(sample: Bool) -> ImportModel.Reader {
        { text, address in
            if sample, let address {
                try await Task.sleep(for: .milliseconds(700))
                if address.contains("fail") {
                    throw ImportModel.Failure(TextTable.text(.reason, "import.download"), detail: "configuration download failed: connect: connection refused")
                }
                return SampleKernel.firstProfile
            }
            return try await Task.detached {
                do {
                    let read = try converted(address.map { ConfigImportInput(url: $0) } ?? ConfigImportInput(text: text))
                    let had = read.preview.fragment
                    guard read.preview.format == .rivulet || !had.nodes.isEmpty || !had.subscriptions.isEmpty else {
                        throw ImportModel.Failure(TextTable.text(.reason, "import.no_nodes"))
                    }
                    return read
                } catch { throw failure(error) }
            }.value
        }
    }

    static func checked(_ data: Data, name: String, skipped: Int = 0) -> Loaded {
        let fm = FileManager.default
        let scratch = fm.temporaryDirectory.appending(path: UUID().uuidString + ".jsonc")
        defer { try? fm.removeItem(at: scratch) }
        do {
            try data.write(to: scratch, options: [.atomic, .completeFileProtection])
            switch check(scratch, name: name) {
            case .invalid(let reason): return .invalid(reason)
            case .ok(let vpn, _): return .ok(data: data, vpn: vpn, skipped: skipped)
            }
        } catch {
            return .invalid(phoneText("Can’t write the temporary file: \(error.localizedDescription)"))
        }
    }
}
