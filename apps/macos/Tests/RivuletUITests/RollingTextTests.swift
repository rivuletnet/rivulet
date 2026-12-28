import AppKit
import Testing

@testable import RivuletUI

@MainActor
@Suite struct RollingTextTests {
    func view() -> (RollingTextView, NSWindow) {
        let v = RollingTextView(font: .monospacedDigitSystemFont(ofSize: 27, weight: .regular))
        let w = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 300, height: 100), styleMask: [.borderless], backing: .buffered, defer: false)
        w.contentView?.addSubview(v)
        return (v, w)
    }

    func shown(_ v: RollingTextView) -> String {
        v.slots.filter { !$0.shown.isHidden }.compactMap { $0.shown.string as? String }.joined()
    }

    /// Every layer in the view belongs to a slot, as shown or leaving: nothing left over.
    func accounted(_ v: RollingTextView) -> Bool {
        let owned = v.slots.flatMap { [$0.shown] + ($0.leaving.map { [$0] } ?? []) }
        return (v.layer?.sublayers ?? []).allSatisfy { l in owned.contains { $0 === l } }
            && owned.count == v.layer?.sublayers?.count
    }

    @Test func rollingThroughDigitsAndUnitsLeavesOnlyTheNewText() {
        let (v, _) = view()
        // Digits gained and lost, a unit change's figures, the same figure again.
        let texts = ["220", "653", "1.43", "9", "99", "100", "12.5", "8.07", "8.07", "0"]
        for (i, text) in texts.enumerated() {
            v.set(text, rising: i % 2 == 0)
            v.frame = CGRect(origin: .zero, size: v.size(for: text))
            #expect(shown(v) == text)
            #expect(accounted(v))
            // At most one leaving layer per place, from this change only.
            #expect(v.slots.compactMap(\.leaving).allSatisfy { $0.opacity == 0 && $0.animation(forKey: "roll") != nil })
            // Shown characters sit inside the view, on its line.
            let width = v.size(for: text).width
            #expect(v.slots.filter { !$0.shown.isHidden }.allSatisfy { $0.shown.frame.minY == 0 && $0.shown.frame.maxX <= width + 0.5 })
        }
        #expect(v.clipsToBounds && v.layer?.masksToBounds == true)
    }

    @Test func theOldDigitIsGoneBeforeTheNewOneShows() throws {
        let (v, _) = view()
        v.set("2", rising: true)
        v.set("3", rising: true)
        let slot = try #require(v.slots.last)
        let out = try #require((slot.leaving?.animation(forKey: "roll") as? CAAnimationGroup)?.animations?.compactMap { $0 as? CAKeyframeAnimation }.first)
        let into = try #require((slot.shown.animation(forKey: "roll") as? CAAnimationGroup)?.animations?.compactMap { $0 as? CAKeyframeAnimation }.first)
        #expect(out.keyTimes == into.keyTimes)
        // Wherever one is visible the other is not.
        let o = (out.values as? [Double]) ?? []
        let n = (into.values as? [Double]) ?? []
        #expect(zip(o, n).allSatisfy { $0 == 0 || $1 == 0 })
    }

    @Test func layoutAskingAgainDoesNotStopARoll() {
        let (v, _) = view()
        v.set("41", rising: true)
        v.set("42", rising: true)
        v.set("42", rising: true)
        #expect(v.slots.last?.leaving != nil && v.slots.last?.shown.animation(forKey: "roll") != nil)
    }

    @Test func withoutAWindowTextOnlyChanges() {
        let v = RollingTextView(font: .monospacedDigitSystemFont(ofSize: 20, weight: .regular))
        v.set("1.5", rising: true)
        v.set("10", rising: true)
        #expect(shown(v) == "10" && v.slots.allSatisfy { $0.leaving == nil } && accounted(v))
    }
}
