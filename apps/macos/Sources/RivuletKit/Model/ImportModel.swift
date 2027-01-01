import Foundation
import Observation
import RivuletControl

/// Importing: an address or text goes to the kernel for a preview (`config.import`, or
/// `subscription.parse` for a list of nodes). A whole configuration becomes a new one that
/// is switched to, and from an address it follows its provider; nodes alone go into a group
/// of the configuration in use. From the nodes page it adds to a configuration there is
/// (``into``) and takes only the nodes of whatever comes.
@MainActor @Observable
public final class ImportModel: Identifiable {
    /// What was converted, and from where.
    public enum Preview: Sendable {
        /// A whole configuration. `url` when it came from an address, which it then follows.
        case config(ConfigImportPreview, counts: ImportPlan.Counts, url: String?)
        /// Nodes without anything that routes them.
        case nodes(ImportPlan.Nodes, count: Int, skipped: [ImportPlan.SkippedLine])
    }

    /// Reads a text, or what an address gives, as a whole configuration of ours. The phones
    /// have it in the app, so a first one can be read before any kernel runs.
    public typealias Reader = @Sendable (_ text: String, _ address: String?) async throws -> FirstProfile

    /// Why a ``Reader`` could not: in the app's words, and in those of the kernel or the
    /// system where they say more.
    public struct Failure: Error, Equatable {
        public let message: String
        public let detail: String?

        public init(_ message: String, detail: String? = nil) {
            self.message = message
            self.detail = detail
        }
    }

    public var input = "" {
        didSet { if input != oldValue { preview = nil; error = nil; detail = nil; file = nil; profile = nil; sealed = nil; opened = nil } }
    }
    /// What was given is sealed: its passphrase is asked for.
    public private(set) var sealed: SealedAsk?
    /// What was in it, or came from a device nearby.
    private var opened: ShareOpened?
    /// What the configuration is made of, to tell it from another.
    public var origin: String { opened?.text ?? input }
    private var working = false
    /// The question whether the configuration may become the user's own was for this import.
    private var asked = false
    public var busy: Bool { working || sealed?.busy == true || asked && store.managedBusy }
    public private(set) var preview: Preview? {
        didSet { if preview == nil { groupChoices = [] } }
    }
    public private(set) var error: String?
    /// What the provider said of the subscription that was read.
    public private(set) var userinfo: UserInfo?
    /// More of ``error``, for whoever asks.
    public private(set) var detail: String?
    /// What the ``Reader`` made of the input.
    public private(set) var profile: FirstProfile?
    /// The configuration made, by its name.
    public private(set) var created: String?
    /// What was at this address was here already, and is up to date now instead of there twice.
    public private(set) var existing: String?
    /// The configuration that was in use before, when another was: the one made is used at once.
    public private(set) var replaced: String?
    /// How many nodes went into which configuration.
    private var added: (count: Int, name: String)?
    /// The node source they come from, there now.
    public private(set) var source: String?
    /// They come from the provider the configuration follows as a whole.
    public private(set) var provided = false
    /// How it went, once ``done``.
    public var said: String? {
        if let existing { return TextTable.text(.message, created == nil ? "source_exists" : "profile_exists", ["name": existing]) }
        if let created { return TextTable.text(.message, "imported_using", ["name": created]) }
        return added.map { TextTable.text(.message, "nodes_added", ["count": "\($0.count)", "name": $0.name]) }
    }
    /// The group the nodes go into, for a nodes-only import.
    public var group = ""
    public private(set) var setsRoute = false
    /// The file the text came from, which names the configuration.
    public private(set) var file: URL?
    /// What to call what was read, never the address: it may hold a token.
    public var title: String? {
        guard case .config(let read, _, let url)? = preview else { return nil }
        return read.name ?? file?.lastPathComponent ?? url.map(ConfigText.providerHost)
    }
    /// The configuration of ``store``, by its name, that takes the nodes and nothing else of what
    /// comes; nil for the import that makes one.
    public let into: String?
    /// The nodes to add come from an address that is there already: it is only updated, and what
    /// has them keeps them.
    public private(set) var there = false
    /// What will come of it: a new configuration, or nodes in the one it names.
    public var heading: String {
        var target = into
        if case .nodes? = preview { target = into ?? using }
        return target.map { TextTable.text(.message, "add_nodes_to", ["name": $0]) } ?? TextTable.text(.message, "import_new")
    }
    /// The configuration in use, which nodes on their own go into.
    private var using = ImportPlan.startupProfile
    /// What it takes nodes from, by address.
    private var has: (String) -> String? = { _ in nil }
    private var previewTarget: (path: String?, generation: UInt64)?
    /// The groups in the file that takes them: one that is there for a while, or comes with a
    /// subscription, is not.
    private var written: [String] = []
    private var occupied: Set<String> = []
    /// The one its user picks nodes in.
    private var picked: String?
    /// Set once the file was written; the sheet closes.
    public private(set) var done = false

    @ObservationIgnored public let store: KernelStore
    @ObservationIgnored private let reader: Reader?
    @ObservationIgnored private let share: (any ShareBackend)?
    /// For the first use: whatever is imported becomes a configuration, nodes alone too, in the
    /// place of the one made so before.
    @ObservationIgnored private let fresh: Bool
    @ObservationIgnored private var reading: Task<Void, Never>?

    public init(store: KernelStore, reader: Reader? = nil, share: (any ShareBackend)? = nil, fresh: Bool = false, into: String? = nil) {
        self.store = store
        self.reader = reader
        self.share = share
        self.fresh = fresh
        self.into = into
    }

    /// The import that adds nodes to the configuration of `store`, the one in use or another; with
    /// none there yet, the one that brings the first.
    public static func adding(to store: KernelStore, reader: Reader? = nil, share: (any ShareBackend)? = nil) async -> ImportModel {
        let file = try? await store.configView().file
        return ImportModel(
            store: store, reader: reader, share: share,
            into: file.flatMap { $0.path == nil ? nil : store.profile ?? $0.profile ?? ImportPlan.startupProfile })
    }

    /// An address on its own is fetched by the kernel; anything else is the text itself.
    public nonisolated static func address(_ input: String) -> String? {
        WebAddress.complete(input)
    }

    public var canPreview: Bool {
        guard !busy, reader != nil || store.status.isOpen else { return false }
        return sealed?.ready ?? !input.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    /// Asks the kernel what the input converts to; for something sealed, its passphrase first.
    public func previewInput() {
        guard canPreview else { return }
        if let sealed {
            reading = Task {
                guard let opened = await sealed.open(), !Task.isCancelled else { return }
                self.opened = opened
                convert()
            }
            return
        }
        sealed = SealedAsk(input, by: share)
        if sealed == nil { convert() } else { error = nil }
    }

    /// Forgets what was given sealed.
    public func giveUpSealed() {
        cancel()
        input = ""
        (sealed, opened) = (nil, nil)
    }

    /// Reads what a device nearby gave.
    public func take(_ given: ShareOpened) {
        cancel()
        input = ""
        (sealed, file, opened) = (nil, nil, given)
        convert()
    }

    private func convert() {
        if let reader { return read(origin, by: reader) }
        let given = input, text = origin
        previewTarget = nil
        error = file == nil && opened == nil ? WebAddress.broken(text) : nil
        guard error == nil else { return preview = nil }
        working = true
        preview = nil
        Task {
            do {
                let base = try await store.connection.call(Methods.configGet)
                prepare(for: base)
                await load(text, taken: occupied)
            } catch { self.error = KernelStore.message(error) }
            if input != given { preview = nil; error = nil }
            working = false
        }
    }

    /// Reads a file and previews its text.
    public func previewFile(_ url: URL) {
        guard !busy else { return }
        preview = nil
        previewTarget = nil
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        do {
            let handle = try FileHandle(forReadingFrom: url)
            defer { try? handle.close() }
            let limit = 32 << 20
            let data = try handle.read(upToCount: limit + 1) ?? Data()
            guard data.count <= limit, let text = String(data: data, encoding: .utf8) else {
                self.error = L("请选择 32 MB 以内的 UTF-8 文本文件。")
                return
            }
            if let ask = SealedAsk(text, by: share) {
                input = ""
                (sealed, error, detail) = (ask, nil, nil)
                return
            }
            if let reader {
                (sealed, opened) = (nil, nil)
                // The field keeps what was typed: a file is no text to show there.
                read(text, from: url, by: reader)
                return
            }
            input = text
            file = url
            previewInput()
        } catch {
            self.error = KernelStore.message(error)
        }
    }

    /// Gives up reading; what was given stays.
    public func cancel() {
        reading?.cancel()
        reading = nil
        working = false
    }

    private func read(_ text: String, from url: URL? = nil, by reader: @escaping Reader) {
        guard !busy, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        previewTarget = nil
        preview = nil
        profile = nil
        done = false
        detail = nil
        file = url
        error = url == nil && opened == nil ? WebAddress.broken(text) : nil
        guard error == nil else { return }
        working = true
        let address = url == nil && opened == nil ? Self.address(text) : nil
        let called = opened?.name
        reading = Task {
            do {
                var read = try await reader(text, address)
                if let called, !called.isEmpty { read.name = called }
                // Without a configuration there is none to add nodes to.
                let base = fresh ? nil : into == nil ? try? await store.configView() : try await store.configView()
                guard !Task.isCancelled else { return }
                profile = read
                if let base { prepare(for: base) }
                if store.catalog.isEmpty { await store.loadCatalog(reloadConfig: false) }
                guard !Task.isCancelled else { return }
                show(read, address: address, beside: base)
            } catch {
                guard !Task.isCancelled else { return }
                let why = error as? Failure ?? Failure(KernelStore.message(error))
                (self.error, detail) = (why.message, why.detail)
            }
            working = false
            reading = nil
        }
    }

    private func show(_ read: FirstProfile, address: String?, beside base: ConfigView?) {
        let counts = ImportPlan.counts(read.preview, catalog: store.catalog)
        userinfo = read.preview.userinfo
        guard into != nil || read.nodesOnly, base != nil else {
            preview = .config(read.preview, counts: counts, url: address)
            return
        }
        guard counts.nodes > 0 else { return error = TextTable.text(.reason, "import.no_nodes") }
        let skipped = skippedLines(read.preview)
        if let address {
            setNodes(.source(name: ImportPlan.sourceName(address, called: read.preview.name, taken: occupied), url: address), count: counts.nodes, skipped: skipped)
        } else {
            let nodes = read.preview.fragment.nodes.filter { store.catalog.role($0["type"]?.stringValue ?? "") == .node }
            setNodes(.list(nodes), count: nodes.count, skipped: skipped)
        }
    }

    /// The names nothing new can have, the one its provider's nodes get among them once the
    /// configuration is the user's own.
    private func taken(in base: ConfigView) -> Set<String> {
        ImportPlan.names(base.file.config).union(ImportPlan.names(base.config)).union(store.managed.map { [ConfigText.provider($0)] } ?? [])
    }

    private func prepare(for base: ConfigView) {
        previewTarget = (base.file.path, base.generation)
        occupied = taken(in: base)
        using = base.file.profile ?? ImportPlan.startupProfile
        has = { [store] in ImportPlan.present($0, in: base, provider: store.managed) }
        let followed = FollowedFile.follows(base.file.config)
        let config = followed ? base.config : ChangeBase(base).config
        setsRoute = into == nil && !followed && ImportPlan.canRoute(config)
        let groups = Set(Profile.groups(config).compactMap(Profile.name))
        written = store.summary.groups.filter { groups.contains($0) && !store.summary.subscriptions.contains($0) }
        picked = mainGroup(in: base.config).flatMap { written.contains($0) ? $0 : nil }
    }

    /// The group nodes are picked in: the last one with a choice on the way everything goes that no
    /// rule sends elsewhere, or the first with one.
    private func mainGroup(in config: JSONValue) -> String? {
        let sources = Set(store.summary.subscriptions)
        var found: String?
        var next = Profile.final(config)
        for _ in 0..<8 {
            guard let tag = next, store.isManual(tag), !sources.contains(tag) else { break }
            found = tag
            next = store.selected(tag)
        }
        return found ?? store.allGroups.first { store.isManual($0) && !sources.contains($0) }
    }

    /// Of what else a configuration has nothing is missed where only its nodes are asked for.
    private func skippedLines(_ p: ConfigImportPreview) -> [ImportPlan.SkippedLine] {
        ImportPlan.skippedLines(p, nodesOnly: into != nil)
    }

    private func load(_ text: String, taken: Set<String>) async {
        let connection = store.connection
        let catalog = store.catalog
        if let url = Self.address(text) {
            do {
                let p = try await connection.call(Methods.configImport, ConfigImportInput(url: url), timeout: .seconds(60))
                setConfig(p, catalog: catalog, url: url, taken: taken)
            } catch {
                self.error = KernelStore.message(error)
            }
            return
        }
        do {
            var p = try await connection.call(Methods.configImport, ConfigImportInput(text: text))
            if let opened, !opened.name.isEmpty { p.name = opened.name }
            setConfig(p, catalog: catalog, url: nil)
        } catch let first {
            userinfo = nil
            // Share links and bare node lists are not a configuration; the node parser
            // reads them.
            do {
                let nodes = try await connection.call(Methods.subscriptionParse, SubscriptionParse(text: text))
                guard !nodes.nodes.isEmpty else { throw first }
                setNodes(.list(nodes.nodes), count: nodes.nodes.count, skipped: ImportPlan.skippedLines(nodes.skipped))
            } catch {
                self.error = KernelStore.message(first)
            }
        }
    }

    private func setConfig(_ p: ConfigImportPreview, catalog: Catalog, url: String?, taken: Set<String> = []) {
        let counts = ImportPlan.counts(p, catalog: catalog)
        userinfo = p.userinfo
        // To a followed configuration only nodes can be added: an address as their source.
        // What someone gave whole is one of its own.
        let nodesOnly = into != nil || store.followed && opened == nil
        if let url, nodesOnly && counts.nodes > 0 {
            setNodes(.source(name: ImportPlan.sourceName(url, called: p.name, taken: taken), url: url),
                     count: counts.nodes, skipped: skippedLines(p))
            return
        }
        if let url, p.format == .rivulet || p.report.items.contains(where: { $0.location == "/route/final" && $0.status == .rewritten }),
           counts.groups == 0 && counts.rules == 0 {
            guard counts.nodes > 0, counts.sources == 0 else {
                error = TextTable.text(.reason, "import.no_nodes")
                return
            }
            setNodes(.source(name: ImportPlan.sourceName(url, called: p.name, taken: taken), url: url),
                     count: counts.nodes, skipped: ImportPlan.skippedLines(p))
            return
        }
        if nodesOnly || url == nil && ImportPlan.nodesOnly(counts) {
            let nodes = p.fragment.nodes.filter { catalog.role($0["type"]?.stringValue ?? "") == .node }
            guard !nodes.isEmpty else { error = TextTable.text(.reason, "import.no_nodes"); return }
            setNodes(.list(nodes), count: nodes.count, skipped: skippedLines(p))
            return
        }
        preview = .config(p, counts: counts, url: url)
    }

    private func setNodes(_ nodes: ImportPlan.Nodes, count: Int, skipped: [ImportPlan.SkippedLine]) {
        var nodes = nodes
        there = false
        if case .source(_, let url) = nodes, let name = has(url) { (nodes, there) = (.source(name: name, url: url), true) }
        preview = .nodes(nodes, count: count, skipped: skipped)
        groupChoices = choices(for: nodes)
        // Added to a configuration there is, they go where its user picks nodes.
        group = (into == nil ? nil : picked) ?? groupChoices.first ?? ""
    }

    public func back() {
        guard !busy else { return }
        preview = nil
        profile = nil
        error = nil
        detail = nil
        previewTarget = nil
    }

    /// Groups the nodes can go into.
    public private(set) var groupChoices: [String] = []

    private func choices(for nodes: ImportPlan.Nodes) -> [String] {
        // A group of its own cannot be made in a followed configuration.
        if store.followed, case .list = nodes { return written }
        return ImportPlan.groupChoices(nodes: nodes, existing: written, taken: occupied)
    }

    /// Adds what the preview shows (``Preview``).
    public func apply() {
        guard begin() else { return }
        Task { _ = await finish() }
    }

    /// ``apply()``, waited for: whether it is there now.
    public func applied() async -> Bool {
        guard begin() else { return false }
        return await finish()
    }

    private func begin() -> Bool {
        guard !busy, preview != nil, reader != nil || previewTarget != nil else { return false }
        working = true
        error = nil
        detail = nil
        return true
    }

    private func finish() async -> Bool {
        defer { working = false }
        do {
            if case .config(_, _, let url)? = preview, let profile {
                try await create(profile, url: url)
            } else {
                let view = try await store.configView()
                guard view.file.path != nil else { throw ImportError.noFile }
                switch preview {
                case .config(let p, _, let url)?: try await create(p, url: url, beside: view)
                case .nodes(let nodes, let count, _)?:
                    guard let target = previewTarget, target.path == view.file.path, target.generation == view.generation
                    else { throw ImportError.changed }
                    added = (count, into ?? view.file.profile ?? ImportPlan.startupProfile)
                    guard try await add(nodes, to: view) else { return false }
                case nil: return false
                }
            }
            await finished()
            return true
        } catch {
            failed(KernelStore.message(error), ours: error is ImportError)
            return false
        }
    }

    private func finished() async {
        await store.loadStopped()
        if into != nil {
            // Nothing tells of a change to one that does not run.
            await store.loadConfig()
            if case .nodes(.source(let name, _), _, _)? = preview { source = provided ? nil : existing ?? name }
        }
        done = true
        if into != nil { Task { [store] in await store.askAdded() } }
    }

    private func failed(_ why: String, ours: Bool = false) {
        if reader != nil { detail = why }
        error = ours || reader == nil && Self.address(input) == nil ? why : L("导入失败，请检查连接后重试。")
    }

    private func create(_ p: ConfigImportPreview, url: String?, beside view: ConfigView) async throws {
        let there = try await store.connection.call(Methods.profileList, Empty())
        let before = there.first(where: \.current)?.name
        if let url {
            made(try await store.connection.call(
                Methods.profileCreate, NewProfile(actor: KernelStore.actor, select: true, url: url), timeout: .seconds(60)), over: before)
            return
        }
        let taken = Set(there.map(\.name))
        let name = file.map { ImportPlan.profileName(for: $0, taken: taken) } ?? ImportPlan.profileName(opened?.name ?? "", taken: taken)
        // One of ours stays as written; another client's brings nothing of this device's.
        let text = p.format == .rivulet ? origin : ImportPlan.profile(p.fragment, beside: view.file.config)
        try await store.importProfile(name, config: text)
        made(CreatedProfile(name: name), over: before)
    }

    /// What the ``Reader`` made, as a new configuration in use from now on.
    private func create(_ read: FirstProfile, url: String?) async throws {
        let new: NewProfile
        let there = fresh ? [] : (try? await store.calls.call(Methods.profileList, Empty())) ?? []
        if let url {
            new = NewProfile(actor: KernelStore.actor, firstUse: fresh, select: true, url: url)
        } else {
            let base = fresh ? nil : try? await store.configView()
            // In the first use the kernel numbers a name that is taken.
            let taken = Set(there.map(\.name))
            let name = file.map { ImportPlan.profileName(for: $0, taken: taken) } ?? ImportPlan.profileName(read.name ?? "", taken: taken)
            // One of ours stays as written; another client's has nothing of this device's.
            let text = if let base, read.preview.format != .rivulet, !read.nodesOnly {
                ImportPlan.profile(read.preview.fragment, beside: base.file.config)
            } else {
                read.configText
            }
            new = NewProfile(actor: KernelStore.actor, config: text, firstUse: fresh, name: name, select: true)
        }
        made(try await store.calls.call(Methods.profileCreate, new, timeout: .seconds(60)), over: there.first(where: \.current)?.name)
    }

    private func made(_ profile: CreatedProfile, over before: String?) {
        created = profile.name
        replaced = before == profile.name ? nil : before
        existing = profile.existing == true ? profile.name : nil
    }

    /// Whether the nodes are there now: a provider's configuration asks first, as this makes it
    /// the user's own.
    private func add(_ nodes: ImportPlan.Nodes, to view: ConfigView) async throws -> Bool {
        guard view.file.fromFile else { throw ImportError.noFile }
        let file = ChangeBase(view).config
        if case .source(_, let url) = nodes, ImportPlan.follows(url, in: view.file.config) {
            let status = try await store.calls.call(Methods.managedUpdate, ProfileQuery(), timeout: .seconds(60))
            await store.loadManaged()
            (existing, provided) = (ConfigText.provider(status), true)
            return true
        }
        if case .source(_, let url) = nodes, let same = ImportPlan.source(from: url, in: file) ?? ImportPlan.source(from: url, in: view.config) {
            _ = try await store.calls.call(Methods.subscriptionUpdate, SubscriptionUpdate(name: same), timeout: .seconds(60))
            // It is newer now, which no event tells when its nodes are the same.
            await store.window?.nodes?.loadSubscriptions()
            existing = same
            return true
        }
        let ops = if into != nil, case .source(let name, let url) = nodes {
            adding(name, url: url, to: file)
        } else if FollowedFile.follows(file) {
            FollowedFile.addNodes(nodes, into: group, taken: ImportPlan.names(file).union(ImportPlan.names(view.config)), in: file)
        } else {
            ConfigPatch.ops(from: file, to: ImportPlan.addNodes(file, nodes: nodes, group: group, catalog: store.catalog, routes: setsRoute))
        }
        guard !ops.isEmpty else { return true }
        if store.isManaged {
            asked = true
            store.requestTakeover(with: ops, base: view.generation, doing: L("添加节点")) { [weak self] in
                self?.asked = false
                self?.failed($0)
            } then: { [weak self] in
                await self?.finished()
                self?.asked = false
            }
            return false
        }
        _ = try await store.calls.call(
            Methods.configWrite,
            WritePatch(actor: KernelStore.actor, baseGeneration: view.generation, basePath: view.file.path, patch: RuleChange.json(ops)))
        return true
    }

    /// A new source in a group of its own, or in one there is and then in no other where the
    /// kernel can do without.
    private func adding(_ name: String, url: String, to file: JSONValue) -> [JSONValue] {
        let joined = group == name ? nil : group
        let own = joined == nil || !store.catalog.supportsUngroupedSource(remote: true)
        return FollowedFile.follows(file)
            ? FollowedFile.addSource(name, url: url, into: joined, createGroup: own, in: file)
            : ConfigPatch.ops(from: file, to: ImportPlan.addSource(file, name: name, url: url, into: joined, createGroup: own))
    }

    enum ImportError: LocalizedError {
        case noFile, changed
        var errorDescription: String? {
            switch self {
            case .changed: L("配置已变，请重新预览。")
            case .noFile: L("Rivulet 不是从配置文件启动的")
            }
        }
    }
}
