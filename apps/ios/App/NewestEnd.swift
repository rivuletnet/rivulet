import SwiftUI

extension ScrollGeometry {
    /// The container is already the space between the bars. Only the offset includes the top inset.
    var verticalTravel: CGFloat { max(0, contentSize.height - containerSize.height) }
    var distanceFromTop: CGFloat { min(verticalTravel, max(0, contentOffset.y + contentInsets.top)) }
}

/// A list whose newest row is at one of its ends: whether it is to stay at that end as rows
/// come, or at the row being read. The page moves it only while it `follows` and nothing moves
/// it by itself (`moving`); neither the rows that come nor a changed size count as scrolling away.
private struct NewestEnd: ViewModifier {
    let edge: VerticalEdge
    @Binding var follows: Bool
    @Binding var moving: Bool
    @State private var travel = Travel()

    /// How far the list went from its end. It changes with every frame and no view shows it.
    private final class Travel {
        var away: CGFloat = 0
        /// In one of the phases of scrolling. A tap on the clock, which leads to the top, has none.
        var runs = false
    }

    private struct Place: Equatable {
        let y, height, page: CGFloat
        /// How much is past the end, however large the bars are.
        let left: CGFloat
        let near: CGFloat

        init(_ area: ScrollGeometry, _ edge: VerticalEdge) {
            (y, height, page) = (area.contentOffset.y, area.contentSize.height, area.containerSize.height)
            // Even a list just longer than its page can be read at the bottom without
            // being taken back to the top after the system's bounce.
            if edge == .top {
                left = area.distanceFromTop
                near = min(24, max(1, area.verticalTravel / 2))
            } else {
                left = height + area.contentInsets.bottom - area.visibleRect.maxY
                near = 24
            }
        }
    }

    func body(content: Content) -> some View {
        content
            .onScrollPhaseChange { old, phase, context in
                // What the page itself moves runs on while rows come.
                let hand = phase != .idle && phase != .animating
                if moving != hand { moving = hand }
                travel.runs = phase != .idle
                guard phase == .idle, old != .idle else { return }
                travel.away = 0
                // Only come to rest there: passing by is not staying, and a list that empties is not read.
                let place = Place(context.geometry, edge)
                if place.left < place.near { follow(true) }
            }
            .onScrollGeometryChange(for: Place.self) { Place($0, edge) } action: { old, new in
                var step = new.y - old.y
                let grown = new.height - old.height
                // A list that settles by itself moves by what its rows above are found to need.
                if !travel.runs, abs(step - grown) < abs(step) { step -= grown }
                if edge == .bottom { step = -step }
                if new.left < new.near {
                    travel.away = 0
                    if !travel.runs, grown == 0, step < 0 { follow(true) }
                    return
                }
                travel.away = max(0, travel.away + step)
                // Without a phase it may only be settling after a change; that is never a page long.
                if travel.away > (travel.runs ? new.near : new.page) { follow(false) }
            }
    }

    private func follow(_ value: Bool) {
        if follows != value { follows = value }
    }
}

extension View {
    /// Tells whether a list stays at its newest row, at `edge`, and whether it is being moved.
    func newest(at edge: VerticalEdge, follows: Binding<Bool>, moving: Binding<Bool>) -> some View {
        modifier(NewestEnd(edge: edge, follows: follows, moving: moving))
    }
}

/// Leads a list to its top a frame at a time, below the bars as they are in that frame. The
/// list's own animated way there jumps over the rows it has not laid out yet, and stops short
/// while a bar over it comes back.
@MainActor final class Glide {
    private weak var list: UIScrollView? { didSet { list?.scrollsToTop = clock == nil } }
    /// What a tap on the clock does, in place of the list's own way to its top.
    private var clock: (() -> Void)?

    /// Goes into the list, where it finds what scrolls it.
    var handle: some View { Handle(glide: self).frame(width: 0, height: 0).accessibilityHidden(true) }

    /// Whether less than a page is below what is shown, as the list has it now.
    var isNearBottom: Bool {
        guard let list else { return true }
        return list.contentSize.height + list.adjustedContentInset.bottom - list.bounds.maxY < list.bounds.height
    }

    /// Ends what a hand set going.
    func stop() {
        if let list, list.isDecelerating { list.setContentOffset(list.contentOffset, animated: false) }
    }

    /// `more` puts in what came above meanwhile, and says how high that is: the way there grows by
    /// it, at the speed the list has then, so that it ends at the newest and only once.
    func run(while goes: () -> Bool, more: () -> CGFloat) async {
        guard let list else { return }
        let whole = 0.4
        var time = whole, began = CACurrentMediaTime(), start = list.contentOffset.y + list.adjustedContentInset.top
        // The arrivals may still fit on the page. There is then no distance to animate.
        guard start >= 1 else { return }
        while !Task.isCancelled, goes() {
            let now = CACurrentMediaTime()
            var left = max(0, 1 - (now - began) / time)
            let higher = more()
            if higher > 0 {
                let speed = 3 * start * pow(left, 2) / time
                start = start * pow(left, 3) + higher
                (began, left, time) = (now, 1, speed > 0 ? min(whole, 3 * start / speed) : whole)
            }
            list.contentOffset.y = start * pow(left, 3) - list.adjustedContentInset.top
            if left == 0 { return }
            await Self.frame()
        }
    }

    /// Goes behind the list: the system finds it for a tap on the clock, asks it, and is told no.
    func onClock(_ action: @escaping () -> Void) -> some View { Clock(glide: self, action: action).ignoresSafeArea().accessibilityHidden(true) }

    private struct Clock: UIViewRepresentable {
        let glide: Glide
        let action: () -> Void

        func makeCoordinator() -> Asked { Asked() }
        func makeUIView(context: Context) -> UIScrollView {
            let view = UIScrollView()
            view.contentInsetAdjustmentBehavior = .never
            (view.showsVerticalScrollIndicator, view.showsHorizontalScrollIndicator) = (false, false)
            view.delegate = context.coordinator
            return view
        }
        func updateUIView(_ view: UIScrollView, context: Context) {
            context.coordinator.action = action
            glide.clock = action
            glide.list?.scrollsToTop = false
        }
        // It has a way to go, or it would not be asked.
        func sizeThatFits(_ proposal: ProposedViewSize, uiView view: UIScrollView, context: Context) -> CGSize? {
            let size = proposal.replacingUnspecifiedDimensions()
            view.contentSize = CGSize(width: size.width, height: size.height * 2)
            view.contentOffset.y = 1
            return size
        }

        final class Asked: NSObject, UIScrollViewDelegate {
            var action: () -> Void = {}
            func scrollViewShouldScrollToTop(_ view: UIScrollView) -> Bool {
                action()
                return false
            }
        }
    }

    private struct Handle: UIViewRepresentable {
        let glide: Glide
        func makeUIView(context: Context) -> Finder { Finder(glide) }
        func updateUIView(_ view: Finder, context: Context) {}
    }

    private final class Finder: UIView {
        let glide: Glide
        init(_ glide: Glide) {
            self.glide = glide
            super.init(frame: .zero)
        }
        required init?(coder: NSCoder) { nil }
        override func didMoveToWindow() {
            super.didMoveToWindow()
            var above = superview
            while let view = above, !(view is UIScrollView) { above = view.superview }
            if window != nil { glide.list = above as? UIScrollView }
        }
    }

    /// Returns with the display's next frame.
    static func frame() async {
        await withCheckedContinuation { next in
            let waiter = Waiter { next.resume() }
            CADisplayLink(target: waiter, selector: #selector(Waiter.tick)).add(to: .main, forMode: .common)
        }
    }

    private final class Waiter: NSObject {
        let done: () -> Void
        init(_ done: @escaping () -> Void) { self.done = done }
        @objc func tick(_ link: CADisplayLink) {
            link.invalidate()
            done()
        }
    }
}

/// Where a page was scrolled to. It outlives the page, which goes while another tab shows.
@MainActor final class LeftPlace {
    fileprivate(set) var y: CGFloat = 0
}

private struct Returns: ViewModifier {
    let place: LeftPlace
    @State private var position = ScrollPosition()

    func body(content: Content) -> some View {
        content.scrollPosition($position)
            .onAppear { if place.y > 0 { position.scrollTo(y: place.y) } }
            .onScrollPhaseChange { old, phase, context in
                if phase == .idle, old != .idle { place.y = context.geometry.contentOffset.y + context.geometry.contentInsets.top }
            }
    }
}

extension View {
    /// Opens where it was scrolled to when it was last there.
    func returns(to place: LeftPlace) -> some View { modifier(Returns(place: place)) }
}
