/// Remove only one display prefix. A stored ID can itself begin with
/// "service:", and links must keep the full key returned by the kernel.
public enum ServiceLabel {
    public static func historical(_ id: String) -> String {
        name(id) + L("（旧分类）")
    }

    /// In a view that labels the service type separately.
    package static func name(_ id: String) -> String {
        let prefix = ["service:", "atlas:", "legacy:"].first { id.hasPrefix($0) }
        return String(id.dropFirst(prefix?.count ?? 0))
    }

    /// For fields shared by domains and historical IDs without a kind.
    public static func label(_ name: String) -> String {
        isDomain(name) ? name : historical(name)
    }

    /// Only check canonical spelling. The kernel owns public suffix rules
    /// and decides whether recent traffic authorizes a request.
    public static func isDomain(_ name: String) -> Bool {
        guard name.utf8.count <= 253, name.contains(".") else { return false }
        let labels = name.split(separator: ".", omittingEmptySubsequences: false)
        return labels.last?.contains(where: \.isLetter) == true && labels.allSatisfy { label in
            (1...63).contains(label.utf8.count) && label.first != "-" && label.last != "-"
                && label.utf8.allSatisfy { (97...122).contains($0) || (48...57).contains($0) || $0 == 45 }
        }
    }
}
