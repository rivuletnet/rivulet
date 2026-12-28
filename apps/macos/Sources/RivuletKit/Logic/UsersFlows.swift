import RivuletControl

extension Stats {
    /// The connections open now, as the list of them counts: without those the kernel opened
    /// itself.
    public var usersFlows: UInt64 { activeFlows - min(ownFlows, activeFlows) }
}
