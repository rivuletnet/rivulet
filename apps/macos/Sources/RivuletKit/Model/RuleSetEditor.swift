import Foundation
import Observation
import RivuletControl

/// Preserve unrecognized keys in a rule set. A switch of source drops just the
/// old source's keys. The original name stays stable for all referencing rules.
public struct RuleSetDraft: Equatable, Sendable {
    public var name: String
    public var remote: Bool
    public var url: String
    public var path: String
    public var format: String
    public var behavior: String
    public var interval: String
    public var detour: String
    private var fields: [String: JSONValue]

    public init(_ entry: JSONValue? = nil) {
        let raw = entry?.objectValue ?? [:]
        fields = raw
        name = raw["name"]?.stringValue ?? ""
        remote = entry == nil || raw["type"]?.stringValue == "remote"
        url = raw["url"]?.stringValue ?? ""
        path = raw["path"]?.stringValue ?? ""
        format = raw["format"]?.stringValue ?? "binary"
        behavior = raw["behavior"]?.stringValue ?? ""
        interval = raw["update_interval"]?.stringValue ?? ""
        detour = raw["download_detour"]?.stringValue ?? ""
    }

    public var needsBehavior: Bool { format == "mihomo-text" || format == "mihomo-yaml" }
    public var key: String { name.trimmingCharacters(in: .whitespacesAndNewlines) }
    public var problem: String? {
        if key.isEmpty { return L("填写规则集名称") }
        if needsBehavior && behavior.isEmpty { return L("选择条目类型") }
        if remote {
            if url.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return L("填写规则集地址") }
            guard let address = WebAddress.complete(url) else { return WebAddress.problem(url) ?? L("https:// 后面缺域名") }
            if address.contains(#/://[^/?#]*@/#) { return L("地址里不能带用户名和密码") }
        } else if path.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return L("选择本地文件或填写路径") }
        return nil
    }

    public var value: JSONValue {
        var result = fields
        func nonempty(_ text: String) -> JSONValue? {
            let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
            return text.isEmpty ? nil : .string(text)
        }
        result["name"] = .string(key)
        result["type"] = .string(remote ? "remote" : "local")
        result["format"] = .string(format)
        result["url"] = remote ? nonempty(WebAddress.complete(url) ?? url) : nil
        result["path"] = remote ? nil : nonempty(path)
        result["update_interval"] = remote ? nonempty(interval) : nil
        result["download_detour"] = remote ? nonempty(detour) : nil
        result["behavior"] = needsBehavior || format == "mihomo-mrs" ? nonempty(behavior) : nil
        return .object(result)
    }
}

@MainActor @Observable
public final class RuleSetEditor: Identifiable {
    private let model: RulesModel
    public private(set) var name: String?
    private var generation: UInt64?
    private var path: String?
    private var names: Set<String> = []
    private var initial: RuleSetDraft?
    public var draft = RuleSetDraft() { didSet { if draft != initial { restored = false } } }
    /// For a moment after its changes were given up.
    public private(set) var restored = false
    public private(set) var error: String?
    private var working = false
    public var store: KernelStore { model.store }
    public var busy: Bool { working || model.store.managedBusy }
    /// What was asked for is in the configuration.
    public private(set) var done = false
    public var ready: Bool { initial != nil }
    public var changed: Bool { ready && draft != initial }
    public var outbounds: [String] { model.outbounds }
    public var problem: String? {
        if name == nil && names.contains(draft.key) { return L("这个名字已被占用") }
        return draft.problem
    }

    public init(model: RulesModel, name: String? = nil) {
        self.model = model
        self.name = name
    }

    /// Back to what the file has.
    public func discard() {
        if let initial { draft = initial }
        error = nil
        restored = true
        Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(1_300))
            self?.restored = false
        }
    }

    /// Reads the rule set; `again`, for what the file has of it since.
    public func load(again: Bool = false) async {
        guard again || !ready, !working else { return }
        if !again { working = true }
        defer { if !again { working = false } }
        error = nil
        do {
            let v = try await model.store.connection.call(Methods.configGet)
            guard !again || !changed else { return }
            guard v.file.fromFile, v.file.path != nil else {
                error = L("当前配置不可写，请先在配置页应用文件。")
                return
            }
            let effective = v.config["rule_sets"]?.arrayValue ?? []
            // Those of a followed configuration are the other device's, and only shown.
            let file = FollowedFile.follows(v.file.config) ? effective : ChangeBase(v).config["rule_sets"]?.arrayValue ?? []
            if let name {
                guard let entry = file.first(where: { Profile.name($0) == name }),
                      effective.first(where: { Profile.name($0) == name }) == entry else {
                    error = L("规则集已变更或有临时修改，请先核对配置。")
                    return
                }
                draft = RuleSetDraft(entry)
            }
            names = Set((file + effective).compactMap(Profile.name))
            generation = v.generation
            path = v.file.path
            initial = draft
        } catch { self.error = KernelStore.message(error) }
    }

    /// Writes the change, or asks first where it makes a provider's configuration the user's own.
    public func save(removing: Bool = false) async {
        guard let generation, !busy, removing ? name != nil : (changed && problem == nil) else { return }
        working = true
        error = nil
        defer { working = false }
        let key = name ?? draft.key
        let op = ComponentChange.op(removing ? "remove" : "upsert", section: "rule_sets",
                                    name: key, value: removing ? nil : draft.value)
        let patch = RuleChange.json([op])
        let managed = model.store.isManaged
        let connection = model.store.connection
        do {
            let plan = try await connection.call(Methods.configPlan, PlanRequest(variant: .patch(patch), target: managed ? .takeover : .write))
            guard plan.baseGeneration == generation, plan.invalidated.isEmpty else {
                error = plan.baseGeneration == generation ? L("更改会使临时规则失效，请先处理临时修改。") : L("配置已更新，请重新打开规则集。")
                return
            }
            if managed {
                model.store.requestTakeover(with: [op], base: generation, doing: L("%@规则集「%@」", removing ? L("删除") : name == nil ? L("新增操作") : L("修改"), key)) { [weak self] in
                    self?.error = $0
                } then: { [weak self] in
                    await self?.saved(key, removing: removing)
                }
                return
            }
            let made = try await connection.call(Methods.configWrite, WritePatch(actor: KernelStore.actor, baseGeneration: generation,
                                                                                basePath: path, patch: patch)).generation
            let new = name == nil
            await saved(key, removing: removing)
            // A sheet that closes says so itself.
            if model.setEditor === self || model.setEditor == nil && removing { await model.tell(removing ? L("已删除") : new ? L("已添加") : L("已保存"), undoing: generation, made: made) }
        } catch {
            self.error = KernelStore.message(error)
        }
    }

    private func saved(_ key: String, removing: Bool) async {
        initial = draft
        if !removing { name = key }
        await model.reload()
        if removing, model.setEditor === self { model.dismiss() }
        model.ruleSetSelection = removing ? [] : [key]
        done = true
    }
}
