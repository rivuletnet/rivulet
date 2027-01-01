import Foundation
import RivuletControl

/// How the device capture switches show `capture.get`: the system proxy and TUN, each lit
/// when asked for, and a dot that is green when the system agrees and yellow when it does
/// not, with a short tag saying how.
public struct CaptureLook: Equatable, Sendable {
    /// One way of capturing: asked for or not, and whether the system agrees.
    public struct Way: Equatable, Sendable {
        public var on: Bool
        public var matches: Bool
    }

    public var systemProxy: Way
    public var tun: Way
    /// The tag when the system disagrees: `外部修改`, `路由缺失`.
    public var tag: String?
    /// The kernel's reason in words, for whoever asks.
    public var reason: String?
    /// The same in the kernel's English.
    public var reasonHelp: String?
    public var wakeDns: String?

    /// The system agrees with both switches.
    public var matches: Bool { systemProxy.matches && tun.matches }

    /// The switch the tag is about: TUN first, as the kernel reports them.
    public var mismatched: String { tun.matches ? TextTable.text(.word, "capture_way.system_proxy") : "TUN" }

    public init(_ s: CaptureStatus, external: Bool = false) {
        wakeDns = s.tun?.wakeDns.map { ReasonText.text($0.code, $0.params, message: $0.code.rawValue) }
        systemProxy = Way(on: s.desired.systemProxy, matches: s.actual.systemProxy == s.desired.systemProxy)
        tun = Way(on: s.desired.tun, matches: s.actual.tun == s.desired.tun)
        let matches = systemProxy.matches && tun.matches
        let known = s.code != nil || s.reason != nil
        reason = matches || !known ? nil : s.reasonText
        reasonHelp = matches ? nil : s.reasonHelp
        tag = matches ? nil : Self.tag(s, external: external)
    }

    /// The reason and the English it came from, a line each, for a tooltip.
    public var help: String? {
        let lines = [reason, reasonHelp, wakeDns].compactMap { $0 }
        return lines.isEmpty ? nil : lines.joined(separator: "\n")
    }

    /// The switches that are on: `系统代理`, `TUN`, `系统代理和 TUN`, or `关`.
    public static func label(systemProxy: Bool, tun: Bool) -> String {
        switch (systemProxy, tun) {
        case (true, true): L("系统代理和 TUN")
        case (true, false): TextTable.text(.word, "capture_way.system_proxy")
        case (false, true): "TUN"
        case (false, false): TextTable.text(.word, "switch.off")
        }
    }

    public static func label(_ d: CaptureSettings) -> String { label(systemProxy: d.systemProxy, tun: d.tun) }

    /// What the system shows; nil when either way could not be read.
    public static func label(_ a: CaptureActual) -> String? {
        guard let systemProxy = a.systemProxy, let tun = a.tun else { return nil }
        return label(systemProxy: systemProxy, tun: tun)
    }

    /// TUN first, as the kernel reports them.
    static func tag(_ s: CaptureStatus, external: Bool) -> String {
        if s.actual.tun != s.desired.tun {
            guard s.actual.tun != nil else { return L("无法读取") }
            guard s.desired.tun else { return L("TUN 未撤下") }
            guard let tun = s.tun else { return L("TUN 未开") }
            if tun.interfacePresent == false { return L("网卡缺失") }
            if !(tun.routesMissing ?? []).isEmpty { return L("路由缺失") }
            return external ? TextTable.text(.reason, "capture.external_change") : L("不一致")
        }
        if s.actual.systemProxy != s.desired.systemProxy {
            guard s.actual.systemProxy != nil else { return L("无法读取") }
            guard s.desired.systemProxy else { return L("代理未撤下") }
            // The proxy settings no longer point at Rivulet: someone else changed them.
            if s.systemProxy?.owned == false || external { return TextTable.text(.reason, "capture.external_change") }
            return L("未生效")
        }
        return L("不一致")
    }
}
