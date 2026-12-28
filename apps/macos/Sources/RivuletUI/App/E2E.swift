import AppKit
import Foundation

/// For the end-to-end test of the start path in the macOS VM (`Tests/e2e-service.sh`): the
/// administrator prompt replaced by `sudo`, and the app driven through files instead of
/// the screen. Only active with the launch flags below; nothing of it runs otherwise.
///
/// - `-e2eAdminRunner sudo`: run the service commands with `sudo` (`-A` when
///   `SUDO_ASKPASS` is set, else `-n`) instead of the administrator prompt.
/// - `-e2eControl <dir>`: read commands from `<dir>/command` (lines `<n> <command>`, done
///   once each, in order) and write the app's state to `<dir>/status.json` twice a second.
///   Commands: `setup-existing`, `setup-example`, `on`, `off`, `update-kernel`,
///   `restart-kernel`, `quit`.
/// - `-e2eHeadless YES`: only the app's core, without the menu bar and windows, for a VM
///   without a login session.
public struct SudoAdmin: AdminRunner {
    /// How many commands ran as root: the test checks which steps asked for the password.
    @MainActor public static var runs = 0

    public init() {}

    public func run(_ command: String, to purpose: String) async -> Result<Void, ServiceError> {
        Self.runs += 1
        return await Task.detached { Self.execute(command) }.value
    }

    private nonisolated static func execute(_ command: String) -> Result<Void, ServiceError> {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/usr/bin/sudo")
        let askpass = ProcessInfo.processInfo.environment["SUDO_ASKPASS"] != nil
        p.arguments = [askpass ? "-A" : "-n", "/bin/sh", "-c", command]
        let err = Pipe()
        p.standardError = err
        p.standardOutput = FileHandle.nullDevice
        do { try p.run() } catch { return .failure(ServiceError(error.localizedDescription)) }
        let data = err.fileHandleForReading.readDataToEndOfFile()
        p.waitUntilExit()
        if p.terminationStatus == 0 { return .success(()) }
        let text = String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
        return .failure(ServiceError(text.isEmpty ? "exit \(p.terminationStatus)" : text))
    }
}

@MainActor
public final class E2EDriver {
    let dir: URL
    let store: KernelStore
    var done = 0
    var last = ""
    var timer: Timer?

    public init(dir: String, store: KernelStore) {
        self.dir = URL(fileURLWithPath: dir)
        self.store = store
    }

    public func start() {
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        timer = Timer.scheduledTimer(withTimeInterval: 0.5, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.tick() }
        }
    }

    func tick() {
        if let text = try? String(contentsOf: dir.appending(path: "command"), encoding: .utf8) {
            for line in text.split(separator: "\n") {
                let parts = line.split(separator: " ", maxSplits: 1).map(String.init)
                guard parts.count == 2, let n = Int(parts[0]), n > done else { continue }
                done = n
                last = parts[1]
                perform(parts[1])
            }
        }
        writeStatus()
    }

    func perform(_ command: String) {
        guard let service = store.service else { return }
        switch command {
        case "setup-existing":
            if let existing = service.env.existingConfig() {
                let guide = service.firstRun
                guide.preview(.existing(existing), service: service)
                Task {
                    while guide.loading { try? await Task.sleep(for: .milliseconds(50)) }
                    if guide.step == .review { guide.install(service) }
                }
            }
        case "setup-example":
            if let example = service.env.example { Task { await service.setUpConfig(.example(example)) } }
        case "on": service.set(true)
        case "off": service.set(false)
        case "update-kernel": service.updateKernel(config: store.configPath)
        case "restart-kernel": service.restartKernel(config: store.configPath)
        case "uninstall": Task { _ = await service.uninstall(deleting: false) }
        case "uninstall-all": Task { _ = await service.uninstall(deleting: true) }
        case "quit":
            writeStatus()
            exit(0)
        default: break
        }
    }

    func writeStatus() {
        let service = store.service
        let upgrade: String =
            switch service?.upgrade {
            case .running?: "running"
            case .done(let b)?: "done \(b)"
            case .failed(let m)?: "failed \(m)"
            case nil: ""
            }
        let status: [String: Any] = [
            "done": done, "last": last,
            "state": service.map { "\($0.state)" } ?? "none",
            "busy": service?.busy ?? false,
            "connected": store.status.isOpen,
            "kernel_build": store.kernelBuild ?? "",
            "bundled_build": service?.env.bundledBuild ?? "",
            "has_config": service?.hasConfig ?? false,
            "needs_config": service?.needsConfig ?? false,
            "admin_mode": service?.adminMode ?? false,
            "kernel_update": service?.kernelUpdate ?? "",
            "upgrade": upgrade,
            "message": service?.note ?? "",
            "failure": service?.failure?.detail ?? "",
            "pid": store.info?.pid ?? 0,
            "standby": store.standby,
            "admin_runs": SudoAdmin.runs,
        ]
        if let data = try? JSONSerialization.data(withJSONObject: status, options: [.sortedKeys]) {
            try? data.write(to: dir.appending(path: "status.json"), options: .atomic)
        }
    }
}
