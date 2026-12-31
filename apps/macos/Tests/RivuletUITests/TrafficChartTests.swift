import SwiftUI
import Testing

@testable import RivuletKit
@testable import RivuletViews

@Suite struct TrafficChartTests {
    func rate(_ down: Double, _ up: Double) -> RatePoint { RatePoint(t: 0, down: down, up: up) }

    @Test func downloadAboveTheLineUploadInItsBandOnItsOwnScale() {
        // 100 by 40 points: the line at 30, download's room 29, upload's 9.
        let l = TrafficChart.layout([rate(4_000_000, 100_000), rate(2_000_000, 50_000)], width: 100, height: 40)
        #expect(l.zeroY == 30)
        let first = l.bars[0]
        #expect(first.down == CGRect(x: 0, y: 0, width: 49, height: 29))
        // Upload is far slower than download yet fills its band: its own scale.
        #expect(first.up == CGRect(x: 0, y: 31, width: 49, height: 9))
        #expect(l.bars[1].down?.height == 14.5)
        #expect(l.bars[1].up?.height == 4.5)
    }

    @Test func barsAreAPointApartAndEmptySlotsDrawNothing() {
        let slots: [RatePoint?] = [rate(1, 1), nil, rate(0, 0), rate(1, 0)]
        let l = TrafficChart.layout(slots, width: 40, height: 20)
        #expect(l.bars.map(\.slot) == [0, 3])
        #expect(l.bars[0].down?.maxX == 9)
        #expect(l.bars[1].down?.minX == 30)
        #expect(l.bars[1].up == nil)
    }

    @Test func aFewSlotsFarAboveTheRestAreClippedWithAGap() {
        // Ten slots of 1 MB and one of 100 MB: the room ends at 3 MB, the tall bar is cut.
        let slots: [RatePoint?] = Array(repeating: rate(1_000_000, 0), count: 10) + [rate(100_000_000, 0)]
        #expect(TrafficChart.clippedTop(slots.map { $0?.down ?? 0 }) == 3_000_000)
        let l = TrafficChart.layout(slots, width: 110, height: 40, clip: true)
        let tall = l.bars.last!
        #expect(tall.downTip == CGRect(x: 100, y: 0, width: 9, height: TrafficChart.clipTip))
        #expect(tall.down.map { Double($0.minY) } == TrafficChart.clipTip + TrafficChart.clipGap)
        #expect(l.bars[0].downTip == nil)
        // Without clip the tall bar fills the room alone.
        #expect(TrafficChart.layout(slots, width: 110, height: 40).bars.last?.down?.height == 29)
        // Even slots are never clipped.
        #expect(TrafficChart.clippedTop(Array(repeating: 1_000_000, count: 10)) == 1_000_000)
    }

    @Test func aTrickleIsStillAPointTall() {
        let l = TrafficChart.layout([rate(10_000_000, 1), rate(1, 1_000)], width: 20, height: 40)
        #expect(l.bars[1].down?.height == CGFloat(TrafficChart.minBar))
        #expect(l.bars[0].up?.height == CGFloat(TrafficChart.minBar))
        #expect(TrafficChart.barHeight(0, top: 1, room: 10) == 0)
    }

    @Test func slidesOnlyWhenTheLastSecondMovedOneColumn() {
        let a = RatePoint(t: 1000, down: 2, up: 0)
        let b = RatePoint(t: 1997, down: 3, up: 1)
        let c = RatePoint(t: 3003, down: 5, up: 0)
        let old = [nil, a, b]
        #expect(TrafficChart.advances(old, to: [a, b, c]))
        #expect(!TrafficChart.advances(old, to: old))
        #expect(!TrafficChart.advances([a, b, nil], to: [a, b, c]))
        #expect(!TrafficChart.advances(old, to: [b, nil, c]))
        #expect(!TrafficChart.advances(old, to: [nil, nil, a]))
        #expect(!TrafficChart.advances([], to: old))
        let idle = RatePoint(t: 1000, down: 0, up: 0)
        #expect(!TrafficChart.advances([nil, idle], to: [idle, RatePoint(t: 2000, down: 0, up: 0)]))
    }

    @MainActor @Test func aBarSlidesAsTheDownloadPeakDoublesAndTheUploadPeakLeaves() throws {
        let leaving = RatePoint(t: 0, down: 4, up: 8)
        let tracked = RatePoint(t: 2000, down: 4, up: 4)
        let idle = RatePoint(t: 3000, down: 0, up: 0)
        let arriving = RatePoint(t: 4000, down: 8, up: 0)
        let size = CGSize(width: 318, height: 100) // Four columns, 80 points apart.
        var plot = OverviewPlot(
            slots: [nil, tracked, idle, arriving], size: size, scale: 2,
            previous: [leaving, nil, tracked, idle], step: 1)
        for (progress, x, top, bottom) in [(0.0, 160, 0, 88), (0.5, 120, 18, 94), (1.0, 80, 37, 100)] {
            plot.animatableData = progress
            let renderer = ImageRenderer(content: plot.frame(width: size.width, height: size.height))
            let bitmap = NSBitmapImageRep(cgImage: try #require(renderer.cgImage))
            func filled(_ x: Int, _ y: Int) -> Bool { bitmap.colorAt(x: x, y: y)!.alphaComponent > 0.25 }
            #expect((80..<240).first { filled($0, 60) } == x)
            #expect((0..<74).first { filled(x + 20, $0) } == top)
            #expect((76..<100).last { filled(x + 20, $0) } == bottom - 1)
            #expect(filled(20, 60) == (progress < 1))
            #expect(filled(300, 60) == (progress > 0))
        }
    }

    @Test func theRangeStartsUnderTheLeftEdge() {
        #expect(TrafficChart.start(.minute) == "−60 秒")
        #expect(TrafficChart.start(.hour) == "−1 小时")
        #expect(TrafficChart.start(.day) == "0:00")
    }
}
