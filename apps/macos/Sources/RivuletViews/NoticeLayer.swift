import RivuletControl
import RivuletKit
import SwiftUI

/// Over every page: a notice that arrives while the app is in use floats at the top, then
/// shrinks into the toolbar's ``NoticePill``. From there they spread as a list, each with
/// what it is and what can be done about it. While the app is not in use, the system's
/// notifications tell instead (``WindowModel/showsNotices``).
package struct NoticeLayer: View {
    private enum Spread { case none, docked, out }
    private enum Spot { case above, floating, docked }

    let model: WindowModel
    @State private var arrivals = NoticeArrivals()
    @State private var spread = Spread.none
    /// Those on their way in, which the list has not taken over.
    @State private var spots: [String: Spot] = [:]
    @State private var heights: [String: CGFloat] = [:]
    /// The pill in this layer's coordinates, read as something moves to or from it.
    @State private var dock: CGRect?
    /// The title bar of a page without a pill, read while they are spread.
    @State private var bar: NoticeBar?
    /// The last hour, where there is no pill to open it from.
    @State private var hourOpen = false
    /// Where the list ends on the page, as far as that is in sight.
    @State private var foot: CGFloat = 0
    /// Some of a long list went up, which ends at the title bar.
    @State private var scrolled = false
    @State private var landing: Task<Void, Never>?
    @State private var turn: Task<Void, Never>?
    /// A pointer or finger on a floating notice keeps it.
    @State private var held = false
    @State private var pull: CGFloat = 0
    @State private var probe = NoticeProbe()
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.colorScheme) private var scheme
    @Environment(\.openURL) private var openURL
    #if os(macOS)
    @Environment(\.controlActiveState) private var active
    #endif

    private static let height: CGFloat = HomeMetrics.compact ? 56 : 46
    private static let gap: CGFloat = 8
    private static let peek: CGFloat = 7
    private static let widest: CGFloat = HomeMetrics.compact ? 440 : 380
    private static let stay: Duration = .seconds(3.2)

    package init(model: WindowModel) { self.model = model }

    package var body: some View {
        let items = DeviceActivity(store: model.store, report: model.liveActivity).notices
        let shown = spread == .none ? items.filter { spots[$0.id] != nil } : items
        GeometryReader { page in
            let column = min(page.size.width - 28, Self.widest)
            let left = min(max(14, (dock?.midX ?? page.size.width / 2) - column / 2), max(14, page.size.width - 14 - column))
            // Where they float, and where the list begins: below the title bar.
            let float = max(8, (dock?.maxY ?? -.infinity) + 10)
            let top = spread == .out && dock == nil ? max(float, bar?.below ?? 0) : float
            ZStack(alignment: .topLeading) {
                if spread == .out {
                    backdrop(from: max(0, top - 10))
                    #if os(iOS)
                    pad(from: page.safeAreaInsets.top + top)
                    #endif
                }
                if !shown.isEmpty || spread != .none {
                    cards(shown, column: column, left: left, top: top, room: page.size.height - top)
                }
                if spread == .out, dock == nil, let bar { cross(bar.end) }
            }
            .frame(width: page.size.width, height: page.size.height, alignment: .topLeading)
        }
        .background { NoticeProbeView(probe: probe) }
        .onChange(of: items.map { "\($0.id) \($0.since ?? 0)" }, initial: true) { _, _ in arrive(items) }
        .onChange(of: model.noticesOpen, initial: true) { _, open in open ? unfold() : fold() }
        #if os(macOS)
        // What waited for the window, once it is settled in front.
        .task(id: active) {
            guard active == .key, (try? await Task.sleep(for: .milliseconds(500))) != nil else { return }
            arrive(DeviceActivity(store: model.store, report: model.liveActivity).notices)
        }
        #endif
        .onAppear { model.noticesOnScreen = true }
        .onDisappear {
            model.noticesOnScreen = false
            model.noticesOpen = false
            model.noticesInFlight = []
        }
        .sensoryFeedback(.impact(weight: .light), trigger: model.noticesOpen)
        .sheet(isPresented: $hourOpen) { DeviceActivityPanel(model: model) }
        #if os(iOS)
        // The title bar stays in use: it may lead to a page with another one.
        .task(id: spread) {
            while spread == .out, (try? await Task.sleep(for: .milliseconds(250))) != nil { look() }
        }
        #endif
    }

    // MARK: Drawing

    /// From nothing at the title bar, without a line where it begins or ends.
    private static let dusk = stride(from: 0.0, through: 1, by: 0.125).map { x in
        Gradient.Stop(color: Theme.shadow.opacity(x * x * (3 - 2 * x)), location: x)
    }

    /// The page stays readable under the notices.
    private func backdrop(from top: CGFloat) -> some View {
        VStack(spacing: 0) {
            Color.clear.frame(height: top).allowsHitTesting(false)
            Button { model.noticesOpen = false } label: {
                VStack(spacing: 0) {
                    LinearGradient(stops: Self.dusk, startPoint: .top, endPoint: .bottom).frame(height: 72)
                    Theme.shadow
                }
                .opacity(scheme == .dark ? 0.42 : 0.2)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain).keyboardShortcut(.cancelAction).accessibilityLabel(L("收起提醒"))
        }
        .ignoresSafeArea(edges: [.bottom, .horizontal])
        .transition(.opacity)
    }

    /// The page's own ground behind the list: nothing is read between the notices.
    private func pad(from top: CGFloat) -> some View {
        WorkspaceBackground(style: dock == nil ? .directory : .overview)
            .mask(alignment: .top) {
                VStack(spacing: 0) {
                    Color.clear.frame(height: max(0, top - 8))
                    LinearGradient(stops: Self.dusk, startPoint: .top, endPoint: .bottom).frame(height: 8)
                    Theme.shadow.frame(height: max(0, foot))
                    LinearGradient(stops: Self.dusk, startPoint: .bottom, endPoint: .top).frame(height: 120)
                }
            }
            .ignoresSafeArea()
            .transition(.opacity)
    }

    /// Where a page has no pill to become one, beside the buttons of its own.
    private func cross(_ end: CGPoint) -> some View {
        Button { model.noticesOpen = false } label: { NoticeCross().imageScale(.large).frame(width: 32, height: 32).contentShape(Capsule()) }
            .buttonStyle(.plain).accessibilityLabel(L("收起提醒"))
            .offset(x: end.x - 32, y: end.y - 16)
            .transition(.scale(scale: 0.5).combined(with: .opacity))
    }

    private func height(_ id: String) -> CGFloat { max(heights[id] ?? 0, Self.height) }

    private func cards(_ items: [DeviceActivity.Item], column: CGFloat, left: CGFloat, top: CGFloat, room: CGFloat) -> some View {
        var tops: [String: CGFloat] = [:]
        var end: CGFloat = 0
        for item in items {
            tops[item.id] = end
            end += height(item.id) + Self.gap
        }
        let floating = items.filter { spots[$0.id] != nil }
        let front = floating.first.map { height($0.id) } ?? Self.height
        let total = spread == .none ? front : end + 48
        return ScrollView {
            ZStack(alignment: .topLeading) {
                ForEach(Array(items.enumerated()), id: \.element.id) { i, item in
                    let spot = spread == .out ? nil : spots[item.id] ?? .docked
                    let docked = spot == .docked
                    let depth = CGFloat(spot == nil ? 0 : min(floating.firstIndex { $0.id == item.id } ?? 0, 3))
                    let place = place(spot, top: tops[item.id] ?? 0, height: spot == nil ? height(item.id) : front, column: column, left: left, floatTop: top)
                    NoticeCard(
                        item: item, store: model.store, column: column, size: place.size, docked: docked, covered: depth > 0 && !docked,
                        tap: { tap(item, floating: spread == .none ? floating.count : 0) }, act: act
                    ) { value in
                        if heights[item.id] == nil { heights[item.id] = value } else { withAnimation(motion) { heights[item.id] = value } }
                    }
                    .animation(docked ? .easeIn(duration: 0.16).delay(reduceMotion ? 0 : 0.2) : .easeOut(duration: 0.12)) { card in
                        card.opacity(spot == .above || docked || depth > 2 ? 0 : 1)
                    }
                    .scaleEffect(docked ? 1 : 1 - 0.055 * depth, anchor: .bottom)
                    .offset(x: place.minX, y: place.minY + (docked ? 0 : Self.peek * depth) + (spot == .floating ? min(pull, 0) : 0))
                    .animation(spread == .out && !reduceMotion ? motion.delay(Double(min(i, 8)) * 0.028) : shrink, value: spread)
                    .zIndex(Double(-i))
                    .onHover { inside in if spot == .floating { held = inside } }
                    .simultaneousGesture(push(active: spot == .floating), including: spot == .floating ? .all : .subviews)
                    .transition(.scale(scale: 0.92).combined(with: .opacity))
                }
                if spread != .none { hour.offset(y: end).opacity(spread == .out ? 1 : 0) }
            }
            .frame(width: column, height: total, alignment: .topLeading)
            .padding(.bottom, spread == .out ? 12 : 0)
        }
        .scrollIndicators(.hidden).scrollClipDisabled().scrollBounceBehavior(.basedOnSize).scrollDisabled(spread != .out)
        // Below the page's end it makes no difference.
        .onScrollGeometryChange(for: CGFloat.self) { min($0.contentSize.height - $0.contentOffset.y, room + 200) } action: { _, value in
            if spread == .out { foot = value } else { withAnimation(motion) { foot = value } }
        }
        .onScrollGeometryChange(for: Bool.self) { $0.contentOffset.y > 0.5 } action: { scrolled = $1 }
        .frame(width: column, height: spread == .out ? min(room, total + 12) : front)
        .mask {
            VStack(spacing: 0) {
                if spread == .out && scrolled { LinearGradient(stops: Self.dusk, startPoint: .top, endPoint: .bottom).frame(height: 8) }
                Theme.shadow
            }
            .padding(.top, spread == .out && scrolled ? -8 : -400).padding(.horizontal, -60).padding(.bottom, -400)
        }
        .allowsHitTesting(spread == .out || spots.values.contains(.floating))
        .offset(x: left, y: top)
    }

    private func place(_ spot: Spot?, top: CGFloat, height: CGFloat, column: CGFloat, left: CGFloat, floatTop: CGFloat) -> CGRect {
        switch spot {
        case nil: CGRect(x: 0, y: top, width: column, height: height)
        case .floating: CGRect(x: 0, y: 0, width: column, height: height)
        case .above: CGRect(x: 0, y: -(floatTop + height + 40), width: column, height: height)
        case .docked:
            // Without a pill on the page it leaves by the top.
            if let dock, !reduceMotion { dock.offsetBy(dx: -left, dy: -floatTop) }
            else { CGRect(x: 0, y: reduceMotion ? 0 : -(floatTop + height + 40), width: column, height: height) }
        }
    }

    /// The last hour, at the end of what holds now.
    private var hour: some View {
        Button {
            model.noticesOpen = false
            if bar == nil || dock != nil { model.activityOpen = true } else { hourOpen = true }
        } label: {
            HStack(spacing: 12) {
                Image(systemName: "clock.arrow.circlepath").font(.overview(14, .body)).foregroundStyle(Theme.t3).frame(width: 24)
                Text(L("近 1 小时")).font(.overview(13, .subheadline, weight: .medium)).foregroundStyle(Theme.t1)
                Spacer(minLength: 0)
                Image(systemName: "chevron.right").font(.system(size: 11, weight: .semibold)).foregroundStyle(Theme.t3)
            }
            .padding(.leading, 15).padding(.trailing, 18).frame(minHeight: 44).contentShape(Capsule())
        }
        .buttonStyle(NoticePress())
        .workspaceGlass(Capsule())
    }

    // MARK: Moving

    private var motion: Animation { reduceMotion ? .easeOut(duration: 0.18) : .spring(duration: 0.46, bounce: 0.22) }
    private var shrink: Animation { reduceMotion ? .easeOut(duration: 0.18) : .spring(duration: 0.42, bounce: 0.1) }

    private func arrive(_ items: [DeviceActivity.Item]) {
        let ids = Set(items.map(\.id))
        for id in spots.keys where !ids.contains(id) { spots[id] = nil }
        model.noticesInFlight.formIntersection(ids)
        if items.isEmpty { model.noticesOpen = false }
        let fresh = arrivals.take(items, now: UInt64(Date().timeIntervalSince1970 * 1000), showing: model.showsNotices)
        if items.contains(where: { $0.waits && fresh.contains($0.id) }) { model.store.toldUpdate() }
        guard !fresh.isEmpty, spread == .none else { return }
        dock = probe.pill(in: model)
        // One floating already only stays longer.
        for id in fresh where spots[id] != .floating { spots[id] = .above }
        model.noticesInFlight.formUnion(fresh)
        landing?.cancel()
        landing = Task {
            try? await Task.sleep(for: .milliseconds(30))
            withAnimation(motion) { for id in spots.keys { spots[id] = .floating } }
            do { try await Task.sleep(for: Self.stay) } catch { return }
            while held || pull != 0 { do { try await Task.sleep(for: .milliseconds(300)) } catch { return } }
            await land()
        }
    }

    /// The floating ones shrink into the pill, which counts them as they reach it.
    private func land() async {
        dock = probe.pill(in: model)
        withAnimation(shrink) {
            pull = 0
            for id in spots.keys { spots[id] = .docked }
        }
        do { try await Task.sleep(for: .milliseconds(260)) } catch { return }
        withAnimation(motion) { model.noticesInFlight = [] }
        do { try await Task.sleep(for: .milliseconds(300)) } catch { return }
        spots = [:]
        held = false
    }

    /// Where the pill or the title bar is now.
    private func look() {
        let pill = probe.pill(in: model), title = pill == nil ? probe.bar() : nil
        guard pill != dock || title != bar else { return }
        withAnimation(motion) { (dock, bar) = (pill, title) }
    }

    private func unfold() {
        landing?.cancel()
        turn?.cancel()
        dock = probe.pill(in: model)
        bar = probe.bar()
        spread = .docked
        turn = Task {
            try? await Task.sleep(for: .milliseconds(20))
            // The bar may be drawn after this layer.
            for _ in 0..<20 where dock == nil && !Task.isCancelled {
                dock = probe.pill(in: model)
                if dock == nil { try? await Task.sleep(for: .milliseconds(20)) }
            }
            guard !Task.isCancelled else { return }
            withAnimation(motion) {
                spread = .out
                spots = [:]
                pull = 0
                model.noticesInFlight = []
            }
        }
    }

    private func fold() {
        guard spread != .none else { return }
        turn?.cancel()
        // The page may have changed to one without a pill: they still go where it was.
        dock = probe.pill(in: model) ?? dock
        withAnimation(shrink) { spread = .docked }
        turn = Task {
            do { try await Task.sleep(for: .milliseconds(520)) } catch { return }
            spread = .none
        }
    }

    /// A push up puts a floating notice away early.
    private func push(active: Bool) -> some Gesture {
        DragGesture(minimumDistance: 8)
            .onChanged { if active { pull = $0.translation.height } }
            .onEnded { drag in
                guard active else { return }
                if drag.translation.height < -18 {
                    landing?.cancel()
                    landing = Task { await land() }
                } else {
                    withAnimation(motion) { pull = 0 }
                }
            }
    }

    private func tap(_ item: DeviceActivity.Item, floating: Int) {
        if floating > 1 || floating == 1 && item.target == nil { model.noticesOpen = true }
        else if let target = item.target { leave { model.openNotice(target) } }
    }

    private func act(_ action: Attention.Action) { leave { model.perform(action) } }

    private func leave(_ go: () -> URL?) {
        model.noticesOpen = false
        if !spots.isEmpty {
            landing?.cancel()
            landing = Task { await land() }
        }
        if let url = go() { openURL(url) }
    }
}

/// What it is, in two lines, and the kernel's buttons beside it. Its page tells the rest.
private struct NoticeCard: View {
    let item: DeviceActivity.Item
    let store: KernelStore
    let column: CGFloat
    let size: CGSize
    /// Drawn into the pill: only the symbol is left.
    let docked: Bool
    /// Behind another one: only its colour shows.
    let covered: Bool
    let tap: () -> Void
    let act: (Attention.Action) -> Void
    let measured: (CGFloat) -> Void
    @Environment(\.colorScheme) private var scheme
    @Environment(\.colorSchemeContrast) private var contrast
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: min(size.height / 2, 28), style: .circular)
        let below = item.attention.actions.count > 1 || typeSize.isAccessibilitySize
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 0) {
                Button(action: tap) { words }.buttonStyle(NoticePress(gives: item.target != nil))
                    .accessibilityHint(item.target == nil ? "" : L("查看详情"))
                if !below { buttons.padding(.trailing, 10) }
            }
            if below, !item.attention.actions.isEmpty { buttons.padding(.leading, 51).padding(.bottom, 11) }
        }
        .frame(width: column)
        .fixedSize(horizontal: false, vertical: true)
        .onGeometryChange(for: CGFloat.self) { ceil($0.size.height) } action: { measured($0) }
        .opacity(covered ? 0 : 1)
        .frame(width: size.width, height: size.height, alignment: .leading)
        .clipShape(shape)
        .background { surface(shape) }
        .disabled(covered || docked)
        .accessibilityHidden(covered || docked)
    }

    private func surface(_ shape: RoundedRectangle) -> some View {
        let dark = scheme == .dark
        let tint = covered ? (dark ? 0.3 : 0.34) : (dark ? 0.17 : 0.13)
        return shape.fill(Theme.homeCard)
            .overlay { shape.fill(item.tone.fill.opacity(tint)) }
            .overlay { shape.strokeBorder(item.tone.fill.opacity(contrast == .increased ? 0.9 : dark ? 0.34 : 0.42), lineWidth: 1) }
            .shadow(color: Theme.shadow.opacity(dark ? 0.34 : 0.11), radius: 8, y: 3)
    }

    private var words: some View {
        HStack(spacing: 12) {
            NoticeSymbol(mark: item.mark).font(.overview(16, .title3, weight: .medium)).dynamicTypeSize(...DynamicTypeSize.xxLarge).frame(width: 24)
                .scaleEffect(docked ? 0.8 : 1).accessibilityHidden(true)
            VStack(alignment: .leading, spacing: HomeMetrics.compact ? 2 : 1) {
                Text(item.attention.text).font(.overview(13.5, .subheadline, weight: .semibold)).foregroundStyle(Theme.t1)
                if let detail = item.attention.detail, !detail.isEmpty {
                    Text(detail).font(.overview(12, .footnote)).monospacedDigit().foregroundStyle(Theme.t2)
                        .contentTransition(.numericText()).animation(.default, value: detail)
                }
            }
            .lineLimit(2).multilineTextAlignment(.leading)
            .frame(maxWidth: .infinity, alignment: .leading)
            .animation(.easeOut(duration: 0.12)) { $0.opacity(docked ? 0 : 1) }
        }
        .padding(.leading, docked ? 4 : 15).padding(.trailing, 10).padding(.vertical, 7)
        .frame(minHeight: HomeMetrics.compact ? 56 : 46)
        .contentShape(Rectangle())
    }

    private var buttons: some View {
        HStack(spacing: 8) {
            ForEach(item.attention.actions, id: \.self) { action in
                Button(action.title) { act(action) }.buttonStyle(NoticeAction()).disabled(unavailable(action))
            }
        }
        .fixedSize()
        .animation(.easeOut(duration: 0.12)) { $0.opacity(docked ? 0 : 1) }
    }

    private func unavailable(_ action: Attention.Action) -> Bool {
        switch action {
        case .restoreCapture: store.captureLook == nil || store.captureBusy || store.deviceBusy
        case .updateManaged: store.managed == nil || store.managedBusy
        case .undoAgent(let id): !store.status.isOpen || store.undoing == id
        default: !store.status.isOpen
        }
    }
}

/// White on the notice's colour: a tinted one turns muddy over yellow.
private struct NoticeAction: ButtonStyle {
    @Environment(\.colorScheme) private var scheme
    @Environment(\.isEnabled) private var enabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.overview(12, .footnote, weight: .semibold)).foregroundStyle(Theme.t1)
            .padding(.horizontal, HomeMetrics.compact ? 14 : 11).frame(minHeight: HomeMetrics.compact ? 34 : 26)
            .background {
                Capsule().fill(Theme.onAccent.opacity(scheme == .dark ? 0.15 : 1))
                    .shadow(color: Theme.shadow.opacity(scheme == .dark ? 0 : 0.13), radius: 1.5, y: 0.5)
            }
            .contentShape(Capsule())
            .opacity(!enabled ? 0.45 : configuration.isPressed ? 0.6 : 1)
            .animation(.easeOut(duration: 0.12), value: configuration.isPressed)
    }
}

private struct NoticePress: ButtonStyle {
    /// Whether a press leads anywhere.
    var gives = true

    func makeBody(configuration: Configuration) -> some View {
        configuration.label.opacity(configuration.isPressed && gives ? 0.6 : 1)
            .animation(.easeOut(duration: 0.12), value: configuration.isPressed)
    }
}

private struct NoticeMark: Hashable {
    let tone: NoticeTone
    let object: AppObject?
}

extension DeviceActivity.Item {
    fileprivate var mark: NoticeMark { NoticeMark(tone: tone, object: object) }
}

/// One symbol for each kind of notice, told apart by shape as well as colour.
private struct NoticeSymbol: View {
    let mark: NoticeMark

    var body: some View {
        GlyphView(mark.object?.glyph ?? mark.tone.glyph).foregroundStyle(mark.tone.color)
    }
}

extension NoticeTone {
    fileprivate var glyph: Glyph {
        switch self {
        case .problem: "exclamationmark.triangle.fill"
        case .action: "exclamationmark.circle.fill"
        case .watch: "hourglass.tophalf.filled"
        case .done: "pencil.circle.fill"
        }
    }

    fileprivate var color: Color {
        switch self {
        case .problem: Theme.reject
        case .action: Theme.accent
        case .watch: Theme.temporary
        case .done: Theme.t2
        }
    }

    fileprivate var fill: Color { self == .watch ? Theme.watchFill : color }
}

// MARK: - The toolbar's

/// The toolbar's clock, which opens the last hour. While something holds, a small capsule
/// takes its place: a symbol for each kind there is, the most urgent first and giving it its
/// colour, and how many there are.
package struct NoticePill: View {
    @Bindable var model: WindowModel
    @State private var bump = false
    @Environment(\.colorScheme) private var scheme
    @Environment(\.dynamicTypeSize) private var typeSize

    package init(model: WindowModel) { self.model = model }

    package var body: some View {
        let items = DeviceActivity(store: model.store, report: model.liveActivity).notices.filter { !model.noticesInFlight.contains($0.id) }
        let marks = items.map(\.mark).reduce(into: [NoticeMark]()) { if !$0.contains($1) { $0.append($1) } }
        Button {
            if model.noticesOpen { model.noticesOpen = false }
            else if items.isEmpty && model.noticesInFlight.isEmpty { model.activityOpen = true }
            else { model.noticesOpen = true }
        } label: {
            ZStack {
                if model.noticesOpen {
                    NoticeCross()
                        .transition(.scale(scale: 0.5).combined(with: .opacity))
                } else if items.isEmpty {
                    Image(systemName: "clock.arrow.circlepath").font(HomeMetrics.compact ? .body : .system(size: 15))
                        .transition(.scale(scale: 0.5).combined(with: .opacity))
                } else {
                    HStack(spacing: 3) {
                        // Large type leaves the bar room for one.
                        ForEach(typeSize > .xLarge ? Array(marks.prefix(1)) : marks, id: \.self) {
                            NoticeSymbol(mark: $0).font(.system(size: HomeMetrics.compact ? 13.5 : 12, weight: .medium))
                                .transition(.scale.combined(with: .opacity))
                        }
                        Text(String(items.count)).font(.system(size: HomeMetrics.compact ? 13.5 : 12, weight: .semibold)).monospacedDigit()
                            .foregroundStyle(Theme.t1).contentTransition(.numericText(value: Double(items.count))).padding(.leading, 1)
                    }
                    .fixedSize()
                    .padding(.horizontal, HomeMetrics.compact ? 10 : 8)
                    .frame(height: HomeMetrics.compact ? 32 : 26)
                    .background {
                        let fill = (items.first?.tone ?? .watch).fill
                        Capsule().fill(Theme.homeCard)
                            .overlay { Capsule().fill(fill.opacity(scheme == .dark ? 0.2 : 0.15)) }
                            .overlay { Capsule().strokeBorder(fill.opacity(scheme == .dark ? 0.38 : 0.46), lineWidth: 1) }
                    }
                    .scaleEffect(bump ? 1.14 : 1)
                    .transition(.scale(scale: 0.5).combined(with: .opacity))
                }
            }
            .frame(minWidth: HomeMetrics.compact ? 32 : 26, minHeight: HomeMetrics.compact ? 32 : 26)
            .contentShape(Capsule())
            .background { NoticePillProbe(model: model) }
        }
        .buttonStyle(.plain)
        .animation(.spring(duration: 0.36, bounce: 0.3), value: items.map(\.id))
        .animation(.spring(duration: 0.3, bounce: 0.2), value: model.noticesOpen)
        .onChange(of: items.count) { before, count in
            guard count > before else { return }
            withAnimation(.spring(duration: 0.16)) { bump = true } completion: {
                withAnimation(.spring(duration: 0.4, bounce: 0.5)) { bump = false }
            }
        }
        .keyboardShortcut("j", modifiers: .command)
        .accessibilityLabel(model.noticesOpen ? L("收起提醒") : items.isEmpty ? L("设备活动") : L("%@ 条提醒", items.count))
        .help(items.isEmpty ? L("设备活动") : items.map(\.attention.text).joined(separator: "\n"))
        .popover(isPresented: $model.activityOpen, arrowEdge: .bottom) { DeviceActivityPanel(model: model) }
    }
}

private struct NoticeCross: View {
    var body: some View { Image(systemName: "xmark").font(.system(size: 13, weight: .semibold)).foregroundStyle(.secondary) }
}

// MARK: - Where the pill is

/// A page's title bar, in the layer's coordinates.
private struct NoticeBar: Equatable {
    /// Where the list begins, as far below the title as under a pill.
    var below: CGFloat
    /// The end of what fits beside the page's own buttons, in the middle of their height.
    var end: CGPoint
}

#if os(macOS)
private typealias ProbeView = NSView
#else
private typealias ProbeView = UIView
#endif

/// The toolbar draws in a hierarchy of its own, so the pill is found by its view, in the
/// window's coordinates.
@MainActor
private final class NoticeProbe {
    weak var view: ProbeView?

    func pill(in model: WindowModel) -> CGRect? {
        guard let view, let pill = model.noticePill as? ProbeView, let window = view.window, pill.window === window,
            pill.bounds.width > 0
        else { return nil }
        #if os(macOS)
        let a = pill.convert(pill.bounds, to: nil), b = view.convert(view.bounds, to: nil)
        return CGRect(x: a.minX - b.minX, y: b.maxY - a.maxY, width: a.width, height: a.height)
        #else
        let a = pill.convert(pill.bounds, to: nil), b = view.convert(view.bounds, to: nil)
        return a.offsetBy(dx: -b.minX, dy: -b.minY)
        #endif
    }

    func bar() -> NoticeBar? {
        #if os(macOS)
        // Every page has the pill.
        return nil
        #else
        guard let view, let bar = view.window?.rootViewController?.view.flatMap(Self.bar) else { return nil }
        let frame = bar.convert(bar.bounds, to: view)
        let own = (bar.topItem?.trailingItemGroups ?? []).flatMap(\.barButtonItems).map { $0.frame(in: view) ?? .zero }
        let start = own.filter { $0.width > 0 }.map(\.minX).min()
        // The system's search button does not say where it is.
        let silent = CGFloat(own.count { $0.width == 0 }) * 56
        return NoticeBar(below: frame.maxY - 6, end: CGPoint(x: (start.map { $0 - 10 } ?? frame.maxX - 26) - silent, y: frame.minY + 22))
        #endif
    }

    #if os(iOS)
    private static func bar(in view: UIView) -> UINavigationBar? {
        if view.isHidden || view.alpha == 0 { return nil }
        if let bar = view as? UINavigationBar { return bar.bounds.height > 0 ? bar : nil }
        return view.subviews.lazy.compactMap(bar).first
    }
    #endif
}

#if os(macOS)
/// Only measured: a click goes to what lies under it.
private final class ProbeSurface: NSView {
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
}

private struct NoticeProbeView: NSViewRepresentable {
    let probe: NoticeProbe
    func makeNSView(context: Context) -> NSView { ProbeSurface() }
    func updateNSView(_ view: NSView, context: Context) { probe.view = view }
}

private struct NoticePillProbe: NSViewRepresentable {
    let model: WindowModel
    func makeNSView(context: Context) -> NSView { ProbeSurface() }
    func updateNSView(_ view: NSView, context: Context) { model.noticePill = view }
}
#else
private struct NoticeProbeView: UIViewRepresentable {
    let probe: NoticeProbe
    func makeUIView(context: Context) -> UIView { Self.blank() }
    func updateUIView(_ view: UIView, context: Context) { probe.view = view }

    static func blank() -> UIView {
        let view = UIView()
        view.isUserInteractionEnabled = false
        return view
    }
}

private struct NoticePillProbe: UIViewRepresentable {
    let model: WindowModel
    func makeUIView(context: Context) -> UIView { NoticeProbeView.blank() }
    func updateUIView(_ view: UIView, context: Context) { model.noticePill = view }
}
#endif
