import Darwin
import Foundation
import RivuletControl

/// Files sent between devices (Taildrop): names and saving received files with the app's
/// own identity. The kernel may run as root, so it never opens a path: the app creates
/// the file and hands the kernel the open descriptor to copy into.
public enum Taildrop {
    /// The next name when `name` is taken, as the kernel and Tailscale pick it:
    /// `Foo.jpg` → `Foo (1).jpg`, `Foo (1).jpg` → `Foo (2).jpg`, `a.tar.gz` → `a (1).tar.gz`.
    public static func nextName(_ name: String) -> String {
        let ext = fileExtension(name)
        var base = String(name.dropLast(ext.count))
        var n: UInt64 = 0
        if hasNumber(base), let open = base.range(of: " (", options: .backwards), base.hasSuffix(")"),
            let found = UInt64(base[open.upperBound..<base.index(before: base.endIndex)]), found > 0
        {
            n = found
            base = String(base[..<open.lowerBound])
        }
        return "\(base) (\(n + 1))\(ext)"
    }

    /// Whether `base` contains ` (<digits>)` anywhere (Go's `rxNumberSuffix`).
    private static func hasNumber(_ base: String) -> Bool {
        var rest = Substring(base)
        while let r = rest.range(of: " (") {
            let after = rest[r.upperBound...]
            let digits = after.prefix { $0.isASCII && $0.isNumber }
            if !digits.isEmpty, after.dropFirst(digits.count).first == ")" { return true }
            rest = rest[r.upperBound...]
        }
        return false
    }

    /// The extension suffix: dot-separated groups of 1 to 7 letters and digits with a letter
    /// among the first four and at most three characters after it (Go's
    /// `rxExtensionSuffix`), from the earliest dot where every group is one.
    static func fileExtension(_ name: String) -> String {
        let search = name.hasPrefix(".") ? String(name.dropFirst()) : name
        let chars = Array(search)
        let dots = chars.indices.filter { chars[$0] == "." } + [chars.count]
        for start in dots {
            let tail = String(chars[start...])
            if tail.isEmpty { return "" }
            let groups = tail.dropFirst().split(separator: ".", omittingEmptySubsequences: false)
            if groups.allSatisfy(isExtensionGroup) { return tail }
        }
        return ""
    }

    private static func isExtensionGroup(_ group: Substring) -> Bool {
        let b = Array(group.utf8)
        guard !b.isEmpty, b.allSatisfy({ isalnum(Int32($0)) != 0 && $0 < 0x80 }) else { return false }
        return (0..<min(b.count, 4)).contains { k in isalpha(Int32(b[k])) != 0 && b.count - 1 - k <= 3 }
    }

    /// A new hidden file in `folder` to copy a received file into. Open for reading too: the
    /// iPhone's tunnel is sandboxed out of the app's folder, and the sandbox lets it `fstat`
    /// a passed file, as the kernel does first, only when the file can be read.
    public static func reserve(in folder: URL, for name: String) throws -> (handle: FileHandle, url: URL) {
        for attempt in 0..<100 {
            let url = folder.appendingPathComponent(".\(name).rivulet-\(getpid())-\(attempt)")
            let fd = open(url.path, O_RDWR | O_CREAT | O_EXCL | O_CLOEXEC, 0o644)
            if fd >= 0 { return (FileHandle(fileDescriptor: fd, closeOnDealloc: true), url) }
            if errno != EEXIST { throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO) }
        }
        throw POSIXError(.EEXIST)
    }

    /// Moves the copy at `temporary` to `name` in `folder`, or the next free name; never
    /// replaces a file. Answers the final location.
    public static func place(_ temporary: URL, in folder: URL, as name: String) throws -> URL {
        var wanted = name
        for _ in 0..<1000 {
            let target = folder.appendingPathComponent(wanted)
            // A hard link fails instead of replacing anything.
            if link(temporary.path, target.path) == 0 {
                unlink(temporary.path)
                return target
            }
            guard errno == EEXIST else { throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO) }
            wanted = nextName(wanted)
        }
        throw POSIXError(.EEXIST)
    }

    /// The default folder for received files: the user's Downloads.
    public static var downloads: URL {
        FileManager.default.urls(for: .downloadsDirectory, in: .userDomainMask).first
            ?? URL(fileURLWithPath: NSHomeDirectory()).appendingPathComponent("Downloads")
    }

    /// One line about a transfer, for the peer list.
    public static func progressText(_ t: TaildropSending) -> String {
        switch t.state {
        case .sending:
            let percent = t.size == 0 ? 100 : Int(t.sent * 100 / t.size)
            return L("发送中 %@%", percent)
        case .done: return L("已发送")
        case .failed: return TextTable.text(.reason, "taildrop.failed")
        case .canceled: return TextTable.text(.reason, "outbound.cancelled")
        default: return ""
        }
    }
}

/// Words about Tailscale for the pages.
public enum TailscaleText {
    /// The endpoint's Taildrop state in one line.
    public static func taildrop(_ t: TaildropStatus) -> String {
        if !t.enabled { return L("未开启") }
        if t.toDirectory { return "taildrop_directory" }
        if t.waiting > 0 { return L("待保存 %@", t.waiting) }
        return L("可收发")
    }
}
