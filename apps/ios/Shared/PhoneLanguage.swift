import Foundation

/// Each process keeps its launch language. The choice is local to this device, including
/// the extensions in the App Group. System-owned prompts use InfoPlist.strings.
enum PhoneLanguage: String, CaseIterable {
    case system, zh, en, ru

    static let key = "RivuletLanguage"
    static var preference: Self {
        Self(rawValue: SharedDefaults.store.string(forKey: key) ?? "") ?? .system
    }

    static let current = preference.resolved(Locale.preferredLanguages)

    /// The shared Apple package reads the process defaults on first use. Register only
    /// this language for this launch. The App Group remains the sole persistent store.
    static func prepareProcess() -> String {
        UserDefaults.standard.register(defaults: [key: preference.rawValue])
        return current.rawValue
    }

    func resolved(_ languages: [String]) -> Self {
        guard self == .system else { return self }
        for language in languages {
            let code = language.prefix { $0 != "-" && $0 != "_" }.lowercased()
            if let choice = Self(rawValue: code), choice != .system { return choice }
        }
        return .en
    }

    var title: String {
        switch self {
        case .system: phoneText("System")
        case .zh: "简体中文"
        case .en: "English"
        case .ru: "Русский"
        }
    }

    var manual: URL {
        let root = URL(string: "https://rivuletnet.github.io/rivulet/")!
        return self == .zh ? root : root.appending(path: rawValue, directoryHint: .isDirectory)
    }

    private static let localization = current == .zh ? "zh-Hans" : current.rawValue
    static let listSeparator = current == .zh ? "、" : ", "
    static let locale = Locale(identifier: localization)
    static let bundle = Bundle.main.url(forResource: localization, withExtension: "lproj").flatMap(Bundle.init(url:)) ?? .main
}

/// The bundle selects the translation, the locale its formatting and plural rules.
func phoneText(_ key: String.LocalizationValue) -> String {
    String(localized: key, bundle: PhoneLanguage.bundle, locale: PhoneLanguage.locale)
}
