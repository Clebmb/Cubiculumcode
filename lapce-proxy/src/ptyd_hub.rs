//! Bridges the terminal daemon into the proxy (see `docs/daemon.md`).
//!
//! A shell whose profile carries a `session_key` lives in the daemon under that key.
//! `open` reattaches when the daemon still holds the key and spawns otherwise; output
//! and exits are forwarded to the app exactly like output from a local PTY. The hub is
//! opt-in (`CUBICULUMCODE_PTYD=1`) and `connect_or_start` returns `None` when the daemon
//! cannot be reached, in which case the proxy owns PTYs itself as before.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use lapce_rpc::{
    core::CoreRpcHandler,
    terminal::{TermId, TerminalProfile},
};

use crate::{
    ptyd_client::DaemonClient,
    ptyd_proto::{Request, Response},
};

/// Wipes the app's grid and scrollback before a faithful replay, so text restored from
/// the saved snapshot is not drawn twice.
const CLEAR_BEFORE_REPLAY: &[u8] = b"\x1b[2J\x1b[3J\x1b[H";

pub struct DaemonHub {
    client: Mutex<DaemonClient>,
    keys: Arc<Mutex<HashMap<u64, TermId>>>,
    /// Keys the daemon already held when we connected, awaiting their first `open`.
    known: Mutex<HashSet<u64>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Off,
    /// Shells survive a crash or forced kill; a normal quit closes them.
    CloseOnQuit,
    /// Shells also survive a normal quit.
    Keep,
}

/// `CUBICULUMCODE_PTYD`: `0` off, `keep` keep shells on quit, anything else (or unset) the default.
pub fn mode() -> Mode {
    match std::env::var("CUBICULUMCODE_PTYD").as_deref() {
        Ok("0") => Mode::Off,
        Ok("keep") | Ok("1") => Mode::Keep,
        _ => Mode::CloseOnQuit,
    }
}

pub fn enabled() -> bool {
    mode() != Mode::Off
}

impl DaemonHub {
    /// Connect to the daemon, starting `cubiculumcode-ptyd` next to this executable if needed.
    pub fn connect_or_start(
        info_file: &Path,
        core_rpc: CoreRpcHandler,
    ) -> Option<Arc<Self>> {
        let mut client = DaemonClient::connect(info_file).or_else(|| {
            start_daemon(info_file)?;
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline {
                if let Some(client) = DaemonClient::connect(info_file) {
                    return Some(client);
                }
                thread::sleep(Duration::from_millis(100));
            }
            None
        })?;

        client.send(&Request::List).ok()?;
        let known = match client
            .responses()
            .recv_timeout(Duration::from_secs(2))
            .ok()?
        {
            Response::Terminals { ids } => ids.into_iter().collect(),
            _ => HashSet::new(),
        };

        let keys: Arc<Mutex<HashMap<u64, TermId>>> = Arc::default();
        let responses = client.responses().clone();
        let forward_keys = keys.clone();
        thread::spawn(move || {
            while let Ok(response) = responses.recv() {
                let lookup = |key: u64| forward_keys.lock().ok()?.get(&key).copied();
                match response {
                    Response::Replay { term_id, data } => {
                        if let Some(id) = lookup(term_id) {
                            let mut bytes = CLEAR_BEFORE_REPLAY.to_vec();
                            bytes.extend(data);
                            core_rpc.update_terminal(id, bytes);
                        }
                    }
                    Response::Output { term_id, data } => {
                        if let Some(id) = lookup(term_id) {
                            core_rpc.update_terminal(id, data);
                        }
                    }
                    Response::ProcessId { term_id, pid } => {
                        if let Some(id) = lookup(term_id) {
                            core_rpc.terminal_process_id(id, Some(pid));
                        }
                    }
                    Response::Exited { term_id, code } => {
                        if let Some(id) = lookup(term_id) {
                            core_rpc.terminal_process_stopped(id, code);
                        }
                    }
                    Response::Error { message } => {
                        tracing::error!("terminal daemon: {message}");
                    }
                    _ => {}
                }
            }
        });

        Some(Arc::new(Self {
            client: Mutex::new(client),
            keys,
            known: Mutex::new(known),
        }))
    }

    /// Attach to the shell with `profile.session_key`, or spawn it. False when the
    /// profile has no key (the caller then owns the PTY itself).
    pub fn open(
        &self,
        term_id: TermId,
        profile: &TerminalProfile,
        cols: u16,
        rows: u16,
    ) -> bool {
        let Some(key) = profile.session_key else {
            return false;
        };
        if let Ok(mut keys) = self.keys.lock() {
            keys.insert(key, term_id);
        }
        let reattach = self
            .known
            .lock()
            .map(|mut known| known.remove(&key))
            .unwrap_or(false);
        if !reattach {
            let cwd = profile
                .workdir
                .as_ref()
                .and_then(|url| url.to_file_path().ok())
                .map(|path| path.to_string_lossy().into_owned());
            self.send(&Request::Spawn {
                term_id: key,
                program: profile.command.clone().unwrap_or_default(),
                args: profile.arguments.clone().unwrap_or_default(),
                cwd,
                cols,
                rows,
                env: profile.environment.clone().unwrap_or_default(),
            });
        }
        self.send(&Request::Attach { term_id: key });
        self.send(&Request::Resize {
            term_id: key,
            cols,
            rows,
        });
        true
    }

    /// The app is quitting normally: end the shells unless the user chose to keep them.
    pub fn quit(&self) {
        if mode() == Mode::Keep {
            return;
        }
        let keys: Vec<u64> = self
            .keys
            .lock()
            .map(|keys| keys.keys().copied().collect())
            .unwrap_or_default();
        for key in keys {
            self.close(key);
        }
    }

    pub fn owns(&self, term_id: TermId) -> Option<u64> {
        self.keys
            .lock()
            .ok()?
            .iter()
            .find(|(_, id)| **id == term_id)
            .map(|(key, _)| *key)
    }

    pub fn write(&self, key: u64, data: Vec<u8>) {
        self.send(&Request::Write { term_id: key, data });
    }

    pub fn resize(&self, key: u64, cols: u16, rows: u16) {
        self.send(&Request::Resize {
            term_id: key,
            cols,
            rows,
        });
    }

    /// The user closed the terminal: end the shell in the daemon too.
    pub fn close(&self, key: u64) {
        self.send(&Request::Close { term_id: key });
        if let Ok(mut keys) = self.keys.lock() {
            keys.remove(&key);
        }
    }

    fn send(&self, request: &Request) {
        if let Ok(mut client) = self.client.lock() {
            if let Err(err) = client.send(request) {
                tracing::error!("terminal daemon send failed: {err}");
            }
        }
    }
}

fn daemon_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let name = if cfg!(windows) {
        "cubiculumcode-ptyd.exe"
    } else {
        "cubiculumcode-ptyd"
    };
    let path = exe.with_file_name(name);
    path.exists().then_some(path)
}

fn start_daemon(info_file: &Path) -> Option<()> {
    let mut command = Command::new(daemon_exe()?);
    command.arg(info_file);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP: outlive this proxy, no console.
        command.creation_flags(0x0000_0008 | 0x0000_0200);
    }
    command.spawn().ok().map(|_| ())
}
