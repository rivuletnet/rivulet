#if canImport(AppKit)
import AppKit
#elseif canImport(UIKit)
import UIKit
#endif
import CryptoKit
import Foundation
import Observation
import RivuletControl

/// The versions of one configuration, as its page lists them: its own, whether it is in use or
/// not. The generations of what runs are counted apart.
public struct ConfigVersions: Equatable, Sendable {
    /// Nil when it has no name.
    public var profile: String?
    /// Newest first.
    public var entries: [HistoryEntry] = []
    /// The one its file holds.
    public var current: UInt64? { entries.first?.generation }
    /// One that follows another device is changed there.
    public var returns = false

    public init(profile: String? = nil, entries: [HistoryEntry] = [], returns: Bool = false) {
        (self.profile, self.entries, self.returns) = (profile, entries, returns)
    }
}

/// The config page's data: the configuration file, the temporary modifications, the
/// history, and whether the file was changed outside the app and not applied yet. Exists
/// while the page is shown or a draft remains. Watches the file only while attached.
@MainActor @Observable
public final class ConfigModel {
    public private(set) var path: String?
    /// The configuration in effect, providers' sections included.
    public private(set) var effective: JSONValue = .null
    public private(set) var fromFile = false
    public private(set) var generation: UInt64?
    public private(set) var overlays: [Overlay] = []
    /// The versions of the configuration in use itself, newest first.
    public private(set) var history: [HistoryEntry] = []
    /// What the kernel loaded from the file, and what the file holds now. Both are observed:
    /// ``changedOutside`` reads them, and a kernel started again on the same configuration
    /// changes only the first.
    private var loadedText: String?
    public private(set) var diskText: String?
    public private(set) var readError: String?
    /// What applying the file as it is now would change.
    public private(set) var outsidePlan: RivuletControl.Preview?
    public private(set) var outsidePlanError: String?
    public private(set) var busy = false { didSet { worksOn() } }
    /// It is at something for long enough to be shown: what is done at once dims no button.
    public private(set) var works = false
    @ObservationIgnored private var working: Task<Void, Never>?
    public private(set) var actionError: String?

    /// The device's configurations; empty for a kernel without them.
    public private(set) var profiles: [ProfileInfo] = [] {
        didSet { if store.profile == nil { store.window?.said.uses(currentProfile) } }
    }
    /// The configurations as their files tell, while no kernel ever answered about them.
    public private(set) var kept: KeptProfiles?
    /// The file the service starts with, to look beside when there is no kernel.
    @ObservationIgnored public var installed: String?
    /// The configuration open in the editor when it is not the current one; nil for the
    /// current one.
    public private(set) var viewing: String?
    /// The configuration viewed when it is not the one in use, as the kernel has it: what it
    /// has with its provider's sections, and its provider.
    public private(set) var other: KernelStore?
    /// A dirty editor never adopts a newer path, version, or source from a refresh.
    private struct Base {
        let name: String?
        let path: String?
        let generation: UInt64?
        let text: String

        var digest: String {
            SHA256.hash(data: Data(text.utf8)).map { String(format: "%02x", $0) }.joined()
        }
    }
    private var base: Base?
    private var loadSeq = 0
    public private(set) var requested: String?
    public private(set) var refreshFailed = false
    public private(set) var failedRead = false
    public private(set) var saveError: String?
    public var confirmDiscard = false
    @ObservationIgnored private var afterDiscard: (() -> Void)?
    /// Counts requests to view a configuration, so a read that finishes late is dropped.
    @ObservationIgnored private var viewSeq = 0

    /// The editor's text: the file as the kernel loaded it until the user edits it.
    public var draft = "" {
        didSet {
            guard !draft.utf8.elementsEqual(oldValue.utf8) else { return }
            if !dirty { saveError = nil }
            scheduleCheck()
        }
    }
    /// What saving the draft would do, or why it cannot be saved.
    public private(set) var draftPlan: RivuletControl.Preview?
    public private(set) var draftProblems: [ConfigText.Problem] = []
    public private(set) var checking = false
    public private(set) var saving = false { didSet { worksOn() } }
    @ObservationIgnored private var checkSeq = 0

    @ObservationIgnored public let store: KernelStore
    @ObservationIgnored private var watcher: DispatchSourceFileSystemObject?
    @ObservationIgnored private var activation: NSObjectProtocol?

    public init(store: KernelStore) {
        self.store = store
    }

    func attach() {
        Task { await load() }
        guard activation == nil else { return }
        activation = NotificationCenter.default.addObserver(
            forName: Self.becameActive, object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.checkDisk() }
        }
    }

    #if canImport(AppKit)
    private static let becameActive = NSApplication.didBecomeActiveNotification
    #else
    private static let becameActive = UIApplication.didBecomeActiveNotification
    #endif

    func detach() {
        historyRead?.cancel()
        historyFocus = nil
        loadSeq += 1
        watcher?.cancel()
        watcher = nil
        if let activation { NotificationCenter.default.removeObserver(activation) }
        activation = nil
    }

    /// Lists what is on disk while nothing answers about it.
    private func listKept(_ seq: Int) async {
        guard generation == nil, !store.answersStopped, !store.status.isOpen, let installed else { return }
        let found = await Task.detached { KeptProfiles.read(installed) }.value
        guard seq == loadSeq, generation == nil, !found.profiles.isEmpty else { return }
        (profiles, kept) = (found.profiles, found)
        if !profiles.contains(where: { $0.name == viewing }) { viewing = nil }
    }

    /// While another one is put to use, it is all read once that is done.
    func load() async {
        if use.pending == nil { await read() }
    }

    private func read() async {
        loadSeq += 1
        let seq = loadSeq
        // The calls below wait for a connection for a while first.
        if case .retrying = store.status { await listKept(seq) }
        let connection = store.calls
        async let v = try? connection.call(Methods.configGet)
        async let p = try? connection.call(Methods.profileList, Empty())
        async let sourced: Void = store.sources.load()
        let (view, list, _) = await (v, p, sourced)
        // Its own versions: without a name the kernel lists the generations of what runs.
        let name = view?.file.profile
        let hist = view == nil ? nil : try? await connection.call(Methods.configHistory, ProfileQuery(profile: name))
        guard seq == loadSeq else { return }
        // A partial read or a switch between the two calls must never put
        // one profile's title above another profile's writable source.
        guard let view,
              view.file.path == nil || Self.isCurrent(view.file.profile, in: list) else {
            refreshFailed = true
            // The one the next start uses may be broken; the others are there to use instead.
            if view == nil, generation == nil, store.answersStopped, let list { profiles = list }
            if view == nil { await listKept(seq) }
            guard seq == loadSeq else { return }
            scheduleCheck()
            return
        }
        refreshFailed = false
        if kept != nil { (kept, viewing) = (nil, nil) }
        profiles = view.file.path == nil ? [] : list ?? []
        // Its page asked once more while it was being deleted: that would never be read.
        if let requested, !profiles.contains(where: { $0.name == requested }) { cancelRead() }
        if path != view.file.path || generation != view.generation || fromFile != view.file.fromFile {
            diskText = nil
            outsidePlan = nil
            outsidePlanError = nil
        }
        path = view.file.path
        effective = view.config
        fromFile = view.file.fromFile
        generation = view.generation
        overlays = view.overlays
        loadedText = view.file.text
        if !keepDraft, !profiles.contains(where: { $0.name == viewing && !$0.current }) { followCurrent() }
        if activation != nil && (watcher == nil || path != watchedPath) { watch(path) }
        if let hist { history = hist.reversed().filter { name == nil || $0.profile == name } }
        else if history.first?.profile != name { history = [] }
        if dirty && !saving { scheduleCheck() }
        checkDisk()
        await reloadOther()
    }

    /// The configuration viewed may have been changed by one of its pages or elsewhere. The
    /// draft of its text keeps what it began with.
    private func reloadOther() async {
        guard let other, let name = viewing, requested == nil else { return }
        let seq = viewSeq
        await other.loadConfig()
        guard !keepDraft, let text = try? await source(of: name),
              seq == viewSeq, viewing == name, !keepDraft, base?.text.utf8.elementsEqual(text.utf8) == false else { return }
        base = Base(name: name, path: nil, generation: nil, text: text)
        draft = text
    }

    /// The text of another configuration's file.
    private func source(of name: String) async throws -> String {
        guard store.answersStopped else { return try await store.calls.call(Methods.profileRead, ProfileName(name: name)) }
        // Only a kernel that runs reads a file by its name alone.
        let view = try await ProfileConnection(store.calls, name: name).call(Methods.configGet)
        return view.file.text ?? ""
    }

    private static func isCurrent(_ name: String?, in list: [ProfileInfo]?) -> Bool {
        guard let current = list?.first(where: { $0.current }) else { return false }
        return name.map { $0 == current.name } ?? (current.startup == true)
    }

    public func retryRefresh() { Task { await load() } }

    // MARK: Configurations

    /// Why the last update of a subscription failed, by configuration, for a list of all.
    public private(set) var failures: [String: ManagedFailure] = [:]

    public func loadFailures() async {
        var found: [String: ManagedFailure] = [:]
        for p in profiles where p.source != nil {
            let calls: any KernelConnection = p.current ? store.calls : ProfileConnection(store.calls, name: p.name)
            guard let status = try? await calls.call(Methods.managedStatus) else { continue }
            found[p.name] = status.failure
        }
        if failures != found { failures = found }
    }

    /// The current configuration's name, when the kernel has several.
    public var currentProfile: String? { profiles.first { $0.current }?.name }
    let use = ProfileUse()
    /// The one being switched to, from the click until it is in use or was refused.
    public var switching: String? { use.pending }
    /// The one just switched to, for a moment.
    public var switched: String? { use.done }

    /// `then` runs once it is in use.
    public func switchProfile(_ name: String, then: @escaping @MainActor () -> Void = {}) {
        guard switching == nil, !busy, canLeave({ [weak self] in self?.switchProfile(name, then: then) }) else { return }
        cancelRead()
        // The one on show stays there while it is put to use.
        if viewing != name { followCurrent() }
        use.begin(name)
        busy = true
        Task {
            var failure: String?
            do {
                _ = try await store.calls.call(Methods.profileSwitch, ProfileSelection(actor: KernelStore.actor, name: name))
                then()
                await store.readStopped()
            } catch {
                failure = L("切换失败：%@", KernelStore.message(error))
            }
            await use.seen()
            await read()
            use.end(failure == nil)
            if let failure { actionError = failure }
            busy = false
        }
    }

    /// A new configuration: a copy of `from` (the current one when nil and no text), or the
    /// text given.
    public func createProfile(_ name: String, from: String? = nil, text: String? = nil, then: @escaping @MainActor () -> Void = {}) {
        run(L("新建失败")) { [store] in
            _ = try await store.calls.call(Methods.profileCreate, NewProfile(config: text, from: from, name: name))
            then()
        }
    }

    /// A configuration for this device with nothing that routes yet (the device's own
    /// sections of the file in effect).
    public func createBlankProfile(_ name: String, then: @escaping @MainActor () -> Void = {}) {
        run(L("新建失败")) { [store] in
            let file = try await store.calls.call(Methods.configGet).file.config
            _ = try await store.calls.call(Methods.profileCreate, NewProfile(config: ImportPlan.blankProfile(from: file), name: name))
            then()
        }
    }

    public func renameProfile(_ name: String, to newName: String, then: @escaping @MainActor () -> Void = {}) {
        guard canLeave({ [weak self] in self?.renameProfile(name, to: newName, then: then) }) else { return }
        run(L("改名失败")) { [store] in
            _ = try await store.calls.call(Methods.profileRename, RenameProfile(name: name, newName: newName))
            then()
        }
    }

    public func deleteProfile(_ name: String, then: @escaping @MainActor () -> Void = {}) {
        guard canLeave({ [weak self] in self?.deleteProfile(name, then: then) }) else { return }
        if viewing == name { followCurrent() }
        run(L("删除失败")) { [store] in
            _ = try await store.calls.call(Methods.profileDelete, ProfileName(name: name))
            then()
        }
    }

    /// The whole of the one viewed when it follows another device: its file, which the draft is
    /// of, says only which device and what was added here.
    public var followedText: String? {
        guard let name = viewing ?? currentProfile, profiles.first(where: { $0.name == name })?.follows != nil else { return nil }
        let whole = viewing == nil ? effective : other?.configuration
        return whole.flatMap { $0 == .null ? nil : ImportPlan.standalone($0) }
    }

    /// The one shown as someone else is given it: as saved, and whole. Nil until it is read.
    public var given: ShareOpened? {
        guard let name = viewing ?? currentProfile, requested == nil, switching == nil else { return nil }
        let follows = profiles.first { $0.name == name }?.follows != nil
        let own = viewing == nil ? (runningFromMemory ? diskText : loadedText) : viewedSource
        return (follows ? followedText : own).map { ShareOpened(name: name, text: $0) }
    }

    /// A timeline generation belongs to the running kernel. Its profile may no
    /// longer be active, and a temporary change has no file version at all.
    public struct HistoryFocus: Equatable {
        public let id = UUID()
        public let profile: String?
        public let entry: HistoryEntry?
    }

    public private(set) var historyFocus: HistoryFocus?
    @ObservationIgnored private var historyRead: Task<Void, Never>?

    func showHistory(for event: TimelineEntry) {
        guard canLeave({ [weak self] in self?.showHistory(for: event) }) else { return }
        historyRead?.cancel()
        cancelRead()
        let calls = store.calls
        historyRead = Task { [weak self] in
            let entries = (try? await calls.call(Methods.configHistory, ProfileQuery())) ?? []
            guard let self, !Task.isCancelled, !keepDraft else { return }
            if generation == nil { await load() }
            guard !Task.isCancelled, !keepDraft else { return }
            // An overlay remains in later generations. Only its first appearance added it.
            let entry: HistoryEntry?
            if case .configApplied(let change) = event.event.payload {
                entry = ConfigText.made(change, in: entries)
            } else if case .overlayAdded(let added) = event.event.payload {
                entry = entries.first { $0.source == .overlayAdded && $0.overlays?.contains { $0.id == added.id } == true }
            } else {
                entry = entries.last { revision in
                    switch event.event.payload {
                    case .overlayRemoved(let o), .overlayExpired(let o): revision.ended?.contains { $0.id == o.id } == true
                    case .overlayInvalidated(let i): revision.invalidated?.contains { $0.id == i.overlay.id } == true
                    case .profileChanged(let p): revision.profile == p.name && revision.switched == true && revision.appliedAtMs <= event.atMs
                    default: false
                    }
                }
            }
            let name: String? = if case .profileChanged(let p) = event.event.payload { p.name } else { entry?.profile }
            historyRead = nil
            if let name, name != currentProfile, profiles.contains(where: { $0.name == name }) { view(name) }
            else { followCurrent() }
            historyFocus = HistoryFocus(profile: name ?? currentProfile, entry: entry)
        }
    }

    /// Those of the one on show.
    public var versions: ConfigVersions {
        let name = viewing ?? currentProfile
        let follows = profiles.first { $0.name == name }?.follows != nil
        return ConfigVersions(profile: name, entries: viewing == nil ? history : other?.versions.reversed() ?? [], returns: !follows)
    }

    /// Keep the selected entry visible even if the ordinary list would omit it.
    public var focusedHistory: HistoryEntry? {
        guard let focus = historyFocus, focus.profile == versions.profile else { return nil }
        return focus.entry
    }

    public var historyRows: [HistoryEntry] {
        let all = versions
        let visible = ConfigText.history(all.entries, current: all.current)
        guard let selected = focusedHistory else { return visible }
        let file = all.entries.first {
            $0.generation == selected.generation && $0.source == selected.source && $0.appliedAtMs >= selected.appliedAtMs
        }
        return ([file ?? selected] + visible.filter { $0.generation != selected.generation }).sorted { $0.appliedAtMs > $1.appliedAtMs }
    }

    public func historyLimit(expanded: Bool) -> Int {
        guard expanded else { return 4 }
        guard let target = focusedHistory, let index = historyRows.firstIndex(where: { $0.generation == target.generation }) else { return 30 }
        return max(30, index + 1)
    }

    /// What a version of it is asked of, by its name.
    public var versionsConnection: any KernelConnection {
        versions.profile.map { ProfileConnection(store.calls, name: $0) } ?? store.calls
    }

    /// The inactive overview and editor always show the same successful read.
    public var viewedSource: String? { viewing == nil ? nil : base?.text }

    /// What the one viewed has against the one in use: both as their pages show them, a
    /// provider's sections included.
    public var comparison: ProfileComparison? {
        guard viewedSource != nil else { return nil }
        return ProfileComparison(
            current: generation == nil ? nil : ProfileContents(effective, of: store),
            selected: other.flatMap { ProfileContents($0.configuration, of: $0) })
    }

    private func canLeave(_ next: @escaping () -> Void) -> Bool {
        guard !saving else { return false }
        guard dirty else { return true }
        afterDiscard = next
        confirmDiscard = true
        return false
    }

    public func discardAndContinue() {
        guard !saving else { return }
        let next = afterDiscard
        afterDiscard = nil
        confirmDiscard = false
        followCurrent()
        next?()
    }

    private func followCurrent() {
        viewing = nil
        other = nil
        base = loadedText.map { Base(name: currentProfile, path: path, generation: generation, text: $0) }
        draft = runningFromMemory ? diskText ?? "" : loadedText ?? ""
        saveError = nil
    }

    /// Something that happened to a configuration before this page showed.
    func report(_ message: String) { actionError = message }

    public func cancelRead() {
        viewSeq += 1
        requested = nil
        failedRead = false
        actionError = nil
    }

    /// The title and editable source change together, only after a successful read.
    public func view(_ name: String) {
        historyRead?.cancel()
        historyFocus = nil
        if kept != nil { viewing = name == currentProfile ? nil : name; return }
        if dirty && name == editorProfile { return }
        guard canLeave({ [weak self] in self?.view(name) }) else { return }
        cancelRead()
        if name == currentProfile { followCurrent(); return }
        let seq = viewSeq
        requested = name
        Task {
            do {
                let text = try await source(of: name)
                let other = KernelStore(profile: name, of: store)
                await other.loadConfig()
                guard seq == viewSeq else { return }
                requested = nil
                if name == currentProfile { followCurrent(); return }
                viewing = name
                self.other = other
                base = Base(name: name, path: nil, generation: nil, text: text)
                draft = text
                saveError = nil
            } catch {
                guard seq == viewSeq else { return }
                failedRead = true
                actionError = KernelStore.message(error)
            }
        }
    }

    /// Reads the one on show again, whose contents could not be read before.
    public func readAgain() {
        guard let other else { return }
        Task { await other.loadConfig() }
    }

    // MARK: The file outside the app

    /// Whether the file on disk differs from what the kernel loaded.
    public var changedOutside: Bool {
        guard fromFile, let disk = diskText, let loaded = loadedText else { return false }
        return ConfigText.fileChanged(onDisk: disk, loaded: loaded)
    }

    /// A rollback or in-memory patch leaves the selected file untouched.
    public var runningFromMemory: Bool { path != nil && !fromFile }
    public var needsFile: Bool { runningFromMemory || changedOutside }
    public var fileNotice: String {
        runningFromMemory ? L("当前版本仅在运行中生效。文件未改，重启将从文件读取。") : L("文件在别处改过，还没应用")
    }

    /// Only a matching file and generation can reuse a previous preview.
    func checkDisk() {
        guard let path else {
            diskText = nil
            readError = nil
            return
        }
        do {
            let text = try String(contentsOfFile: path, encoding: .utf8)
            readError = nil
            if runningFromMemory && viewing == nil && !keepDraft { draft = text }
            if diskText?.utf8.elementsEqual(text.utf8) != true || outsidePlanError != nil {
                diskText = text
                outsidePlan = nil
                outsidePlanError = nil
                if needsFile { Task { await previewOutside() } }
            }
        } catch {
            diskText = nil
            outsidePlan = nil
            readError = L("无法读取配置文件，请检查文件是否存在及读取权限。")
            outsidePlanError = readError
        }
    }

    @ObservationIgnored private var watchedPath: String?

    /// Watches the file's directory: editors save by writing a new file and renaming it.
    private func watch(_ path: String?) {
        watcher?.cancel()
        watcher = nil
        watchedPath = path
        guard let path else { return }
        let dir = (path as NSString).deletingLastPathComponent
        let fd = open(dir, O_EVTONLY)
        guard fd >= 0 else { return }
        let source = DispatchSource.makeFileSystemObjectSource(fileDescriptor: fd, eventMask: [.write, .rename, .delete], queue: .main)
        source.setEventHandler { [weak self] in MainActor.assumeIsolated { self?.checkDisk() } }
        source.setCancelHandler { close(fd) }
        source.resume()
        watcher = source
    }

    var baseDir: String? {
        guard let path else { return nil }
        if let profile = store.info?.profile, profile.path == path { return profile.baseDir }
        // A named profile inherits the kernel's base, not the profiles subdirectory.
        return profiles.first { $0.current }?.startup == true ? (path as NSString).deletingLastPathComponent : nil
    }

    public func previewOutside() async {
        guard let text = diskText, let path, let generation, needsFile else { return }
        let plan = try? await store.calls.call(Methods.configPlan, PlanRequest(variant: .config(text), baseDir: baseDir))
        guard self.path == path, self.generation == generation, diskText?.utf8.elementsEqual(text.utf8) == true else { return }
        outsidePlan = plan?.baseGeneration == generation ? plan : nil
        outsidePlanError = outsidePlan == nil ? L("请检查文件内容后重试。") : nil
    }

    /// A file may have changed after the preview, including while reconnecting.
    public func applyOutside() {
        guard !refreshFailed, !busy, !keepDraft, let text = diskText, let path, let generation,
              needsFile, outsidePlan?.baseGeneration == generation else { return }
        run(L("应用失败")) { [self, baseDir] in
            let live = try await store.calls.call(Methods.configGet)
            checkDisk()
            guard live.file.path == path, live.generation == generation, self.path == path,
                  self.generation == generation, !keepDraft, diskText?.utf8.elementsEqual(text.utf8) == true else {
                actionError = L("配置或文件已变，请核对新的预览后再应用。")
                return
            }
            _ = try await store.calls.call(
                Methods.configApply,
                Apply(actor: KernelStore.actor, baseDir: baseDir, baseGeneration: generation, input: .config(text)))
        }
    }

    // MARK: The editor

    /// The draft differs from the file the kernel loaded.
    public var dirty: Bool { base.map { !draft.utf8.elementsEqual($0.text.utf8) } ?? false }
    public var keepDraft: Bool { dirty || saving }
    public var editorProfile: String? { base?.name ?? viewing ?? currentProfile }

    public var conflict: String? {
        guard let base, dirty, !saving else { return nil }
        if let name = viewing {
            guard profiles.contains(where: { $0.name == name && !$0.current }) else {
                return L("「%@」已切换、改名或移除。请先复制草稿，再重新载入。", name)
            }
        } else if base.path != path || base.generation != generation || !fromFile
                    || loadedText?.utf8.elementsEqual(base.text.utf8) != true {
            let file = base.name ?? base.path.map { URL(fileURLWithPath: $0).lastPathComponent } ?? L("原配置")
            return L("「%@」的草稿已保留。当前配置或版本已变化，请先复制草稿，再重新载入。", file)
        }
        return nil
    }

    public var readOnly: Bool {
        refreshFailed || requested != nil || conflict != nil || base == nil
            || (viewing == nil && (store.managed != nil || !fromFile || path == nil))
    }

    /// Asks the kernel, a moment after the last keystroke, what the draft would change.
    private func scheduleCheck() {
        checkSeq += 1
        let seq = checkSeq
        // Another configuration is checked by the kernel when it is saved.
        guard dirty, viewing == nil, !readOnly else {
            draftPlan = nil
            draftProblems = []
            checking = false
            return
        }
        checking = true
        Task {
            try? await Task.sleep(for: .milliseconds(500))
            guard seq == checkSeq else { return }
            let text = draft
            do {
                let p = try await store.calls.call(
                    Methods.configPlan, PlanRequest(variant: .config(text), target: .write))
                guard seq == checkSeq else { return }
                draftPlan = p
                draftProblems = []
            } catch {
                guard seq == checkSeq else { return }
                draftPlan = nil
                draftProblems = ConfigText.problems(error)
            }
            checking = false
        }
    }

    /// Compare the exact bytes originally shown, even if a second editor wrote
    /// to an inactive file or the kernel restarted with the same generation.
    public func saveDraft() {
        guard let base, dirty, !readOnly, !saving, !checking, draftProblems.isEmpty else { return }
        let text = draft
        let name = viewing
        saving = true
        saveError = nil
        actionError = nil
        Task {
            defer {
                saving = false
                if dirty && !draftProblems.isEmpty { checking = false } else { scheduleCheck() }
            }
            do {
                let digest = await Task.detached { base.digest }.value
                if let name {
                    if store.answersStopped {
                        _ = try await store.calls.call(
                            Methods.configWrite, WritePatch(actor: KernelStore.actor, baseSha256: digest, config: text, profile: name))
                    } else {
                        _ = try await store.calls.call(
                            Methods.profileWrite, WriteProfile(baseSha256: digest, config: text, name: name))
                    }
                    self.base = Base(name: name, path: nil, generation: nil, text: text)
                } else {
                    let version = try await store.calls.call(
                        Methods.configWrite,
                        WritePatch(actor: KernelStore.actor, baseGeneration: base.generation, basePath: base.path,
                                   baseSha256: digest, config: text))
                    self.base = Base(name: base.name, path: base.path, generation: version.generation, text: text)
                    if path == base.path && generation == base.generation {
                        loadedText = text
                        generation = version.generation
                    }
                    await load()
                    if !dirty && !refreshFailed { followCurrent() }
                }
            } catch {
                switch (error as? RpcError)?.code {
                case ErrorCode.fileChanged, ErrorCode.generationConflict:
                    saveError = L("文件或版本已变，未覆盖。请先复制草稿，再重新载入。")
                case -32602, -32600, ErrorCode.unsupported:
                    saveError = L("这个版本不支持安全写入。请复制草稿，更新后重新载入。")
                case ErrorCode.invalidConfig where draft.utf8.elementsEqual(text.utf8):
                    draftProblems = ConfigText.problems(error)
                default:
                    saveError = L("无法确认保存结果，草稿已保留。请检查连接后重试。")
                }
            }
        }
    }

    public func revertDraft() {
        guard !saving else { return }
        saveError = nil
        if let name = viewing, profiles.contains(where: { $0.name == name && !$0.current }) {
            draft = base?.text ?? ""
            view(name)
        } else {
            followCurrent()
            Task { await load() }
        }
    }

    // MARK: Actions

    public func revoke(_ o: Overlay) {
        run(L("撤销失败")) { [store] in
            _ = try await store.calls.call(Methods.overlayRemove, RemoveOverlay(actor: KernelStore.actor, id: o.id))
        }
    }

    /// Goes back to an earlier version of the one on show, as `rivulet config rollback` does. Of
    /// one that is not in use only its file changes.
    public func rollback(to generation: UInt64) {
        let profile = versions.profile
        guard !keepDraft, !refreshFailed else { actionError = L("请先处理草稿并确认当前配置。"); return }
        run(L("回滚失败")) { [store] in
            _ = try await store.calls.call(Methods.configRollback, Rollback(actor: KernelStore.actor, generation: generation, profile: profile))
        }
    }

    #if os(macOS)
    public func openInEditor() {
        guard let path else { return }
        NSWorkspace.shared.open(URL(fileURLWithPath: path))
    }

    public func revealInFinder() {
        guard let path else { return }
        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
    }
    #endif

    private func worksOn() {
        guard busy || saving else {
            working?.cancel()
            (working, works) = (nil, false)
            return
        }
        guard working == nil else { return }
        working = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(300))
            if !Task.isCancelled { self?.works = true }
        }
    }

    private func run(_ failure: String, _ body: @escaping @MainActor () async throws -> Void) {
        busy = true
        actionError = nil
        Task {
            do {
                try await body()
                await store.readStopped()
                await load()
            } catch {
                actionError = L("%@：%@", failure, KernelStore.message(error))
            }
            busy = false
        }
    }
}
