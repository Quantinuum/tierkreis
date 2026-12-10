//! Configuration and execution for a fixed QDMI 1.4 device.

use serde::{Deserialize, Serialize};

#[cfg(all(feature = "qdmi", target_os = "linux"))]
mod execute;

#[cfg(all(feature = "qdmi", target_os = "linux"))]
pub use execute::{QdmiExecutor, QdmiPayload, QdmiProgramFormat};

/// Configuration for an executor targeting one device in the linked QDMI driver.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QdmiExecutorConfig {
    /// Stable device identifier advertised by the QDMI driver.
    pub device_id: String,
    /// Status polling interval in seconds. Defaults to one second.
    #[serde(default = "default_poll_interval_secs")]
    pub poll_interval_secs: u64,
    /// Name of the environment variable holding the optional session token.
    pub token_env: Option<String>,
}

const fn default_poll_interval_secs() -> u64 {
    1
}
