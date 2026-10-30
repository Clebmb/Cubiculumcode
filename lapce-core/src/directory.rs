use std::path::{Path, PathBuf};
use std::sync::Once;

use directories::{BaseDirs, ProjectDirs};

use crate::meta::NAME;

/// Application name used before the rename to Pentacode. Anything found in the
/// legacy location is copied into the new one on first launch, so settings,
/// keymaps, themes and the workspace database survive the rebrand.
const LEGACY_NAME: &str = "Lapce";

static LEGACY_MIGRATION: Once = Once::new();

fn legacy_name() -> String {
    NAME.replacen("Pentacode", LEGACY_NAME, 1)
}

fn copy_dir_all(src: &Path, dst: &Path) {
    if let Err(err) = std::fs::create_dir_all(dst) {
        tracing::error!("failed to create {dst:?}: {err:?}");
        return;
    }

    let entries = match std::fs::read_dir(src) {
        Ok(entries) => entries,
        Err(err) => {
            tracing::error!("failed to read {src:?}: {err:?}");
            return;
        }
    };

    for entry in entries.flatten() {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir_all(&from, &to);
        } else if !to.exists() {
            if let Err(err) = std::fs::copy(&from, &to) {
                tracing::error!("failed to migrate {from:?}: {err:?}");
            }
        }
    }
}

/// Copy a directory tree over from the pre-rename location when the new one
/// doesn't exist yet. The legacy tree is left in place so an older install keeps
/// working and a failed migration can be retried.
fn migrate_legacy_dir(old: &Path, new: &Path) {
    if new.exists() || !old.exists() {
        return;
    }

    copy_dir_all(old, new);
    tracing::info!("Migrated legacy Lapce data from {old:?} to {new:?}");
}

pub struct Directory {}

impl Directory {
    pub fn home_dir() -> Option<PathBuf> {
        BaseDirs::new().map(|d| PathBuf::from(d.home_dir()))
    }

    #[cfg(not(feature = "portable"))]
    fn project_dirs() -> Option<ProjectDirs> {
        let dirs = ProjectDirs::from("dev", "pentacode", NAME)?;

        LEGACY_MIGRATION.call_once(|| {
            let legacy = legacy_name();
            if legacy == NAME {
                return;
            }
            let Some(old) = ProjectDirs::from("dev", "lapce", &legacy) else {
                return;
            };

            migrate_legacy_dir(old.config_dir(), dirs.config_dir());
            migrate_legacy_dir(old.data_dir(), dirs.data_dir());
            migrate_legacy_dir(old.data_local_dir(), dirs.data_local_dir());
        });

        Some(dirs)
    }

    /// Return path adjacent to pentacode executable when built as portable
    #[cfg(feature = "portable")]
    fn project_dirs() -> Option<ProjectDirs> {
        if let Ok(current_exe) = std::env::current_exe() {
            if let Some(parent) = current_exe.parent() {
                let legacy = parent.join("lapce-data");
                let dir = parent.join("pentacode-data");
                migrate_legacy_dir(&legacy, &dir);
                return ProjectDirs::from_path(dir);
            }
            unreachable!("Couldn't obtain current process parent path");
        }
        unreachable!("Couldn't obtain current process path");
    }

    // Get path of local data directory
    // Local data directory differs from data directory
    // on some platforms and is not transferred across
    // machines
    pub fn data_local_directory() -> Option<PathBuf> {
        match Self::project_dirs() {
            Some(dir) => {
                let dir = dir.data_local_dir();
                if !dir.exists() {
                    if let Err(err) = std::fs::create_dir_all(dir) {
                        tracing::error!("{:?}", err);
                    }
                }
                Some(dir.to_path_buf())
            }
            None => None,
        }
    }

    /// Get the path to logs directory
    /// Each log file is for individual application startup
    pub fn logs_directory() -> Option<PathBuf> {
        if let Some(dir) = Self::data_local_directory() {
            let dir = dir.join("logs");
            if !dir.exists() {
                if let Err(err) = std::fs::create_dir(&dir) {
                    tracing::error!("{:?}", err);
                }
            }
            Some(dir)
        } else {
            None
        }
    }

    /// Get the path to cache directory
    pub fn cache_directory() -> Option<PathBuf> {
        if let Some(dir) = Self::data_local_directory() {
            let dir = dir.join("cache");
            if !dir.exists() {
                if let Err(err) = std::fs::create_dir(&dir) {
                    tracing::error!("{:?}", err);
                }
            }
            Some(dir)
        } else {
            None
        }
    }

    /// Directory to store proxy executables used on local
    /// host as well, as ones uploaded to remote host when
    /// connecting
    pub fn proxy_directory() -> Option<PathBuf> {
        if let Some(dir) = Self::data_local_directory() {
            let dir = dir.join("proxy");
            if !dir.exists() {
                if let Err(err) = std::fs::create_dir(&dir) {
                    tracing::error!("{:?}", err);
                }
            }
            Some(dir)
        } else {
            None
        }
    }
    /// Get the path to the themes folder
    /// Themes are stored within as individual toml files
    pub fn themes_directory() -> Option<PathBuf> {
        if let Some(dir) = Self::data_local_directory() {
            let dir = dir.join("themes");
            if !dir.exists() {
                if let Err(err) = std::fs::create_dir(&dir) {
                    tracing::error!("{:?}", err);
                }
            }
            Some(dir)
        } else {
            None
        }
    }
    // Get the path to plugins directory
    // Each plugin has own directory that contains
    // metadata file and plugin wasm
    pub fn plugins_directory() -> Option<PathBuf> {
        if let Some(dir) = Self::data_local_directory() {
            let dir = dir.join("plugins");
            if !dir.exists() {
                if let Err(err) = std::fs::create_dir(&dir) {
                    tracing::error!("{:?}", err);
                }
            }
            Some(dir)
        } else {
            None
        }
    }

    // Config directory contain only configuration files
    pub fn config_directory() -> Option<PathBuf> {
        match Self::project_dirs() {
            Some(dir) => {
                let dir = dir.config_dir();
                if !dir.exists() {
                    if let Err(err) = std::fs::create_dir_all(dir) {
                        tracing::error!("{:?}", err);
                    }
                }
                Some(dir.to_path_buf())
            }
            None => None,
        }
    }

    pub fn local_socket() -> Option<PathBuf> {
        Self::data_local_directory().map(|dir| dir.join("local.sock"))
    }

    pub fn updates_directory() -> Option<PathBuf> {
        if let Some(dir) = Self::data_local_directory() {
            let dir = dir.join("updates");
            if !dir.exists() {
                if let Err(err) = std::fs::create_dir(&dir) {
                    tracing::error!("{:?}", err);
                }
            }
            Some(dir)
        } else {
            None
        }
    }

    pub fn queries_directory() -> Option<PathBuf> {
        if let Some(dir) = Self::config_directory() {
            let dir = dir.join("queries");
            if !dir.exists() {
                if let Err(err) = std::fs::create_dir(&dir) {
                    tracing::error!("{:?}", err);
                }
            }

            Some(dir)
        } else {
            None
        }
    }

    pub fn grammars_directory() -> Option<PathBuf> {
        if let Some(dir) = Self::data_local_directory() {
            let dir = dir.join("grammars");
            if !dir.exists() {
                if let Err(err) = std::fs::create_dir(&dir) {
                    tracing::error!("{:?}", err);
                }
            }

            Some(dir)
        } else {
            None
        }
    }
}
