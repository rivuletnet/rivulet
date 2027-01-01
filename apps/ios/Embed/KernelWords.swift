import Foundation

/// What the kernel library says of a failure. Its generated error describes itself as a
/// Swift value (`Rivulet.EmbedError.Config(message: …)`), which is not for the user.
func kernelWords(_ error: any Error) -> String {
    switch error as? EmbedError {
    case .AlreadyRunning(let message), .Config(let message), .Start(let message): message
    // The control API's error object.
    case .Refused(let json):
        ((try? JSONSerialization.jsonObject(with: Data(json.utf8))) as? [String: Any])?["message"] as? String ?? json
    case nil: error.localizedDescription
    }
}

extension VPNFailure {
    /// The kernel did not start.
    init(kernel error: any Error) {
        let message = if case .Config? = error as? EmbedError {
            phoneText("Can’t use this configuration. Choose another one or edit it in Configuration.")
        } else {
            phoneText("VPN failed to start. Try again. If the problem persists, restart your phone.")
        }
        self.init(message, detail: kernelWords(error))
    }
}
