import Foundation
import RivuletControl

/// Endpoints written into the sample's configuration and taken out of it, and the login of a
/// Tailscale one.
extension SampleKernel {
    /// Writes a patch that is about endpoints alone; nil for any other.
    func changeEndpoints(_ patch: WritePatch, in view: ConfigView) -> (any Sendable)? {
        guard let ops = patch.patch.flatMap(ConfigText.parse)?.arrayValue, !ops.isEmpty,
              ops.allSatisfy({ $0["section"]?.stringValue == "endpoints" }) else { return nil }
        var view = view
        var states = response(Methods.tailscaleStatus.name, as: [TailscaleStatus].self) ?? []
        for op in ops {
            guard let name = op["name"]?.stringValue else { return nil }
            let value = op["op"]?.stringValue == "remove" ? nil : op["value"]
            view.config = Self.with(value, endpoint: name, view.config)
            view.file.config = Self.with(value, endpoint: name, view.file.config)
            if value == nil {
                states.removeAll { $0.name == name }
            } else if value?["type"]?.stringValue == "tailscale", !states.contains(where: { $0.name == name }) {
                states.append(TailscaleStatus(name: name, state: .needsLogin))
            }
        }
        respond(Methods.tailscaleStatus.name, with: states)
        let generation = put(view)
        push(.configApplied(ConfigChange(actor: patch.actor, generation: generation, source: .write)))
        return Version(generation: generation)
    }

    /// Gives the login page of the endpoint `name` its address; with ``logsIn``, somebody logs
    /// in there a little later.
    func askLogin(_ name: String) -> TailscaleStatus {
        let asked = TailscaleStatus(loginUrl: Self.tailscaleLogin.loginUrl, name: name, state: .needsLogin)
        tell(asked)
        guard logsIn else { return asked }
        Task { [weak self] in
            try? await Task.sleep(for: .seconds(4))
            guard let self, response(Methods.tailscaleStatus.name, as: [TailscaleStatus].self)?.contains(where: { $0.name == name }) == true else { return }
            tell(TailscaleStatus(
                name: name, node: TailscaleNode(addresses: ["100.64.0.7"], hostname: "iphone", name: "iphone.example.ts.net"), state: .running))
        }
        return asked
    }

    /// Answers from now on with a second Tailscale endpoint, in another tailnet.
    public func showTwoTailscales() {
        guard var view = response(Methods.configGet.name, as: ConfigView.self),
              var states = response(Methods.tailscaleStatus.name, as: [TailscaleStatus].self), var second = states.first else { return }
        second.name = "ts-2"
        second.peers = Array(second.peers.prefix(2))
        let entry: JSONValue = .object(["name": .string(second.name), "type": .string("tailscale")])
        view.config = Self.with(entry, endpoint: second.name, view.config)
        view.file.config = Self.with(entry, endpoint: second.name, view.file.config)
        states.append(second)
        respond(Methods.configGet.name, with: view)
        respond(Methods.tailscaleStatus.name, with: states)
    }

    private func tell(_ status: TailscaleStatus) {
        var states = response(Methods.tailscaleStatus.name, as: [TailscaleStatus].self) ?? []
        states.removeAll { $0.name == status.name }
        respond(Methods.tailscaleStatus.name, with: states + [status])
        push(.tailscaleStatus(TailscaleStatusUpdate(complete: true, loginUrl: status.loginUrl, name: status.name, node: status.node, state: status.state)))
    }

    private static func with(_ value: JSONValue?, endpoint name: String, _ config: JSONValue) -> JSONValue {
        guard case .object(var fields) = config else { return config }
        var endpoints = Profile.endpoints(config)
        if let i = endpoints.firstIndex(where: { Profile.name($0) == name }) {
            if let value { endpoints[i] = value } else { endpoints.remove(at: i) }
        } else if let value {
            endpoints.append(value)
        }
        fields["endpoints"] = endpoints.isEmpty ? nil : .array(endpoints)
        return .object(fields)
    }
}
