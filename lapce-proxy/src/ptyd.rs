//! Terminal registry for the daemon (see `docs/daemon.md`).
//!
//! `Registry` is transport-free: it maps requests to responses and keeps each terminal's
//! output history. A `PtyBackend` supplies the real PTY, so the logic is testable with a
//! fake one and the named-pipe server can stay a thin loop around it.

use std::collections::HashMap;

use crate::{
    ptyd_proto::{Request, Response},
    ring::RingBuffer,
};

/// Output history kept per terminal and replayed on attach.
pub const HISTORY_BYTES: usize = 1024 * 1024;

pub trait PtyBackend {
    fn write(&mut self, data: &[u8]);
    fn resize(&mut self, cols: u16, rows: u16);
    fn close(&mut self);
    /// OS process id of the shell, when known.
    fn pid(&self) -> Option<u32> {
        None
    }
}

type Spawner = Box<dyn FnMut(&Request) -> Result<Box<dyn PtyBackend>, String>>;

struct Entry {
    backend: Box<dyn PtyBackend>,
    history: RingBuffer,
    exited: Option<Option<i32>>,
}

pub struct Registry {
    spawn: Spawner,
    terminals: HashMap<u64, Entry>,
}

impl Registry {
    pub fn new(spawn: Spawner) -> Self {
        Self {
            spawn,
            terminals: HashMap::new(),
        }
    }

    /// Record output a PTY produced, so a later `Attach` can replay it.
    pub fn output(&mut self, term_id: u64, data: &[u8]) {
        if let Some(entry) = self.terminals.get_mut(&term_id) {
            entry.history.push(data);
        }
    }

    /// Record that a PTY's process ended. The entry stays until closed, so a client that
    /// attaches late still sees the final output and the exit.
    pub fn exited(&mut self, term_id: u64, code: Option<i32>) {
        if let Some(entry) = self.terminals.get_mut(&term_id) {
            entry.exited = Some(code);
        }
    }

    pub fn live_ids(&self) -> Vec<u64> {
        let mut ids: Vec<u64> = self
            .terminals
            .iter()
            .filter(|(_, entry)| entry.exited.is_none())
            .map(|(id, _)| *id)
            .collect();
        ids.sort_unstable();
        ids
    }

    pub fn handle(&mut self, request: Request) -> Vec<Response> {
        match request {
            Request::Spawn { term_id, .. } if self.terminals.contains_key(&term_id) => {
                vec![Response::Error {
                    message: format!("terminal {term_id} already exists"),
                }]
            }
            Request::Spawn { term_id, .. } => match (self.spawn)(&request) {
                Ok(backend) => {
                    self.terminals.insert(
                        term_id,
                        Entry {
                            backend,
                            history: RingBuffer::new(HISTORY_BYTES),
                            exited: None,
                        },
                    );
                    let mut out = vec![Response::Spawned { term_id }];
                    if let Some(pid) = self.terminals.get(&term_id).and_then(|e| e.backend.pid()) {
                        out.push(Response::ProcessId { term_id, pid });
                    }
                    out
                }
                Err(message) => vec![Response::Error { message }],
            },
            Request::Attach { term_id } => match self.terminals.get(&term_id) {
                Some(entry) => {
                    let mut out = Vec::new();
                    if let Some(pid) = entry.backend.pid() {
                        out.push(Response::ProcessId { term_id, pid });
                    }
                    out.push(Response::Replay {
                        term_id,
                        data: entry.history.snapshot(),
                    });
                    if let Some(code) = entry.exited {
                        out.push(Response::Exited { term_id, code });
                    }
                    out
                }
                None => vec![Response::Error {
                    message: format!("no terminal {term_id}"),
                }],
            },
            Request::Write { term_id, data } => {
                if let Some(entry) = self.terminals.get_mut(&term_id) {
                    entry.backend.write(&data);
                }
                Vec::new()
            }
            Request::Resize { term_id, cols, rows } => {
                if let Some(entry) = self.terminals.get_mut(&term_id) {
                    entry.backend.resize(cols, rows);
                }
                Vec::new()
            }
            Request::Close { term_id } => {
                if let Some(mut entry) = self.terminals.remove(&term_id) {
                    entry.backend.close();
                }
                Vec::new()
            }
            Request::Hello { .. } => Vec::new(),
            Request::List => vec![Response::Terminals {
                ids: self.live_ids(),
            }],
        }
    }

    /// True when no terminal is alive, the daemon's cue to start its exit grace period.
    pub fn idle(&self) -> bool {
        self.live_ids().is_empty()
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use super::*;

    #[derive(Default)]
    struct Log {
        written: Vec<u8>,
        size: Option<(u16, u16)>,
        closed: bool,
    }

    struct Fake(Rc<RefCell<Log>>);

    impl PtyBackend for Fake {
        fn write(&mut self, data: &[u8]) {
            self.0.borrow_mut().written.extend_from_slice(data);
        }
        fn resize(&mut self, cols: u16, rows: u16) {
            self.0.borrow_mut().size = Some((cols, rows));
        }
        fn close(&mut self) {
            self.0.borrow_mut().closed = true;
        }
    }

    fn registry() -> (Registry, Rc<RefCell<Log>>) {
        let log = Rc::new(RefCell::new(Log::default()));
        let handle = log.clone();
        let registry =
            Registry::new(Box::new(move |_| Ok(Box::new(Fake(handle.clone())))));
        (registry, log)
    }

    fn spawn(id: u64) -> Request {
        Request::Spawn {
            term_id: id,
            program: "sh".into(),
            args: vec![],
            cwd: None,
            cols: 80,
            rows: 24,
            env: Default::default(),
        }
    }

    #[test]
    fn attach_replays_history_produced_while_detached() {
        let (mut registry, _) = registry();
        registry.handle(spawn(1));
        registry.output(1, b"hello ");
        registry.output(1, b"world");
        assert_eq!(
            registry.handle(Request::Attach { term_id: 1 }),
            vec![Response::Replay {
                term_id: 1,
                data: b"hello world".to_vec()
            }]
        );
    }

    #[test]
    fn duplicate_spawn_and_unknown_attach_are_errors() {
        let (mut registry, _) = registry();
        registry.handle(spawn(1));
        assert!(matches!(
            registry.handle(spawn(1)).as_slice(),
            [Response::Error { .. }]
        ));
        assert!(matches!(
            registry.handle(Request::Attach { term_id: 9 }).as_slice(),
            [Response::Error { .. }]
        ));
    }

    #[test]
    fn write_resize_and_close_reach_the_backend() {
        let (mut registry, log) = registry();
        registry.handle(spawn(1));
        registry.handle(Request::Write {
            term_id: 1,
            data: b"ls\n".to_vec(),
        });
        registry.handle(Request::Resize {
            term_id: 1,
            cols: 100,
            rows: 30,
        });
        registry.handle(Request::Close { term_id: 1 });
        let log = log.borrow();
        assert_eq!(log.written, b"ls\n");
        assert_eq!(log.size, Some((100, 30)));
        assert!(log.closed);
        assert!(registry.idle());
    }

    #[test]
    fn exited_terminal_replays_then_reports_exit_and_is_not_live() {
        let (mut registry, _) = registry();
        registry.handle(spawn(1));
        registry.output(1, b"bye");
        registry.exited(1, Some(3));
        assert_eq!(registry.live_ids(), Vec::<u64>::new());
        assert_eq!(
            registry.handle(Request::Attach { term_id: 1 }),
            vec![
                Response::Replay {
                    term_id: 1,
                    data: b"bye".to_vec()
                },
                Response::Exited {
                    term_id: 1,
                    code: Some(3)
                },
            ]
        );
    }

    #[test]
    fn list_returns_sorted_live_ids() {
        let (mut registry, _) = registry();
        registry.handle(spawn(5));
        registry.handle(spawn(2));
        assert_eq!(
            registry.handle(Request::List),
            vec![Response::Terminals { ids: vec![2, 5] }]
        );
    }
}
