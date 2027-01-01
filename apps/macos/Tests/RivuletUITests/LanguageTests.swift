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
            RivuletLanguage.$current.withValue(language) {
                #expect(L("更新 %@", name) == text + name)
                #expect(language.manualURL.absoluteString == "https://rivuletnet.github.io/rivulet/" + path)
                #expect(language.schemaLabel(name) == name)
            }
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
