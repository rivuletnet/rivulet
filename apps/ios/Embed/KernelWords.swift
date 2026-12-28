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
        let message = if case .Config? = error as? EmbedError { "这份配置用不了，请换一份，或在「配置」里修改" } else { "VPN 启动失败，请重试。多次失败时请重启手机。" }
        self.init(message, detail: kernelWords(error))
    }
}
