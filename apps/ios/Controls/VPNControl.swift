import AppIntents
import SwiftUI
import WidgetKit

/// The Control Center switch (and the Lock Screen's and the Action button's): starts and
/// stops Rivulet's VPN. It works once the app has started the VPN once, which is when
/// iOS asks to allow adding a VPN configuration.
@main
struct RivuletControls: WidgetBundle {
    var body: some Widget {
        VPNControl()
    }
}

struct VPNControl: ControlWidget {
    var body: some ControlWidgetConfiguration {
        StaticControlConfiguration(kind: VPNSwitch.controlKind, provider: Provider()) { on in
            ControlWidgetToggle("Rivulet", isOn: on, action: SetVPNIntent()) { on in
                Label(on ? phoneText("Connected") : phoneText("Not connected"), systemImage: on ? "network.badge.shield.half.filled" : "network.slash")
            }
            .tint(Theme.ok)
        }
        .displayName("Rivulet VPN")
        .description("Start or stop the Rivulet VPN.")
    }

    /// Whether the VPN runs, read when the system shows the switch; the app reloads it
    /// when the status changes.
    struct Provider: ControlValueProvider {
        var previewValue: Bool { false }

        func currentValue() async throws -> Bool {
            await VPNSwitch.isOn()
        }
    }
}

/// What the switch does: start or stop the VPN.
struct SetVPNIntent: SetValueIntent {
    static let title: LocalizedStringResource = "Start or stop Rivulet"

    @Parameter(title: "Running")
    var value: Bool

    func perform() async throws -> some IntentResult {
        try await VPNSwitch.set(value)
        return .result()
    }
}
