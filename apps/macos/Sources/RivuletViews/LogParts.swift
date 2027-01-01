import RivuletControl
import RivuletKit
import SwiftUI

// The log page's parts both apps show: the filter, a day's heading, an event's line, its
// kernel lines. The Mac opens a line in place; a phone opens it in a sheet.

/// The level, the kinds and what the kernel keeps, in one menu; its label says what is on.
public struct LogFilterMenu: View {
    @Bindable var model: LogsModel

    public init(model: LogsModel) {
        self.model = model
    }

    public var body: some View {
        Menu {
            Picker(L("级别"), selection: $model.least) {
                Text(L("错误")).tag(LogLevel?.some(.error))
                Text(L("警告")).tag(LogLevel?.some(.warn))
                Text(L("全部")).tag(LogLevel?.none)
            }
            .pickerStyle(.inline)
            Section(L("类别")) {
                ForEach(LogEvent.Kind.allCases, id: \.self) { k in
                    Toggle(
                        k.title,
                        isOn: Binding(
                            get: { model.kinds.contains(k) },
                            set: { on in if on { model.kinds.insert(k) } else { model.kinds.remove(k) } }))
                }
                if model.kinds.count != LogEvent.Kind.allCases.count {
                    Button(L("全部类别")) { model.kinds = Set(LogEvent.Kind.allCases) }
                }
            }
            Divider()
            Picker(L("内核保留"), selection: Binding(get: { model.kept }, set: { model.setKept($0) })) {
                ForEach(LogBuffer.order, id: \.self) { l in Text(LogBuffer.label(l)).tag(l) }
            }
            .pickerStyle(.menu)
        } label: {
            #if os(macOS)
            Label(Self.summary(model) ?? L("筛选"), systemImage: "line.3.horizontal.decrease")
                .foregroundStyle(model.filtered ? Theme.accent : Theme.t2)
            #else
            Image(systemName: model.filtered ? "line.3.horizontal.decrease.circle.fill" : "line.3.horizontal.decrease.circle")
            #endif
        }
        #if os(macOS)
        .menuStyle(.button)
        .buttonStyle(.borderless)
        .font(.system(size: 12))
        .fixedSize()
        #endif
    }

    /// `只看错误 · 2 类`: what the filter keeps, nil when it keeps all.
    public static func summary(_ m: LogsModel) -> String? {
        var parts: [String] = []
        switch m.least {
        case .error?: parts.append(L("只看错误"))
        case .warn?: parts.append(L("错误和警告"))
        default: break
        }
        let all = LogEvent.Kind.allCases.count
        if m.kinds.count == 1, let k = m.kinds.first {
            parts.append(k.title)
        } else if m.kinds.count != all {
            parts.append(L("%@ 类", m.kinds.count))
        }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }
}

/// A heading before the first line of a day.
public struct DayHeading: View {
    let day: Date

    public init(day: Date) {
        self.day = day
    }

    public var body: some View {
        HStack(spacing: 8) {
            Text(LogRow.title(day)).font(LogMetrics.small(.semibold)).foregroundStyle(Theme.t3)
            Rectangle().fill(Theme.line).frame(height: 1)
        }
        .padding(.horizontal, 16).padding(.top, 10).padding(.bottom, 4)
    }
}

/// The level as colour: an error's mark orange-red, a warning's orange, the rest quiet.
public enum LogTint {
    public static func of(_ level: LogLevel) -> Color? {
        switch level {
        case .error: Theme.danger
        case .warn: Theme.reject
        default: nil
        }
    }
}

/// The log's type: a window's sizes, and a phone's text styles a step larger.
enum LogMetrics {
    static let body = Font.overview(13, .subheadline)
    static let time = Font.overview(12, .footnote).monospacedDigit()
    static func small(_ weight: Font.Weight) -> Font { .overview(11, .footnote, weight: weight) }
    static let timeWidth: CGFloat = HomeMetrics.compact ? 44 : 58
}

/// One event: the time, its kind's mark in the level's colour, the sentence with what it
/// names, and how many times in a row. Opened on the Mac, the kernel's lines and the
/// fields under it; on a phone `toggle` opens them in a sheet.
public struct LogLineRow: View {
    let line: LogLine
    let expanded: Bool
    let open: (LogEvent.Link) -> Void
    let networkName: (String) -> String?
    let toggle: () -> Void
    @State private var hovering = false
    @ScaledMetric(relativeTo: .footnote) private var scale = 1.0

    static let markWidth: CGFloat = 16
    static let gap: CGFloat = HomeMetrics.compact ? 8 : 10

    public init(
        line: LogLine, expanded: Bool, open: @escaping (LogEvent.Link) -> Void, networkName: @escaping (String) -> String?,
        toggle: @escaping () -> Void
    ) {
        self.line = line
        self.expanded = expanded
        self.open = open
        self.networkName = networkName
        self.toggle = toggle
    }

    public var body: some View {
        let event = line.event
        let tint = LogTint.of(line.level)
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .firstTextBaseline, spacing: Self.gap) {
                Text(HomeMetrics.compact ? Self.shortClock(line.last.timeMs) : Format.clock(line.last.timeMs))
                    .font(LogMetrics.time)
                    .foregroundStyle(Theme.t4)
                    .frame(width: LogMetrics.timeWidth * scale, alignment: .leading)
                GlyphView(event.kind.glyph)
                    .font(LogMetrics.small(tint == nil ? .regular : .semibold))
                    .foregroundStyle(tint ?? Theme.t4)
                    .frame(width: Self.markWidth * scale)
                    .help(event.kind.title)
                sentence(event)
                if line.count > 1 {
                    Text("×\(line.count)")
                        .font(LogMetrics.small(.medium).monospacedDigit())
                        .foregroundStyle(Theme.t3)
                        .padding(.horizontal, 5).padding(.vertical, 1)
                        .background(Theme.fill, in: Capsule())
                        .help(L("从 %@ 起 %@ 次", Format.clock(line.entries[0].timeMs), line.count))
                        .fixedSize()
                }
                Spacer(minLength: 0)
                #if os(macOS)
                Image(systemName: "chevron.right")
                    .font(.system(size: 9, weight: .semibold))
                    .foregroundStyle(Theme.t4)
                    .rotationEffect(.degrees(expanded ? 90 : 0))
                    .opacity(expanded || hovering ? 1 : 0)
                #endif
            }
            .padding(.horizontal, 16).padding(.vertical, HomeMetrics.compact ? 7 : 5)
            .contentShape(Rectangle())
            .onTapGesture(perform: toggle)
            #if os(macOS)
            .onHover { hovering = $0 }
            #endif
            if expanded {
                LogLineDetail(line: line)
                    .padding(.leading, 16 + LogMetrics.timeWidth + Self.markWidth + Self.gap * 2)
                    .padding(.trailing, 16).padding(.bottom, 10)
            }
        }
        .background(expanded ? Theme.fill : .clear)
    }

    @ViewBuilder private func sentence(_ event: LogEvent) -> some View {
        #if os(macOS)
        HStack(spacing: 0) {
            ForEach(Array(event.parts.enumerated()), id: \.offset) { _, part in
                switch part {
                case .text(let t):
                    Text(t)
                case .link(let name, let link):
                    LinkName(title: Self.title(name, link, networkName)) { open(link) }
                }
            }
        }
        .font(LogMetrics.body)
        .foregroundStyle(event.kind == .other ? Theme.t3 : Theme.t1)
        .lineLimit(1)
        .truncationMode(.tail)
        #else
        // One text, so a sentence wraps; its names are links that open their object.
        let links = event.parts.compactMap { p -> LogEvent.Link? in
            if case .link(_, let l) = p { return l }
            return nil
        }
        Text(Self.attributed(event, networkName))
            .font(LogMetrics.body)
            .foregroundStyle(event.kind == .other ? Theme.t3 : Theme.t1)
            .tint(Theme.accentText)
            .lineLimit(3)
            .environment(
                \.openURL,
                OpenURLAction { url in
                    guard let i = Int(url.host() ?? ""), links.indices.contains(i) else { return .discarded }
                    open(links[i])
                    return .handled
                })
        #endif
    }

    /// The sentence with each name a link to `rivulet-log://<n>`, its place among the names.
    static func attributed(_ event: LogEvent, _ networkName: (String) -> String?) -> AttributedString {
        var out = AttributedString()
        var n = 0
        for part in event.parts {
            switch part {
            case .text(let t):
                out += AttributedString(t)
            case .link(let name, let link):
                var a = AttributedString(title(name, link, networkName))
                a.link = URL(string: "rivulet-log://\(n)")
                out += a
                n += 1
            }
        }
        return out
    }

    public static func title(_ name: String, _ link: LogEvent.Link, _ networkName: (String) -> String?) -> String {
        if case .network(let id) = link, let n = networkName(id) { return n }
        return name
    }

    /// `14:03`: a phone's narrow column; the seconds are in the opened line.
    static func shortClock(_ ms: UInt64) -> String {
        String(Format.clock(ms).prefix(5))
    }
}

#if os(macOS)
/// An object's name in a sentence: opens it, underlined while the pointer is on it.
struct LinkName: View {
    let title: String
    let action: () -> Void
    @State private var hovering = false

    var body: some View {
        Button(action: action) {
            Text(title).underline(hovering).foregroundStyle(Theme.accentText)
        }
        .buttonStyle(.plain)
        .onHover { hovering = $0 }
        .pointerStyle(.link)
    }
}
#endif

/// An opened line: the kernel's own lines, newest last, and what they carry.
public struct LogLineDetail: View {
    let line: LogLine
    static let shown = 12

    public init(line: LogLine) {
        self.line = line
    }

    public var body: some View {
        let raws = line.entries.suffix(Self.shown)
        VStack(alignment: .leading, spacing: 8) {
            VStack(alignment: .leading, spacing: 2) {
                if line.count > Self.shown {
                    Text(L("还有 %@ 条更早的", line.count - Self.shown)).foregroundStyle(Theme.t4)
                }
                ForEach(raws, id: \.seq) { e in
                    Text(LogLine.raw(e))
                }
            }
            .font(.overview(11.5, .caption).monospaced())
            .foregroundStyle(Theme.t2)
            .textSelection(.enabled)
            .padding(8)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Theme.raised, in: RoundedRectangle(cornerRadius: 6, style: .continuous))
            Grid(alignment: .leading, horizontalSpacing: 14, verticalSpacing: 3) {
                ForEach(Array(fields.enumerated()), id: \.offset) { _, f in
                    GridRow {
                        Text(f.label).foregroundStyle(Theme.t3)
                        Text(f.value).foregroundStyle(Theme.t1).textSelection(.enabled)
                    }
                }
            }
            .font(.overview(12, .footnote))
            Button(L("拷贝")) {
                copy([LogLine.rawText(line.entries)] + fields.map { L("%@：%@", $0.label, $0.value) })
            }
            #if os(macOS)
            .buttonStyle(.link)
            .font(.system(size: 12))
            #else
            .buttonStyle(.bordered)
            #endif
        }
    }

    private var fields: [LogEvent.Field] {
        line.event.fields + [.init(label: L("类别"), value: line.event.kind.title)]
    }
}

/// A kernel line as it is, in the 原始 view.
public struct RawLogLine: View {
    let entry: LogEntry
    @ScaledMetric(relativeTo: .caption) private var scale = 1.0

    public init(entry: LogEntry) {
        self.entry = entry
    }

    public var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Text(Format.clock(entry.timeMs)).foregroundStyle(Theme.t4)
            Text(entry.level.rawValue.uppercased())
                .foregroundStyle(LogTint.of(entry.level) ?? Theme.t4)
                .frame(width: 40 * scale, alignment: .leading)
            Text(entry.message).foregroundStyle(Theme.t1)
        }
        .font(.overview(12, .caption).monospaced())
        .textSelection(.enabled)
        .padding(.horizontal, 16).padding(.vertical, 1.5)
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}
