use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use lapce_core::{directory::Directory, meta};
use serde::Deserialize;

use crate::config::update::UpdateChannel;

#[derive(Clone, Deserialize, Debug)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub target_commitish: String,
    pub assets: Vec<ReleaseAsset>,
    #[serde(skip)]
    pub version: String,
}

#[derive(Clone, Deserialize, Debug)]
pub struct ReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
}

/// The `owner/repo` whose releases the updater reads.
///
/// `None` keeps the updater inert: until Cubiculumcode publishes its own signed
/// releases the only feed it could reach is the upstream Lapce repository, which would
/// have installed a different product over this one. Turning this on is the step
/// `docs/update-channel.md` waits for, and it is deliberately separate from the channel
/// below: which releases are asked for is configuration, not a build flag.
const UPDATE_FEED: Option<&str> = None;

/// The channel this build updates from, or `None` when it cannot update itself.
///
/// `build` is the channel the binary was compiled as; `configured` is what the user chose
/// in `[update] channel`. A debug build never updates whatever the setting says — it has
/// no release to install. Otherwise the setting wins, so a stable build can follow the
/// nightlies and a nightly build can return to stable.
pub fn tracking_channel(
    build: meta::ReleaseType,
    configured: UpdateChannel,
) -> Option<UpdateChannel> {
    match build {
        meta::ReleaseType::Debug => None,
        _ => Some(configured),
    }
}

/// The release endpoint the feed is asked about for a channel.
///
/// A nightly release has no version tag of its own, only the rolling `nightly` tag, so the
/// two channels are not interchangeable URLs.
fn release_url(feed: &str, channel: UpdateChannel) -> String {
    match channel {
        UpdateChannel::Nightly => {
            format!("https://api.github.com/repos/{feed}/releases/tags/nightly")
        }
        UpdateChannel::Stable => {
            format!("https://api.github.com/repos/{feed}/releases/latest")
        }
    }
}

/// The version a release installs, derived from its tag.
///
/// A nightly release has no version tag, only a commit, so its version is the
/// package version plus that commit. `get(..7)` keeps a short or empty
/// `target_commitish` from panicking the updater thread.
fn release_version(tag_name: &str, target_commitish: &str) -> String {
    match tag_name {
        "nightly" => format!(
            "{}+Nightly.{}",
            env!("CARGO_PKG_VERSION"),
            target_commitish.get(..7).unwrap_or(target_commitish)
        ),
        _ => tag_name.strip_prefix('v').unwrap_or(tag_name).to_owned(),
    }
}

/// The version to offer when `release` is a build this one should move to.
///
/// Both callers used to answer this with string inequality against
/// `meta::VERSION`, so an *older* release counted as an update and a nightly
/// release counted as an update over a stable build of the same version. A
/// release is an update only when it belongs to this build's channel and sorts
/// above the running version; a debug build never updates itself.
pub fn update_version(
    release: &ReleaseInfo,
    current: &str,
    channel: meta::ReleaseType,
) -> Option<String> {
    let nightly_channel = match channel {
        meta::ReleaseType::Debug => return None,
        meta::ReleaseType::Stable => false,
        meta::ReleaseType::Nightly => true,
    };
    if release.version.contains("+Nightly.") != nightly_channel {
        return None;
    }
    if release.version == current {
        return None;
    }
    if nightly_channel {
        // Two nightlies share a base version and differ only by commit, which
        // semver precedence ignores, so inequality is the whole test.
        return Some(release.version.clone());
    }
    let newer = match (
        semver::Version::parse(&release.version),
        semver::Version::parse(current),
    ) {
        (Ok(release), Ok(current)) => {
            release.cmp_precedence(&current) == std::cmp::Ordering::Greater
        }
        // A tag that is not a version cannot be ordered; only equality can be
        // decided, and that was ruled out above.
        _ => false,
    };
    newer.then(|| release.version.clone())
}

/// Ask the feed for the release this installation tracks.
///
/// `channel` comes from [`tracking_channel`], so a stable build configured for nightlies
/// reads the nightly tag rather than the latest stable release.
pub fn get_latest_release(channel: UpdateChannel) -> Result<ReleaseInfo> {
    let Some(feed) = UPDATE_FEED else {
        return Err(anyhow!("no update feed configured"));
    };

    let resp =
        lapce_proxy::get_url(&release_url(feed, channel), Some("Cubiculumcode"))?;
    if !resp.status().is_success() {
        return Err(anyhow!("get release info failed {}", resp.text()?));
    }
    let mut release: ReleaseInfo = serde_json::from_str(&resp.text()?)?;

    let version = release_version(&release.tag_name, &release.target_commitish);
    release.version = version;

    Ok(release)
}

/// The release asset for this target. Keep these names in sync with
/// `.github/workflows/release.yml`; the Linux archives use the Cubiculumcode prefix.
fn release_asset_name(
    os: &str,
    arch: &str,
    portable: bool,
) -> Result<&'static str> {
    match os {
        "macos" => Ok("Cubiculumcode-macos.dmg"),
        "linux" => match arch {
            "aarch64" => Ok("cubiculumcode-linux-arm64.tar.gz"),
            "x86_64" => Ok("cubiculumcode-linux-amd64.tar.gz"),
            _ => Err(anyhow!("arch not supported")),
        },
        "windows" if portable => Ok("Cubiculumcode-windows-portable.zip"),
        "windows" => Ok("Cubiculumcode-windows.msi"),
        _ => Err(anyhow!("os not supported")),
    }
}

pub fn download_release(release: &ReleaseInfo) -> Result<PathBuf> {
    let dir =
        Directory::updates_directory().ok_or_else(|| anyhow!("no directory"))?;
    let name = release_asset_name(
        std::env::consts::OS,
        std::env::consts::ARCH,
        cfg!(feature = "portable"),
    )?;
    let file_path = dir.join(name);

    for asset in &release.assets {
        if asset.name == name {
            let mut resp = lapce_proxy::get_url(&asset.browser_download_url, None)?;
            if !resp.status().is_success() {
                return Err(anyhow!("download file error {}", resp.text()?));
            }
            let mut out = std::fs::File::create(&file_path)?;
            resp.copy_to(&mut out)?;
            return Ok(file_path);
        }
    }

    Err(anyhow!("can't download release"))
}

#[cfg(target_os = "macos")]
pub fn extract(src: &Path, process_path: &Path) -> Result<PathBuf> {
    let info = dmg::Attach::new(src).with()?;
    let dest = process_path.parent().ok_or_else(|| anyhow!("no parent"))?;
    let dest = if dest.file_name().and_then(|s| s.to_str()) == Some("MacOS") {
        dest.parent().unwrap().parent().unwrap().parent().unwrap()
    } else {
        dest
    };
    std::fs::remove_dir_all(dest.join("Cubiculumcode.app"))?;
    fs_extra::copy_items(
        &[info.mount_point.join("Cubiculumcode.app")],
        dest,
        &fs_extra::dir::CopyOptions {
            overwrite: true,
            skip_exist: false,
            buffer_size: 64000,
            copy_inside: true,
            content_only: false,
            depth: 0,
        },
    )?;
    Ok(dest.join("Cubiculumcode.app"))
}

#[cfg(any(target_os = "linux", target_os = "freebsd", target_os = "openbsd"))]
pub fn extract(src: &Path, process_path: &Path) -> Result<PathBuf> {
    let tar_gz = std::fs::File::open(src)?;
    let tar = flate2::read::GzDecoder::new(tar_gz);
    let mut archive = tar::Archive::new(tar);
    let parent = src.parent().ok_or_else(|| anyhow::anyhow!("no parent"))?;
    archive.unpack(parent)?;
    std::fs::remove_file(process_path)?;
    std::fs::copy(parent.join("Cubiculumcode").join("cubiculumcode"), process_path)?;
    Ok(process_path.to_path_buf())
}

#[cfg(all(target_os = "windows", feature = "portable"))]
pub fn extract(src: &Path, process_path: &Path) -> Result<PathBuf> {
    let parent = src
        .parent()
        .ok_or_else(|| anyhow::anyhow!("src has no parent"))?;
    let dst_parent = process_path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("process_path has no parent"))?;

    {
        let mut archive = zip::ZipArchive::new(std::fs::File::open(src)?)?;
        archive.extract(parent)?;
    }

    // TODO(dbuga): instead of replacing the exe, run the msi installer for non-portable
    // TODO(dbuga): there's a very slight chance the user might end up with a backup file without a working .exe
    std::fs::rename(process_path, dst_parent.join("cubiculumcode.exe.bak"))?;
    std::fs::copy(parent.join("cubiculumcode.exe"), process_path)?;

    Ok(process_path.to_path_buf())
}

#[cfg(all(target_os = "windows", not(feature = "portable")))]
pub fn extract(src: &Path, _process_path: &Path) -> Result<PathBuf> {
    // We downloaded an uncompressed msi installer, nothing to extract.
    // On the other hand, we need to run this msi so pass its path back out.
    Ok(src.to_path_buf())
}

#[cfg(target_os = "macos")]
pub fn restart(path: &Path) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let _ = std::process::Command::new("open")
        .arg("-n")
        .arg(path)
        .arg("--args")
        .arg("-n")
        .exec();
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "freebsd", target_os = "openbsd"))]
pub fn restart(path: &Path) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let _ = std::process::Command::new(path).arg("-n").exec();
    Ok(())
}

#[cfg(all(target_os = "windows", feature = "portable"))]
pub fn restart(path: &Path) -> Result<()> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x00000008;
    let process_id = std::process::id();
    let path = path
        .to_str()
        .ok_or_else(|| anyhow!("can't get path to str"))?;
    std::process::Command::new("cmd")
        .raw_arg(format!(
            r#"/C taskkill /PID {process_id} & start "" "{path}""#
        ))
        .creation_flags(DETACHED_PROCESS)
        .spawn()?;
    Ok(())
}

#[cfg(all(target_os = "windows", not(feature = "portable")))]
pub fn restart(path: &Path) -> Result<()> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x00000008;
    let process_id = std::process::id();
    let path = path
        .to_str()
        .ok_or_else(|| anyhow!("can't get path to str"))?;

    let lapce_exe = std::env::current_exe()
        .map_err(|err| anyhow!("can't get path to exe").context(err))?;
    let lapce_exe = lapce_exe
        .to_str()
        .ok_or_else(|| anyhow!("can't convert exe path to str"))?;

    std::process::Command::new("cmd")
        .raw_arg(format!(
            r#"/C taskkill /PID {process_id} & msiexec /i "{path}" /qb & start "" "{lapce_exe}""#,
        ))
        .creation_flags(DETACHED_PROCESS)
        .spawn()?;
    Ok(())
}

#[cfg(all(target_os = "windows", feature = "portable"))]
pub fn cleanup() {
    // Clean up backup exe after an update
    if let Ok(process_path) = std::env::current_exe() {
        if let Some(dst_parent) = process_path.parent() {
            if let Err(err) = std::fs::remove_file(dst_parent.join("cubiculumcode.exe.bak"))
            {
                tracing::error!("{:?}", err);
            }
        }
    }
}

#[cfg(any(
    not(target_os = "windows"),
    all(target_os = "windows", not(feature = "portable"))
))]
pub fn cleanup() {
    // Nothing to do yet
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updater_assets_match_release_workflow_names() {
        assert_eq!(
            release_asset_name("linux", "x86_64", false).unwrap(),
            "cubiculumcode-linux-amd64.tar.gz"
        );
        assert_eq!(
            release_asset_name("linux", "aarch64", false).unwrap(),
            "cubiculumcode-linux-arm64.tar.gz"
        );
        assert_eq!(
            release_asset_name("macos", "aarch64", false).unwrap(),
            "Cubiculumcode-macos.dmg"
        );
        assert_eq!(
            release_asset_name("windows", "x86_64", false).unwrap(),
            "Cubiculumcode-windows.msi"
        );
        assert_eq!(
            release_asset_name("windows", "x86_64", true).unwrap(),
            "Cubiculumcode-windows-portable.zip"
        );
        assert!(release_asset_name("linux", "sparc", false).is_err());
    }

    fn release(tag: &str, commit: &str) -> ReleaseInfo {
        ReleaseInfo {
            tag_name: tag.to_owned(),
            target_commitish: commit.to_owned(),
            assets: Vec::new(),
            version: release_version(tag, commit),
        }
    }

    fn nightly(commit: &str) -> String {
        format!("{}+Nightly.{commit}", env!("CARGO_PKG_VERSION"))
    }

    #[test]
    fn a_stable_release_is_an_update_only_when_it_is_newer() {
        let newer = release("v0.4.1", "abc1234");
        assert_eq!(
            update_version(&newer, "0.4.0", meta::ReleaseType::Stable)
                .as_deref(),
            Some("0.4.1")
        );

        let same = release("v0.4.0", "abc1234");
        assert_eq!(
            update_version(&same, "0.4.0", meta::ReleaseType::Stable),
            None
        );

        // The old string comparison offered an update to an older release.
        let older = release("v0.3.9", "abc1234");
        assert_eq!(
            update_version(&older, "0.4.0", meta::ReleaseType::Stable),
            None
        );
    }

    #[test]
    fn a_nightly_release_is_not_an_update_for_a_stable_build() {
        let nightly_release = release("nightly", "abcdef1234");
        assert_eq!(
            update_version(&nightly_release, "0.4.0", meta::ReleaseType::Stable),
            None
        );
    }

    #[test]
    fn a_nightly_build_updates_to_a_different_commit() {
        let nightly_release = release("nightly", "bbbbbbb");
        assert_eq!(
            update_version(
                &nightly_release,
                &nightly("aaaaaaa"),
                meta::ReleaseType::Nightly
            )
            .as_deref(),
            Some(nightly("bbbbbbb").as_str())
        );
        assert_eq!(
            update_version(
                &nightly_release,
                &nightly("bbbbbbb"),
                meta::ReleaseType::Nightly
            ),
            None
        );
    }

    #[test]
    fn the_configured_channel_beats_the_build_channel() {
        assert_eq!(
            tracking_channel(meta::ReleaseType::Stable, UpdateChannel::Nightly),
            Some(UpdateChannel::Nightly)
        );
        assert_eq!(
            tracking_channel(meta::ReleaseType::Nightly, UpdateChannel::Stable),
            Some(UpdateChannel::Stable)
        );
        // A debug build has no release to install, whatever it is set to follow.
        assert_eq!(
            tracking_channel(meta::ReleaseType::Debug, UpdateChannel::Nightly),
            None
        );
        assert_eq!(
            tracking_channel(meta::ReleaseType::Debug, UpdateChannel::Stable),
            None
        );
    }

    #[test]
    fn a_nightly_channel_asks_for_the_nightly_tag() {
        assert_eq!(
            release_url("cubiculumcode/cubiculumcode", UpdateChannel::Nightly),
            "https://api.github.com/repos/cubiculumcode/cubiculumcode/releases/tags/nightly"
        );
        assert_eq!(
            release_url("cubiculumcode/cubiculumcode", UpdateChannel::Stable),
            "https://api.github.com/repos/cubiculumcode/cubiculumcode/releases/latest"
        );
    }

    #[test]
    fn a_debug_build_never_offers_an_update() {
        let newer = release("v9.9.9", "abc1234");
        assert_eq!(
            update_version(&newer, "0.4.0", meta::ReleaseType::Debug),
            None
        );
    }

    #[test]
    fn release_version_names_a_nightly_by_its_commit() {
        assert_eq!(release_version("v1.2.3", "abc1234"), "1.2.3");
        assert_eq!(
            release_version("nightly", "abcdef1234"),
            format!("{}+Nightly.abcdef1", env!("CARGO_PKG_VERSION"))
        );
        // A short commit used to be sliced out of range and panic.
        assert_eq!(release_version("nightly", "abc"), nightly("abc"));
        assert_eq!(release_version("nightly", ""), nightly(""));
    }
}
