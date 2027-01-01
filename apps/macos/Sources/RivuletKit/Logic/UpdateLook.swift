import RivuletControl
import RivuletControlBase

/// What the app shows of a newer version of itself: the kernel's `update.status`, seen from the app that runs.
public enum UpdateLook: Equatable, Sendable {
    /// Nobody has checked yet.
    case unknown
    case checking, current
    /// There is one, which is not here yet.
    case found(String)
    case downloading(percent: Int)
    /// Downloaded and verified.
    case ready(AppRelease)
    /// The check failed.
    case unchecked
    /// The download failed.
    case incomplete

    /// Nil for a kernel or a build without a source of updates, where nothing of all this shows.
    /// `app` is the version that runs: right after an update the kernel may still tell of it.
    public init?(_ update: AppUpdate, app: String) {
        let release = update.release.flatMap { $0.version.compare(app, options: .numeric) == .orderedDescending ? $0 : nil }
        switch update.phase {
        case .noSource, .unsupported, .unknown: return nil
        case .unchecked: self = .unknown
        case .checking: self = .checking
        case .current, .unpublished: self = .current
        case .failed: self = release != nil && update.downloaded > 0 ? .incomplete : .unchecked
        case .available, .downloading, .ready:
            guard let release else {
                self = .current
                return
            }
            switch update.phase {
            case .downloading:
                self = .downloading(percent: release.size == 0 ? 0 : Int(min(update.downloaded, release.size) * 100 / release.size))
            case .ready: self = .ready(release)
            default: self = .found(release.version)
            }
        }
    }

    /// Nothing to say before the first check.
    public var text: String? {
        switch self {
        case .unknown: nil
        case .checking: L("正在检查")
        case .current: TextTable.text(.message, "update.current")
        case .found(let version): Self.new(version)
        case .downloading(let percent): TextTable.text(.message, "update.downloading", ["percent": "\(percent)%"])
        case .ready: TextTable.text(.message, "update.ready")
        case .unchecked: L("检查失败")
        case .incomplete: TextTable.text(.message, "update.incomplete")
        }
    }

    /// `Rivulet 0.7.0 现已可用`
    public static func new(_ version: String) -> String { TextTable.text(.message, "update.new", ["version": version]) }
}

/// What changed in a release: its notes as plain lines. Only headings and list items are told apart;
/// links and markup stay the text they are.
public struct UpdateNotes: Equatable, Sendable {
    public enum Kind: Equatable, Sendable { case heading, item, text }
    public struct Line: Equatable, Sendable {
        public var kind: Kind
        public var text: String
    }

    public var lines: [Line]

    public init(_ summary: String) {
        lines = summary.split(whereSeparator: \.isNewline).compactMap { raw in
            let line = raw.trimmingCharacters(in: .whitespaces)
            guard !line.isEmpty else { return nil }
            func after(_ marks: Substring) -> String? {
                let rest = line.dropFirst(marks.count)
                guard !marks.isEmpty, rest.first == " " else { return nil }
                return rest.trimmingCharacters(in: .whitespaces)
            }
            if let text = after(line.prefix { $0 == "#" }) { return Line(kind: .heading, text: text) }
            if let mark = line.first, "-*•".contains(mark), let text = after(line.prefix(1)) { return Line(kind: .item, text: text) }
            return Line(kind: .text, text: line)
        }
    }
}
