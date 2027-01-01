import Foundation
import RivuletControl

/// Something the kernel reports with a reason code beside its English words.
public protocol KernelReason {
    var code: ReasonCode? { get }
    var params: [String: JSONValue]? { get }
    /// The kernel's English words, shown when the code is unknown and in the tooltip.
    var reasonMessage: String { get }
}

extension KernelReason {
    /// The words to show.
    public var reasonText: String { ReasonText.text(code, params, message: reasonMessage) }

    /// The kernel's English words for a tooltip, when they say more than what is shown.
    public var reasonHelp: String? {
        let m = reasonMessage
        return m.isEmpty || m == reasonText ? nil : m
    }
}

extension DiagnoseFailure: KernelReason { public var reasonMessage: String { message } }
extension DiagnoseEvent: KernelReason { public var reasonMessage: String { message } }
extension LatencyError: KernelReason { public var reasonMessage: String { message } }
extension CaptureStatus: KernelReason { public var reasonMessage: String { reason ?? "" } }
extension CaptureTunStatus: KernelReason { public var reasonMessage: String { reason ?? "" } }
extension FlowEnd: KernelReason { public var reasonMessage: String { error ?? "" } }
extension FlowEndInfo: KernelReason { public var reasonMessage: String { error ?? "" } }
extension FlowRejection: KernelReason { public var reasonMessage: String { reason } }
extension FlowRefusal: KernelReason { public var reasonMessage: String { reason } }
extension ConfigImportItem: KernelReason { public var reasonMessage: String { reason } }
extension ConfigImportGeoRule: KernelReason { public var reasonMessage: String { reason } }
extension RuleSetFailure: KernelReason { public var reasonMessage: String { error } }
extension RuleSetStatus: KernelReason { public var reasonMessage: String { error ?? "" } }
extension RuleSetUnavailable: KernelReason { public var reasonMessage: String { reason } }
extension ManagedFailure: KernelReason { public var reasonMessage: String { error } }
extension ManagedPending: KernelReason { public var reasonMessage: String { reason } }
extension SubscriptionStatus: KernelReason { public var reasonMessage: String { error ?? "" } }
extension Invalidation: KernelReason { public var reasonMessage: String { reason } }
extension OverlayInvalidation: KernelReason { public var reasonMessage: String { reason } }
extension TailscaleStatus: KernelReason { public var reasonMessage: String { error ?? "" } }
extension TaildropSending: KernelReason { public var reasonMessage: String { error ?? "" } }
extension ComponentError: KernelReason { public var reasonMessage: String { message } }
extension Rebuild: KernelReason { public var reasonMessage: String { reason } }
extension GroupSwitch: KernelReason { public var reasonMessage: String { reason.rawValue } }
extension ConfigDiagnostic: KernelReason {
    public var reasonMessage: String { path.isEmpty ? message : "\(path): \(message)" }
    /// For a place that shows the line itself: `值无效 · /nodes/0/server`.
    var place: String {
        ReasonText.text(code, params?.filter { $0.key != "line" }, message: reasonMessage)
    }
}
/// A skipped node: the English is the example line, so an unknown code falls back to the
/// reason's own words.
extension Skip: KernelReason { public var reasonMessage: String { Cleaning.skipReason(reason) } }
extension SubscriptionSkipped: KernelReason { public var reasonMessage: String { Cleaning.skipReason(reason) } }

extension RpcError {
    /// The words for a failed call: the table's phrase, with the kernel's English after it
    /// for the codes whose phrase alone does not say what to fix.
    public var reasonText: String {
        guard let reasonCode, let phrase = ReasonText.phrase(reasonCode, params ?? [:]) else {
            return code == ErrorCode.forbidden ? TextTable.text(.reason, "rpc.forbidden") : message
        }
        // What is wrong with a configuration is in its diagnostics; the message only says that it is.
        if reasonCode == .rpcInvalidConfig, let d = diagnostics.first {
            return L("%@：%@", phrase, d.reasonText)
        }
        switch reasonCode {
        case .rpcInvalidConfig, .rpcInvalidParams, .rpcInternal, .rpcInvalidRequest, .configInvalidValue, .overlayInvalid:
            return message.isEmpty ? phrase : L("%@：%@", phrase, message)
        default:
            return phrase
        }
    }

    /// The kernel's English words, when they say more than ``reasonText``.
    public var reasonHelp: String? {
        let m = diagnostics.first?.message ?? message
        return m.isEmpty || m == reasonText ? nil : m
    }

    /// What is wrong with a configuration, where the kernel says.
    var diagnostics: [ConfigDiagnostic] {
        guard let data, let json = try? JSONEncoder().encode(data) else { return [] }
        return (try? JSONDecoder().decode(InvalidConfig.self, from: json))?.diagnostics ?? []
    }
}
