/*!
This module defines the [`FileAssetStorage`] struct which implements [`AssetStorage`]
by storing files in a single directory.
*/

use std::{
    fs::create_dir_all,
    ops::Not,
    path::{Path, PathBuf},
};

use futures::future::{BoxFuture, FutureExt};
use miette::{Context, IntoDiagnostic, miette};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncWriteExt},
};
use tracing::{Instrument, warn};

use crate::asset_storage::interface::{AssetKey, AssetKind, AssetStorage};
use crate::monitoring::{OperationTimer, record_io_bytes};

/// [`FileAssetStorage`] is an implementation of [`AssetStorage`] that stores
/// Assets in a single directory using file names derived from [`AssetKey`]s.
#[derive(Clone, Debug)]
pub struct FileAssetStorage {
    base_dir: PathBuf,
}

impl FileAssetStorage {
    /// Create a new [`FileAssetStorage`] backed by a folder define by `path`.
    ///
    /// # Errors
    ///
    /// Will return Err if the specified path does not exist and it cannot be
    /// created.
    pub fn try_new(path: &Path) -> miette::Result<Self> {
        if !path.exists() {
            warn!(
                "FileAssetStorage path not found at {}, creating directories",
                path.display()
            );
            create_dir_all(path).into_diagnostic()?;
        }
        Ok(Self {
            base_dir: path.canonicalize().into_diagnostic()?,
        })
    }

    fn location(&self, key: &AssetKey) -> PathBuf {
        self.base_dir.join(key.to_string())
    }
}

impl AssetStorage for FileAssetStorage {
    fn reserve(&self, key: &AssetKey) -> BoxFuture<'_, miette::Result<AssetKind>> {
        let location = self.location(key);
        async move {
            let _timer = OperationTimer::new("file", "reserve");
            tokio::fs::try_exists(&location)
                .await
                .into_diagnostic()
                .wrap_err_with(|| {
                    miette!(
                        "Could not determine whether file exists at location: {}",
                        location.display()
                    )
                })?
                .not()
                .then(|| AssetKind::File {
                    root: self.base_dir.clone(),
                })
                .ok_or_else(|| miette!("Asset already exists at location: {}", location.display()))
        }
        .instrument(tracing::info_span!("asset.file", operation = "reserve"))
        .boxed()
    }

    fn save(&self, key: &AssetKey, value: Vec<u8>) -> BoxFuture<'_, miette::Result<AssetKind>> {
        let location = self.location(key);
        async move {
            let _timer = OperationTimer::new("file", "save");
            let mut file = File::create(&location)
                .await
                .into_diagnostic()
                .wrap_err_with(|| {
                    miette!("Cannot save file at location: {}", location.display())
                })?;

            file.write_all(&value).await.into_diagnostic()?;
            file.flush().await.into_diagnostic()?;
            record_io_bytes("write", value.len());

            Ok(AssetKind::File {
                root: self.base_dir.clone(),
            })
        }
        .instrument(tracing::info_span!("asset.file", operation = "save"))
        .boxed()
    }

    fn load(&self, key: &AssetKey) -> BoxFuture<'_, miette::Result<Vec<u8>>> {
        let location = self.location(key);
        async move {
            let _timer = OperationTimer::new("file", "load");
            let mut file = File::open(&location)
                .await
                .into_diagnostic()
                .wrap_err_with(|| {
                    miette!("Cannot find file at location: {}", location.display())
                })?;

            let mut value = Vec::new();
            file.read_to_end(&mut value).await.into_diagnostic()?;
            record_io_bytes("read", value.len());

            Ok(value)
        }
        .instrument(tracing::info_span!("asset.file", operation = "load"))
        .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::FileAssetStorage;

    #[test]
    fn relative_storage_root_is_absolute() {
        let directory = tempfile::tempdir_in(".").expect("create test directory");
        let relative = directory
            .path()
            .strip_prefix(std::env::current_dir().expect("current directory"))
            .unwrap_or(directory.path());
        assert!(relative.is_relative());
        let storage = FileAssetStorage::try_new(relative).expect("create storage");
        assert!(storage.base_dir.is_absolute());
        assert_eq!(
            storage.base_dir,
            directory.path().canonicalize().expect("canonical root")
        );
    }
}
