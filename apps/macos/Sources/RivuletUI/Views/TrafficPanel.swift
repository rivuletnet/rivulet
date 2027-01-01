import AppKit
import Observation
import QuartzCore
import SwiftUI

/// Only geometry crosses the SwiftUI boundary. A new second updates the readouts
/// and four bar paths without asking SwiftUI to lay out the overview again.
struct MacOverviewTraffic: View {
    static let readoutHeight = TrafficPanelView.chartY + TrafficHistoryView.axisHeight
    let model: WindowModel
    let chartHeight: CGFloat
    let columnSpacing: CGFloat

    var body: some View {
        TrafficGraph(model: model, chartHeight: chartHeight, columnSpacing: columnSpacing)
            .overlay(alignment: .topTrailing) {
                let layout = PeriodLayout(columnSpacing: columnSpacing)
                TrafficPeriodPicker(model: model, layout: layout).offset(y: layout.offset)
            }
    }
}

/// The AppKit peak tracker excludes the exact footprint of the SwiftUI control.
private struct PeriodLayout {
    let columnSpacing: CGFloat
    let padding: CGFloat = 3
    let offset: CGFloat = -4
    var compact: Bool { columnSpacing < 46 }
    var width: CGFloat { compact && RivuletLanguage.current != .ru ? 45 : 53 }
    var height: CGFloat { compact ? 22 : 25 }

    func frame(in bounds: CGRect) -> CGRect {
        let span = width * CGFloat(TrafficRange.allCases.count) + 2 * padding
        return CGRect(x: bounds.maxX - span, y: offset, width: span, height: height + 2 * padding)
    }
}

private struct TrafficPeriodPicker: View {
    @Bindable var model: WindowModel
    let layout: PeriodLayout

    var body: some View {
        WorkspaceSegments(title: L("流量时段"), options: TrafficRange.allCases, selection: $model.range,
                          inset: layout.padding) { period, selected in
            Text(period.label)
                .font(.system(size: layout.compact ? 11 : 11.5, weight: selected ? .semibold : .medium))
                .foregroundStyle(.primary.opacity(selected ? 1 : 0.74))
                .frame(width: layout.width, height: layout.height)
        }
    }
}

private struct TrafficGraph: NSViewRepresentable {
    let model: WindowModel
    let chartHeight: CGFloat
    let columnSpacing: CGFloat

    func makeNSView(context: Context) -> TrafficPanelView {
        TrafficPanelView(model: model, columnSpacing: columnSpacing)
    }

    func updateNSView(_ view: TrafficPanelView, context: Context) {
        view.columnSpacing = columnSpacing
    }

    func sizeThatFits(_ proposal: ProposedViewSize, nsView: TrafficPanelView, context: Context) -> CGSize? {
        CGSize(width: proposal.width ?? 640, height: MacOverviewTraffic.readoutHeight + chartHeight)
    }
}

@MainActor
final class TrafficPanelView: NSView {
    private static let readingsHeight: CGFloat = 56
    static let chartY = readingsHeight + 9
    var columnSpacing: CGFloat {
        didSet { if columnSpacing != oldValue { needsLayout = true } }
    }
    private let model: WindowModel
    private let chart: TrafficHistoryView
    private let down = Readout(upload: false)
    private let up = Readout(upload: true)
    private var overReadings = false
    private var keepPeaks = false
    private var current: RatePoint?
    private var peak = (down: 0.0, up: 0.0)

    init(model: WindowModel, columnSpacing: CGFloat) {
        self.model = model
        self.columnSpacing = columnSpacing
        chart = TrafficHistoryView(model: model)
        super.init(frame: .zero)
        for view in [down, up, chart] as [NSView] { addSubview(view) }
        chart.onInspect = { [weak self] in self?.showReadings() }
        addTrackingArea(NSTrackingArea(
            rect: .zero, options: [.mouseEnteredAndExited, .mouseMoved, .activeInKeyWindow, .inVisibleRect], owner: self))
        follow()
    }

    required init?(coder: NSCoder) { fatalError("not used") }

    override var isFlipped: Bool { true }

    override func layout() {
        super.layout()
        let width = max(0, (bounds.width - columnSpacing) / 2)
        down.frame = CGRect(x: 0, y: 0, width: width, height: Self.readingsHeight)
        up.frame = down.frame.offsetBy(dx: width + columnSpacing, dy: 0)
        chart.frame = CGRect(x: 0, y: Self.chartY, width: bounds.width, height: max(0, bounds.height - Self.chartY))
        showReadings()
    }

    private func follow() {
        withObservationTracking {
            guard model.seen else { return }
            _ = model.tick
            let now = Date()
            let range = model.range
            current = model.store.seconds.isEmpty ? nil : model.store.current
            peak = model.peak(range, now: now)
            chart.update(range: range, now: now)
        } onChange: { [weak self] in
            Task { @MainActor in self?.follow() }
        }
        showReadings()
    }

    private func showReadings() {
        guard down.bounds.width > 0 else { return }
        let sample = chart.inspected
        let point = sample ?? current
        let inspecting = sample != nil
        let average = inspecting && model.range != .minute
        let showPeak = overReadings || keepPeaks || inspecting
        let minute = chart.inspectedMinute
        // Older kernels may not know a minute's fastest second.
        func peakText(_ value: Double, minuteRate: UInt64?, bytes: UInt64?) -> String {
            if let bytes {
                let text = minuteRate.map { Format.rate(Double($0)) } ?? (bytes == 0 ? Format.rate(0) : "—")
                return L("分钟峰值 %@", text)
            }
            return L("峰值 ") + (chart.hasSamples ? Format.rate(value) : "—")
        }
        down.show(point?.down, average: average, showPeak: showPeak, inspecting: inspecting,
                  peak: peakText(peak.down, minuteRate: minute?.peakDownloadRate, bytes: minute?.downloadedBytes))
        up.show(point?.up, average: average, showPeak: showPeak, inspecting: inspecting,
                peak: peakText(peak.up, minuteRate: minute?.peakUploadRate, bytes: minute?.uploadedBytes))
    }

    override func mouseEntered(with event: NSEvent) { mouseMoved(with: event) }

    override func mouseMoved(with event: NSEvent) {
        let point = convert(event.locationInWindow, from: nil)
        let over = insideReadings(point)
        if overReadings != over {
            overReadings = over
            showReadings()
        }
    }

    override func mouseExited(with event: NSEvent) {
        if overReadings {
            overReadings = false
            showReadings()
        }
    }

    private func insideReadings(_ point: NSPoint) -> Bool {
        // The SwiftUI period picker floats above the readouts. Crossing it must
        // not reveal peaks or pin them when clicking the edge of the capsule.
        let picker = PeriodLayout(columnSpacing: columnSpacing)
        return point.y < down.frame.maxY && !picker.frame(in: bounds).contains(point)
    }

    override func mouseDown(with event: NSEvent) {
        if insideReadings(convert(event.locationInWindow, from: nil)) {
            keepPeaks.toggle()
            showReadings()
        }
    }
}

private final class Readout: NSView {
    private let title: String
    private let arrow = NSImageView()
    private let label = NSTextField(labelWithString: "")
    private let unit = NSTextField(labelWithString: "")
    private let peak = NSTextField(labelWithString: "")
    private var font = NSFont.monospacedDigitSystemFont(ofSize: 29, weight: .medium)
    private lazy var number = RollingTextView(font: font)
    private var wasInspecting = false

    init(upload: Bool) {
        title = TextTable.text(.word, upload ? "side.upload" : "side.download")
        super.init(frame: .zero)
        arrow.image = NSImage(systemSymbolName: upload ? "arrow.up" : "arrow.down", accessibilityDescription: nil)
        arrow.symbolConfiguration = .init(pointSize: 12, weight: .semibold)
        arrow.contentTintColor = NSColor(upload ? Theme.upText : Theme.downText)
        label.font = .systemFont(ofSize: 12.5, weight: .medium)
        unit.font = .systemFont(ofSize: 12)
        peak.font = .monospacedDigitSystemFont(ofSize: 11.5, weight: .regular)
        for field in [label, unit, peak] {
            field.textColor = .secondaryLabelColor
            field.lineBreakMode = .byTruncatingTail
        }
        label.textColor = arrow.contentTintColor
        for view in [arrow, label, unit, peak] as [NSView] {
            view.setAccessibilityElement(false)
            addSubview(view)
        }
        setAccessibilityElement(true)
        setAccessibilityRole(.staticText)
    }

    required init?(coder: NSCoder) { fatalError("not used") }
    override var isFlipped: Bool { true }
    // The whole header toggles the peak readouts, including clicks on the digits.
    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    func show(_ value: Double?, average: Bool, showPeak: Bool, inspecting: Bool, peak text: String) {
        let size: CGFloat = bounds.width < 274 ? 27 : 29
        if font.pointSize != size {
            number.removeFromSuperview()
            font = .monospacedDigitSystemFont(ofSize: size, weight: .medium)
            number = RollingTextView(font: font)
        }
        if number.superview == nil {
            number.setAccessibilityElement(false)
            addSubview(number)
        }
        let name = title + (average ? L("均速") : "")
        if label.stringValue != name { label.stringValue = name }
        arrow.frame = CGRect(x: 0, y: 0, width: 12, height: 16)
        label.frame = CGRect(x: 17, y: 0, width: max(75, bounds.width - 17), height: 17)
        let (digits, suffix) = value.map(Format.splitRate) ?? ("—", "")
        // Scrubbing should show the pointed-at sample immediately.
        number.animated = !inspecting && !wasInspecting && !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
        number.set(digits, rising: (value ?? 0) >= number.lastValue)
        number.lastValue = value ?? 0
        wasInspecting = inspecting
        number.frame = CGRect(origin: CGPoint(x: 0, y: 18), size: number.size(for: digits))
        let baseline = number.frame.maxY + font.descender
        if unit.stringValue != suffix { unit.stringValue = suffix }
        unit.frame = CGRect(x: number.frame.maxX + 6, y: baseline - unit.firstBaselineOffsetFromTop,
                            width: ceil(unit.attributedStringValue.size().width) + 6, height: 17)
        if peak.stringValue != text { peak.stringValue = text }
        let x = unit.frame.maxX + 16
        peak.frame = CGRect(x: x, y: baseline - peak.firstBaselineOffsetFromTop, width: max(0, bounds.width - x), height: 17)
        peak.isHidden = !showPeak
        setAccessibilityLabel(name)
        setAccessibilityValue(value == nil ? L("正在读取…") : L("%@ %@，%@", digits, suffix, text))
    }
}

/// Base motion on where the previous sample actually landed. A delayed
/// batch, a history reload or two timestamps in one slot need not move one bar.
enum TrafficSlide: Equatable {
    case keep, advance, reset

    static func between(_ old: [RatePoint?], _ new: [RatePoint?]) -> Self {
        guard old.count == new.count, let i = old.lastIndex(where: { $0 != nil }),
              let stamp = old[i]?.t, let j = new.lastIndex(where: { $0 != nil }) else { return .reset }
        if i == j && new[j]?.t == stamp { return .keep }
        guard i > 0, new[i - 1]?.t == stamp else { return .reset }
        return .advance
    }
}

/// The chart shares the kernel's fixed slots and the other clients' independent
/// vertical scales. Only the gap, corner radii and emphasis are local to this view.
private final class TrafficHistoryView: NSView, NSPopoverDelegate {
    static let axisHeight: CGFloat = 19
    var onInspect: (() -> Void)?
    private let model: WindowModel
    private let zero = CAShapeLayer()
    private let highlight = CAShapeLayer()
    private let plot = CALayer()
    private let downBars = CAShapeLayer()
    private let upBars = CAShapeLayer()
    private let downLatest = CAShapeLayer()
    private let upLatest = CAShapeLayer()
    private var firstBar: TrafficChart.Bar?
    private var outgoingBar: TrafficChart.Bar?
    private let start = CATextLayer()
    private let end = CATextLayer()
    private let caption = CATextLayer()

    private var range = TrafficRange.minute
    private var slots: [RatePoint?] = []
    private var hover: Int?
    /// A pinned sample follows its timestamp as new seconds arrive.
    private var selectedMs: UInt64?
    private var popover: NSPopover?
    private var chartHeight: CGFloat { bounds.height - Self.axisHeight }
    private var gap: CGFloat { TrafficChart.overviewGap(range.slots) }
    private var step: CGFloat { (bounds.width + gap) / CGFloat(range.slots) }
    private var newest: Int? { slots.lastIndex { $0 != nil } }
    var hasSamples: Bool { newest != nil }
    private var focusedSlot: Int? {
        if let selectedMs { return slots.firstIndex { $0?.t == selectedMs } }
        return hover
    }
    var inspected: RatePoint? { focusedSlot.flatMap { slots[$0] } }
    var inspectedMinute: TrafficPoint? {
        guard range == .hour, let inspected else { return nil }
        return model.minutes.first { $0.timeMs == inspected.t }
    }

    init(model: WindowModel) {
        self.model = model
        super.init(frame: .zero)
        wantsLayer = true
        clipsToBounds = true
        layerContentsRedrawPolicy = .never
        zero.lineWidth = TrafficChart.lineWidth
        for item in [zero, highlight, plot] { layer?.addSublayer(item) }
        for item in [downBars, upBars, downLatest, upLatest] { plot.addSublayer(item) }
        for (item, align) in [(start, CATextLayerAlignmentMode.left), (end, .right), (caption, .center)] {
            item.fontSize = 11
            item.font = NSFont.monospacedDigitSystemFont(ofSize: 11, weight: .regular)
            item.alignmentMode = align
            item.contentsScale = 2
            layer?.addSublayer(item)
        }
        setAccessibilityElement(true)
        setAccessibilityRole(.slider)
        addTrackingArea(NSTrackingArea(
            rect: .zero, options: [.mouseMoved, .mouseEnteredAndExited, .activeInKeyWindow, .inVisibleRect], owner: self))
    }

    required init?(coder: NSCoder) { fatalError("not used") }

    override var isFlipped: Bool { true }
    override var mouseDownCanMoveWindow: Bool { false }
    override var acceptsFirstResponder: Bool { true }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        redraw()
    }

    override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        for item in [start, end, caption] { item.contentsScale = window?.backingScaleFactor ?? 2 }
        redraw()
    }

    override func layout() {
        super.layout()
        redraw()
    }

    func update(range: TrafficRange, now: Date) {
        let previous = self.range == range ? slots : []
        if self.range != range || slots.isEmpty {
            popover?.close()
            self.range = range
            hover = nil
            selectedMs = nil
            setAccessibilityLabel(L("%@流量", range.label))
            setAccessibilityHelp(range == .hour ? L("左右键查看每分钟的流量，回车查看来源，Esc 取消") : L("左右键查看，点按固定，Esc 取消"))
        }
        // The kernel has not counted the current second yet.
        let latest = range == .minute ? now.addingTimeInterval(-1) : now
        slots = Traffic.slots(model.rates(range, now: now), range: range, now: latest)
        if let hover, slots[hover] == nil { self.hover = nil }
        if selectedMs != nil && focusedSlot == nil && popover == nil { selectedMs = nil }
        setAccessibilityMinValue(slots.firstIndex { $0 != nil } ?? 0)
        setAccessibilityMaxValue(newest ?? 0)
        let motion: TrafficSlide = range == .minute ? .between(previous, slots) : .reset
        redraw(motion: motion)
    }

    private func redraw(motion: TrafficSlide = .keep) {
        guard bounds.width > 0, chartHeight > 0 else { return }
        let focus = focusedSlot
        let canSlide = range == .minute && focus == nil && window != nil && plot.bounds.size == bounds.size
            && !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
        // Install the new paths and their starting offset in the same frame.
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        if !canSlide || motion == .reset {
            plot.removeAnimation(forKey: "slide")
            outgoingBar = nil
        } else if motion == .advance {
            outgoingBar = firstBar
            let residual = plot.presentation()?.transform.m41 ?? 0
            let slide = CABasicAnimation(keyPath: "transform.translation.x")
            slide.fromValue = step + residual
            slide.toValue = 0
            slide.duration = 0.35
            slide.timingFunction = CAMediaTimingFunction(name: .easeOut)
            plot.add(slide, forKey: "slide")
        }
        effectiveAppearance.performAsCurrentDrawingAppearance {
            let older = focus == nil ? TrafficChart.overviewOlderOpacity : TrafficChart.dimmedOpacity
            let blue = NSColor(Theme.downBar)
            let purple = NSColor(Theme.upBar)
            zero.strokeColor = NSColor.labelColor.withAlphaComponent(0.115).cgColor
            highlight.fillColor = NSColor.labelColor.withAlphaComponent(0.07).cgColor
            downBars.fillColor = blue.withAlphaComponent(older).cgColor
            upBars.fillColor = purple.withAlphaComponent(older).cgColor
            downLatest.fillColor = blue.cgColor
            upLatest.fillColor = purple.cgColor
            for label in [start, end] { label.foregroundColor = NSColor.secondaryLabelColor.cgColor }
            caption.foregroundColor = NSColor.labelColor.cgColor
        }
        plot.bounds = bounds
        plot.position = CGPoint(x: bounds.midX, y: bounds.midY)
        drawBars(focus)
        drawAxis()
        CATransaction.commit()
        setAccessibilityValue(focus ?? newest ?? 0)
    }

    private func drawBars(_ focus: Int?) {
        let layout = TrafficChart.layout(
            slots, width: bounds.width + gap, height: chartHeight, scale: Double(window?.backingScaleFactor ?? 2))
        let strong = focus ?? layout.bars.last?.slot
        let down = CGMutablePath()
        let up = CGMutablePath()
        let downStrong = CGMutablePath()
        let upStrong = CGMutablePath()
        func add(_ rect: CGRect?, slot: Int, to path: CGMutablePath) {
            guard var rect else { return }
            // A common pitch keeps edges aligned when a column is a fractional
            // number of display pixels wide.
            rect.origin.x = CGFloat(slot) * step
            rect.size.width = max(0.5, step - gap)
            let radius = min(1.6, rect.height / 3)
            path.addRoundedRect(in: rect, cornerWidth: radius, cornerHeight: radius)
        }
        firstBar = layout.bars.first.flatMap { $0.slot == 0 ? $0 : nil }
        // Let the departing column travel past the clip edge with its neighbours.
        if let outgoingBar {
            add(outgoingBar.down, slot: -1, to: down)
            add(outgoingBar.up, slot: -1, to: up)
        }
        for bar in layout.bars {
            add(bar.down, slot: bar.slot, to: bar.slot == strong ? downStrong : down)
            add(bar.up, slot: bar.slot, to: bar.slot == strong ? upStrong : up)
        }
        let line = CGMutablePath()
        line.move(to: CGPoint(x: 0, y: layout.zeroY))
        line.addLine(to: CGPoint(x: bounds.width, y: layout.zeroY))
        zero.path = line
        highlight.path = focus.map {
            let rect = CGRect(x: CGFloat($0) * step - gap / 2, y: 0, width: step, height: chartHeight)
            return CGPath(roundedRect: rect, cornerWidth: 2.5, cornerHeight: 2.5, transform: nil)
        }
        downBars.path = down
        upBars.path = up
        downLatest.path = downStrong
        upLatest.path = upStrong
    }

    private func stamp(_ point: RatePoint) -> String {
        let time = Format.clock(point.t)
        switch range {
        case .minute: return time
        case .hour: return String(time.prefix(5))
        case .day: return L("%@ 起的一小时", time.prefix(5))
        }
    }

    private func drawAxis() {
        let (first, last) = TrafficChart.overviewAxis(range)
        let y = bounds.maxY - 14
        let side: CGFloat = 54
        for (item, text, x) in [(start, first, 0.0), (end, last, bounds.width - side)] {
            if (item.string as? String) != text { item.string = text }
            item.frame = CGRect(x: x, y: y, width: side, height: 14)
        }
        caption.isHidden = inspected == nil
        guard let inspected else { return }
        var text = stamp(inspected)
        if let minute = inspectedMinute {
            if minute.partial == true { text += L("（未结束）") }
            text += L("    流量  ↓ %@   ↑ %@", Format.bytes(Double(minute.downloadedBytes)), Format.bytes(Double(minute.uploadedBytes)))
            if popover == nil { text += L("    点按查看来源") }
        } else if selectedMs != nil {
            text = L("已固定 · ") + text
        }
        if (caption.string as? String) != text { caption.string = text }
        caption.frame = CGRect(x: side, y: y, width: max(0, bounds.width - 2 * side), height: 14)
    }

    // MARK: Inspection

    private func slot(for event: NSEvent) -> Int? {
        let point = convert(event.locationInWindow, from: nil)
        guard bounds.contains(point), point.y < chartHeight else { return nil }
        let i = Int((point.x + gap / 2) / step)
        return slots.indices.contains(i) && slots[i] != nil ? i : nil
    }

    private func inspect(hover: Int? = nil, pin: Int? = nil) {
        self.hover = hover
        selectedMs = pin.flatMap { slots[$0]?.t }
        redraw()
        onInspect?()
    }

    override func mouseEntered(with event: NSEvent) { mouseMoved(with: event) }

    override func mouseMoved(with event: NSEvent) {
        guard selectedMs == nil else { return }
        let next = slot(for: event)
        if next != hover { inspect(hover: next) }
    }

    override func mouseExited(with event: NSEvent) {
        if hover != nil { inspect() }
    }

    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        if let slot = slot(for: event) {
            pick(slot)
        } else {
            inspect()
        }
    }

    private func pick(_ index: Int) {
        if range != .hour {
            inspect(pin: slots[index]?.t == selectedMs ? nil : index)
            return
        }
        guard let time = slots[index]?.t, let point = model.minutes.first(where: { $0.timeMs == time }) else { return }
        popover?.close()
        let pop = NSPopover()
        pop.behavior = .transient
        pop.delegate = self
        let host = NSHostingController(rootView: TrafficMinuteView(point: point, connection: model.store.connection))
        host.sizingOptions = []
        pop.contentViewController = host
        pop.contentSize = TrafficMinuteView.size
        popover = pop
        inspect(pin: index)
        let rect = CGRect(x: CGFloat(index) * step, y: 0, width: step - gap, height: chartHeight)
        pop.show(relativeTo: rect, of: self, preferredEdge: .maxY)
    }

    func popoverDidClose(_ notification: Notification) {
        guard let pop = notification.object as? NSPopover, pop === popover else { return }
        popover = nil
        inspect()
    }

    private func walk(_ direction: Int) -> Bool {
        let valid = slots.indices.filter { slots[$0] != nil }
        guard !valid.isEmpty else { return false }
        let position = focusedSlot.flatMap { valid.firstIndex(of: $0) }
        let next = position.map { min(valid.count - 1, max(0, $0 + direction)) } ?? (direction < 0 ? valid.count - 1 : 0)
        inspect(pin: valid[next])
        return true
    }

    override func keyDown(with event: NSEvent) {
        switch event.specialKey {
        case .leftArrow: _ = walk(-1)
        case .rightArrow: _ = walk(1)
        case .carriageReturn, .enter: _ = accessibilityPerformPress()
        default:
            switch event.charactersIgnoringModifiers {
            case "\u{1b}": inspect()
            case " ": _ = accessibilityPerformPress()
            default: super.keyDown(with: event)
            }
        }
    }

    override func accessibilityValueDescription() -> String? {
        guard let point = inspected ?? newest.flatMap({ slots[$0] }) else {
            return model.store.seconds.isEmpty ? L("正在读取…") : L("暂无数据")
        }
        let down = TextTable.text(.word, "side.download")
        let up = TextTable.text(.word, "side.upload")
        let qualifier = range == .minute ? "" : L("均速")
        var text = L("%@，%@%@ %@，%@%@ %@", stamp(point), down, qualifier, Format.rate(point.down), up, qualifier, Format.rate(point.up))
        if let minute = inspectedMinute {
            if minute.partial == true { text += L("，未结束") }
            text += L("，%@ %@，%@ %@", down, Format.bytes(Double(minute.downloadedBytes)), up, Format.bytes(Double(minute.uploadedBytes)))
        }
        return text
    }

    override func accessibilityPerformIncrement() -> Bool { walk(1) }
    override func accessibilityPerformDecrement() -> Bool { walk(-1) }

    override func accessibilityPerformPress() -> Bool {
        guard let index = focusedSlot ?? newest else { return false }
        pick(index)
        return true
    }

    override func accessibilityPerformCancel() -> Bool {
        guard focusedSlot != nil else { return false }
        inspect()
        return true
    }
}

/// The screenshot tool's standalone view of the same traffic section.
public struct TrafficCardStandIn: View {
    let model: WindowModel

    public init(model: WindowModel) {
        self.model = model
    }

    public var body: some View {
        MacOverviewTraffic(model: model, chartHeight: 72, columnSpacing: 44)
            .frame(width: 640)
            .padding(16)
            .background(.background)
    }
}
