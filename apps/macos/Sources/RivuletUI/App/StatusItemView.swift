import AppKit

/// Mission Control can still composite the last image of an occluded item.
/// Pause observations and traffic demand without replacing it with empty text.
struct MenuBarPicture: Equatable {
    let display: MenuBarDisplay
    let look: MenuBarLook
    let down: String
    let up: String
    var spoken: String { display.showsSpeed ? L("%@，下载 %@，上传 %@", look.spoken, down, up) : look.spoken }

    @MainActor static func read(_ store: KernelStore, display: MenuBarDisplay, visible: Bool, tick: Double? = nil) -> Self? {
        store.setDemand("menubar", visible && display.showsSpeed)
        guard visible else { return nil }
        let look = MenuBarImage.look(store)
        guard display.showsSpeed else { return Self(display: display, look: look, down: "", up: "") }
        let rate = store.current
        let lines = MenuBarSpeed.lines(down: tick ?? rate.down, up: tick.map { $0 / 7 } ?? rate.up)
        return Self(display: display, look: look, down: lines.down, up: lines.up)
    }
}

/// The status item's picture: the waves (with the state's marks) and the speed in two
/// lines, composed into one template image set as the button's image, as ClashX does. The
/// menu bar renders a template itself (its tint, vibrancy and highlight, in light and dark
/// and over any wallpaper). The earlier views drawing their own pixels never got that:
/// macOS composites status items itself (the item's window has no window-server number of
/// its own), and beside the system's items they looked jagged.
///
/// The image draws through a drawing handler, so it is rasterized at the screen's scale
/// when the menu bar draws it, and a new one is made only when what it shows changes. Every
/// state stays in the template: dimmed while the kernel is not connected, a small globe or
/// arrow in the global and direct modes, and a solid dot when something needs the user.
@MainActor
enum MenuBarImage {
    static func look(_ store: KernelStore) -> MenuBarLook {
        let state = RunState.of(store)
        return MenuBarLook.of(
            connected: state == .running, failed: { if case .failed = state { true } else { false } }(),
            mode: store.runtime?.mode, tailscale: store.tailscale.map(\.state))
    }

    static let font = NSFont.monospacedDigitSystemFont(ofSize: 9, weight: .regular)
    /// The waves' box, and the gap after it.
    static let iconSize = NSSize(width: 18, height: 18)
    static let gap: CGFloat = 3
    /// The picture's height, and from one line's baseline to the next.
    static let height: CGFloat = 22
    static let lineStep: CGFloat = 10
    /// Without the icon, the room the badge takes left of the column.
    static let badgeRoom: CGFloat = 6

    /// The column's width: the widest value ``MenuBarSpeed/widest`` can make.
    static let textWidth: CGFloat = ceil(
        MenuBarSpeed.widest.map { ($0 as NSString).size(withAttributes: [.font: font]).width }.max() ?? 48)

    /// The picture's width for `display`.
    static func width(_ display: MenuBarDisplay) -> CGFloat {
        switch display {
        case .icon: iconSize.width
        case .iconAndSpeed: iconSize.width + gap + textWidth
        case .speed: badgeRoom + textWidth
        }
    }

    static func image(display: MenuBarDisplay, look: MenuBarLook, down: String, up: String) -> NSImage {
        let size = NSSize(width: width(display), height: height)
        let image = NSImage(size: size, flipped: true) { _ in
            // A template: only the alpha counts, and the menu bar supplies the color.
            let ink = NSColor(Theme.templateInk).withAlphaComponent(look.connected ? 1 : 0.4)
            var x: CGFloat = 0
            if display.showsIcon {
                drawIcon(at: NSPoint(x: 0, y: ((height - iconSize.height) / 2).rounded()), look: look, ink: ink)
                x = iconSize.width + gap
            } else {
                if look.attention {
                    ink.setFill()
                    NSBezierPath(ovalIn: NSRect(x: 0, y: height / 2 - 2, width: 4, height: 4)).fill()
                }
                x = badgeRoom
            }
            if display.showsSpeed { drawSpeed(x: x, down: down, up: up, ink: ink) }
            return true
        }
        image.isTemplate = true
        return image
    }

    /// Upload on top, download below, right-aligned in the column and centred together on
    /// the picture's height.
    private static func drawSpeed(x: CGFloat, down: String, up: String, ink: NSColor) {
        let lineHeight = font.ascender - font.descender
        let first = ((height - lineStep - lineHeight) / 2 + font.ascender).rounded()
        for (i, text) in [up, down].enumerated() {
            let s = NSAttributedString(string: text, attributes: [.font: font, .foregroundColor: ink])
            let baseline = first + CGFloat(i) * lineStep
            // One line at a point, so it never wraps.
            s.draw(at: NSPoint(x: x + textWidth - ceil(s.size().width), y: baseline - font.ascender))
        }
    }

    /// The waves, a mark in the corner for the global and direct modes, and the badge.
    private static func drawIcon(at origin: NSPoint, look: MenuBarLook, ink: NSColor) {
        let k = iconSize.width / 18
        let mark = NSRect(x: origin.x + 9.5 * k, y: origin.y + 9.5 * k, width: 9 * k, height: 9 * k)
        let dot = NSRect(x: origin.x + 12 * k, y: origin.y, width: 6 * k, height: 6 * k)
        let symbol: String? =
            switch look.mark {
            case .global: "globe"
            case .direct: "arrow.right"
            case .none: nil
            }
        // Draw the app icon at a four-point pitch so the strokes align at both 1x and 2x.
        // End short of badges so the exposed tips stay round, even with both marks.
        let waves = NSBezierPath()
        for row in 0..<3 {
            let y = 5.2 + 4 * CGFloat(row)
            func p(_ x: CGFloat, _ offset: CGFloat) -> NSPoint {
                NSPoint(x: origin.x + x * k, y: origin.y + (y + offset) * k)
            }
            waves.move(to: p(2, 0))
            waves.curve(to: p(7.15, 0.77), controlPoint1: p(3.85, -1.22), controlPoint2: p(5.28, 0.77))
            if row == 2 && symbol != nil { continue }
            if row == 0 && look.attention {
                waves.curve(to: p(10.1, -0.28), controlPoint1: p(8.29, 0.77), controlPoint2: p(9.16, 0.23))
            } else {
                waves.curve(to: p(12.6, -1.1), controlPoint1: p(9.2, 0.77), controlPoint2: p(10.5, -1.1))
                if row == 1 && symbol != nil { continue }
                waves.curve(to: p(16, 0), controlPoint1: p(13.87, -1.1), controlPoint2: p(15, -0.52))
            }
        }
        waves.lineWidth = 1.5 * k
        waves.lineCapStyle = .round
        ink.setStroke()
        waves.stroke()
        if let symbol,
            let image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)?
                .withSymbolConfiguration(.init(pointSize: 7.5, weight: .bold))
        {
            let s = image.size
            image.draw(
                in: NSRect(x: mark.midX - s.width / 2, y: mark.midY - s.height / 2, width: s.width, height: s.height),
                from: .zero, operation: .sourceOver, fraction: ink.alphaComponent)
        }
        if look.attention {
            ink.setFill()
            NSBezierPath(ovalIn: dot).fill()
        }
    }
}

/// The status item's content and its right-click menu outside the menu bar, for the
/// screenshot tool.
@MainActor
public enum MenuBarPreview {
    /// The item as it shows `look` and the speed, sized as in the menu bar.
    /// The picture in the label color, as the menu bar tints a template, with the
    /// status item's padding around it.
    public static func item(
        display: MenuBarDisplay, look: MenuBarLook, down: String, up: String, height: CGFloat
    ) -> NSView {
        let image = MenuBarImage.image(display: display, look: look, down: down, up: up)
        let view = NSImageView(image: image)
        view.contentTintColor = .labelColor
        view.imageScaling = .scaleNone
        view.frame = NSRect(x: 0, y: 0, width: image.size.width + 2 * 4, height: height)
        return view
    }

    public static func menu(store: KernelStore, settings: AppSettings) -> NSMenu {
        StatusMenu.make(store: store, settings: settings, actions: .none)
    }
}
