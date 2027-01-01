import NaturalLanguage
import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI

/// The Mac's home page in one column: what needs the user, the live rates on the page's own
/// gradient, the day's traffic and the open connections, then the network, the nodes and
/// the services on glass.
/// Without a running VPN, why, and what it starts on. The toolbar holds the activity, the
/// mode and the switch, as the Mac's does.
struct HomeView: View {
    @Bindable var model: AppModel
    @Environment(\.horizontalSizeClass) private var width
    /// Opened on a VPN that runs: its figures are there in a moment, and nothing else is said before.
    @State private var opening = true
    @State private var narrowBar = false
    /// The kernel has not answered for longer than a socket takes to open again.
    @State private var silent = false

    /// What takes up the page.
    private enum Stage { case nothing, status, figures }

    var body: some View {
        let state = RunState.of(model)
        let window = model.window
        let connected = model.tunnel.status == .connected
        // An app that comes back opens its socket again, and the figures stay meanwhile.
        let running = state == .running || connected && window.home != .waiting && !silent
        let stage: Stage = running && window.home != .waiting ? .figures : !model.tunnel.loaded || connected && opening ? .nothing : .status
        NavigationStack {
            ZStack {
                switch stage {
                case .figures:
                    // Its blocks come in one by one (`arrives`).
                    PhoneOverview(model: window)
                        .safeAreaInset(edge: .top, spacing: 0) { NotificationOffer(sample: model.sample ? Screenshot.offersNotifications : nil) }
                        .transition(.homeFigures)
                case .status: StoppedHome(model: model, state: state == .running ? .connecting : state).transition(.inTurn)
                case .nothing: Color.clear
                }
            }
            .animation(.smooth(duration: 0.24), value: stage)
            .background { WorkspaceBackground(style: .overview).ignoresSafeArea() }
            .navigationTitle(Page.overview.title)
            .navigationSubtitle(width == .regular && stage == .figures ? HomeTitle.connected : "")
            .toolbarTitleDisplayMode(.inline)
            .toolbar(removing: width == .regular ? nil : .title)
            .toolbar { HomeToolbar(model: model, figures: stage == .figures, narrow: narrowBar) }
            .onGeometryChange(for: Bool.self) { $0.size.width < 390 } action: { narrowBar = $0 }
        }
        .onChange(of: running, initial: true) { window.updateHome(running: running) }
        .task(id: model.tunnel.loaded ? connected : nil) {
            guard opening, model.tunnel.loaded else { return }
            if connected { try? await Task.sleep(for: .milliseconds(800)) }
            if !Task.isCancelled { opening = false }
        }
        .task(id: state == .running) {
            silent = false
            guard state != .running else { return }
            try? await Task.sleep(for: .seconds(5))
            if !Task.isCancelled { silent = true }
        }
    }
}

/// 设备活动 and the mode when there is a choice, once the figures are there, and the VPN's
/// switch. A wide window's tab bar stands in the middle of the toolbar: the mode goes to its
/// other side, or the switch would be left in the overflow menu.
private struct HomeToolbar: ToolbarContent {
    let model: AppModel
    let figures: Bool
    let narrow: Bool
    @Environment(\.horizontalSizeClass) private var width

    var body: some ToolbarContent {
        let store = model.store
        if width != .regular {
            ToolbarItem(placement: .topBarLeading) { HomeTitle(running: figures) }
                .sharedBackgroundVisibility(.hidden)
        }
        if figures {
            ToolbarItem(placement: .topBarTrailing) {
                NoticePill(model: model.window).arrives(0, in: model.window)
            }
            .sharedBackgroundVisibility(.hidden)
            if store.modes.count > 1 {
                ToolbarItem(placement: width == .regular ? .topBarLeading : .topBarTrailing) { ModeMenu(store: store).arrives(0, in: model.window) }
                    .sharedBackgroundVisibility(.hidden)
            }
        }
        if model.hasConfig, model.tunnel.loaded {
            ToolbarSpacer(.fixed, placement: .topBarTrailing)
            ToolbarItem(placement: .topBarTrailing) {
                // Leave the VPN action in reach beside the longer Russian mode names.
                VPNButton(model: model, iconOnly: figures && narrow && PhoneLanguage.current == .ru)
            }
        }
    }
}

/// The page's title where a phone has it. The system's own changes its size with what else is in
/// the bar, and moves for a subtitle: this one has room for both from the start.
private struct HomeTitle: View {
    static let connected = phoneText("VPN connected")
    let running: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text(Page.overview.title).font(.title2.bold()).accessibilityAddTraits(.isHeader)
            Text(Self.connected).font(.caption2).foregroundStyle(.secondary)
                .opacity(running ? 1 : 0).accessibilityHidden(!running)
                .animation(.smooth(duration: 0.24), value: running)
        }
        .fixedSize()
    }
}

private struct ModeMenu: View {
    let store: KernelStore

    var body: some View {
        let mode = store.runtime?.mode ?? "rule"
        Menu {
            Picker(phoneText("Mode"), selection: Binding(get: { store.runtime?.mode ?? "rule" }, set: { store.setMode($0) })) {
                ForEach(store.modes, id: \.self) { Text(Labels.mode($0)).tag($0) }
            }
            .pickerStyle(.inline)
        } label: {
            HStack(spacing: 4) {
                Text(Labels.mode(mode)).lineLimit(1)
                Image(systemName: "chevron.down").font(.caption2.weight(.semibold))
            }
            .font(.subheadline.weight(.medium))
            .frame(minHeight: 44)
            .contentShape(Rectangle())
        }
        .tint(.primary)
        .accessibilityLabel(phoneText("Mode"))
        .accessibilityValue(Labels.mode(mode))
        .sensoryFeedback(.selection, trigger: mode)
    }
}

/// 启动 prominent, 停止 plain glass, in one place and of one size; 停止 also gives up a start.
private struct VPNButton: View {
    let model: AppModel
    let iconOnly: Bool

    var body: some View {
        let tunnel = model.tunnel
        let on = tunnel.isOn || tunnel.busy || tunnel.status == .disconnecting
        let title = on ? phoneText("Stop") : phoneText("Start")
        let button = Button(action: model.toggle) {
            // The bar would keep a label's symbol only.
            HStack(spacing: 6) {
                Image(systemName: on ? "stop.fill" : "play.fill").font(.footnote).frame(width: 13)
                if !iconOnly { Text(title).font(.subheadline.weight(.medium)) }
            }
            .padding(.horizontal, 4)
        }
        .accessibilityLabel(title)
        .disabled(tunnel.givingUp || tunnel.status == .disconnecting)
        .sensoryFeedback(.impact, trigger: on)
        if on { button.tint(.primary) } else { button.buttonStyle(.glassProminent) }
    }
}

/// In place of the figures: that the VPN is off or starts, why it is off, and the configuration
/// it starts on. The words stay where they are from one to the other.
private struct StoppedHome: View {
    let model: AppModel
    let state: RunState

    var body: some View {
        if starting || model.setupStep == nil {
            VStack(spacing: 0) {
                VStack(spacing: 14) {
                    ProgressView().controlSize(.large).opacity(starting ? 1 : 0).accessibilityHidden(!starting)
                    Text(title).font(.title2.bold()).multilineTextAlignment(.center)
                }
                .frame(maxHeight: .infinity, alignment: .bottom)
                VStack(spacing: 18) {
                    if case .stopped(let why?) = state { FailureNote(why: why).font(.subheadline).multilineTextAlignment(.center) }
                    if let config = model.configInfo {
                        Button { model.open(.config) } label: { StartupLabel(name: config.name) }
                            .buttonStyle(.glass).controlSize(.large)
                            .opacity(starting ? 0 : 1).disabled(starting).accessibilityHidden(starting)
                    }
                }
                .padding(.top, 14)
                .frame(maxHeight: .infinity, alignment: .top)
            }
            .padding(.horizontal, 24)
            .frame(maxWidth: .infinity)
            .animation(.smooth(duration: 0.24), value: state)
        } else {
            ContentUnavailableView {
                Label(title, systemImage: "doc.badge.plus")
            } description: {
                if case .stopped(let why?) = state { FailureNote(why: why) }
            } actions: {
                if let step = model.setupStep {
                    Button(step, action: model.openGuide)
                        .buttonStyle(.glassProminent).controlSize(.large).padding(.top, 8)
                }
            }
        }
    }

    private var title: String {
        switch state {
        case .running: ""
        case .starting(let why): why
        case .stopped: model.hasConfig ? phoneText("VPN disconnected") : model.guide.begun ? phoneText("Setup incomplete") : phoneText("No configuration yet")
        }
    }

    private var starting: Bool { if case .starting = state { true } else { false } }
}

/// Why the VPN stopped or did not start, wherever it can be started.
struct FailureNote: View {
    let why: VPNFailure

    var body: some View {
        HStack(spacing: 4) {
            Text(Self.lines(why.message)).foregroundStyle(Theme.danger).fixedSize(horizontal: false, vertical: true)
                .accessibilityLabel(why.message)
            if let detail = why.detail { HelpTip(detail).frame(minWidth: 32, minHeight: 32) }
        }
    }

    /// Each sentence on a line of its own, and no line that ends within a word: Chinese text may
    /// otherwise break after any character.
    private static func lines(_ text: String) -> String {
        guard PhoneLanguage.current == .zh else { return text }
        let words = NLTokenizer(unit: .word)
        words.string = text
        var lines = text
        for word in words.tokens(for: text.startIndex..<text.endIndex).reversed() {
            lines.replaceSubrange(word, with: text[word].map(String.init).joined(separator: "\u{2060}"))
        }
        return lines.replacing("。", with: "。\n").trimmingCharacters(in: .newlines)
    }
}
