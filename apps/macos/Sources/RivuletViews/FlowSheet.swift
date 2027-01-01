import RivuletControl
import RivuletKit
import SwiftUI

/// Sizes of the connection sheet and the connections list: the Mac's as the prototype
/// sets them, the phone's a step larger for its reading distance.
enum SheetMetrics {
    #if os(iOS)
    static let scale: CGFloat = 1.25
    static let inset: CGFloat = 20
    #else
    static let scale: CGFloat = 1
    static let inset: CGFloat = 22
    #endif

    static func font(_ size: CGFloat, _ weight: Font.Weight = .regular) -> Font {
        .system(size: size * scale, weight: weight).monospacedDigit()
    }

    static func mono(_ size: CGFloat) -> Font {
        .system(size: size * scale, design: .monospaced)
    }
}

extension Text {
    /// Pieces set one after another, each keeping its own font and colour.
    public static func run(_ first: Text, _ rest: Text...) -> Text {
        rest.reduce(first) { Text("\($0)\($1)") }
    }
}

/// A rounded tile with a name's first character, for an app or site without artwork.
public struct Monogram: View {
    let name: String
    let size: CGFloat

    public init(_ name: String, size: CGFloat) {
        self.name = name
        self.size = size
    }

    public var body: some View {
        RoundedRectangle(cornerRadius: size * 0.24, style: .continuous).fill(Theme.fill)
            .overlay(
                Text(SiteIconView.initial(name)).font(.system(size: size * 0.45, weight: .semibold))
                    .foregroundStyle(Theme.t2)
            )
            .frame(width: size, height: size)
            .accessibilityHidden(true)
    }
}

/// Who started a connection: the app's own icon when this device has it, else its initial.
public struct OriginIcon: View {
    let origin: FlowOrigin?
    let name: String
    let size: CGFloat

    public init(origin: FlowOrigin?, name: String, size: CGFloat) {
        self.origin = origin
        self.name = name
        self.size = size
    }

    public var body: some View {
        #if os(macOS)
        if let o = origin, o.kind == .app, let icon = AppIdentities.shared.identity(o.key)?.icon {
            Image(nsImage: icon).resizable().interpolation(.high).frame(width: size, height: size)
        } else {
            Monogram(name, size: size)
        }
        #else
        Monogram(name, size: size)
        #endif
    }
}

/// Where a connection went: the site's icon when the kernel fetched one, else its initial.
public struct TargetIcon: View {
    let target: FlowTarget?
    let name: String
    let size: CGFloat

    public init(target: FlowTarget?, name: String, size: CGFloat) {
        self.target = target
        self.name = name
        self.size = size
    }

    public var body: some View {
        if let t = target, t.kind == .domain, SiteIcons.shared.icon(for: t.key) != nil {
            SiteIconView(domain: t.key, name: name, size: size)
        } else {
            Monogram(name, size: size)
        }
    }
}

/// One connection's details (`FlowFacts`): the header, then blocks whose title line
/// gives the conclusion. The Mac shows it beside the list, the phone as its own page.
public struct FlowSheetView: View {
    let sheet: FlowFacts.Sheet
    let origin: FlowOrigin?
    let target: FlowTarget?
    @State private var pathOpen = false

    public init(sheet: FlowFacts.Sheet, origin: FlowOrigin?, target: FlowTarget?) {
        self.sheet = sheet
        self.origin = origin
        self.target = target
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            header.padding(.horizontal, SheetMetrics.inset)
            ForEach(Array(sheet.sections.enumerated()), id: \.element.id) { i, s in
                section(s).padding(.top, i == 0 ? 16 : 0)
            }
        }
        .padding(.top, 22).padding(.bottom, 18)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    // MARK: Header

    private var header: some View {
        let h = sheet.header
        return VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 12) {
                if origin != nil {
                    OriginIcon(origin: origin, name: h.from ?? h.title, size: 44 * SheetMetrics.scale)
                } else {
                    TargetIcon(target: target, name: h.title, size: 44 * SheetMetrics.scale)
                }
                VStack(alignment: .leading, spacing: 1) {
                    if let from = h.from {
                        Text(from).font(SheetMetrics.font(12)).foregroundStyle(h.fromUnknown ? Theme.t3 : Theme.t2).lineLimit(1)
                    }
                    Text(h.title).font(SheetMetrics.font(20, .semibold)).foregroundStyle(Theme.t1)
                        .lineLimit(2).textSelection(.enabled)
                }
            }
            state(h.state).padding(.top, 12)
            if let f = h.failure, h.state == .failed {
                VStack(alignment: .leading, spacing: 1) {
                    Text(f.words).font(SheetMetrics.font(14, .medium)).foregroundStyle(Theme.danger)
                    if let raw = f.raw { Text(raw).font(SheetMetrics.font(12)).foregroundStyle(Theme.t2).textSelection(.enabled) }
                }.padding(.top, 14)
            } else if let f = h.failure, h.state == .rejected || h.state == .fellBack {
                Text(f.words).font(SheetMetrics.font(12)).foregroundStyle(Theme.t2).padding(.top, 6)
            } else {
                figures(h).padding(.top, 18)
            }
        }
    }

    @ViewBuilder
    private func state(_ s: FlowFacts.State) -> some View {
        let color: Color =
            switch s {
            case .active: Theme.ok
            case .failed: Theme.danger
            case .rejected: Theme.reject
            case .ended, .fellBack: Theme.t3
            }
        HStack(spacing: 6) {
            if s == .active || s == .failed { Circle().fill(color).frame(width: 7, height: 7) }
            Text(s.title).font(SheetMetrics.font(12, .medium)).foregroundStyle(color)
        }
    }

    private func figures(_ h: FlowFacts.Header) -> some View {
        HStack(alignment: .top, spacing: 0) {
            figure(label: Text(L("↓ 下载")).foregroundStyle(Theme.down), h.down)
            figure(label: Text(L("↑ 上传")).foregroundStyle(Theme.up), h.up)
            figure(label: Text(L("峰值")).foregroundStyle(Theme.t3), h.peak)
            figure(label: Text(L("当前")).foregroundStyle(Theme.t3), h.current)
        }
    }

    private func figure(label: Text, _ f: FlowFacts.Figure?) -> some View {
        VStack(alignment: .leading, spacing: 1) {
            label.font(SheetMetrics.font(11))
            if let f, !f.unit.isEmpty {
                Text.run(
                    Text(f.value).font(SheetMetrics.font(17, .medium)).foregroundStyle(Theme.t1),
                    Text(" " + f.unit).font(SheetMetrics.font(11)).foregroundStyle(Theme.t2))
            } else {
                Text(f?.value ?? "—").font(SheetMetrics.font(14)).foregroundStyle(Theme.t3)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    // MARK: Blocks

    private func section(_ s: FlowFacts.Section) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            Rectangle().fill(Theme.line).frame(height: 1)
            VStack(alignment: .leading, spacing: 6) {
                HStack(alignment: .firstTextBaseline) {
                    Text(s.title).font(SheetMetrics.font(12, .medium)).foregroundStyle(Theme.t2)
                    Spacer(minLength: 12)
                    if let sum = s.summary { summary(sum, tone: s.tone) }
                }
                if !s.rows.isEmpty {
                    Grid(alignment: .trailing, horizontalSpacing: 0, verticalSpacing: 2) {
                        ForEach(Array(s.rows.enumerated()), id: \.offset) { _, row in rowView(row) }
                    }
                }
            }
            .padding(.horizontal, SheetMetrics.inset).padding(.top, 11).padding(.bottom, 10)
        }
    }

    @ViewBuilder
    private func summary(_ s: FlowFacts.Summary, tone: FlowFacts.Tone) -> some View {
        let color = tone == .warn ? Theme.reject : tone == .bad ? Theme.danger : Theme.t1
        switch s {
        case .figure(let f):
            if f.unit.isEmpty {
                Text(f.value).font(SheetMetrics.font(15, .medium)).foregroundStyle(color)
            } else {
                Text.run(
                    Text(f.value).font(SheetMetrics.font(15, .medium)).foregroundStyle(color),
                    Text(" " + f.unit).font(SheetMetrics.font(11)).foregroundStyle(Theme.t2))
            }
        case .name(let n):
            Text(n).font(SheetMetrics.font(15, .medium)).foregroundStyle(color)
                // A host name shrinks rather than breaking inside a label.
                .lineLimit(1).minimumScaleFactor(0.75).truncationMode(.middle).textSelection(.enabled)
        case .named(let n, let small):
            Text.run(
                Text(n).font(SheetMetrics.font(13, .medium)).foregroundStyle(color),
                Text(" " + small).font(SheetMetrics.font(11)).foregroundStyle(Theme.t2))
        }
    }

    @ViewBuilder
    private func rowView(_ r: FlowFacts.Row) -> some View {
        GridRow(alignment: .firstTextBaseline) {
            HStack(spacing: 6) {
                Text(r.key)
                if let mark = r.mark { Text(mark) }
            }
            .font(SheetMetrics.font(12)).foregroundStyle(Theme.t4).fixedSize()
            .gridColumnAlignment(.leading)
            Text(r.usual ?? "").font(SheetMetrics.font(12)).foregroundStyle(Theme.t4).fixedSize()
                .padding(.horizontal, r.usual == nil ? 0 : 14)
            // The key keeps its width; the value has the rest of the row.
            value(r).frame(maxWidth: .infinity, alignment: .trailing)
        }
        if case .path(_, let full) = r.value, pathOpen {
            GridRow {
                Text(full.replacingOccurrences(of: "/", with: "/\u{200B}"))
                    .font(SheetMetrics.mono(11)).foregroundStyle(Theme.t3)
                    .multilineTextAlignment(.trailing).lineSpacing(2).textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .trailing)
                    .gridCellColumns(3).padding(.top, 2)
            }
        }
    }

    @ViewBuilder
    private func value(_ r: FlowFacts.Row) -> some View {
        let color: Color =
            switch r.tone {
            case .top: Theme.t1
            case .warn: Theme.reject
            case .bad: Theme.danger
            case .plain: Theme.t2
            }
        switch r.value {
        case .text(let t):
            Text(t).font(SheetMetrics.font(12)).foregroundStyle(color).multilineTextAlignment(.trailing)
                .frame(maxWidth: .infinity, alignment: .trailing).fixedSize(horizontal: false, vertical: true)
        case .mono(let t):
            Text(t).font(SheetMetrics.mono(11)).foregroundStyle(color).textSelection(.enabled)
                .multilineTextAlignment(.trailing).frame(maxWidth: .infinity, alignment: .trailing)
        case .labelled(let label, let mono):
            Text.run(
                Text(label).font(SheetMetrics.font(12)).foregroundStyle(color),
                Text(mono.isEmpty ? "" : " " + mono).font(SheetMetrics.mono(11)).foregroundStyle(Theme.t3))
                .multilineTextAlignment(.trailing).textSelection(.enabled)
        case .path(let short, let full):
            HStack(spacing: 6) {
                Button { pathOpen.toggle() } label: {
                    HStack(spacing: 6) {
                        Text(short).font(SheetMetrics.font(12)).foregroundStyle(Theme.t2)
                        Image(systemName: "chevron.right").font(.system(size: 9 * SheetMetrics.scale, weight: .semibold))
                            .foregroundStyle(Theme.t4).rotationEffect(.degrees(pathOpen ? 90 : 0))
                    }.contentShape(Rectangle())
                }
                .buttonStyle(.plain).accessibilityLabel(pathOpen ? L("收起路径") : L("展开路径"))
                Button { copy([full]) } label: {
                    Image(systemName: "doc.on.doc").font(.system(size: 11 * SheetMetrics.scale)).foregroundStyle(Theme.t4)
                }
                .buttonStyle(.plain).accessibilityLabel(L("复制路径"))
                #if os(macOS)
                .help(L("复制路径"))
                #endif
            }
        }
    }
}
