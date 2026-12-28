import Foundation
import RivuletControl
import RivuletViews
import SwiftUI
import Testing

@testable import RivuletKit

@MainActor @Suite struct EditorSafetyTests {
    private let kernel = SampleKernel()
    private let original = #"{"final":"direct"}"#

    private func present(_ model: ConfigModel, path: String, text: String, generation: UInt64) async throws {
        var view = try await kernel.call(Methods.configGet)
        view.file.path = path
        view.file.text = text
        view.generation = generation
        kernel.respond(Methods.configGet.name, with: view)
        await model.load()
    }

    private func waitUntil(_ condition: () -> Bool) async throws {
        for _ in 0..<200 {
            if condition() { return }
            try await Task.sleep(for: .milliseconds(10))
        }
        try #require(condition())
    }

    @Test func neverSubmitOldTextAgainstANewFileOrVersion() async throws {
        for (path, base, generation) in [("/B", original, UInt64(53)), ("/A", "// external\n" + original, 53), ("/B", original, 52)] {
            let model = ConfigModel(store: KernelStore(connection: kernel))
            try await present(model, path: "/A", text: original, generation: 52)
            let edited = "// Edited A\n" + original
            model.draft = edited
            try await waitUntil { !model.checking }
            try await present(model, path: path, text: base, generation: generation)
            model.saveDraft()
            try await waitUntil { !model.saving }
            #expect(!kernel.calls.contains(Methods.configWrite.name))
            #expect(model.draft == edited && model.dirty)
            model.revertDraft()
            #expect(model.draft == base)
            model.detach()
        }
    }

    /// The kernel refuses a check of a whole text that is to be written and names a directory:
    /// writing keeps the directory in effect.
    @Test func theDraftIsCheckedAsTheWriteItWillBe() async throws {
        // The default configuration has a directory of its own.
        var profiles = try await kernel.call(Methods.profileList, Empty())
        for i in profiles.indices { profiles[i].current = false }
        profiles[0].name = "默认"
        profiles[0].current = true
        profiles[0].startup = true
        kernel.respond(Methods.profileList.name, with: profiles)
        var view = try await kernel.call(Methods.configGet)
        view.file.profile = "默认"
        kernel.respond(Methods.configGet.name, with: view)
        let model = ConfigModel(store: KernelStore(connection: kernel))
        try await present(model, path: "/etc/rivulet/config.jsonc", text: original, generation: 52)
        try #require(model.baseDir != nil)
        model.draft = "// Edited\n" + original
        try await waitUntil { !model.checking }
        let request = try #require(kernel.sent.last { $0.method == Methods.configPlan.name })
        let plan = try JSONDecoder().decode(PlanRequest.self, from: Data(request.params.utf8))
        #expect(plan.target == .write && plan.baseDir == nil)
        #expect(model.draftProblems.isEmpty)
        model.detach()
    }

    @Test func viewingComparesWithoutSwitching() async throws {
        func json(_ text: String) throws -> JSONValue { try JSONDecoder().decode(JSONValue.self, from: Data(text.utf8)) }
        let model = ConfigModel(store: KernelStore(connection: kernel))
        var view = try await kernel.call(Methods.configGet)
        view.config = try json(#"{"nodes":[{"name":"A","password":"old"},{"name":"B"},{"name":"C"}],"rules":[1,2],"final":"A"}"#)
        kernel.respond(Methods.configGet.name, with: view)
        // The file of one that follows a provider has none of what it holds.
        var other = view
        other.config = try json(#"{"rules":[2,1],"nodes":[{"name":"B"},{"name":"A","password":"new"},{"name":"D"}],"final":"A"}"#)
        kernel.respond(Methods.configGet.name, for: "测试", with: other)
        kernel.respond(Methods.profileRead.name, with: "{}")
        try await present(model, path: "/A", text: original, generation: 52)
        model.view("测试")
        try await waitUntil { model.viewing == "测试" }
        let changes = try #require(await model.comparison?.read()?.changes)
        #expect(changes.map(\.id) == [.nodes, .rules])
        #expect(changes.first?.added == ["D"] && changes.first?.removed == ["C"] && changes.first?.edited == ["A"])
        #expect(changes.first?.reordered == true)
        #expect(!kernel.calls.contains(Methods.profileSwitch.name))
        #expect(model.currentProfile == "日常" && model.draft == "{}")
        model.detach()
    }

    @Test func failedReadCannotSubmitToPreviousFile() async throws {
        let model = ConfigModel(store: KernelStore(connection: kernel))
        try await present(model, path: "/A", text: original, generation: 52)
        kernel.respond(Methods.profileRead.name, with: original)
        model.view("测试")
        try await waitUntil { model.viewing == "测试" }
        kernel.respond(Methods.profileRead.name, with: false)
        model.view("unreadable")
        try await waitUntil { model.actionError != nil }
        model.draft = "// intended for unreadable\n" + original
        model.saveDraft()
        try await waitUntil { !model.saving }
        #expect(!kernel.calls.contains(Methods.profileWrite.name))
        model.detach()
    }

    @Test func emptyDraftSurvivesRefreshAndLeavingThePage() async throws {
        let window = WindowModel(store: KernelStore(connection: kernel))
        window.page = .config
        let model = try #require(window.config)
        try await waitUntil { model.generation != nil }
        model.draft = ""
        await model.load()
        #expect(model.draft.isEmpty && model.dirty)
        window.page = .overview
        window.page = .config
        #expect(window.config === model)
        window.detach()
        window.attach()
        #expect(window.config === model)
        window.detach()
    }

    @Test func partialRefreshNeverMixesSelectionAndDocument() async throws {
        let model = ConfigModel(store: KernelStore(connection: kernel))
        try await present(model, path: "/A", text: original, generation: 52)
        var view = try await kernel.call(Methods.configGet)
        var profiles = try await kernel.call(Methods.profileList, Empty())
        profiles[0].current = false
        profiles[2].current = true
        kernel.respond(Methods.profileList.name, with: profiles)
        kernel.respond(Methods.configGet.name, with: false)
        await model.load()
        #expect(model.path == "/A" && model.currentProfile == "日常" && model.readOnly)
        view.file.path = "/B"
        view.file.profile = "测试"
        view.file.text = "// B\n" + original
        kernel.respond(Methods.configGet.name, with: view)
        kernel.respond(Methods.profileList.name, with: false)
        await model.load()
        #expect(model.path == "/A" && model.currentProfile == "日常" && model.readOnly)
        kernel.respond(Methods.profileList.name, with: profiles)
        await model.load()
        #expect(model.path == "/B" && model.currentProfile == "测试" && !model.readOnly)
        model.detach()
    }

    @Test func configurationOpensTheChosenMembersOrRuleTab() async throws {
        let window = WindowModel(store: KernelStore(connection: kernel))
        defer { window.detach() }
        for scope: NodeScope in [.group("proxy"), .source("airport"), .all] {
            window.page = .config
            window.openConfigTarget(.members(scope))
            #expect(window.page == .nodes && window.nodes?.initialScope == scope)
        }
        for tab: RulesModel.Tab in [.ruleSets, .rules] {
            window.page = .config
            window.openConfigTarget(.rules(tab))
            #expect(window.page == .rules && window.rules?.tab == tab)
        }
    }

    @Test func restoredMemoryCanReapplyOnlyTheFileThatWasPreviewed() async throws {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try original.write(to: url, atomically: true, encoding: .utf8)
        defer { try? FileManager.default.removeItem(at: url) }
        let model = ConfigModel(store: KernelStore(connection: kernel))
        var view = try await kernel.call(Methods.configGet)
        view.file.path = url.path
        view.file.text = nil
        view.file.fromFile = false
        kernel.respond(Methods.configGet.name, with: view)
        await model.load()
        #expect(model.diskText == original)
        await model.previewOutside()
        #expect(model.outsidePlan != nil)
        try ("// changed\n" + original).write(to: url, atomically: true, encoding: .utf8)
        model.applyOutside()
        try await waitUntil { !model.busy }
        #expect(!kernel.calls.contains(Methods.configApply.name))
        await model.previewOutside()
        model.applyOutside()
        try await waitUntil { !model.busy }
        let sent = try #require(kernel.sent.first { $0.method == Methods.configApply.name })
        #expect(sent.params.contains("changed") && sent.params.contains("base_generation"))
        #expect(!kernel.calls.contains(Methods.configWrite.name))
        model.detach()
    }

    @Test func memoryOnlyKernelNeedsNoProfileCatalog() async throws {
        let model = ConfigModel(store: KernelStore(connection: kernel))
        var view = try await kernel.call(Methods.configGet)
        view.file = FileLayer(config: view.config, fromFile: false)
        kernel.respond(Methods.configGet.name, with: view)
        kernel.respond(Methods.profileList.name, with: false)
        await model.load()
        #expect(model.readOnly && !model.refreshFailed && model.profiles.isEmpty)
        #expect(model.generation == view.generation)
        model.detach()
    }

    @Test func unsupportedWriteKeepsDraftWithoutAnUnguardedFallback() async throws {
        let model = ConfigModel(store: KernelStore(connection: kernel))
        try await present(model, path: "/A", text: original, generation: 52)
        let edited = "// Edited A\n" + original
        model.draft = edited
        try await waitUntil { !model.checking }
        // An unknown result type makes the sample kernel report unsupported.
        kernel.respond(Methods.configWrite.name, with: false)
        model.saveDraft()
        try await waitUntil { !model.saving }
        #expect(model.draft == edited && model.dirty)
        #expect(model.saveError?.contains("更新后重新载入") == true)
        #expect(kernel.calls.filter { $0 == Methods.configWrite.name }.count == 1)
        model.detach()
    }

    @Test func successfulWriteSurvivesFailedFollowupRead() async throws {
        let model = ConfigModel(store: KernelStore(connection: kernel))
        try await present(model, path: "/A", text: original, generation: 52)
        let edited = "// Saved\n" + original
        model.draft = edited
        try await waitUntil { !model.checking }
        kernel.respond(Methods.configGet.name, with: false)
        kernel.respond(Methods.configWrite.name, with: Version(generation: 53))
        model.saveDraft()
        try await waitUntil { !model.saving }
        #expect(model.draft == edited && !model.dirty && model.readOnly && model.refreshFailed)
        #expect(model.generation == 53)
        model.detach()
    }

    @Test func keepTypingDuringSaveAndFailedFollowupRead() async throws {
        let model = ConfigModel(store: KernelStore(connection: kernel))
        try await present(model, path: "/A", text: original, generation: 52)
        let edited = "// Saved\n" + original
        model.draft = edited
        try await waitUntil { !model.checking }
        kernel.respond(Methods.configGet.name, with: false)
        kernel.respond(Methods.configWrite.name, with: Version(generation: 53))
        model.saveDraft()
        model.draft += "\n// More changes"
        try await waitUntil { !model.saving }
        #expect(model.draft == edited + "\n// More changes" && model.dirty)
        #expect(model.generation == 53)
        let sent = try #require(kernel.sent.first { $0.method == Methods.configWrite.name })
        let write = try JSONDecoder().decode(WritePatch.self, from: Data(sent.params.utf8))
        #expect(write.baseGeneration == 52 && write.basePath == "/A")
        #expect(write.baseSha256?.count == 64 && write.config == edited)
        model.revertDraft()
        #expect(model.draft == edited)
        model.detach()
    }

    @Test func discardRequiresConfirmationAndAnInactiveSaveCarriesItsOriginalDigest() async throws {
        let model = ConfigModel(store: KernelStore(connection: kernel))
        try await present(model, path: "/A", text: original, generation: 52)
        model.draft += "\n// work"
        kernel.respond(Methods.profileRead.name, with: original)
        model.view("测试")
        #expect(model.confirmDiscard && model.viewing == nil && model.dirty)
        model.confirmDiscard = false
        #expect(model.draft.hasSuffix("// work"))
        model.view("测试")
        model.discardAndContinue()
        try await waitUntil { model.viewing == "测试" }
        model.draft += "\n// new"
        model.saveDraft()
        try await waitUntil { !model.saving }
        let sent = try #require(kernel.sent.first { $0.method == Methods.profileWrite.name })
        let write = try JSONDecoder().decode(WriteProfile.self, from: Data(sent.params.utf8))
        #expect(write.name == "测试" && write.baseSha256?.count == 64)
        model.detach()
    }

    private func loadedNodes() async throws -> NodesModel {
        let store = KernelStore(connection: kernel)
        store.start()
        try await waitUntil { store.runtime != nil && store.summary.subscriptions.contains("airport") }
        let nodes = NodesModel(store: store)
        await nodes.load()
        return nodes
    }

    @Test func cleaningTapSurvivesRefreshBeforeWrite() async throws {
        let nodes = try await loadedNodes()
        defer { nodes.detach() }
        nodes.selection = "airport"
        let rename = try #require(nodes.cleaning.first { $0.kind == .rename })
        // The button captured this binding. Reload before its action reaches the model.
        let steps = Binding(get: { nodes.cleaning }, set: { nodes.cleaning = $0 })
        let tapped = steps.row(rename)
        await nodes.reload()
        tapped.wrappedValue.renames.append(.init())
        let rows = try #require(nodes.cleaning.first { $0.kind == .rename }?.renames)
        #expect(rows.count == rename.renames.count + 1)
        #expect(rows.first?.id == rename.renames.first?.id)
        #expect(nodes.cleaningEdited)
    }

    @Test func changedCleaningRefreshesOnlyAnUntouchedEditor() async throws {
        let nodes = try await loadedNodes()
        defer { nodes.detach() }
        nodes.selection = "airport"
        var view = try await kernel.call(Methods.configGet)
        func refresh(_ pattern: String) async throws {
            view.config = try #require(Cleaning.replacing([.include(pattern)], of: "airport", in: view.config))
            view.generation += 1
            kernel.respond(Methods.configGet.name, with: view)
            await nodes.reload()
        }
        try await refresh("HK")
        let step = try #require(nodes.cleaning.first)
        #expect(step.step == .include("HK") && !nodes.cleaningEdited)
        nodes.cleaning[0].pattern = "JP"
        try await refresh("TW")
        #expect(nodes.cleaning.first?.id == step.id && nodes.cleaning.first?.pattern == "JP")
        nodes.saveCleaning()
        #expect(nodes.cleaningError != nil && !kernel.calls.contains(Methods.configWrite.name))
        nodes.resetCleaning()
        #expect(nodes.cleaning.first?.pattern == "TW" && !nodes.cleaningEdited)
    }

    @Test(arguments: ["tokyo-naive", "proxy", "wg"])
    func componentFieldsSurviveAnUnrelatedRefresh(_ tag: String) async throws {
        let nodes = try await loadedNodes()
        defer { nodes.detach() }
        nodes.selection = tag
        let opened = try #require(nodes.editing)
        var view = try await kernel.call(Methods.configGet)
        view.generation += 1
        kernel.respond(Methods.configGet.name, with: view)
        await nodes.reload()
        // ComponentEditor accepts a field's pending write only for the same edit.
        #expect(nodes.editing?.id == opened.id)

        // A different file with a component of the same name must not accept that write.
        view.file.path = "/other.jsonc"
        kernel.respond(Methods.configGet.name, with: view)
        await nodes.reload()
        let other = try #require(nodes.editing)
        #expect(other.id != opened.id)
        nodes.editing?.value["name"] = .string("in progress")
        await nodes.reload()
        #expect(nodes.editing?.id == other.id && nodes.editing?.name == "in progress")
    }

    /// Discarding the cleaning steps while a name was being typed crashed the iPhone app.
    @Test func aFieldOutlivesItsRow() {
        var steps = [CleaningStep(kind: .include), CleaningStep(kind: .exclude)]
        let all = Binding(get: { steps }, set: { steps = $0 })
        let last = all.row(steps[1])
        last.wrappedValue.pattern = "x2"
        #expect(steps[1].pattern == "x2")
        steps.remove(at: 0)
        last.wrappedValue.pattern = "x3"
        #expect(steps.map(\.pattern) == ["x3"])
        steps = []
        last.pattern.wrappedValue = "x4"
        #expect(steps.isEmpty && last.wrappedValue.kind == .exclude)
    }
}
