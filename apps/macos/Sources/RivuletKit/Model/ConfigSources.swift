import Foundation
import Observation
import RivuletControl

/// The subscriptions a configuration takes its nodes from: how current they are, and getting
/// one again now.
@MainActor @Observable
public final class ConfigSources {
    /// An answer that is there at once still shows that something was asked.
    nonisolated static let shownFor = Duration.milliseconds(700)

    @ObservationIgnored private unowned let store: KernelStore
    public private(set) var list: [SubscriptionStatus] = []
    /// The names of those being updated.
    public private(set) var updating: Set<String> = []
    /// Why the kernel could not even be asked, by name.
    private var unasked: [String: String] = [:]

    public init(store: KernelStore) { self.store = store }

    /// Why the last update of `source` failed, in a few words and in all of them.
    public func failure(_ source: SubscriptionStatus) -> (text: String, help: String)? {
        if updating.contains(source.name) { return nil }
        if let why = unasked[source.name] { return (L("更新失败：%@", why), why) }
        guard source.failed else { return nil }
        return (L("更新失败：%@", RuleSetText.briefly(source, category: source.category)), RuleSetText.failure(source, category: source.category))
    }

    public func load() async {
        guard updating.isEmpty, let found = try? await store.calls.call(Methods.subscriptionList) else { return }
        list = found.filter { $0.type == .remote }
    }

    public func update(_ name: String) {
        guard updating.insert(name).inserted else { return }
        unasked[name] = nil
        let calls = store.calls
        Task {
            async let shown: Void? = try? Task.sleep(for: Self.shownFor)
            do {
                let status = try await calls.call(Methods.subscriptionUpdate, SubscriptionUpdate(name: name), timeout: .seconds(60))
                if let i = list.firstIndex(where: { $0.name == name }) { list[i] = status }
            } catch {
                unasked[name] = KernelStore.message(error)
            }
            _ = await shown
            updating.remove(name)
        }
    }
}
