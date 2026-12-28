#if os(macOS)
import Foundation
import RivuletControl

/// ``ShareBackend`` by the program in the app: `rivulet share`.
public struct HelperShare: ShareBackend {
    private let program: String

    public init(program: String) { self.program = program }

    public func seal(_ given: ShareOpened) async throws -> ShareSealed {
        let run = try await Helper.run(program, ["share", "seal", "--json", "--name=\(given.name)", "-"], input: Data(given.text.utf8))
        guard run.succeeded, let sealed = try? JSONDecoder().decode(ShareSealed.self, from: run.output) else { throw FirstProfile.Failure.helper }
        return sealed
    }

    public func open(_ text: String, passphrase: String) async throws -> ShareOpened {
        struct Refusal: Decodable {
            struct Problem: Decodable {
                struct Details: Decodable { let unopened: ShareUnopened }
                let data: Details
            }
            let error: Problem
        }
        let asked = try JSONEncoder().encode(["text": text, "passphrase": passphrase])
        let run = try await Helper.run(program, ["share", "open", "--json", "-"], input: asked)
        if let refusal = try? JSONDecoder().decode(Refusal.self, from: run.error) { throw refusal.error.data.unopened }
        guard run.succeeded, let opened = try? JSONDecoder().decode(ShareOpened.self, from: run.output) else { throw FirstProfile.Failure.helper }
        return opened
    }

    public func nearby(as name: String) -> (any NearbyLink)? { HelperNearby(program: program, name: name) }
}

/// `rivulet share nearby`: it leaves the network once its input closes, so also when the app
/// is gone however that came.
private final class HelperNearby: NearbyLink {
    let events: AsyncStream<NearbyEvent>
    private let input = Pipe()
    /// A long configuration waits for the program to read it, and commands for one another.
    private let writing = DispatchQueue(label: "dev.rivulet.share-nearby")

    init?(program: String, name: String) {
        let child = Process(), output = Pipe()
        child.executableURL = URL(fileURLWithPath: program)
        child.arguments = ["share", "nearby", "--name=\(name)"]
        child.standardInput = input
        child.standardOutput = output
        child.standardError = FileHandle.nullDevice
        _ = fcntl(input.fileHandleForWriting.fileDescriptor, F_SETNOSIGPIPE, 1)
        let (events, tell) = AsyncStream<NearbyEvent>.makeStream()
        self.events = events
        do { try child.run() } catch { return nil }
        Thread.detachNewThread {
            var rest = Data()
            // What there is at once: `read(upToCount:)` waits for all it was asked for.
            while case let more = output.fileHandleForReading.availableData, !more.isEmpty {
                rest.append(more)
                guard more.contains(UInt8(ascii: "\n")) else { continue }
                let lines = rest.split(separator: UInt8(ascii: "\n"), omittingEmptySubsequences: false)
                for line in lines.dropLast() { if let event = NearbyEvent(line: Data(line)) { tell.yield(event) } }
                rest = Data(lines.last ?? Data())
            }
            child.waitUntilExit()
            tell.finish()
        }
    }

    func tell(_ command: NearbyCommand) {
        writing.async { [input] in
            try? input.fileHandleForWriting.write(contentsOf: command.line + Data("\n".utf8))
        }
    }

    func end() { writing.async { [input] in try? input.fileHandleForWriting.close() } }
}

/// One run of the program in the app. What it reads and says may hold secrets: it goes through
/// pipes, never into its arguments.
enum Helper {
    struct Run: Sendable {
        let succeeded: Bool
        let output: Data
        let error: Data
    }

    static func run(_ program: String, _ arguments: [String], input payload: Data) async throws -> Run {
        let child = Process()
        child.executableURL = URL(fileURLWithPath: program)
        child.arguments = arguments
        let input = Pipe(), output = Pipe(), diagnostic = Pipe()
        child.standardInput = input
        child.standardOutput = output
        child.standardError = diagnostic
        return try await withTaskCancellationHandler {
            try Task.checkCancellation()
            do { try child.run() } catch { throw FirstProfile.Failure.helper }
            let error = Task.detached { (try? diagnostic.fileHandleForReading.readToEnd()) ?? Data() }
            let writer = input.fileHandleForWriting
            _ = fcntl(writer.fileDescriptor, F_SETNOSIGPIPE, 1)
            defer {
                try? writer.close()
                if child.isRunning { child.terminate() }
                child.waitUntilExit()
            }
            try Task.checkCancellation()
            try writer.write(contentsOf: payload)
            try writer.close()
            let data = try output.fileHandleForReading.readToEnd() ?? Data()
            child.waitUntilExit()
            try Task.checkCancellation()
            return Run(succeeded: child.terminationStatus == 0, output: data, error: await error.value)
        } onCancel: {
            if child.isRunning { child.terminate() }
        }
    }
}
#endif
