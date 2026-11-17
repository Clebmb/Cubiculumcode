use std::path::{Path, PathBuf};
use std::sync::Once;

use directories::{BaseDirs, ProjectDirs};

use crate::meta::NAME;

/// Product names this directory tree has used before, newest first.
///
/// Anything found under one of them is copied into the current location on first launch,
/// so settings, keymaps, themes, the workspace database and the terminal layout survive a
/// rebrand. The legacy trees are deliberately left in place: an older build keeps
/// working, and a copy that fails can be retried on the next launch.
const LEGACY_PRODUCTS: [&str; 2] = ["Pentacode", "Lapce"];

static LEGACY_MIGRATION: Once = Once::new();

/// The build channel suffix in `NAME` is the same for every product name, so a legacy
/// name is the current one with its product part replaced
/// (`Cubiculumcode-Debug` → `Pentacode-Debug`).
fn legacy_name(product: &str) -> String {
    NAME.replacen("Cubiculumcode", product, 1)
}

/// The directory set a previous product name used.
///
/// The organization id has always been the lowercased product name, so the qualifier
/// follows it (`dev.pentacode`, `dev.lapce`).
fn legacy_project_dirs(product: &str) -> Option<ProjectDirs> {
    ProjectDirs::from("dev", &product.to_lowercase(), &legacy_name(product))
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
fn migrate_legacy_dir(old: &Path, new: &Path) -> bool {
    if new.exists() || !old.exists() {
        return false;
    }

    copy_dir_all(old, new);
    tracing::info!("Migrated legacy data from {old:?} to {new:?}");
    true
}

/// Copy the newest legacy tree that has anything into the current location.
///
/// The first product name with data wins and the rest are skipped: copying Lapce's
/// settings over the ones a user already replaced in Pentacode would resurrect the older
/// configuration.
fn migrate_from_legacy(dirs: &ProjectDirs) {
    for product in LEGACY_PRODUCTS {
        let Some(old) = legacy_project_dirs(product) else {
            continue;
        };
        let mut copied = migrate_legacy_dir(old.config_dir(), dirs.config_dir());
        copied |= migrate_legacy_dir(old.data_dir(), dirs.data_dir());
        copied |= migrate_legacy_dir(old.data_local_dir(), dirs.data_local_dir());
        if copied {
            return;
        }
    }
}

pub struct Directory {}

impl Directory {
    pub fn home_dir() -> Option<PathBuf> {
        BaseDirs::new().map(|d| PathBuf::from(d.home_dir()))
    }

    #[cfg(not(feature = "portable"))]
    fn project_dirs() -> Option<ProjectDirs> {
        let dirs = ProjectDirs::from("dev", "cubiculumcode", NAME)?;

        LEGACY_MIGRATION.call_once(|| migrate_from_legacy(&dirs));

        Some(dirs)
    }

    /// Return path adjacent to cubiculumcode executable when built as portable
    #[cfg(feature = "portable")]
    fn project_dirs() -> Option<ProjectDirs> {
        if let Ok(current_exe) = std::env::current_exe() {
            if let Some(parent) = current_exe.parent() {
                let dir = parent.join("cubiculumcode-data");
                for legacy in ["pentacode-data", "lapce-data"] {
                    if migrate_legacy_dir(&parent.join(legacy), &dir) {
                        break;
                    }
                }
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

#[cfg(test)]
mod tests {
    use super::{NAME, legacy_name};

    #[test]
    fn legacy_names_keep_the_build_channel() {
        // Only the product part of `NAME` changes between rebrands, so a legacy
        // directory is the current name with that part swapped and the channel kept.
        let channel = NAME.rsplit_once('-').map_or("", |(_, channel)| channel);
        assert_eq!(legacy_name("Pentacode"), format!("Pentacode-{channel}"));
        assert_eq!(legacy_name("Lapce"), format!("Lapce-{channel}"));
        assert_ne!(legacy_name("Lapce"), NAME);
    }
}
