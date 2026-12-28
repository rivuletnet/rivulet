extension RuntimeState {
    /// Every member of every group by its name: the kernel names a subscription all of whose
    /// nodes are members once, not each of them again.
    public func expanded() -> RuntimeState {
        var state = self
        state.groups = groups.mapValues { group in
            guard let whole = group.subscriptions, !whole.isEmpty else { return group }
            var group = group
            var rest = group.members[...], members: [String] = [], taken: UInt64 = 0
            for source in whole {
                let own = Int(source.at - min(taken, source.at))
                members += rest.prefix(own)
                rest = rest.dropFirst(own)
                taken = source.at
                members += (subscriptions?[source.name] ?? []).map(\.name)
            }
            group.members = members + rest
            group.subscriptions = nil
            return group
        }
        return state
    }
}
