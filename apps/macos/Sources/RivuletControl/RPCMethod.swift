import Foundation


/// A control method: its wire name, parameter and result types, and the operation
/// level it needs. The catalogue is generated into ``Methods``.
public struct RPCMethod<Params: Encodable & Sendable, Result: Decodable & Sendable>: Sendable {
    public let name: String
    public let level: Level

    public init(name: String, level: Level) {
        self.name = name
        self.level = level
    }
}

/// Error codes the daemon uses beside the JSON-RPC standard ones
/// (`crates/control/src/error.rs`), and the two the client raises itself.
public enum ErrorCode {
    public static let generationConflict: Int32 = -32001
    public static let invalidConfig: Int32 = -32002
    public static let notFound: Int32 = -32003
    public static let unsupported: Int32 = -32004
    public static let messageTooLarge: Int32 = -32005
    public static let fileChanged: Int32 = -32006
    /// The caller's operation level does not allow the method.
    public static let forbidden: Int32 = -32007
    public static let unreachable: Int32 = -32008
    /// Raised locally when no response arrives in time.
    public static let timeout: Int32 = -1
    /// Raised locally when the connection closes before the response.
    public static let disconnected: Int32 = -2
}

extension RpcError: Error, LocalizedError {
    public var errorDescription: String? { message }
}
