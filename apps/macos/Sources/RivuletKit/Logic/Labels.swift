import Foundation
import RivuletControl

/// Labels for modes and states, as the panel shows them. Protocol names come from the
/// configuration schema (`Catalog`).
public enum Labels {
    public static func mode(_ m: String) -> String {
        ["rule": TextTable.text(.word, "mode.rule"), "global": TextTable.text(.word, "mode.global"), "direct": TextTable.text(.word, "mode.direct")][m] ?? m
    }

    public static func tailscaleState(_ s: TailscaleState) -> String {
        switch s {
        case .starting: TextTable.text(.word, "tailscale_state.starting")
        case .needsLogin: TextTable.text(.word, "tailscale_state.needs_login")
        case .needsApproval: TextTable.text(.word, "tailscale_state.needs_approval")
        case .running: TextTable.text(.word, "tailscale_state.running")
        case .unknown(let v): v
        }
    }
}
