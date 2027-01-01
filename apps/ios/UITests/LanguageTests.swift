#if targetEnvironment(simulator)
import XCTest

/// Launch only the built-in sample. The rest of the suite runs in Simplified Chinese.
final class LanguageTests: XCTestCase {
    func testSystemRespectsLanguageOrderAndChineseVariants() {
        XCTAssertEqual(PhoneLanguage.system.resolved(["fr", "ru-UA", "zh-Hans"]), .ru)
        XCTAssertEqual(PhoneLanguage.system.resolved(["zh-Hant-TW", "en"]), .zh)
        XCTAssertEqual(PhoneLanguage.system.resolved(["zh_HK"]), .zh)
        XCTAssertEqual(PhoneLanguage.system.resolved(["es", "en-GB", "ru"]), .en)
        XCTAssertEqual(PhoneLanguage.system.resolved(["fr", "de"]), .en)
        XCTAssertEqual(PhoneLanguage.system.resolved([]), .en)
        XCTAssertEqual(PhoneLanguage.ru.resolved(["zh"]), .ru)
    }

    func testGuideLanguage() {
        let root = "https://rivuletnet.github.io/rivulet/"
        XCTAssertEqual(PhoneLanguage.zh.manual.absoluteString, root)
        XCTAssertEqual(PhoneLanguage.en.manual.absoluteString, root + "en/")
        XCTAssertEqual(PhoneLanguage.ru.manual.absoluteString, root + "ru/")
    }

    /// A string can move between the plain table and the plural table across languages.
    func testResourcesHaveTheSameKeysAndArguments() throws {
        func keys(_ language: String) throws -> Set<String> {
            let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: language, withExtension: "lproj"))
            func read(_ file: String) throws -> [String: Any] {
                let data = try Data(contentsOf: url.appending(path: file))
                return try XCTUnwrap(PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any])
            }
            var entries = try read("Localizable.strings")
            if language != "zh-Hans" {
                for (key, value) in try read("Localizable.stringsdict") {
                    XCTAssertNil(entries.updateValue(value, forKey: key), key)
                }
            }
            for (key, value) in entries {
                let forms: [String]
                if let text = value as? String {
                    forms = [text]
                } else {
                    let plural = try XCTUnwrap((value as? [String: Any])?["count"] as? [String: String])
                    let rules = language == "ru" ? ["one", "few", "many", "other"] : ["one", "other"]
                    forms = try rules.map { try XCTUnwrap(plural[$0], key) }
                }
                for text in forms {
                    XCTAssertFalse(text.isEmpty, key)
                    let argument = /%(?:@|lld|llu)/
                    XCTAssertEqual(key.matches(of: argument).map(\.output), text.matches(of: argument).map(\.output), key)
                }
            }
            return Set(entries.keys)
        }
        let english = try keys("en")
        XCTAssertEqual(try keys("zh-Hans"), english)
        XCTAssertEqual(try keys("ru"), english)
    }

    func testPluralRules() throws {
        func devices(_ count: Int, _ language: String) throws -> String {
            let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: language, withExtension: "lproj"))
            let bundle = try XCTUnwrap(Bundle(url: url))
            return String(localized: "\(count) devices", bundle: bundle, locale: Locale(identifier: language))
        }
        XCTAssertEqual(try devices(1, "en"), "1 device")
        XCTAssertEqual(try devices(2, "en"), "2 devices")
        XCTAssertEqual(try devices(11, "ru"), "11 устройств")
        XCTAssertEqual(try devices(21, "ru"), "21 устройство")
        XCTAssertEqual(try devices(22, "ru"), "22 устройства")
        XCTAssertEqual(try devices(25, "ru"), "25 устройств")
        XCTAssertEqual(try devices(1, "zh-Hans"), "1 台")
    }

    @MainActor
    func testOnboardingFollowsSystemOrOverride() {
        continueAfterFailure = false
        let app = XCUIApplication()
        defer { app.terminate() }
        for (system, preference, title, action, computer) in [
            ("zh-Hant", "system", "从哪里开始？", "选择文件", "电脑"),
            ("fr", "system", "Where to start?", "Choose a file", "computer"),
            ("en", "ru", "С чего начать?", "Выбрать файл", "компьютер")
        ] {
            app.launchArguments = [
                "-sampleStopped", "YES", "-links", "none", "-firstRun", "YES",
                "-AppleLanguages", "(\(system))", "-RivuletLanguage", preference
            ]
            app.launch()
            XCTAssertTrue(app.staticTexts[title].waitForExistence(timeout: 8), system)
            XCTAssertTrue(app.buttons[action].isHittable)
            // This row comes from the generated table. It must agree with the native strings.
            let follow = app.buttons.matching(NSPredicate(format: "label CONTAINS[c] %@", computer)).firstMatch
            XCTAssertTrue(follow.isHittable)
            app.terminate()
        }
    }

    @MainActor
    func testOverviewAndNodeListUseTheSameLanguage() {
        continueAfterFailure = false
        let app = XCUIApplication()
        defer { app.terminate() }
        for (language, nodes, download, upload) in [
            ("zh", "节点", "下载", "上传"),
            ("en", "Nodes", "Download", "Upload"),
            ("ru", "Узлы", "Загрузка", "Отдача")
        ] {
            app.launchArguments = [
                "-sample", "YES", "-home", "rule", "-notices", "none", "-RivuletLanguage", language
            ]
            app.launch()
            XCTAssertTrue(app.staticTexts[download].waitForExistence(timeout: 8), language)
            XCTAssertTrue(app.staticTexts[upload].exists)
            let panel = app.scrollViews.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", nodes)).firstMatch
            XCTAssertTrue(panel.waitForExistence(timeout: 5))
            if panel.frame.maxY > app.tabBars.firstMatch.frame.minY {
                let start = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.78))
                let end = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.42))
                start.press(forDuration: 0.05, thenDragTo: end, withVelocity: .slow, thenHoldForDuration: 0.3)
            }
            XCTAssertTrue(panel.isHittable)
            let picture = XCTAttachment(screenshot: app.screenshot())
            picture.name = "\(language)-nodes-panel"
            picture.lifetime = .keepAlways
            add(picture)
            let tab = app.tabBars.buttons[nodes]
            XCTAssertTrue(tab.isHittable)
            tab.tap()
            XCTAssertTrue(app.navigationBars[nodes].waitForExistence(timeout: 5))
            app.terminate()
        }
    }

    @MainActor
    func testPickerPersistsUntilSystemIsChosenAgain() {
        continueAfterFailure = false
        let app = XCUIApplication()
        defer { app.terminate() }
        app.launchArguments = ["-sample", "YES", "-tab", "settings", "-AppleLanguages", "(en)"]
        func select(_ title: String) {
            let picker = app.buttons["app-language"]
            XCTAssertTrue(picker.wait(for: \.isHittable, toEqual: true, timeout: 8))
            picker.tap()
            XCTAssertTrue(app.buttons[title].waitForExistence(timeout: 4))
            app.buttons[title].tap()
        }
        app.launch()
        select("Русский")
        let restart = app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH 'Restart Rivulet'")).firstMatch
        XCTAssertTrue(restart.waitForExistence(timeout: 5))
        app.terminate()
        app.launch()
        XCTAssertTrue(app.navigationBars["Настройки"].waitForExistence(timeout: 8))
        // The tab title comes from the shared Swift package, which uses the generated table’s language.
        XCTAssertTrue(app.buttons["Аналитика"].exists)
        select("Как в системе")
        app.terminate()
        app.launch()
        XCTAssertTrue(app.navigationBars["Settings"].waitForExistence(timeout: 8))
        XCTAssertTrue(app.buttons["Insights"].exists)
    }
}
#endif
