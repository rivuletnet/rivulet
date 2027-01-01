import RivuletControl
import SwiftUI

/// What one cell of the connection list shows. The table draws it, reads it out and tells
/// from it whether the cell changed.
struct LinkCell: Equatable {
    enum Mark: Equatable {
        case none, symbol(String), badge(Color), dot(Color), source(LinkPoint)
    }

    var text = ""
    var mark = Mark.none
    var size: CGFloat = 12.5
    var weight: NSFont.Weight = .regular
    var color: Color
    /// How far it may shrink before it is cut short.
    var least: CGFloat = 1
    var help: String?
    /// What is read out in place of the text.
    var said: String?
    var spoken: String? { said ?? (text.isEmpty ? nil : text) }

    /// Nil for a cell with nothing in it, which still takes its place.
    @MainActor init?(_ field: LinkColumns.Field, _ trace: LinkTrace, in columns: LinkColumns, at now: UInt64, selected: Bool) {
        let row = trace.row
        let primary = selected ? Theme.onAccent : Theme.t1
        let secondary = selected ? Theme.onAccent.opacity(0.92) : Theme.t3
        color = primary
        switch field {
        case .state:
            let (symbol, tone, label) = Self.state(trace)
            mark = .symbol(symbol)
            (size, weight) = (trace.status == .active ? 8 : 10, .medium)
            color = selected && trace.status == .all ? primary : tone
            (help, said) = (label, label)
        case .number:
            text = String(row.id)
            size = 12
            color = selected ? primary : Theme.t2
            help = L("连接编号 ") + text
        case .time:
            text = (columns.order == .ended ? row.endedMs : row.startedMs).map(columns.stamp) ?? "—"
            size = 12
            color = selected ? primary : Theme.t2
            help = columns.stamp(row.startedMs) + "  #" + String(row.id)
        case .source:
            mark = .source(trace.source)
            if columns.named { text = trace.source.title }
            help = trace.source.title
        case .target:
            text = row.targetAddress ?? trace.host.title
            help = text
            if row.count > 1 { text += "  " + row.times }
        case .service:
            text = LinkProtocol.label(row)
            (size, weight) = (10, .semibold)
            color = selected ? primary : LinkProtocol.tint(text)
            mark = .badge(color.opacity(selected ? 0.22 : 0.13))
            least = 0.88
            help = row.kindLine
        case .rule:
            text = trace.rule.title
            color = selected ? primary : Theme.t2
            help = text + " · " + row.reason
        case .exit:
            text = trace.exit.title
            help = text
        case .down, .up:
            // What moves stands out, what is open but still stays faint, and what is over has none.
            guard row.kind == .active else { return nil }
            let rate = field == .down ? row.downRate : row.upRate
            if rate == 0 {
                text = "0"
                color = selected ? secondary : Theme.t4
            } else {
                text = Format.rate(Double(rate))
                if rate >= 1 << 20 { weight = .semibold }
                color = selected ? primary : field == .down ? Theme.downText : Theme.upText
                least = 0.9
            }
        case .traffic:
            guard row.kind != .rejected else { return nil }
            let bytes = row.downloaded &+ row.uploaded
            text = Format.bytes(Double(bytes))
            color = bytes == 0 ? secondary : primary
            least = 0.9
            help = "↓ " + Format.bytes(Double(row.downloaded)) + "  ↑ " + Format.bytes(Double(row.uploaded))
        case .latency:
            if let ms = row.timing?.firstDownloadMs {
                text = FlowFacts.ms(ms).text
            } else if trace.status == .failed {
                text = row.failure ?? L("失败")
                color = selected ? primary : trace.trouble == nil ? Theme.t2 : Theme.danger
            } else {
                text = "—"
                color = selected ? secondary : Theme.t4
            }
        case .elapsed:
            let end = row.endedMs ?? now
            text = end >= row.startedMs && !row.fellBack && row.count == 1 ? FlowFacts.duration(end - row.startedMs).text : "—"
            least = 0.85
        case .result:
            let words = LinkStatus.words(trace)
            text = words.text
            size = 12
            color = selected ? Theme.onAccent : words.color
            if trace.status == .active { mark = .dot(Theme.ok) }
            if trace.status == .failed { help = row.disconnect ?? row.ending ?? L("失败") }
        }
    }

    private static func state(_ trace: LinkTrace) -> (String, Color, String) {
        switch trace.status {
        case .active: ("circle.fill", Theme.ok, trace.row.resultLabel)
        case .all: ("checkmark.circle", Theme.t4, LinkStatus.words(trace).text)
        case .rejected: ("minus.circle.fill", Theme.reject, L("已拦截"))
        case .failed: (trace.trouble == nil ? "xmark.circle" : "exclamationmark.circle.fill", trace.trouble == nil ? Theme.t3 : Theme.danger,
                       FlowFacts.failureWords(trace.row, direct: trace.direct))
        }
    }
}

// MARK: - Drawing

extension LinkCell {
    private var font: NSFont {
        let font = NSFont.monospacedDigitSystemFont(ofSize: size, weight: weight)
        guard case .badge = mark else { return font }
        return font.fontDescriptor.withDesign(.rounded).flatMap { NSFont(descriptor: $0, size: size) } ?? font
    }

    /// What the mark takes before the text.
    private var lead: CGFloat {
        switch mark {
        case .source: Self.icon + (text.isEmpty ? 0 : 5)
        case .dot: 12
        case .none, .badge, .symbol: 0
        }
    }

    private static let icon: CGFloat = 17, badge = NSSize(width: 5, height: 16)

    private func line(in width: CGFloat) -> (text: NSAttributedString, size: NSSize, context: NSStringDrawingContext) {
        let style = NSMutableParagraphStyle()
        style.lineBreakMode = .byTruncatingMiddle
        style.allowsDefaultTighteningForTruncation = false
        let line = NSAttributedString(string: text, attributes: [.font: font, .foregroundColor: NSColor(color), .paragraphStyle: style])
        let context = NSStringDrawingContext()
        context.minimumScaleFactor = least
        let bounds = line.boundingRect(with: NSSize(width: width, height: .greatestFiniteMagnitude), options: Self.drawing, context: context)
        return (line, NSSize(width: min(width, bounds.width), height: bounds.height), context)
    }

    private static let drawing: NSString.DrawingOptions = [.usesLineFragmentOrigin, .truncatesLastVisibleLine]

    /// A symbol's image is a little wider than what is drawn in it.
    @MainActor private static func extent(_ image: NSImage) -> NSSize { NSSize(width: image.alignmentRect.width, height: image.size.height) }

    /// The room it takes of a column that wide.
    @MainActor func room(in width: CGFloat) -> NSSize {
        switch mark {
        case .symbol(let name): return Glyph.symbol(name).image(size, weight).map(Self.extent) ?? .zero
        case .badge:
            let words = line(in: width - 2 * Self.badge.width).size
            return NSSize(width: words.width + 2 * Self.badge.width, height: Self.badge.height)
        case .none, .dot, .source:
            let words = text.isEmpty ? .zero : line(in: width - lead).size
            return NSSize(width: lead + words.width, height: mark == .none ? words.height : max(words.height, Self.icon))
        }
    }

    /// Draws it into the room it takes of a column that wide.
    @MainActor func draw(in bounds: NSRect, of width: CGFloat) {
        func centered(_ size: NSSize, x: CGFloat) -> NSRect {
            NSRect(x: x, y: bounds.midY - size.height / 2, width: size.width, height: size.height)
        }
        switch mark {
        case .none: break
        case .symbol(let name):
            if let image = Glyph.symbol(name).image(size, weight) { Self.tint(image, NSColor(color), in: centered(image.size, x: 0)) }
        case .badge(let ground):
            NSColor(ground).setFill()
            NSBezierPath(cgPath: RoundedRectangle(cornerRadius: 4, style: .continuous).path(in: bounds).cgPath).fill()
        case .dot(let color):
            NSColor(color).setFill()
            NSBezierPath(ovalIn: centered(NSSize(width: 6, height: 6), x: 0)).fill()
        case .source(let point):
            let place = centered(NSSize(width: Self.icon, height: Self.icon), x: 0)
            if let icon = LinkIdentity.app(point) {
                NSGraphicsContext.current?.imageInterpolation = .high
                icon.draw(in: place, from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: true, hints: nil)
            } else if let image = LinkIdentity.glyph(point).image(Self.icon * 0.72, .regular) {
                Self.tint(image, .secondaryLabelColor, in: NSRect(x: place.midX - Self.extent(image).width / 2, y: place.midY - image.size.height / 2,
                                                                  width: image.size.width, height: image.size.height))
            }
        }
        guard !text.isEmpty else { return }
        let inset = if case .badge = mark { Self.badge.width } else { lead }
        // Where a text is cut depends on the width it was given.
        let given = width - inset - (lead == 0 ? inset : 0), words = line(in: given)
        words.text.draw(with: centered(NSSize(width: given, height: words.size.height), x: inset), options: Self.drawing, context: words.context)
    }

    private static func tint(_ image: NSImage, _ color: NSColor, in rect: NSRect) {
        guard let context = NSGraphicsContext.current?.cgContext else { return }
        context.beginTransparencyLayer(in: rect, auxiliaryInfo: nil)
        image.draw(in: rect, from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: true, hints: nil)
        color.setFill()
        rect.fill(using: .sourceIn)
        context.endTransparencyLayer()
    }
}
