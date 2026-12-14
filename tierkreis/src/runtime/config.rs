use std::{
    collections::HashMap,
    env::temp_dir,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

#[cfg(unix)]
use crate::executor::qrmi::QrmiExecutorConfig;
use crate::{
    config::{TKR_ENV_VAR, TKR_PROFILE_VAR, asset_dir, resource_profile_search_paths, sqlite_url},
    executor::{commands::WorkerCommands, hpc::spec::HPCResourceSpec, nexus::NexusClientConfig},
    monitoring::LoggingConfig,
    resource_profiles::ResourceProfiles,
};

/// Configuration for the Tierkreis runtime.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RuntimeConfig {
    pub(super) asset_storage: HashMap<String, AssetStorageConfig>,
    pub(super) executors: HashMap<String, ExecutorConfig>,
    pub(super) runtime_state: RuntimeStateConfig,

    pub(super) default_storage_name: String,
    pub(super) default_executor_name: String,
    pub(super) logging_config: Option<LoggingConfig>,
    #[serde(default)]
    pub(super) resources: ResourceSettings,

    #[serde(skip)]
    pub(super) config_path: Option<PathBuf>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct ResourceSettings {
    pub(super) environment: Option<String>,
    #[serde(default)]
    pub(super) paths: Vec<PathBuf>,
}

impl ResourceSettings {
    pub(super) fn selected_profile(&self) -> Option<String> {
        self.environment
            .clone()
            .or_else(|| std::env::var(TKR_PROFILE_VAR).ok())
            .or_else(|| std::env::var(TKR_ENV_VAR).ok())
    }

    pub(super) fn load_profile(&self, profile: &str) -> miette::Result<ResourceProfiles> {
        ResourceProfiles::load(&resource_profile_search_paths(&self.paths), profile)
    }
}

impl RuntimeConfig {
    pub(crate) fn logging_config(&self) -> Option<&LoggingConfig> {
        self.logging_config.as_ref()
    }

    /// Select a deployment profile for this runtime configuration.
    #[must_use]
    pub fn with_profile(mut self, profile: String) -> Self {
        self.resources.environment = Some(profile);
        self
    }

    /// Override the configured logging level.
    pub fn set_log_level(&mut self, log_level: impl Into<String>) {
        let mut logging_config = self.logging_config.take().unwrap_or_default();
        logging_config.set_log_level(log_level);
        self.logging_config = Some(logging_config);
    }

    /// Returns the `RuntimeState` sqliteurl
    #[must_use]
    pub fn sqlite_url(&self) -> Option<String> {
        match &self.runtime_state {
            RuntimeStateConfig::Sqlite { memory: false, url } => url.clone(),
            _ => None,
        }
    }

    /// Setter for sqlite.uri configuration.
    pub(crate) fn set_default_sqlite_url(&mut self, default_url: String) -> bool {
        if let RuntimeStateConfig::Sqlite { memory: false, url } = &mut self.runtime_state
            && url.as_deref().is_none_or(str::is_empty)
        {
            *url = Some(default_url);
            true
        } else {
            false
        }
    }

    /// Accessor for `config_path`.
    pub(crate) fn config_path(&self) -> Option<&Path> {
        self.config_path.as_deref()
    }

    /// Record the source path for this configuration.
    pub(crate) fn set_config_path(&mut self, path: &Path) {
        self.config_path = Some(path.to_path_buf());
    }

    /// Construct a pre-defined config that keeps state in memory and uses temporary
    /// files to mediate with worker subprocesses.
    #[must_use]
    pub fn memory() -> Self {
        let asset_dir = temp_dir().join("tkr_temp_assets");
        Self {
            asset_storage: [
                ("memory".to_string(), AssetStorageConfig::Memory {}),
                (
                    "tempfile".to_string(),
                    AssetStorageConfig::File { asset_dir },
                ),
            ]
            .into_iter()
            .collect(),
            executors: [
                (
                    "memory".to_string(),
                    ExecutorConfig::Memory {
                        output_storage_name: "memory".to_string(),
                    },
                ),
                (
                    "subprocess".to_string(),
                    ExecutorConfig::Subprocess {
                        subprocess_storage_name: "tempfile".to_string(),
                        output_storage_name: "memory".to_string(),
                        worker_commands: WorkerCommands::new(),
                        max_concurrent_tasks: None,
                    },
                ),
            ]
            .into_iter()
            .collect(),
            runtime_state: RuntimeStateConfig::Memory {},
            default_storage_name: "memory".to_string(),
            default_executor_name: "memory".to_string(),
            logging_config: Some(LoggingConfig::default()),
            resources: ResourceSettings::default(),
            config_path: None,
        }
    }

    /// Construct a pre-defined config that keeps state in an sqlite database
    /// in memory and can only run built-in tasks that also run in memory.
    #[must_use]
    pub fn sqlite_memory() -> Self {
        let mut config = Self::memory();
        config.runtime_state = RuntimeStateConfig::Sqlite {
            memory: true,
            url: None,
        };
        config
    }
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            asset_storage: [
                ("memory".to_string(), AssetStorageConfig::Memory {}),
                (
                    "file".to_string(),
                    AssetStorageConfig::File {
                        asset_dir: asset_dir(),
                    },
                ),
            ]
            .into_iter()
            .collect(),
            executors: [
                (
                    "memory".to_string(),
                    ExecutorConfig::Memory {
                        output_storage_name: "memory".to_string(),
                    },
                ),
                (
                    "subprocess".to_string(),
                    ExecutorConfig::Subprocess {
                        subprocess_storage_name: "file".to_string(),
                        output_storage_name: "file".to_string(),
                        worker_commands: WorkerCommands::new(),
                        max_concurrent_tasks: None,
                    },
                ),
            ]
            .into_iter()
            .collect(),
            runtime_state: RuntimeStateConfig::Sqlite {
                memory: false,
                url: Some(sqlite_url()),
            },
            default_storage_name: "file".to_string(),
            default_executor_name: "subprocess".to_string(),
            logging_config: Some(LoggingConfig::default()),
            resources: ResourceSettings::default(),
            config_path: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub(super) enum AssetStorageConfig {
    Memory {},
    File { asset_dir: PathBuf },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub(super) enum ExecutorConfig {
    Memory {
        output_storage_name: String,
    },
    Subprocess {
        subprocess_storage_name: String,
        output_storage_name: String,
        max_concurrent_tasks: Option<usize>,
        #[serde(default)]
        worker_commands: HashMap<String, Vec<String>>,
    },
    Nexus {
        client_config: NexusClientConfig,
        output_storage_name: String,
    },
    #[cfg(unix)]
    Qrmi {
        config: QrmiExecutorConfig,
        output_storage_name: String,
    },
    Hpc {
        hpc_storage_name: String,
        output_storage_name: String,
        scheduler: HpcSchedulerConfig,
        poll_interval_secs: Option<u64>,
        resources: HPCResourceSpec,
        #[serde(default)]
        worker_commands: HashMap<String, Vec<String>>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum HpcSchedulerConfig {
    Pbs,
    Pjsub,
    Slurm,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub(super) enum RuntimeStateConfig {
    Memory {},
    Sqlite { memory: bool, url: Option<String> },
}
