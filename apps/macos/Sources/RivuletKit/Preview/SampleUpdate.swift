import CryptoKit
import Foundation
import RivuletControl

extension SampleKernel {
    /// How the app's own update stands (`-sampleUpdate ready`), with nothing else to notice. Checking and
    /// downloading leave it so. `image` is a disk image to give away as the package (`-sampleUpdateImage`).
    public func showUpdate(_ phase: UpdatePhase, image: Data? = nil) {
        showNotices(arriving: false)
        give(image)
        let size = image.map { UInt64($0.count) } ?? 48_300_000
        let digest = image.map { SHA256.hash(data: $0).map { String(format: "%02x", $0) }.joined() }
        let release = AppRelease(
            filename: "Rivulet-99.1.0-macos-arm64.dmg", minimumOs: "macOS 27", published: 1_798_000_000, sha256: digest ?? String(repeating: "0", count: 64),
            size: size, summary: """
                - 首页的线路图更清楚，慢在哪一段直接标出来
                - 规则可以加注释，也能给几条规则写一个小标题
                - 没在使用的配置也能改节点、分组和规则
                - 修复睡眠醒来后偶尔要等几秒才能上网
                - 修复从菜单栏打开时窗口被别的 App 挡住
                """, version: "99.1.0")
        let known = [.available, .downloading, .ready].contains(phase)
        let status = AppUpdate(
            daily: true, downloaded: phase == .downloading ? size * 42 / 100 : phase == .ready ? size : 0, phase: phase, release: known ? release : nil)
        for method in [Methods.updateStatus, Methods.updateCheck, Methods.updateDownload, Methods.updateCancel] { respond(method.name, with: status) }
        push(.updateChanged(status))
    }
}
