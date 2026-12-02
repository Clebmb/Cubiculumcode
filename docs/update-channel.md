# Update channel

The updater (`lapce-app/src/update.rs`, `updater` feature) asks a release feed whether there is a
newer build of *Cubiculumcode* and, if so, downloads the asset for this target and restarts into
it. The feed is still switched off (`UPDATE_CHANNEL = None`): until Cubiculumcode publishes its own
signed releases, the only thing a feed could point at is the upstream Lapce repository, which would
install a different product over this one.

## What is in place

- **Asset names.** `release_asset_name` maps `(os, arch, portable)` to the names the release
  workflow publishes (`Cubiculumcode-windows.msi`, `cubiculumcode-linux-amd64.tar.gz`, ...).
- **Version derivation.** `release_version` turns a tag into the version that will be installed: a
  stable tag loses its `v`, and the `nightly` tag (which has no version, only a commit) becomes
  `{package version}+Nightly.{commit}`, truncated to seven characters. A short or empty
  `target_commitish` is kept as-is instead of being sliced out of range, which used to panic the
  updater thread.
- **One update decision.** `update_version(release, current, channel)` is the only answer to "is
  this release newer than this build?". The title bar's update badge/menu item and the
  `RestartToUpdate` command both call it. Before, both compared version strings for inequality,
  which showed an update when the feed carried an *older* release and when a stable build saw a
  nightly release of the same version.
  - debug builds never self-update;
  - a release belongs to a channel by its version: `+Nightly.` suffix means the nightly channel, so
    a stable build ignores nightly releases and a nightly build ignores stable ones;
  - stable builds compare semver precedence and need a strictly newer version;
  - two nightlies differ only by commit, which semver precedence ignores, so any differing nightly
    version counts as an update.

## The channel is configuration

`[update] channel` in `settings.toml` is `"stable"` (the default, and what a settings file written
before the key existed means) or `"nightly"`. `update::tracking_channel(build, configured)` is the
only place the two are combined:

- a debug build never updates, whatever the setting says — it has no release to install;
- otherwise the setting wins, so a stable build can follow nightlies and a nightly build can return
to stable.

Two things follow the resolved channel: `get_latest_release` asks the feed for the release of that
channel (the rolling `nightly` tag rather than the latest stable release), and the title bar's
badge/menu item decides with `update_version(..., channel)` against the live config. The feed is
read once when the updater thread starts, so a channel changed in a running window takes effect on
the next launch; the answer to an already fetched release is re-decided immediately.

## What is still missing

- A release feed that exists: signing and a published release with the assets above.
  `UPDATE_FEED` (an `owner/repo`) is the switch, and it also fixes the repository the updater
  reads, which is upstream Lapce today and must not be enabled against this product.
- The install path itself (MSI run, app restart, backup cleanup) has never been exercised; see
  the Phase 8 items in `STATUS.md`.

## Verification

- Unit tests cover the version derivation (including a short commit) and the update decision
  (newer, equal, older, nightly-vs-stable, nightly commit change, debug).
- The channel resolution is covered too: a configured channel beats the build channel, and a
  debug build tracks nothing. The feed URL for each channel is unit-tested (nightly tag vs latest).
- No live feed was queried: with `UPDATE_FEED` unset, `get_latest_release` returns an error and
  the menu reads "No update available". The download, extract and restart paths remain unobserved.
