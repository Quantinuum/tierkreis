/*!
Handling of project configuration files.
Discovery and (de)serialization of the [`RuntimeConfig`](crate::runtime::RuntimeConfig)
from a TOML file on disk.
*/
use std::{
    env,
    env::home_dir,
    ffi::OsString,
    path::{Path, PathBuf},
};

use miette::{Context, IntoDiagnostic};

use crate::runtime::RuntimeConfig;

/// Override env var for tierkreis home directory
pub const TKR_HOME_ENV_VAR: &str = "TKR_HOME";
/// Override env var for toml file
pub const CONFIG_ENV_VAR: &str = "TKR_CONFIG";
/// Override env var for profile.
pub const TKR_PROFILE_VAR: &str = "TKR_PROFILE";
/// Legacy env var for profile.
pub const TKR_ENV_VAR: &str = "TKR_ENV";
/// Environment variable containing additional resource profile search paths.
const RESOURCE_PATH_ENV_VAR: &str = "TKR_RESOURCE_PATH";
// Override env var for sqlite connection.
const DATABASE_URL_ENV_VAR: &str = "DATABASE_URL";

/// Default file name
pub const CONFIG_FILE_NAME: &str = "tierkreis.toml";
/// Name of the directory containing resource profiles.
const RESOURCE_PROFILES_DIR_NAME: &str = "resource_profiles";
/// Name of the temporary files directory under the Tierkreis home directory.
pub const TMP_DIR_NAME: &str = "tmp";
/// Name of the default file asset storage directory under the Tierkreis home directory.
pub const ASSETS_DIR_NAME: &str = "assets";
/// Name of the default state storage directory under the Tierkreis home directory.
pub const STATE_DIR_NAME: &str = "state";
/// Default state file name
pub const STATE_FILE_NAME: &str = "state.sqlite";

/// Resolve the tierkreis home directory
#[must_use]
pub fn tierkreis_home_dir() -> PathBuf {
    resolve_tierkreis_home_dir(env::var_os(TKR_HOME_ENV_VAR), home_dir())
}

fn resolve_tierkreis_home_dir(tkr_home: Option<OsString>, user_home: Option<PathBuf>) -> PathBuf {
    if let Some(tkr_home) = tkr_home
        && !tkr_home.is_empty()
    {
        PathBuf::from(tkr_home)
    } else if let Some(user_home) = user_home {
        user_home.join(".tierkreis")
    } else {
        "/tmp/tierkreis".into()
    }
}

/// Returns the asset directory
#[must_use]
pub fn asset_dir() -> PathBuf {
    tierkreis_home_dir().join(ASSETS_DIR_NAME)
}

/// Resolve the sqlite url, searching:
///
/// 1. The `DATABASE_URL` environment variable.
/// 2. The configured url in the project config.
/// 3. The old default location if it exists.
/// 4. The new default location.
///
#[must_use]
pub fn sqlite_url() -> String {
    if let Ok(from_env) = env::var(DATABASE_URL_ENV_VAR)
        && !from_env.is_empty()
    {
        from_env
    } else if let Some(config_path) = discover_config_path()
        && config_path.is_file()
        && let Ok(config) = RuntimeConfig::from_file(&config_path)
        && let Some(from_config) = config.sqlite_url()
        && !from_config.is_empty()
    {
        from_config
    } else {
        default_sqlite_file_path()
    }
}

// Constructs the default sqlite file path
#[must_use]
fn default_sqlite_file_path() -> String {
    if let old_default_path = tierkreis_home_dir().join(STATE_FILE_NAME)
        && old_default_path.is_file()
    {
        old_default_path.to_string_lossy().into_owned()
    } else {
        tierkreis_home_dir()
            .join(STATE_DIR_NAME)
            .join(STATE_FILE_NAME)
            .to_string_lossy()
            .into_owned()
    }
}

/// Build the resource profile search roots from project, runtime, and environment settings.
pub(crate) fn resource_profile_search_paths(configured_paths: &[PathBuf]) -> Vec<PathBuf> {
    let project_root = discover_config_path()
        .and_then(|path| path.parent().map(PathBuf::from))
        .or_else(|| env::current_dir().ok());
    let mut roots = Vec::new();
    if let Some(project_root) = &project_root {
        roots.push(project_root.join(RESOURCE_PROFILES_DIR_NAME));
    }
    roots.extend(configured_paths.iter().map(|path| match &project_root {
        Some(root) if path.is_relative() => root.join(path),
        _ => path.clone(),
    }));
    roots.push(tierkreis_home_dir());
    if let Some(paths) = env::var_os(RESOURCE_PATH_ENV_VAR) {
        roots.extend(env::split_paths(&paths));
    }
    roots
}

/// Locate a `RuntimeConfig` TOML file, searching:
///
/// 1. The path in the [`CONFIG_ENV_VAR`] environment variable.
/// 2. [`CONFIG_FILE_NAME`] in the current directory or an ancestor directory.
/// 3. The canonical location returned by [`canonical_config_path`].
///
/// Returns `None` if no config file exists at any of these locations.
#[must_use]
pub fn discover_config_path() -> Option<PathBuf> {
    if let Ok(path) = env::var(CONFIG_ENV_VAR) {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }

    if let Ok(cwd) = env::current_dir()
        && let Some(path) = find_in_ancestors(&cwd, CONFIG_FILE_NAME)
    {
        return Some(path);
    }

    let default = tierkreis_home_dir().join(CONFIG_FILE_NAME);
    default.is_file().then_some(default)
}

/// Create the default Tierkreis directories (`~/.tierkreis` and its `tmp` and
/// `assets` subdirectories) if they do not already exist.
///
/// # Errors
///
/// Returns an error if any of the directories cannot be created.
pub fn create_default_directories() -> miette::Result<()> {
    let home = tierkreis_home_dir();
    for dir in [
        home.join(TMP_DIR_NAME),
        home.join(ASSETS_DIR_NAME),
        home.join(STATE_DIR_NAME),
    ] {
        std::fs::create_dir_all(&dir)
            .into_diagnostic()
            .wrap_err_with(|| format!("Failed to create directory at {}", dir.display()))?;
    }
    Ok(())
}

/// Write a default [`RuntimeConfig`] to the canonical config file location
/// (`~/.tierkreis/tierkreis.toml`) if one does not already exist there.
///
/// Returns the path to the config file, whether or not it was just created.
///
/// # Errors
///
/// Returns an error if the directory or file cannot be created, or if the
/// default config cannot be serialized.
pub fn create_default_config(config_path: Option<PathBuf>) -> miette::Result<PathBuf> {
    let path = config_path.unwrap_or_else(|| tierkreis_home_dir().join(CONFIG_FILE_NAME));
    if !path.is_file() {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .into_diagnostic()
                .wrap_err_with(|| format!("Failed to create directory at {}", parent.display()))?;
        }
        let toml_str = RuntimeConfig::default().to_toml_string()?;
        std::fs::write(&path, toml_str)
            .into_diagnostic()
            .wrap_err_with(|| format!("Failed to write default config at {}", path.display()))?;
    }
    Ok(path)
}

/// Walk up from `start`, looking for a file named `name` in each directory.
fn find_in_ancestors(start: &Path, name: &str) -> Option<PathBuf> {
    let mut dir = Some(start);
    while let Some(d) = dir {
        let candidate = d.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
        dir = d.parent();
    }
    None
}

impl RuntimeConfig {
    /// Load the runtime config from the file found by [`discover_config_path`],
    /// falling back to [`RuntimeConfig::default`] if no config file is found.
    ///
    /// # Errors
    ///
    /// Returns an error if a config file is found but cannot be read or parsed.
    pub fn load() -> miette::Result<Self> {
        if let Some(path) = discover_config_path() {
            Self::from_file(&path)
        } else {
            tracing::warn!("No config file found, using default configuration.");
            Ok(Self::default())
        }
    }

    /// Read and parse a `RuntimeConfig` from the TOML file at `path`.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be read or its contents are not a
    /// valid `RuntimeConfig` TOML document.
    pub fn from_file(path: &Path) -> miette::Result<Self> {
        let contents = std::fs::read_to_string(path)
            .into_diagnostic()
            .wrap_err_with(|| format!("Failed to read config file at {}", path.display()))?;
        let mut config = Self::from_toml_str(&contents)
            .wrap_err_with(|| format!("Failed to parse config file at {}", path.display()))?;
        config.set_config_path(path);
        Ok(config)
    }

    /// Parse a `RuntimeConfig` from a TOML string.
    ///
    /// # Errors
    ///
    /// Returns an error if `contents` is not a valid `RuntimeConfig` TOML document.
    pub fn from_toml_str(contents: &str) -> miette::Result<Self> {
        let mut config: Self = toml::from_str(contents).into_diagnostic()?;

        let default_url = default_sqlite_file_path();
        if config.set_default_sqlite_url(default_url.clone()) {
            tracing::warn!(
                "Persistent SQLite runtime state has no configured URL; using the default database path: {}",
                default_url
            );
        }

        Ok(config)
    }

    /// Serialize this `RuntimeConfig` to a pretty-printed TOML string.
    ///
    /// # Errors
    ///
    /// Returns an error if the config cannot be represented as TOML.
    pub fn to_toml_string(&self) -> miette::Result<String> {
        toml::to_string_pretty(self).into_diagnostic()
    }
}

#[cfg(test)]
mod tests {
    use std::{
        ffi::OsString,
        io::{self, Write},
        path::PathBuf,
        sync::{Arc, Mutex},
    };

    use crate::runtime::RuntimeConfig;
    use tracing_subscriber::{fmt::MakeWriter, layer::SubscriberExt};

    use super::{default_sqlite_file_path, resolve_tierkreis_home_dir};

    #[derive(Clone)]
    struct CapturingWriter(Arc<Mutex<Vec<u8>>>);

    impl Write for CapturingWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for CapturingWriter {
        type Writer = Self;

        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    #[test]
    fn tierkreis_home_prefers_tkr_home() {
        let home = resolve_tierkreis_home_dir(
            Some(OsString::from("/tmp/test-tierkreis")),
            Some(PathBuf::from("/Users/tester")),
        );

        assert_eq!(home, PathBuf::from("/tmp/test-tierkreis"));
    }

    #[test]
    fn tierkreis_home_uses_user_home_when_tkr_home_is_missing_or_empty() {
        let expected = PathBuf::from("/Users/tester/.tierkreis");
        let user_home = Some(PathBuf::from("/Users/tester"));

        assert_eq!(
            resolve_tierkreis_home_dir(None, user_home.clone()),
            expected
        );
        assert_eq!(
            resolve_tierkreis_home_dir(Some(OsString::new()), user_home),
            expected
        );
    }

    #[test]
    fn tierkreis_home_uses_tmp_fallback_without_any_home() {
        assert_eq!(
            resolve_tierkreis_home_dir(None, None),
            PathBuf::from("/tmp/tierkreis")
        );
    }

    #[test]
    fn empty_sqlite_url_is_replaced_and_warns_before_runtime_creation() {
        let default_config = RuntimeConfig::default()
            .to_toml_string()
            .expect("Failed to serialize default config to TOML");
        let toml_with_empty_url = default_config
            .lines()
            .map(|line| {
                if line.starts_with("url = ") {
                    "url = \"\""
                } else {
                    line
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let output = Arc::new(Mutex::new(Vec::new()));
        let subscriber = tracing_subscriber::registry().with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(CapturingWriter(output.clone())),
        );

        let config = tracing::subscriber::with_default(subscriber, || {
            RuntimeConfig::from_toml_str(&toml_with_empty_url)
                .expect("Failed to parse config with an empty SQLite URL")
        });

        assert_eq!(config.sqlite_url(), Some(default_sqlite_file_path()));
        let output = String::from_utf8(output.lock().unwrap().clone())
            .expect("Warning output should be valid UTF-8");
        assert!(output.contains("Persistent SQLite runtime state has no configured URL"));
        assert!(output.contains(&default_sqlite_file_path()));
    }

    #[test]
    fn configured_sqlite_url_is_not_overwritten() {
        let configured_url = "/tmp/configured-tierkreis.sqlite";
        let default_config = RuntimeConfig::default()
            .to_toml_string()
            .expect("Failed to serialize default config to TOML");
        let toml_with_configured_url = default_config
            .lines()
            .map(|line| {
                if line.starts_with("url = ") {
                    format!("url = \"{configured_url}\"")
                } else {
                    line.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");

        let config = RuntimeConfig::from_toml_str(&toml_with_configured_url)
            .expect("Failed to parse config with a configured SQLite URL");

        assert_eq!(config.sqlite_url(), Some(configured_url.to_string()));
    }

    #[test]
    fn default_config_round_trips_through_toml_file() {
        let config = RuntimeConfig::default();
        let toml_str = config
            .to_toml_string()
            .expect("Failed to serialize default config to TOML");
        let parsed_config = RuntimeConfig::from_toml_str(&toml_str)
            .expect("Failed to parse TOML string back to config");
        assert_eq!(config, parsed_config);
    }
}
