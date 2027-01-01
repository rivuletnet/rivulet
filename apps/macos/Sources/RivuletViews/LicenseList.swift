import RivuletControl
import SwiftUI

private struct Grant: Decodable, Hashable {
    let group, name, version, license, copyright, source, body: String
}

private struct Library: Identifiable {
    let id: String
    let grants: [Grant]
    var license: String { Set(grants.map(\.license)).sorted().joined(separator: " / ") }

    #if os(macOS)
    static let parts = ["macos", "desktop", "panel", "common"]
    #else
    static let parts = ["ios", "mobile", "common"]
    #endif

    static func load() throws -> [Library] {
        let grants = try parts.flatMap { part -> [Grant] in
            guard let file = Bundle.main.url(forResource: part, withExtension: "json", subdirectory: part) else {
                if part == "panel" { return [] }
                throw CocoaError(.fileNoSuchFile)
            }
            return try JSONDecoder().decode([Grant].self, from: Data(contentsOf: file))
        }
        return Dictionary(grouping: grants, by: \.group).map { Library(id: $0.key, grants: $0.value) }
            .sorted { $0.id.localizedCaseInsensitiveCompare($1.id) == .orderedAscending }
    }

    func texts() throws -> [String] {
        var seen = Set<String>()
        return try grants.compactMap { grant in
            guard seen.insert(grant.body).inserted else { return nil }
            for part in Self.parts {
                if let url = Bundle.main.url(forResource: grant.body, withExtension: nil, subdirectory: part) {
                    return try String(contentsOf: url, encoding: .utf8)
                }
            }
            throw CocoaError(.fileNoSuchFile)
        }
    }
}

public struct LicenseList: View {
    public init() {}
    @State private var libraries: [Library] = []
    @State private var failure: String?
    #if os(macOS)
    @State private var selected: Library?
    @Environment(\.dismiss) private var dismiss
    #endif

    public var body: some View {
        #if os(macOS)
        VStack(spacing: 0) {
            HStack {
                if selected != nil {
                    Button { selected = nil } label: { Image(systemName: "chevron.left") }
                        .buttonStyle(.plain).keyboardShortcut(.cancelAction)
                }
                Text(selected?.id ?? TextTable.text(.message, "open_source_licenses")).font(.headline)
                Spacer()
            }.padding(.horizontal, 20).frame(height: 50)
            Divider()
            ZStack {
                rows.opacity(selected == nil ? 1 : 0).disabled(selected != nil).accessibilityHidden(selected != nil)
                if let selected { LicenseDetail(library: selected) }
            }.background(Theme.raised)
            Divider()
            HStack {
                Spacer()
                Button(L("完成")) { dismiss() }.keyboardShortcut(.defaultAction)
            }.padding(16)
        }.frame(width: 540, height: 540)
        #else
        rows
        #endif
    }

    private var rows: some View {
        WorkspaceForm {
            if let failure { Text(failure) }
            ForEach(libraries) { library in
                #if os(macOS)
                Button { selected = library } label: {
                    HStack {
                        Text(library.id)
                        Spacer()
                        Text(library.license).foregroundStyle(Theme.t3)
                        Image(systemName: "chevron.right").font(.caption.weight(.medium)).foregroundStyle(Theme.t4)
                    }.frame(maxWidth: .infinity, minHeight: 26).contentShape(Rectangle())
                }.buttonStyle(OverviewButtonStyle())
                #else
                NavigationLink {
                    LicenseDetail(library: library).workspacePage().navigationTitle(library.id)
                } label: {
                    LabeledContent(library.id, value: library.license)
                }
                #endif
            }
        }
        .task {
            guard libraries.isEmpty else { return }
            do { libraries = try await Task.detached { try Library.load() }.value }
            catch { failure = error.localizedDescription }
        }
    }
}

private struct LicenseDetail: View {
    let library: Library
    @State private var texts: [String] = []

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 16) {
                ForEach(library.grants, id: \.self) { grant in
                    VStack(alignment: .leading, spacing: 5) {
                        Text(verbatim: grant.name + "  " + grant.version).font(.headline)
                        Text(grant.license).foregroundStyle(.secondary)
                        if !grant.copyright.isEmpty { Text(verbatim: grant.copyright) }
                        if let url = URL(string: grant.source), let host = url.host {
                            Link(host, destination: url)
                        }
                    }
                }
                ForEach(texts.indices, id: \.self) { i in
                    Divider()
                    Text(verbatim: texts[i])
                }
            }.font(.callout).textSelection(.enabled).padding()
        }
        .task {
            do { texts = try await Task.detached { try library.texts() }.value }
            catch { texts = [error.localizedDescription] }
        }
    }
}
