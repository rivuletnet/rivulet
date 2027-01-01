#if os(macOS)
import RivuletControl
import RivuletKit
import SwiftUI
import UniformTypeIdentifiers
import AppKit

/// Where a configuration starts: an address or text, or a file. The kernel converts it
/// (`config.import`); the preview counts what came through and what was skipped, then a whole
/// configuration becomes a new one; nodes alone go into a group, with private addresses direct.
public struct ImportView: View {
    @Bindable var model: ImportModel
    /// In a sheet: 取消 beside the last row's buttons.
    var cancel: (() -> Void)?

    public init(model: ImportModel, cancel: (() -> Void)? = nil) {
        self.model = model
        self.cancel = cancel
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            ImportInput(model: model, cancel: model.preview == nil ? cancel : nil)
            if let p = model.preview {
                Divider()
                ExpiredLine(model: model)
                switch p {
                case .config(let preview, let counts, _):
                    ConfigPreviewView(preview: preview, counts: counts)
                    HStack(spacing: 10) {
                        if let e = model.error { ErrorLine(text: e) }
                        Spacer()
                        if model.busy { ProgressView().controlSize(.small) }
                        if let cancel { CancelButton(action: cancel) }
                        Button(L("导入")) { model.apply() }.buttonStyle(.borderedProminent)
                    }
                    .disabled(model.busy)
                case .nodes(_, let count, let skipped):
                    NodesPreviewView(model: model, count: count, skipped: skipped, cancel: cancel)
                }
            } else if let e = model.error {
                ErrorLine(text: e)
            }
        }
    }
}

/// The field, 打开文件… and 预览.
struct ImportInput: View {
    @Bindable var model: ImportModel
    var cancel: (() -> Void)?

    static let types: [UTType] = [
        .json, .yaml, .plainText, UTType(filenameExtension: "jsonc") ?? .json, UTType(filenameExtension: "conf") ?? .plainText,
        UTType(filenameExtension: "rivulet") ?? .data,
    ]

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            TextField(L("地址或文本"), text: $model.input, prompt: Text(L("https://… 或配置文本")), axis: .vertical)
                .textFieldStyle(.roundedBorder)
                .lineLimit(3, reservesSpace: true)
                .font(.body.monospaced())
                .autocorrectionDisabled()
                .onSubmit { if model.canPreview { model.previewInput() } }
            HStack(spacing: 10) {
                Button(L("打开文件…")) { open() }
                Spacer()
                if model.busy && model.preview == nil { ProgressView().controlSize(.small) }
                if let cancel { CancelButton(action: cancel) }
                Button(L("预览")) { model.previewInput() }
                    .keyboardShortcut(.return, modifiers: .command)
                    .disabled(!model.canPreview)
            }
        }
    }

    private func open() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = Self.types
        panel.allowsOtherFileTypes = true
        panel.canChooseDirectories = false
        if panel.runModal() == .OK, let url = panel.url { model.previewFile(url) }
    }
}

/// What a configuration converted into: the format, four figures, and the skipped items
/// with their reasons on demand.
public struct ConfigPreviewView: View {
    let preview: ConfigImportPreview
    let counts: ImportPlan.Counts
    @State private var showSkipped = false

    public init(preview: ConfigImportPreview, counts: ImportPlan.Counts) {
        self.preview = preview
        self.counts = counts
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if HomeMetrics.compact, let f = Ownership.format(preview.format) {
                TokenLine(tokens: [f])
            }
            HStack(spacing: 0) {
                if !HomeMetrics.compact, let f = Ownership.format(preview.format) {
                    TokenLine(tokens: [f]).padding(.trailing, 14)
                }
                CountFigure(label: L("节点列表标题"), value: counts.nodes)
                if counts.sources > 0 { CountFigure(label: L("节点来源"), value: counts.sources) }
                CountFigure(label: L("组列表"), value: counts.groups)
                CountFigure(label: TextTable.text(.word, "mode.rule"), value: counts.rules)
                CountFigure(label: L("跳过"), value: counts.skipped, warn: counts.skipped > 0)
                Spacer(minLength: 0)
            }
            let lines = ImportPlan.skippedLines(preview)
            if !lines.isEmpty {
                RowDisclosure(L("跳过的 %@ 项", lines.count), isExpanded: $showSkipped) {
                    SkippedList(lines: lines)
                }
                .font(.callout)
            }
        }
    }
}

/// What was read is of a subscription that ran out.
struct ExpiredLine: View {
    let model: ImportModel

    var body: some View {
        if model.preview != nil, let expired = Cleaning.expired(model.userinfo) {
            Label(expired, systemImage: "exclamationmark.triangle.fill").font(.callout).foregroundStyle(Theme.danger)
        }
    }
}

/// A number with its label under it.
struct CountFigure: View {
    let label: String
    let value: Int
    var warn = false

    var body: some View {
        VStack(alignment: .leading, spacing: 1) {
            Text("\(value)").font(.title2.weight(.semibold).monospacedDigit())
                .foregroundStyle(warn ? Theme.reject : Theme.t1)
            Text(label).font(.caption).foregroundStyle(.secondary)
        }
        .frame(minWidth: HomeMetrics.compact ? 52 : 64, alignment: .leading)
    }
}

public struct SkippedList: View {
    let lines: [ImportPlan.SkippedLine]

    public init(lines: [ImportPlan.SkippedLine]) {
        self.lines = lines
    }

    public var body: some View {
        Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: 12, verticalSpacing: 4) {
            ForEach(Array(lines.enumerated()), id: \.offset) { _, l in
                GridRow {
                    Text(l.name).font(.caption).lineLimit(1).truncationMode(.middle)
                    Text(l.kind).font(.caption).foregroundStyle(.secondary)
                    Text(l.reason).font(.caption).foregroundStyle(.secondary).lineLimit(2)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .help(l.help ?? "")
                }
            }
        }
        .padding(.top, 4)
        .textSelection(.enabled)
    }
}

/// Nodes without routing: how many, and which group all traffic goes to.
struct NodesPreviewView: View {
    @Bindable var model: ImportModel
    let count: Int
    let skipped: [ImportPlan.SkippedLine]
    var cancel: (() -> Void)?

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 0) {
                CountFigure(label: L("节点列表标题"), value: count)
                if !skipped.isEmpty { CountFigure(label: L("跳过"), value: skipped.count, warn: true) }
                Spacer(minLength: 0)
            }
            if !skipped.isEmpty {
                RowDisclosure(L("跳过的 %@ 项", skipped.count)) {
                    SkippedList(lines: skipped)
                }
                .font(.callout)
            }
            if let e = model.error { ErrorLine(text: e) }
            // A phone puts the buttons on their own line.
            if HomeMetrics.compact {
                HStack(spacing: 10) { route }
                HStack(spacing: 10) { Spacer(); buttons }
            } else {
                HStack(spacing: 10) {
                    route
                    Spacer()
                    buttons
                }
            }
        }
    }

    @ViewBuilder private var route: some View {
        Picker(model.setsRoute ? L("流量走") : L("加入组"), selection: $model.group) {
            ForEach(model.groupChoices, id: \.self) { Text($0).tag($0) }
        }
        .fixedSize()
        if model.setsRoute { TokenLine(tokens: [L("私有地址 → 直连")]) }
    }

    @ViewBuilder private var buttons: some View {
        if model.busy { ProgressView().controlSize(.small) }
        if let cancel { CancelButton(action: cancel) }
        Button(L("添加")) { model.apply() }
            .buttonStyle(.borderedProminent)
            .disabled(model.busy || model.group.isEmpty)
    }
}

struct CancelButton: View {
    let action: () -> Void

    var body: some View {
        Button(L("取消"), action: action).keyboardShortcut(.cancelAction)
    }
}

/// The import as a sheet, from the configuration page.
public struct ImportSheet: View {
    @Bindable var model: ImportModel
    let sharing: Sharing
    let close: () -> Void

    public init(model: ImportModel, sharing: Sharing = Sharing(), close: @escaping () -> Void) {
        self.model = model
        self.sharing = sharing
        self.close = close
    }

    public var body: some View {
        MacImport(model: model, sharing: sharing, close: close)
    }
}
#endif
