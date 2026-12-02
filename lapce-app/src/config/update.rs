use lapce_core::meta;
use serde::{Deserialize, Serialize};

/// The release channel an installation follows.
///
/// The channel used to be whatever the binary was compiled as (`meta::RELEASE`), so a build
/// could only ever see its own line of releases. It is configuration now: a stable build can
/// follow the nightlies, and a nightly build can go back to stable. A debug build still never
/// updates — `update::tracking_channel` enforces that, because a debug build has no release to
/// install in the first place.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    #[default]
    Stable,
    Nightly,
}

impl UpdateChannel {
    /// The release type the rest of the updater speaks, for the one place that needs it.
    pub fn release_type(self) -> meta::ReleaseType {
        match self {
            UpdateChannel::Stable => meta::ReleaseType::Stable,
            UpdateChannel::Nightly => meta::ReleaseType::Nightly,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub struct UpdateConfig {
    /// `stable` or `nightly`; absent in older settings files, which follow stable.
    #[serde(default)]
    pub channel: UpdateChannel,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_channel_is_configuration_and_defaults_to_stable() {
        let parsed: UpdateConfig =
            serde_json::from_str(r#"{"channel":"nightly"}"#).unwrap();
        assert_eq!(parsed.channel, UpdateChannel::Nightly);

        // A settings file written before this section existed follows stable.
        let older: UpdateConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(older.channel, UpdateChannel::Stable);
    }
}
