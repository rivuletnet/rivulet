import Foundation
import RivuletKit
import RivuletUI
import Testing

struct LanguageTests {
    @Test func preferredLanguages() {
        #expect(RivuletLanguage.resolve(nil, preferred: ["fr", "zh-Hant-TW", "en"]) == .zh)
        #expect(RivuletLanguage.resolve("system", preferred: ["ru_RU", "en-US"]) == .ru)
        #expect(RivuletLanguage.resolve("invalid", preferred: ["de", "ja"]) == .en)
        #expect(RivuletLanguage.resolve("ru", preferred: ["zh-Hans"]) == .ru)
        #expect(RivuletLanguage.resolve("en", preferred: ["ru"]) == .en)
        #expect(RivuletLanguage.resolve("system", preferred: []) == .en)
    }

    @Test func resourcesAndArguments() {
        let name = "节点 %@ %1$@ «server»"
        for (language, text, path) in [(RivuletLanguage.zh, "更新 ", ""), (.en, "Update ", "en/"), (.ru, "Обновить ", "ru/")] {
            #expect(language.localized("更新 %@", arguments: [name]) == text + name)
            #expect(language.manualURL.absoluteString == "https://rivuletnet.github.io/rivulet/" + path)
            #expect(language.schemaLabel(name) == name)
        }
    }

    @Test func nativeCountForms() {
        #expect(RivuletLanguage.zh.count(.nodes, 2) == "2 个节点")
        #expect(RivuletLanguage.en.count(.nodes, 1) == "1 node")
        #expect(RivuletLanguage.en.count(.nodes, 2) == "2 nodes")
        for (n, noun) in [(1, "узел"), (2, "узла"), (5, "узлов"), (11, "узлов"), (21, "узел"), (22, "узла")] {
            #expect(RivuletLanguage.ru.count(.nodes, n) == "\(n) \(noun)")
        }
    }

    @MainActor @Test func localPreference() {
        let suite = "dev.rivulet.tests.\(UUID())"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }
        let settings = AppSettings(defaults: defaults)
        #expect(settings.language == RivuletLanguage.system)
        let launch = RivuletLanguage.current
        settings.language = "ru"
        #expect(RivuletLanguage.read(from: defaults) == .ru)
        #expect(AppSettings(defaults: defaults).language == "ru")
        #expect(RivuletLanguage.current == launch)
    }
}
