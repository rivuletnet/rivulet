import RivuletKit
import SwiftUI
import Testing

@testable import RivuletUI
@testable import RivuletViews

/// What a thing looks like is said once, in `AppObject.glyph`.
@MainActor struct GlyphTests {
    /// Two things look the same only where one stands for the other.
    @Test func thingsAreToldApart() {
        let shared: [Set<AppObject>] = [[.device, .followedConfig], [.tailscale, .endpoint]]
        for (glyph, objects) in Dictionary(grouping: AppObject.allCases, by: \.glyph) where objects.count > 1 {
            #expect(shared.contains(Set(objects)), "\(glyph): \(objects)")
        }
    }

    @Test func everyGlyphIsThere() {
        for object in AppObject.allCases {
            #expect(object.glyph.image(15, .regular) != nil, "\(object)")
        }
    }

    /// The same thing has the same glyph as a page, a notification's topic, a kind of log line and a point of a connection.
    @Test func aThingLooksTheSameEverywhere() {
        let places: [(AppObject, [Glyph])] = [
            (.home, [Page.overview.glyph]),
            (.node, [Page.nodes.glyph, NotificationTopic.nodes.glyph, LogEvent.Kind.node.glyph]),
            (.rule, [Page.rules.glyph, LinkKey.Axis.rule.glyph]),
            (.ruleSet, [NotificationTopic.ruleSets.glyph, LogEvent.Kind.ruleSet.glyph]),
            (.group, [LinkKey.Axis.group.glyph]),
            (.config, [Page.config.glyph, LogEvent.Kind.config.glyph, ProfileWords.object(nil).glyph]),
            (.subscription, [NotificationTopic.subscriptions.glyph]),
            (.tailscale, [Page.tailscale.glyph, NotificationTopic.tailscale.glyph, LogEvent.Kind.tailscale.glyph]),
            (.wireguard, [Page.wireguard.glyph]),
            (.insight, [Page.insight.glyph]),
            (.log, [Page.logs.glyph]),
            (.settings, [Page.settings.glyph]),
            (.capture, [NotificationTopic.capture.glyph]),
            (.looking, [NotificationTopic.devices.glyph]),
            (.update, [NotificationTopic.update.glyph]),
            (.dns, [LogEvent.Kind.dns.glyph]),
            (.network, [NotificationTopic.network.glyph, LinkKey.Axis.network.glyph, NetworkSymbol.of(.wifi)]),
            (.site, [LinkKey.Axis.site.glyph, LinkKey.Axis.host.glyph]),
        ]
        for (object, glyphs) in places { #expect(glyphs.allSatisfy { $0 == object.glyph }, "\(object)") }
    }
}
