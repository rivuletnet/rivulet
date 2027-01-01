import RivuletControl
import RivuletKit
import SwiftUI
import UniformTypeIdentifiers

/// Historical reads are snapshots. A reconnect or a configuration change
/// invalidates both the result and any in-flight preview.
package struct StatisticsReport: View {
    let store: KernelStore

    package init(store: KernelStore) { self.store = store }

    package var body: some View {
        let session = ArchiveSession(store)
        if session.online {
            ScrollView {
                InsightReportView(connection: store.connection)
                    .padding(.horizontal, 22).padding(.vertical, 16)
                    .frame(maxWidth: 690).frame(maxWidth: .infinity, alignment: .leading)
            }.environment(\.archiveSession, session).id(session)
        } else {
            ArchiveNote(L("连接中断，重连后请重新生成预览。"))
        }
    }
}

private struct ArchiveSession: Hashable {
    var online = false
    var started: UInt64?
    var generation: UInt64?
    var network: String?

    init() {}

    @MainActor init(_ store: KernelStore) {
        online = store.status.isOpen
        started = store.startedAtMs
        generation = store.info?.generation
        network = store.info?.network?.id
    }
}

private extension EnvironmentValues {
    @Entry var archiveSession = ArchiveSession()
}

private struct ReportDocument: FileDocument {
    static var type: UTType { UTType(filenameExtension: "jsonl", conformingTo: .plainText) ?? .plainText }
    static var readableContentTypes: [UTType] { [type] }
    let data: Data

    init(_ data: Data) { self.data = data }
    init(configuration: ReadConfiguration) throws {
        guard let bytes = configuration.file.regularFileContents else { throw CocoaError(.fileReadCorruptFile) }
        data = bytes
    }

    func fileWrapper(configuration: WriteConfiguration) throws -> FileWrapper {
        FileWrapper(regularFileWithContents: data)
    }
}

private struct InsightReportView: View {
    private enum Period: Hashable, CaseIterable {
        case hour, today, week, custom

        var title: String {
            switch self {
            case .hour: L("1 小时")
            case .today: L("今天")
            case .week: L("7 天")
            case .custom: L("自选")
            }
        }
    }

    let connection: any KernelConnection
    @State private var period = Period.hour
    @State private var start = Date().addingTimeInterval(-3600)
    @State private var end = Date()
    @State private var keep: Set<ReportCategory> = [.nodes, .services, .apps]
    @State private var query: InsightReportQuery?

    private func label(_ c: ReportCategory) -> String {
        switch c {
        case .addresses: L("地址与端口")
        case .domains: L("域名")
        case .networks: L("网络与 Wi-Fi 名称")
        case .nodes: L("节点、组与订阅")
        case .services: L("服务")
        case .apps: L("应用与进程")
        case .unknown: L("未知类别")
        }
    }

    private func preview() {
        let until = period == .custom ? end : Date()
        let since = switch period {
        case .hour: until.addingTimeInterval(-3600)
        case .today: Calendar.current.startOfDay(for: until)
        case .week: until.addingTimeInterval(-7 * 86400)
        case .custom: start
        }
        query = .init(keep: InsightReportPreview.categories.filter { keep.contains($0) },
                      sinceMs: InsightInterval.ms(since), untilMs: InsightInterval.ms(until))
    }

    @ViewBuilder private var categories: some View {
        ForEach(InsightReportPreview.categories, id: \.self) { category in
            Toggle(label(category), isOn: Binding(
                get: { keep.contains(category) },
                set: { value in
                    if value { keep.insert(category) } else { keep.remove(category) }
                    query = nil
                }))
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            ArchiveSection {
                Text(L("报告时段")).font(.headline)
                Picker(L("报告时段"), selection: $period) {
                    ForEach(Period.allCases, id: \.self) { Text($0.title).tag($0) }
                }.pickerStyle(.segmented).labelsHidden()
                if period == .custom {
                    DatePicker(L("开始"), selection: $start, in: ...Date())
                    DatePicker(L("结束"), selection: $end, in: ...Date())
                }
                ArchiveNote(L("最长 35 天。逐条连接与事件只覆盖近一小时，服务汇总最多 48 小时。"))
                Divider()
                Text(L("保留原名")).font(.headline)
                ArchiveNote(L("关闭的项目会替换为代号。开启的项目会在文件中显示原值。"))
                #if os(macOS)
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 166), alignment: .leading)], spacing: 12) {
                    categories
                }.padding(.vertical, 8)
                #else
                categories
                #endif
                HStack {
                    Button(L("全部脱敏")) { keep = []; query = nil }.disabled(keep.isEmpty)
                    Spacer()
                    Button(query == nil ? L("生成预览") : L("重新生成"), action: preview)
                        .buttonStyle(.borderedProminent)
                        .disabled(period == .custom && (start >= end || end.timeIntervalSince(start) > 35 * 86400))
                }
                if period == .custom && (start >= end || end.timeIntervalSince(start) > 35 * 86400) {
                    ArchiveNote(L("开始时间需早于结束时间，间隔最多 35 天。"))
                }
            }
            if let query {
                ArchiveRead(key: query, read: { try await InsightReportPreview.load(query, using: connection) }) { result in
                    ReportSave(preview: result, query: query, label: label)
                }.id(query)
            }
        }
        .onChange(of: period) { _, _ in query = nil }
        .onChange(of: start) { _, _ in query = nil }
        .onChange(of: end) { _, _ in query = nil }
    }
}

private struct ReportSave: View {
    let preview: InsightReportPreview
    let query: InsightReportQuery
    let label: (ReportCategory) -> String
    @State private var exporting = false
    @State private var status: String?

    var body: some View {
        let name = "rivulet-\(query.untilMs ?? 0).jsonl"
        ArchiveSection {
            LayerTitle(L("报告预览"), symbol: "doc.text.magnifyingglass")
            ArchiveNote(TimelineRows.clock(query.sinceMs ?? 0, day: true) + " – " + TimelineRows.clock(query.untilMs ?? 0, day: true))
            ForEach(preview.categories, id: \.category) { category in
                HStack {
                    Text(label(category.category))
                    Spacer()
                    Text(category.kept ? L("保留 %@ 项", category.values) : L("替换 %@ 项", category.values))
                        .foregroundStyle(category.kept && category.values > 0 ? Theme.reject : Theme.t3)
                }.font(.callout)
            }
            if preview.omitted > 0 {
                ArchiveNote(L("超过报告条数上限，少列了 %@ 条连接或日志。", preview.omitted))
            }
            if !preview.excerpt.isEmpty {
                RowDisclosure(L("预览首条记录（最多 800 字）")) {
                    Text(verbatim: preview.excerpt).font(.caption.monospaced()).textSelection(.enabled)
                }
            }
            ArchiveNote(L("%@ · %@ · %@ 行", name, Format.bytes(Double(preview.data.count)), preview.lines))
            Button(L("存储文件…")) { status = nil; exporting = true }.buttonStyle(.borderedProminent)
            if let status { ArchiveNote(status) }
        }
        .fileExporter(isPresented: $exporting, document: ReportDocument(preview.data),
                      contentType: ReportDocument.type, defaultFilename: name) { result in
            switch result {
            case .success: status = L("文件已保存")
            case .failure: status = L("保存未完成")
            }
        }
    }
}

private struct ArchiveSection<Content: View>: View {
    @ViewBuilder var content: () -> Content

    var body: some View {
        VStack(alignment: .leading, spacing: 9) {
            content()
            Divider().padding(.top, 3)
        }.frame(maxWidth: .infinity, alignment: .leading)
    }
}

private struct ArchiveNote: View {
    let text: String
    init(_ text: String) { self.text = text }

    var body: some View {
        Text(text).font(.caption).foregroundStyle(Theme.t3).fixedSize(horizontal: false, vertical: true)
    }
}

/// A result only renders alongside the controls that produced it.
private struct ArchiveRead<Key: Equatable, Value: Sendable, Content: View>: View {
    let key: Key
    let read: @MainActor () async throws -> Value
    @ViewBuilder let content: (Value) -> Content
    @Environment(\.archiveSession) private var session
    private struct Request: Equatable {
        let key: Key
        let session: ArchiveSession
    }
    @State private var answer: (Request, Result<Value, Error>)?

    var body: some View {
        let request = Request(key: key, session: session)
        Group {
            if !session.online {
                ArchiveNote(L("连接中断，重连后重新读取。"))
            } else if let (loaded, result) = answer, loaded == request {
                switch result {
                case .success(let value): content(value)
                case .failure(let error): ArchiveNote(Self.message(error))
                }
            } else {
                ProgressView(L("正在读取…")).controlSize(.small)
            }
        }.task(id: request) {
            guard session.online else { answer = nil; return }
            do {
                let value = try await read()
                if !Task.isCancelled { answer = (request, .success(value)) }
            } catch {
                if !Task.isCancelled { answer = (request, .failure(error)) }
            }
        }
    }

    private static func message(_ error: Error) -> String {
        if let rpc = error as? RpcError, rpc.code == -32601 || rpc.code == ErrorCode.unsupported {
            return L("当前平台或版本不支持此项。")
        }
        switch error {
        case ReportError.invalidReport: return L("报告内容与预览选项不一致，已停止生成。")
        case ReportError.tooLarge: return L("报告超过 16 MB，请缩短时段。")
        default: return L("暂时无法读取，请刷新后重试。")
        }
    }
}
