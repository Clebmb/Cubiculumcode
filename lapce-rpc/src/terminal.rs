use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::counter::Counter;

#[derive(Eq, PartialEq, Hash, Copy, Clone, Debug, Serialize, Deserialize)]
pub struct TermId(pub u64);

impl TermId {
    pub fn next() -> Self {
        static TERMINAL_ID_COUNTER: Counter = Counter::new();
        Self(TERMINAL_ID_COUNTER.next())
    }
}

#[derive(Eq, PartialEq, Clone, Debug, Serialize, Deserialize, Default)]
pub struct TerminalProfile {
    pub name: String,
    pub command: Option<String>,
    pub arguments: Option<Vec<String>>,
    pub workdir: Option<url::Url>,
    pub environment: Option<HashMap<String, String>>,
    /// Stable identity of a shell across app launches. The terminal daemon keys the
    /// session by it, so a relaunch can reattach instead of spawning a new shell.
    #[serde(default)]
    pub session_key: Option<u64>,
}

impl TerminalProfile {
    /// Give a shell a random stable identity if it has none yet.
    pub fn ensure_session_key(&mut self) -> u64 {
        use std::hash::{BuildHasher, Hasher};
        *self.session_key.get_or_insert_with(|| {
            let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
            hasher.write_u32(std::process::id());
            // Never 0, which reads as "no key" in logs.
            hasher.finish() | 1
        })
    }
}
