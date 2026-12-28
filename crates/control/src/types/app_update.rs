use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// This installation's preference, independent of all profiles.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateSettings {
    /// Check when due while active and prefetch on computers or unmetered Wi-Fi.
    pub daily: bool,
}

/// State of the software update on this device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UpdatePhase {
    /// This build has no update feed.
    NoSource,
    /// This platform does not receive packages.
    Unsupported,
    /// The manifest endpoint returned HTTP 404.
    Unpublished,
    /// No result yet.
    Unchecked,
    /// Fetching and authenticating the manifest.
    Checking,
    /// The release matches this build.
    Current,
    /// A newer release is available.
    Available,
    /// Receiving or verifying a package.
    Downloading,
    /// The package passed verification.
    Ready,
    /// The last operation failed.
    Failed,
}

/// One signed release for this platform.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AppRelease {
    /// Release version, as three decimal components.
    pub version: String,
    /// Unix seconds.
    pub published: u64,
    /// Release notes, in brief.
    pub summary: String,
    /// Local file name without a directory.
    pub filename: String,
    /// Expected bytes.
    pub size: u64,
    /// Expected SHA-256 in lowercase hex.
    pub sha256: String,
    /// Minimum system requirement for the package.
    pub minimum_os: String,
}

/// Status returned by the update methods. Only a verified file has a path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AppUpdate {
    /// Current operation or result.
    pub phase: UpdatePhase,
    /// Automatic checks are enabled.
    pub daily: bool,
    /// Package bytes received, including a resumed prefix.
    pub downloaded: u64,
    /// Newer authenticated release, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<AppRelease>,
    /// Verified package on this device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Why the verified installer requires user interaction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
    /// What failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
