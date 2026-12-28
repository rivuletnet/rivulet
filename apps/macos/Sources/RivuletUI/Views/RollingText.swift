import AppKit
import QuartzCore
import SwiftUI

/// Rolling digits like the system's `numericText` transition, drawn by Core Animation.
///
/// SwiftUI's `contentTransition(.numericText)` blurs each changing digit and renders that
/// on the CPU, frame by frame: about 15% CPU in the popover and 2% on the home page for
/// numbers that change every second (allows below 1%). Here every character is its own
/// text layer; a changed digit's old layer slides a little and fades out while the new
/// one slides in and fades in, which the window server animates without the app. Fading
/// keeps any moment of it readable: never two rows of half digits.
struct RollingText: NSViewRepresentable {
    let text: String
    var size: CGFloat
    var weight: NSFont.Weight = .semibold
    /// Higher values roll up, lower ones down.
    var value: Double = 0
    var color: Color = Theme.t1
    /// Off for text that should only change, not roll, such as a caption of figures.
    var animated = true

    func makeNSView(context: Context) -> RollingTextView {
        let v = RollingTextView(font: .monospacedDigitSystemFont(ofSize: size, weight: weight))
        v.animated = animated
        return v
    }

    func updateNSView(_ view: RollingTextView, context: Context) {
        view.color = NSColor(color)
        view.set(text, rising: value >= view.lastValue)
        view.lastValue = value
    }

    func sizeThatFits(_ proposal: ProposedViewSize, nsView: RollingTextView, context: Context) -> CGSize? {
        nsView.size(for: text)
    }
}

extension View {
    /// Aligns a `RollingText` on its text baseline with text beside it.
    func rollingBaseline(size: CGFloat, weight: NSFont.Weight = .semibold) -> some View {
        let descender = -NSFont.monospacedDigitSystemFont(ofSize: size, weight: weight).descender
        return alignmentGuide(.firstTextBaseline) { d in d.height - descender }
    }
}

final class RollingTextView: NSView {
    /// One character's place: the layer showing it, and the one leaving while it rolls.
    struct Slot {
        var shown: CATextLayer
        var leaving: CATextLayer?
    }

    static let duration: CFTimeInterval = 0.22
    /// How far a rolling digit travels, in line heights.
    static let travel: CGFloat = 0.45
    /// The share of the roll by which the old character has faded and the new one starts.
    static let handover: NSNumber = 0.4

    private let font: NSFont
    private(set) var slots: [Slot] = []
    private var characters: [Character] = []
    var lastValue: Double = 0
    var animated = true
    var color: NSColor = .labelColor {
        didSet { if color != oldValue { applyColor() } }
    }

    init(font: NSFont) {
        self.font = font
        super.init(frame: .zero)
        wantsLayer = true
        clipsToBounds = true
        layer?.masksToBounds = true
    }

    required init?(coder: NSCoder) { fatalError("not used") }

    override var isFlipped: Bool { true }

    private var lineHeight: CGFloat { ceil(font.ascender - font.descender) }

    /// Character widths, measured once: SwiftUI asks for the size on every layout pass.
    private var advances: [Character: CGFloat] = [:]

    private func advance(_ c: Character) -> CGFloat {
        if let w = advances[c] { return w }
        let w = ceil((String(c) as NSString).size(withAttributes: [.font: font]).width)
        advances[c] = w
        return w
    }

    func size(for text: String) -> CGSize {
        CGSize(width: text.reduce(0) { $0 + advance($1) }, height: lineHeight)
    }

    override var intrinsicContentSize: NSSize { size(for: String(characters)) }

    private func textLayer(_ c: Character?) -> CATextLayer {
        let l = CATextLayer()
        l.font = font
        l.fontSize = font.pointSize
        l.contentsScale = window?.backingScaleFactor ?? 2
        l.alignmentMode = .center
        l.foregroundColor = resolved()
        l.string = c.map { String($0) }
        layer?.addSublayer(l)
        return l
    }

    /// Shows `text`, rolling the characters that changed.
    func set(_ text: String, rising: Bool) {
        let next = Array(text)
        // Layout asks again with the same text; a roll under way goes on.
        if next == characters, !slots.isEmpty || next.isEmpty { return }
        let animate = animated && window != nil && !characters.isEmpty
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        // A roll still under way ends now: its leaving layer goes, whatever comes next.
        for i in slots.indices {
            if let l = slots[i].leaving {
                l.removeAllAnimations()
                l.removeFromSuperlayer()
                slots[i].leaving = nil
            }
            slots[i].shown.removeAllAnimations()
            slots[i].shown.opacity = 1
        }
        while slots.count < next.count {
            slots.insert(Slot(shown: textLayer(nil)), at: 0)
        }
        // Characters are aligned from the right, so a number gaining a digit keeps its tail.
        let offset = slots.count - next.count
        var x: CGFloat = 0
        let h = lineHeight
        let shift = h * Self.travel * (rising ? 1 : -1)
        for i in slots.indices {
            let shown = slots[i].shown
            let old = shown.isHidden ? nil : shown.string as? String
            let c = i >= offset ? String(next[i - offset]) : nil
            var frame = shown.frame
            if let c {
                frame = CGRect(x: x, y: 0, width: advance(Character(c)), height: h)
                x += frame.width
            }
            if old == c {
                // The same character, perhaps moved along by its neighbours.
                if let c, frame != shown.frame {
                    if animate { shown.add(slide(from: shown.position, frame: frame), forKey: "slide") }
                    shown.frame = frame
                    shown.string = c
                }
                continue
            }
            guard animate else {
                shown.string = c
                shown.isHidden = c == nil
                shown.frame = frame
                continue
            }
            // The old character leaves from where it was; the new one comes into its place.
            let coming = textLayer(c.map(Character.init))
            coming.frame = frame
            coming.isHidden = c == nil
            if c != nil { coming.add(roll(from: shift, to: 0, fadeIn: true), forKey: "roll") }
            if old != nil {
                shown.opacity = 0
                shown.add(roll(from: 0, to: -shift, fadeIn: false), forKey: "roll")
                slots[i] = Slot(shown: coming, leaving: shown)
            } else {
                shown.removeFromSuperlayer()
                slots[i] = Slot(shown: coming)
            }
        }
        CATransaction.setCompletionBlock { [weak self] in self?.dropLeaving() }
        CATransaction.commit()
        if next.count != characters.count { invalidateIntrinsicContentSize() }
        characters = next
    }

    /// Slides by `from` → `to` points on y (higher values come in from below and leave
    /// upwards) while fading. The leaving character is gone by `handover` and only then
    /// does the coming one show, so no moment has two rows of digits.
    private func roll(from: CGFloat, to: CGFloat, fadeIn: Bool) -> CAAnimationGroup {
        let move = CABasicAnimation(keyPath: "transform.translation.y")
        move.fromValue = from
        move.toValue = to
        move.timingFunction = CAMediaTimingFunction(name: .easeOut)
        let fade = CAKeyframeAnimation(keyPath: "opacity")
        fade.values = fadeIn ? [0, 0, 1] : [1, 0, 0]
        fade.keyTimes = [0, Self.handover, 1]
        let group = CAAnimationGroup()
        group.animations = [move, fade]
        group.duration = Self.duration
        return group
    }

    /// Moves a character that stays to its new place.
    private func slide(from position: CGPoint, frame: CGRect) -> CABasicAnimation {
        let a = CABasicAnimation(keyPath: "position")
        a.fromValue = NSValue(point: position)
        a.toValue = NSValue(point: CGPoint(x: frame.midX, y: frame.midY))
        a.duration = Self.duration
        a.timingFunction = CAMediaTimingFunction(name: .easeOut)
        return a
    }

    /// Removes the layers whose roll has finished.
    private func dropLeaving() {
        for i in slots.indices {
            guard let l = slots[i].leaving, l.animation(forKey: "roll") == nil else { continue }
            l.removeFromSuperlayer()
            slots[i].leaving = nil
        }
    }

    private func resolved() -> CGColor {
        var c = color.cgColor
        effectiveAppearance.performAsCurrentDrawingAppearance { c = self.color.cgColor }
        return c
    }

    private func applyColor() {
        let c = resolved()
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        for s in slots {
            s.shown.foregroundColor = c
            s.leaving?.foregroundColor = c
        }
        CATransaction.commit()
    }

    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        applyColor()
    }

    override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        for s in slots {
            s.shown.contentsScale = window?.backingScaleFactor ?? 2
            s.leaving?.contentsScale = window?.backingScaleFactor ?? 2
        }
    }
}

/// For the screenshot tool: a roll from one text to the next, frame by frame. The view's
/// clock is held still and moved to each moment, and its presentation drawn.
@MainActor
public enum RollingFrames {
    /// One row per change, one frame per moment in seconds; `appearance` for the colours.
    public static func strip(
        _ changes: [(from: String, to: String, rising: Bool)], at moments: [CFTimeInterval], size: CGFloat = 27,
        appearance: NSAppearance
    ) -> NSBitmapImageRep? {
        let font = NSFont.monospacedDigitSystemFont(ofSize: size, weight: .regular)
        let scale: CGFloat = 2
        let probe = RollingTextView(font: font)
        let width = changes.flatMap { [$0.from, $0.to] }.map { probe.size(for: $0).width }.max() ?? 0
        let cell = CGSize(width: ceil(width) + 24, height: ceil(probe.size(for: "0").height) + 16)
        let pixels = CGSize(width: cell.width * CGFloat(moments.count) * scale, height: cell.height * CGFloat(changes.count) * scale)
        guard
            let rep = NSBitmapImageRep(
                bitmapDataPlanes: nil, pixelsWide: Int(pixels.width), pixelsHigh: Int(pixels.height), bitsPerSample: 8,
                samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0),
            let ctx = NSGraphicsContext(bitmapImageRep: rep)?.cgContext
        else { return nil }
        let window = NSWindow(contentRect: NSRect(origin: .zero, size: cell), styleMask: [.borderless], backing: .buffered, defer: false)
        window.appearance = appearance
        appearance.performAsCurrentDrawingAppearance {
            ctx.setFillColor(NSColor.windowBackgroundColor.cgColor)
            ctx.fill(CGRect(origin: .zero, size: pixels))
        }
        for (row, change) in changes.enumerated() {
            for (column, t) in moments.enumerated() {
                let view = RollingTextView(font: font)
                view.appearance = appearance
                window.contentView?.addSubview(view)
                view.set(change.from, rising: true)
                view.frame = CGRect(origin: CGPoint(x: 12, y: 8), size: view.size(for: change.from))
                guard let layer = view.layer else { continue }
                layer.speed = 0
                layer.timeOffset = 0
                view.set(change.to, rising: change.rising)
                view.frame.size = view.size(for: change.to)
                // Committed while the clock reads 0, so the roll starts there; then moved on.
                CATransaction.flush()
                layer.timeOffset = t
                CATransaction.flush()
                // The cell, from the top left; the view's own bounds outlined.
                ctx.saveGState()
                let origin = CGPoint(x: CGFloat(column) * cell.width * scale, y: pixels.height - CGFloat(row + 1) * cell.height * scale)
                ctx.translateBy(x: origin.x, y: origin.y)
                ctx.scaleBy(x: scale, y: scale)
                ctx.translateBy(x: 12, y: cell.height - 8)
                ctx.scaleBy(x: 1, y: -1)
                appearance.performAsCurrentDrawingAppearance {
                    ctx.setStrokeColor(NSColor(Theme.debugOutline).withAlphaComponent(0.5).cgColor)
                }
                ctx.setLineWidth(0.5)
                ctx.stroke(CGRect(origin: .zero, size: view.bounds.size))
                ctx.clip(to: CGRect(origin: .zero, size: view.bounds.size))
                (layer.presentation() ?? layer).render(in: ctx)
                ctx.restoreGState()
                view.removeFromSuperview()
            }
        }
        return rep
    }
}
