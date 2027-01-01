import RivuletKit
import SwiftUI

/// What went wrong, and under it what can be done about it; with `settings`, what the system's
/// settings can put right.
package struct ProblemLine: View {
    /// A page of the system's settings.
    package enum Settings { case app, localNetwork }

    let text: String
    var next: String?
    let settings: Settings?
    @Environment(\.openURL) private var openURL

    package init(text: String, settings: Settings? = nil) {
        self.text = text
        self.settings = settings
    }

    package init(_ obstacle: Obstacle) {
        self.init(text: obstacle.text)
        next = obstacle.next
    }

    /// The system does not let the app at devices nearby.
    package static var localNetwork: Self { Self(text: L("不能访问本地网络"), settings: .localNetwork) }

    package var body: some View {
        HStack {
            Label {
                VStack(alignment: .leading, spacing: 3) {
                    Text(text).foregroundStyle(Theme.reject)
                    // It may have a command to copy.
                    if let next { Text(next).font(Self.small).foregroundStyle(.secondary).textSelection(.enabled) }
                }
                .fixedSize(horizontal: false, vertical: true)
            } icon: {
                Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(Theme.reject)
            }
            if let settings {
                Spacer(minLength: 8)
                Button(L("去设置")) { Self.url(settings).map { openURL($0) } }.buttonStyle(.borderless).fixedSize()
            }
        }
    }

    #if os(iOS)
    private static let small = Font.footnote
    #else
    private static let small = Font.system(size: 12)
    #endif

    private static func url(_ settings: Settings) -> URL? {
        #if os(iOS)
        // An app has one page for all it may do.
        URL(string: UIApplication.openSettingsURLString)
        #else
        URL(string: "x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension" + (settings == .localNetwork ? "?Privacy_LocalNetwork" : ""))
        #endif
    }
}

/// On a page that takes a configuration in: that others can give one now, or why they cannot.
package struct NearbyLine: View {
    let sharing: Sharing

    package init(_ sharing: Sharing) { self.sharing = sharing }

    package var body: some View {
        if sharing.trouble == .denied {
            // At the foot of the Mac's sheet the button stays by the words, not by the sheet's own.
            ProblemLine.localNetwork.font(.footnote).fixedSize(horizontal: !HomeMetrics.compact, vertical: false)
        } else if sharing.visible {
            Text(L("附近的人可以分享给这台设备")).font(.footnote).foregroundStyle(.secondary)
        }
    }
}

extension View {
    /// Devices nearby see this one while this page shows, unless it is `on` for something else.
    package func receivesNearby(_ sharing: Sharing, on: Bool = true) -> some View { modifier(Receiving(sharing: sharing, on: on)) }
}

private struct Receiving: ViewModifier {
    let sharing: Sharing
    let on: Bool
    @State private var id = UUID()

    func body(content: Content) -> some View {
        content
            .onAppear { if on { sharing.receive(id, true) } }
            .onDisappear { sharing.receive(id, false) }
    }
}

/// The passphrase of what was given sealed, in the place of the text or address it came as.
package struct PassphraseField: View {
    @Binding var passphrase: String
    let open: () -> Void
    let clear: () -> Void
    @FocusState private var typing: Bool

    package init(_ passphrase: Binding<String>, open: @escaping () -> Void, clear: @escaping () -> Void) {
        _passphrase = passphrase
        self.open = open
        self.clear = clear
    }

    package var body: some View {
        HStack(spacing: 8) {
            Image(systemName: "lock").foregroundStyle(Theme.t2).accessibilityHidden(true)
            TextField(L("口令"), text: $passphrase, prompt: Text(L("口令")))
                .labelsHidden().font(.body.monospaced()).autocorrectionDisabled().focused($typing)
                #if os(iOS)
                .textInputAutocapitalization(.never).keyboardType(.asciiCapable).submitLabel(.go)
                #else
                .textFieldStyle(.plain)
                #endif
                .onSubmit(open).accessibilityIdentifier("passphrase")
            Button(L("清除"), systemImage: "xmark.circle.fill", action: clear)
                .labelStyle(.iconOnly).buttonStyle(.borderless).foregroundStyle(Theme.t3)
        }
        .onAppear { typing = true }
    }
}
