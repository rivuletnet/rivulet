import AppKit
import SwiftUI

/// Just the corner of a desktop. The menu uses the status item's renderer; the
/// example below it lives entirely inside this view, never in Notification Center.
package struct SettingsPreview: View {
    let store: KernelStore
    let display: MenuBarDisplay
    let topic: NotificationTopic?
    let compact: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    package init(store: KernelStore, display: MenuBarDisplay, topic: NotificationTopic?, compact: Bool) {
        self.store = store
        self.display = display
        self.topic = topic
        self.compact = compact
    }

    package var body: some View {
        ZStack(alignment: .topTrailing) {
            WaveWallpaper()
            HStack(spacing: 12) {
                Image(systemName: "apple.logo").font(.system(size: 14, weight: .medium))
                Text("Rivulet").font(.system(size: 13, weight: .semibold))
                Spacer(minLength: 0)
                StatusPicture(store: store, display: display)
                Image(systemName: "switch.2").font(.system(size: 13, weight: .medium))
                TimelineView(.everyMinute) { time in
                    Text(time.date, format: .dateTime.hour(.twoDigits(amPM: .omitted)).minute(.twoDigits))
                        .font(.system(size: 12.5).monospacedDigit())
                }
            }
            .frame(height: 30).padding(.horizontal, 14)
            .foregroundStyle(Theme.t1)
            .background(.ultraThinMaterial)
            .accessibilityHidden(true)
            if let topic {
                HStack(spacing: 10) {
                    RivuletAppIcon(size: 34)
                    VStack(alignment: .leading, spacing: 3) {
                        HStack {
                            Text(topic.title).font(.system(size: 12.5, weight: .semibold))
                            Spacer(minLength: 2)
                            Text(L("示例")).font(.system(size: 11)).foregroundStyle(.secondary)
                        }
                        Text(topic.example).font(.system(size: 12)).lineLimit(2)
                    }
                }
                .padding(.horizontal, 12).frame(maxWidth: 280, minHeight: 62)
                .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 15, style: .continuous))
                .shadow(color: Theme.shadow.opacity(0.1), radius: 8, y: 3)
                .padding(.horizontal, 12).padding(.top, compact ? 38 : 41)
                .transition(reduceMotion ? .identity : .opacity.combined(with: .offset(y: -6)))
                .allowsHitTesting(false)
            }
        }
        .animation(reduceMotion ? nil : .smooth(duration: 0.18), value: topic)
        .frame(height: compact ? 108 : 116).clipped()
    }

    /// Scope rate observations to the template alone. An icon-only preference
    /// neither reads traffic samples nor requests any additional subscription.
    private struct StatusPicture: View {
        let store: KernelStore
        let display: MenuBarDisplay

        var body: some View {
            let lines = display.showsSpeed ? MenuBarSpeed.lines(down: store.current.down, up: store.current.up) : (down: "", up: "")
            let image = MenuBarImage.image(display: display, look: MenuBarImage.look(store), down: lines.down, up: lines.up)
            Image(nsImage: image).renderingMode(.template).fixedSize()
        }
    }
}

/// The ridges share the rhythm of the menu bar mark. Static geometry leaves
/// window materials and the system's contrast settings in charge of the controls.
private struct WaveWallpaper: View {
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        Canvas { context, size in
            let w = size.width, h = size.height
            let light = scheme == .light
            func at(_ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: w * x, y: h * y) }
            let sky = Gradient(colors: [Theme.wallpaperStart, Theme.wallpaperEnd])
            context.fill(Path(CGRect(origin: .zero, size: size)),
                         with: .linearGradient(sky, startPoint: at(0.05, 0.1), endPoint: at(0.74, 0.84)))
            func ridge(_ start: CGFloat, _ middle: CGPoint, _ end: CGFloat,
                       _ a: CGPoint, _ b: CGPoint, _ c: CGPoint, _ d: CGPoint, _ colors: [Color]) {
                var path = Path()
                path.move(to: at(0, start))
                path.addCurve(to: middle, control1: a, control2: b)
                path.addCurve(to: at(1, end), control1: c, control2: d)
                path.addLine(to: at(1, 1))
                path.addLine(to: at(0, 1))
                path.closeSubpath()
                context.fill(path, with: .linearGradient(Gradient(colors: colors),
                                                         startPoint: at(0, start - 0.13), endPoint: at(0.86, 1.18)))
            }
            ridge(0.53, at(0.5, 0.6), 0.45, at(0.18, 0.26), at(0.27, 0.8), at(0.73, 0.4), at(0.82, 0.31),
                  [Theme.legNode.opacity(0.36), Theme.legSite.opacity(0.25), Theme.wallpaperStart])
            ridge(0.67, at(0.59, 0.68), 0.55, at(0.22, 0.34), at(0.36, 0.89), at(0.8, 0.48), at(0.88, 0.44),
                  [Theme.down.opacity(0.54), Theme.wallpaperStart.opacity(0.75), Theme.legNode.opacity(0.58)])
            ridge(0.79, at(0.55, 0.85), 0.6, at(0.18, 0.54), at(0.28, 0.74), at(0.76, 0.94), at(0.89, 0.57),
                  [Theme.legNode.opacity(light ? 0.97 : 0.52), Theme.down.opacity(0.76), Theme.legNode.opacity(0.86)])
            ridge(1.02, at(0.48, 0.81), 0.87, at(0.22, 1.11), at(0.32, 0.88), at(0.77, 0.71), at(0.86, 1.12),
                  [Theme.accentText.opacity(0.87), Theme.legNode.opacity(0.9), Theme.wallpaperStart.opacity(0.5)])
        }
        .accessibilityHidden(true)
    }
}

struct RivuletAppIcon: View {
    let size: CGFloat

    var body: some View {
        if Bundle.main.bundleURL.pathExtension == "app", let icon = NSApp.applicationIconImage {
            Image(nsImage: icon).resizable().frame(width: size, height: size).accessibilityHidden(true)
        } else {
            let image = MenuBarImage.image(display: .icon, look: .init(connected: true, attention: false, mark: .none),
                                           down: "", up: "")
            Image(nsImage: image).resizable().renderingMode(.template).scaledToFit().padding(size * 0.16)
                .foregroundStyle(Theme.templateInk)
                .frame(width: size, height: size).background(Theme.iconPlate, in: RoundedRectangle(cornerRadius: size * 0.23))
                .accessibilityHidden(true)
        }
    }
}

extension NotificationTopic {
    var example: String {
        switch self {
        case .nodes: L("自动选择组没有可用节点")
        case .network: L("当前 Wi-Fi 需要登录")
        case .capture: L("系统代理已被其他应用修改")
        case .subscriptions: L("订阅将在 3 天后到期")
        case .ruleSets: L("规则集更新失败，正在使用缓存")
        case .tailscale: L("此设备需要重新登录 Tailscale")
        case .tellsWhy: L("连接变慢，耗时主要在建立连接")
        case .devices: L("书房的电脑正在查看这台设备")
        case .taildrop: L("iPhone 发来了一张照片")
        case .disconnect: L("无法连接本机的 Rivulet 内核")
        case .update: UpdateLook.new("0.7.0")
        }
    }
}
