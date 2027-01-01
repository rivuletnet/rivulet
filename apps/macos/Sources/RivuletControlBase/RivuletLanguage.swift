import Foundation

/// The language of this process. Picking another one takes effect on the next launch.
/// Extensions can resolve the preference from their shared defaults in the same way.
public enum RivuletLanguage: String, CaseIterable, Sendable {
    case zh, en, ru

    public static let defaultsKey = "RivuletLanguage"
    public static let system = "system"

    public static func resolve(_ preference: String?, preferred: [String] = Locale.preferredLanguages) -> Self {
        if let preference, let language = Self(rawValue: preference) { return language }
        for identifier in preferred {
            let code = identifier.prefix { $0 != "-" && $0 != "_" }.lowercased()
            if let language = Self(rawValue: code) { return language }
        }
        return .en
    }

    public static func read(from defaults: UserDefaults = .standard) -> Self {
        resolve(defaults.string(forKey: defaultsKey))
    }

    /// Call at process launch, before any views or notification topics are created.
    /// The app and its extensions share one selection with the generated phrases.
    public static func configure(from defaults: UserDefaults = .standard) {
        TextTable.language = read(from: defaults).rawValue
    }

    public static var current: Self { Self(rawValue: TextTable.language) ?? .en }

    public var locale: Locale {
        Locale(identifier: self == .zh ? "zh-Hans" : rawValue)
    }

    public var manualURL: URL {
        let base = URL(string: "https://rivuletnet.github.io/rivulet/")!
        return self == .zh ? base : base.appending(path: rawValue, directoryHint: .isDirectory)
    }

    public var nativeName: String {
        switch self {
        case .zh: "简体中文"
        case .en: "English"
        case .ru: "Русский"
        }
    }

    private static let schemaText: [String: [String: String]] = {
        guard let file = Bundle.module.url(forResource: "schema-text", withExtension: "json"),
              let data = try? Data(contentsOf: file) else { return [:] }
        return (try? JSONDecoder().decode([String: [String: String]].self, from: data)) ?? [:]
    }()

    /// Only for titles and descriptions supplied by the configuration schema.
    package func schemaLabel(_ source: String) -> String {
        self == .zh ? source : Self.schemaText[source]?[rawValue] ?? source
    }

    package enum Noun: String { case files, nodes, rules, connections, members, accounts, groups }

    package func count(_ noun: Noun, _ number: some BinaryInteger) -> String {
        let format = Bundle.module.localizedString(forKey: noun.rawValue, value: nil, table: "Counts", localizations: [locale.language])
        return String(format: format, locale: locale, arguments: [Int64(clamping: number)])
    }

    package func localized(_ key: StaticString, arguments: [Any] = []) -> String {
        let format = Bundle.module.localizedString(forKey: key.description, value: nil, table: nil, localizations: [locale.language])
        guard !arguments.isEmpty else { return format }
        return String(format: format, arguments: arguments.map { String(describing: $0) })
    }
}

/// Only literals are keys. Values from the user and the control protocol stay opaque,
/// including percent signs, punctuation and text identical to another key.
@usableFromInline package func L(_ key: StaticString, _ arguments: Any...) -> String {
    RivuletLanguage.current.localized(key, arguments: arguments)
}
