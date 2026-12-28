import Foundation
@preconcurrency import NetworkExtension
import RivuletControlBase
import RivuletNotify
import os

/// The notifications of what happens in the kernel, posted by the extension where the
/// kernel runs, so they come while the app is closed: the attention items and the files that
/// arrived, by the Mac's ``Notifier`` and its rules. The switches and what was shown live in
/// the App Group, where the app's settings write them. A tap opens what the notification is
/// about, whose page has the buttons; only 关闭 of a device that looks is on the notification
/// itself (`AppDelegate`).
@MainActor
final class AttentionPoster {
    static let shared = AttentionPoster()

    /// The notification that the VPN was stopped, and not by the user.
    static let stoppedID = "superseded"

    private let center = SystemNotificationCenter()
    private lazy var notifier = Notifier(
        center: center, defaults: SharedDefaults.store,
        allows: { SharedDefaults.notify($0.defaultsKey, default: $0.onByDefault) },
        networkName: { networkName(id: $0) })

    func handle(_ change: AttentionChange) {
        let decoder = JSONDecoder()
        let json = Data(change.json.utf8)
        let alert: Alert?
        switch change.kind {
        case .listed:
            alert = (try? decoder.decode([AttentionItem].self, from: json)).map(Alert.attentionListed)
            // The kernel says it itself from now on.
            notifier.send(.subscriptionExpiries([]))
        case .raised: alert = (try? decoder.decode(AttentionItem.self, from: json)).map(Alert.attentionRaised)
        case .updated: alert = (try? decoder.decode(AttentionItem.self, from: json)).map(Alert.attentionUpdated)
        case .resolved: alert = (try? decoder.decode(AttentionResolution.self, from: json)).map(Alert.attentionResolved)
        }
        if let alert { notifier.send(alert) }
    }

    /// A file waits in the kernel's inbox until the app takes it into its Documents; the
    /// extension cannot write there, and the App Group container is not shown in Files.
    func received(_ file: ReceivedFile) {
        notifier.send(.fileWaiting(endpoint: file.name, name: file.filename, from: file.from, size: file.size))
    }

    func filesTaken(_ endpoint: String) {
        notifier.send(.filesTaken(endpoint: endpoint))
    }

    /// The VPN stops: the items were the running kernel's, their notifications go, but not of
    /// a subscription's expiry, which goes on. The expiries ahead are scheduled; `expiries` is
    /// nil when no kernel ran.
    /// Says so when nobody asked for the stop.
    func stopping(_ reason: NEProviderStopReason, expiries: [SubscriptionExpiry]?) async {
        center.remove(await center.deliveredAttention().keys.filter { !SubscriptionReminders.about($0) }.sorted())
        if let why = Self.words(reason), SharedDefaults.notifySuperseded {
            center.add(PostedNotification(
                id: Self.stoppedID, title: TextTable.text(.message, "vpn_revoked"), body: TextTable.text(.message, why),
                level: .timeSensitive, sound: true, category: nil, thread: Self.stoppedID, userInfo: [:]))
        }
        guard let expiries else { return }
        await notifier.handle(.subscriptionExpiries(expiries.map { .init(name: $0.name, expireMs: $0.expireMs, aheadMs: $0.aheadMs, managed: $0.managed) }))
    }

    /// What the notification says of a stop nobody asked for; nil for the others.
    private static func words(_ reason: NEProviderStopReason) -> String? {
        switch reason {
        case .superceded, .configurationDisabled: "vpn_revoked/body"
        case .providerFailed, .noNetworkAvailable, .unrecoverableNetworkChange, .configurationFailed, .connectionFailed, .internalError:
            "vpn_stopped"
        // The user, an update of the app, the device locking or changing hands.
        default: nil
        }
    }

    /// The VPN starts: a notification that it was stopped is old news.
    func starting() {
        center.remove([Self.stoppedID])
    }
}

/// What the kernel tells as it happens, on its own threads: the log goes to the unified log
/// from there, the rest to the ``AttentionPoster`` in the order it came. Rust created those
/// threads: without a pool here, bridged objects would stay until they end.
final class KernelNews: Announcer, @unchecked Sendable {
    private let log = Logger(subsystem: "dev.rivulet", category: "kernel")

    func attention(change: AttentionChange) {
        post { AttentionPoster.shared.handle(change) }
    }

    func fileReceived(file: ReceivedFile) {
        post { AttentionPoster.shared.received(file) }
    }

    func filesTaken(name: String) {
        post { AttentionPoster.shared.filesTaken(name) }
    }

    /// There is no other way to see the kernel's failures on a device. Messages carry no
    /// credentials (the kernel leaves them out), so they are public.
    func logged(line: LogLine) {
        autoreleasepool {
            switch line.level {
            case "error": log.error("\(line.message, privacy: .public)")
            case "warn": log.warning("\(line.message, privacy: .public)")
            default: log.info("\(line.message, privacy: .public)")
            }
        }
    }

    private func post(_ body: @escaping @MainActor @Sendable () -> Void) {
        autoreleasepool { DispatchQueue.main.async { MainActor.assumeIsolated(body) } }
    }
}
