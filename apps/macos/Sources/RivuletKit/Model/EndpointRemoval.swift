import Foundation
import Observation
import RivuletControl

/// The row that was clicked, independent of sidebar selection. Only the named
/// file entry may be removed. Device identity can be shared with another endpoint.
@MainActor @Observable
public final class EndpointRemoval: Identifiable {
    private let store: KernelStore
    private let target: ConfigSummary.Component
    private let path: String?
    private var write: WritePatch?
    public private(set) var affectedFlows: UInt64?
    public private(set) var error: String?
    public private(set) var saving = false
    public var name: String { target.name }
    public var type: String { target.type }

    public init(store: KernelStore, target: ConfigSummary.Component) {
        self.store = store
        self.target = target
        path = store.configPath
    }

    private func obstacle(in view: ConfigView) -> String? {
        if view.managedSections?.contains("endpoints") == true {
            return L("端点跟着订阅更新。请先在配置页改成自定义。")
        }
        guard view.file.fromFile, let path, path == view.file.path else {
            return L("当前配置文件已切换或不可写。请在配置页检查。")
        }
        if view.file.config["managed"]?["download_detour"]?.stringValue == name {
            return L("请先修改这份配置下载更新用的出口。")
        }
        // In a followed configuration the kernel takes it out of the groups it was added to.
        let followed = FollowedFile.follows(view.file.config)
        for config in followed ? [view.file.config] : [view.config, view.file.config] {
            guard target.kind == .endpoint,
                  Profile.endpoints(config).first(where: { Profile.name($0) == name }) == target.value else {
                return L("端点已变更，或有临时修改。请核对当前配置。")
            }
            let groups = followed ? [] : Profile.groups(config).filter { Profile.members($0).contains(name) }.compactMap(Profile.name)
            if !groups.isEmpty { return L("请先从组「%@」中移除此端点。", groups.joined(separator: L("」、「"))) }
            let places = ComponentRemoval(name, section: "endpoints", in: config, catalog: store.catalog).places
            if !places.isEmpty { return TextTable.text(.message, "remove_first", ["places": places.joined(separator: L("、"))]) }
        }
        return nil
    }

    public func prepare() async {
        guard !saving else { return }
        write = nil
        affectedFlows = nil
        error = nil
        do {
            let view = try await store.configView()
            guard !Task.isCancelled else { return }
            if let reason = obstacle(in: view) {
                error = reason
                return
            }
            let patch = RuleChange.json([ComponentChange.op("remove", section: "endpoints", name: name)])
            write = WritePatch(actor: KernelStore.actor, baseGeneration: view.generation, basePath: path,
                               connectionPolicy: .preserve, patch: patch)
            // Nothing runs that it could touch; the write checks the rest.
            if store.stopped?.isStopped == true, !store.status.isOpen { return }
            write = nil
            let plan = try await store.connection.call(Methods.configPlan, PlanRequest(variant: .patch(patch), target: .write))
            guard !Task.isCancelled else { return }
            guard plan.baseGeneration == view.generation else {
                error = L("配置已更新，请重新检查。")
                return
            }
            guard plan.invalidated.isEmpty else {
                error = L("删除会使临时修改失效。请先在配置页处理这些修改。")
                return
            }
            write = WritePatch(actor: KernelStore.actor, baseGeneration: plan.baseGeneration, basePath: path,
                               connectionPolicy: .preserve, patch: patch)
            affectedFlows = plan.affectedFlows
        } catch {
            guard !Task.isCancelled else { return }
            self.error = KernelStore.message(error)
        }
    }

    /// Consume the exact preview once. A failed or stale write needs a fresh review.
    public func remove() async -> Bool {
        guard let write, !saving else { return false }
        self.write = nil
        saving = true
        defer { saving = false }
        do {
            _ = try await store.call(Methods.configWrite, write)
            await store.loadConfig()
            if type == EndpointKind.tailscale { await store.refreshTailscale() }
            return true
        } catch {
            affectedFlows = nil
            self.error = KernelStore.message(error)
            return false
        }
    }
}
