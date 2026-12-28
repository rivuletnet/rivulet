//! JSON-RPC errors and application-specific data.
use rivulet_config::Diagnostic;
use rivulet_core::reason::{Reason, ReasonCode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Standard JSON-RPC and Rivulet application error numbers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(i32)]
pub enum ErrorCode {
    /// Malformed JSON text.
    Parse = -32700,
    /// Invalid request envelope.
    InvalidRequest = -32600,
    /// Unknown method name.
    MethodNotFound = -32601,
    /// Parameters do not match the method.
    InvalidParams = -32602,
    /// Internal protocol or handler failure.
    Internal = -32603,
    /// Apply precondition failed.
    GenerationConflict = -32001,
    /// Configuration validation failed.
    InvalidConfig = -32002,
    /// Requested object does not exist.
    NotFound = -32003,
    /// Known operation unavailable on this daemon.
    Unsupported = -32004,
    /// A frame exceeded the configured bound.
    MessageTooLarge = -32005,
    /// The configuration file changed since the daemon last read or wrote
    /// it, so it is not edited; apply the file first.
    FileChanged = -32006,
    /// The caller's highest operation level does not allow the request.
    Forbidden = -32007,
    /// The paired device the request is for is not connected.
    Unreachable = -32008,
}

/// Data accompanying a failed generation precondition.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct GenerationConflict {
    /// Generation observed by the daemon.
    pub current_generation: u64,
}

/// Source location and message as returned by configuration validation.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ConfigDiagnostic {
    /// One-based line number.
    #[schemars(range(min = 1))]
    pub line: usize,
    /// One-based column number in Unicode scalar values.
    #[schemars(range(min = 1))]
    pub column: usize,
    /// JSON pointer to the offending value.
    pub path: String,
    /// Description of the problem.
    pub message: String,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Reason>,
}
/// Complete diagnostic list accompanying an invalid configuration error.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct InvalidConfig {
    /// Every diagnostic in the order emitted by rivulet-config.
    pub diagnostics: Vec<ConfigDiagnostic>,
}

/// Error object carried in a JSON-RPC response.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, thiserror::Error)]
#[error("RPC error {code}: {message}")]
pub struct RpcError {
    /// JSON-RPC error number.
    pub code: i32,
    /// Human-readable explanation.
    pub message: String,
    /// Structured details when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    /// Stable dotted reason identifier. The JSON-RPC `code` stays numeric.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<ReasonCode>,
    /// Named substitution values for the reason identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "rivulet_core::reason::params_schema")]
    pub params: Option<BTreeMap<String, Value>>,
}

impl RpcError {
    /// Creates an error without additional data.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        let reason = match code {
            ErrorCode::Parse => Some(Reason::rpc_parse()),
            ErrorCode::InvalidRequest => Some(Reason::rpc_invalid_request()),
            ErrorCode::MethodNotFound => Some(Reason::rpc_method_not_found()),
            ErrorCode::InvalidParams => Some(Reason::rpc_invalid_params()),
            ErrorCode::Internal => Some(Reason::rpc_internal()),
            ErrorCode::InvalidConfig => Some(Reason::rpc_invalid_config()),
            ErrorCode::GenerationConflict => None,
            ErrorCode::NotFound => Some(Reason::rpc_not_found()),
            ErrorCode::Unsupported => Some(Reason::rpc_unsupported()),
            ErrorCode::MessageTooLarge => Some(Reason::rpc_message_too_large()),
            ErrorCode::FileChanged => Some(Reason::rpc_file_changed()),
            ErrorCode::Forbidden => Some(Reason::rpc_forbidden()),
            ErrorCode::Unreachable => Some(Reason::rpc_unreachable()),
        };
        let mut error = Self {
            code: code as i32,
            message: message.into(),
            data: None,
            reason_code: None,
            params: None,
        };
        if let Some(reason) = reason {
            error = error.with_reason(reason);
        }
        error
    }

    /// Attaches a more specific reason for the same JSON-RPC error number.
    pub fn with_reason(mut self, reason: Reason) -> Self {
        self.reason_code = Some(reason.code);
        self.params = Some(reason.params);
        self
    }

    /// Without the credentials and the user's folder it quotes, as a paired
    /// device is told it.
    pub(crate) fn without_secrets(mut self) -> Self {
        use crate::paths::{hide_homes, hide_homes_in};
        use rivulet_config::secrets::{hide, hide_text};
        self.message = hide_homes_in(&hide_text(&self.message)).into_owned();
        let params = self.params.iter_mut().flat_map(BTreeMap::values_mut);
        for value in self.data.iter_mut().chain(params) {
            hide(value);
            hide_homes(value);
        }
        self
    }

    /// Reports the active generation after an optimistic concurrency conflict.
    pub fn generation_conflict(current_generation: u64) -> Self {
        Self {
            data: Some(
                serde_json::to_value(GenerationConflict { current_generation })
                    .expect("generation is JSON-serializable"),
            ),
            ..Self::new(
                ErrorCode::GenerationConflict,
                "Configuration generation conflict",
            )
        }
        .with_reason(Reason::rpc_generation_conflict(current_generation))
    }

    /// Preserves every source location and diagnostic from configuration validation.
    pub fn invalid_config(diagnostics: &[Diagnostic]) -> Self {
        Self {
            data: Some(
                serde_json::to_value(InvalidConfig {
                    diagnostics: diagnostics
                        .iter()
                        .map(|d| ConfigDiagnostic {
                            line: d.line,
                            column: d.column,
                            path: d.path.clone(),
                            message: d.message.clone(),
                            details: Some(d.reason()),
                        })
                        .collect(),
                })
                .expect("diagnostics are JSON-serializable"),
            ),
            ..Self::new(ErrorCode::InvalidConfig, "Invalid configuration")
        }
    }

    pub(crate) fn too_large() -> Self {
        Self::new(ErrorCode::MessageTooLarge, "Message too large")
    }
}
