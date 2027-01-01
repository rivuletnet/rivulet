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

    @TaskLocal public static var current: RivuletLanguage = read()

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

    package func localized(_ key: String) -> String {
        Bundle.module.localizedString(forKey: key, value: nil, table: nil, localizations: [locale.language])
    }
}

/// Only literals are keys. Values from the user and the control protocol stay opaque,
/// including percent signs, punctuation and text identical to another key.
package func L(_ key: StaticString, _ arguments: Any...) -> String {
    let format = RivuletLanguage.current.localized(key.description)
    guard !arguments.isEmpty else { return format }
    return String(format: format, arguments: arguments.map { String(describing: $0) })
}
