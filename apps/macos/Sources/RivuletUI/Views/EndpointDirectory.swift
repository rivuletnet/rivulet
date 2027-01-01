import RivuletControl
import SwiftUI

/// Keep the inspected device in context, even in a small main window. The
/// directory yields columns, then switches its tabs to a menu before it yields rows.
struct EndpointDirectory<Controls: View, Rows: View, Inspector: View>: View {
    @Binding var search: String
    @Binding var scope: PeerScope
    let scopes: [PeerScope]
    let counts: [PeerScope: Int]
    let prompt: String
    let inspecting: Bool
    @ViewBuilder var controls: () -> Controls
    @ViewBuilder var rows: (CGFloat) -> Rows
    @ViewBuilder var inspector: () -> Inspector
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        GeometryReader { proxy in
            let width = proxy.size.width
            let side = min(398, max(305, width * 0.41))
            let room = inspecting ? max(0, width - side - 12) : width
            HStack(spacing: 12) {
                VStack(spacing: 12) {
                    HStack(spacing: 10) {
                        ViewThatFits(in: .horizontal) {
                            tabs
                            menu
                        }
                        Spacer(minLength: 0)
                        HStack(spacing: 3) {
                            SearchField(text: $search, prompt: room < 440 ? L("搜索") : prompt,
                                        findShortcut: true, inGlassBar: true)
                                .frame(minWidth: room < 440 ? 70 : 136, maxWidth: min(240, room * 0.39))
                            controls()
                        }
                        .workspaceControlBar()
                    }
                    // Start each scope at its first row. Keep the table and scroll
                    // position intact for device updates and search within that scope.
                    rows(room)
                        .id(scope)
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                        .modifier(FocusSurface())
                }
                if inspecting {
                    inspector()
                        .frame(width: side)
                        .frame(maxHeight: .infinity)
                        .clipShape(.rect(cornerRadius: 18))
                        .workspaceGlass(.rect(cornerRadius: 18))
                        .transition(reduceMotion ? .identity : .move(edge: .trailing).combined(with: .opacity))
                }
            }
            .animation(reduceMotion ? nil : .snappy(duration: 0.23, extraBounce: 0), value: inspecting)
        }
    }

    private var tabs: some View {
        WorkspaceSegments(title: L("筛选"), options: scopes, selection: $scope) { item, active in
            CountedSegment(title: item.title, count: counts[item], active: active)
        }
    }

    private func caption(_ item: PeerScope) -> String { item.title + (counts[item].map { "  \($0)" } ?? "") }

    private var menu: some View {
        Menu {
            Picker(L("筛选"), selection: $scope) {
                ForEach(scopes, id: \.self) { item in
                    Text(caption(item)).tag(item)
                }
            }
            .pickerStyle(.inline)
        } label: {
            HStack(spacing: 5) {
                Text(caption(scope)).monospacedDigit()
                Image(systemName: "chevron.down").font(.system(size: 10, weight: .medium))
            }
            .padding(.horizontal, 12).frame(height: 34).contentShape(Capsule())
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden)
        .fixedSize()
        .workspaceGlass(Capsule(), interactive: true)
    }
}

private extension PeerScope {
    var title: String {
        switch self {
        case .all: L("全部")
        case .online: L("在线")
        case .direct: TextTable.text(.word, "mode.direct")
        case .relay: L("中继")
        case .offline: L("离线")
        }
    }
}

struct EndpointHeading<Subtitle: View, Actions: View>: View {
    let glyph: Glyph
    let color: Color
    let name: String
    let edit: () -> Void
    @ViewBuilder var subtitle: () -> Subtitle
    @ViewBuilder var actions: () -> Actions

    var body: some View {
        HStack(spacing: 14) {
            GlyphView(glyph)
                .font(.system(size: 32, weight: .medium))
                .foregroundStyle(Theme.accent.gradient)
                .frame(width: 46, height: 42)
                .overlay(alignment: .bottomTrailing) {
                    Circle().fill(color).frame(width: 10, height: 10)
                        .padding(2).background(Theme.page, in: Circle())
                }
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 4) {
                Text(name).font(.system(size: 19, weight: .semibold))
                    .lineLimit(1).truncationMode(.middle).help(name)
                subtitle().font(.system(size: 12.5)).foregroundStyle(Theme.t3)
                    .lineLimit(1).truncationMode(.middle)
            }
            Spacer(minLength: 0)
            actions().layoutPriority(1)
            Button(action: edit) {
                Image(systemName: "gearshape")
                    .font(.system(size: 15)).foregroundStyle(Theme.t2)
                    .frame(width: 34, height: 34)
                    .workspaceGlass(Circle(), interactive: true).contentShape(Circle())
            }
            .buttonStyle(.plain)
            .fixedSize()
            .help(L("端点设置")).accessibilityLabel(L("端点设置"))
        }
        .padding(.horizontal, 4)
    }
}

struct PeerTraffic: View {
    let received: UInt64?
    let sent: UInt64?

    var body: some View {
        HStack(spacing: 10) {
            amount(received, arrow: "arrow.down", title: L("接收"), tint: Theme.downText)
            amount(sent, arrow: "arrow.up", title: L("发送"), tint: Theme.upText)
        }
        .font(.system(size: 12).monospacedDigit())
    }

    private func amount(_ bytes: UInt64?, arrow: String, title: String, tint: Color) -> some View {
        let text = bytes.map { Format.bytes(Double($0)) } ?? "—"
        return HStack(spacing: 4) {
            if bytes != nil {
                Image(systemName: arrow).font(.system(size: 10, weight: .semibold)).foregroundStyle(tint)
            }
            Text(text).foregroundStyle(.secondary).lineLimit(1)
        }
        .frame(width: 82, alignment: .trailing)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(title) \(text)").help("\(title) \(text)")
    }
}

struct PeerEmptyState: View {
    let empty: Bool
    let kind: String
    let reset: () -> Void

    var body: some View {
        VStack(spacing: 10) {
            GlyphView(empty ? AppObject.device.glyph : "magnifyingglass").font(.system(size: 23))
            Text(empty ? L("还没有%@", kind) : L("没有匹配的%@", kind))
            if !empty { Button(L("清除筛选"), action: reset).controlSize(.small) }
        }
        .foregroundStyle(.secondary)
    }
}
