import Foundation
import RivuletControl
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

    @Test func packagedSchemaLabels() {
        // A missing SwiftPM resource silently falls back to the schema's Chinese source.
        let title = "路径数"
        #expect(RivuletLanguage.zh.schemaLabel(title) == title)
        #expect(RivuletLanguage.en.schemaLabel(title) == "Number of paths")
        #expect(RivuletLanguage.ru.schemaLabel(title) == "Число путей")
    }

    @Test func nativeCountForms() {
        #expect(RivuletLanguage.zh.count(.nodes, 2) == "2 个节点")
        #expect(RivuletLanguage.en.count(.nodes, 1) == "1 node")
        #expect(RivuletLanguage.en.count(.nodes, 2) == "2 nodes")
        for (n, noun) in [(1, "узел"), (2, "узла"), (5, "узлов"), (11, "узлов"), (21, "узел"), (22, "узла")] {
            #expect(RivuletLanguage.ru.count(.nodes, n) == "\(n) \(noun)")
        }
    }

    @Test func shortTimeoutsAndFindingSentences() {
        let stages: [String?] = ["connect", "resolve", "http", "tls", "other", nil]
        for (language, timeouts) in [
            (RivuletLanguage.zh, ["建连超时", "解析超时", "请求超时", "握手超时", "超时", "超时"]),
            (.en, ["Connection timeout", "DNS timeout", "Request timeout", "Handshake timeout", "Timeout", "Timeout"]),
            (.ru, ["Тайм-аут подключения", "Тайм-аут DNS", "Тайм-аут запроса", "Тайм-аут согласования", "Тайм-аут", "Тайм-аут"]),
        ] {
            #expect(stages.map { LatencyText.timeout($0, language: language) } == timeouts)
        }
        var f = InsightFinding(ended: .recovered, evidence: [], network: "test", sinceMs: 0, states: [.slower, .lossy], windowStartMs: 0)
        #expect(HomeLayers.endLabel(f, language: .zh) == "延迟和丢包已恢复")
        #expect(HomeLayers.endLabel(f, language: .en) == "Back to normal: latency and packet loss")
        #expect(HomeLayers.endLabel(f, language: .ru) == "Снова в норме: задержка и потери пакетов")
        f.ended = .noSamples
        f.states = [.failingMore]
        #expect(HomeLayers.endLabel(f, language: .zh) == "失败率样本不足，停止判断")
        #expect(HomeLayers.endLabel(f, language: .en) == "Too little data to continue assessing failure rate")
        #expect(HomeLayers.endLabel(f, language: .ru) == "Недостаточно данных для продолжения оценки (доля сбоев)")
        f.ended = .unknown("example")
        #expect(HomeLayers.endLabel(f, language: .zh) == "失败率判断结束，原因未知")
        #expect(HomeLayers.endLabel(f, language: .en) == "Assessment ended for an unknown reason (failure rate)")
        #expect(HomeLayers.endLabel(f, language: .ru) == "Оценка завершена по неизвестной причине (доля сбоев)")
        f.states = []
        #expect(HomeLayers.endLabel(f, language: .ru) == "Оценка завершена по неизвестной причине")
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
