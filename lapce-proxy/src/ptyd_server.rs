//! Terminal daemon server (see `docs/daemon.md`).
//!
//! One loop owns the `Registry`. Connection threads only decode frames and forward them
//! here, so no terminal state is shared across threads. Terminals are the proxy's own
//! `Terminal`, driven with a private `CoreRpcHandler` whose notifications become
//! `Registry::output` / `exited` calls and live `Output` frames for attached clients.
//!
//! Transport is loopback TCP with a shared secret: std has no named pipes and the
//! secret keeps other local users out. The caller writes `{port, token}` to a file
//! only the current user can read.

use std::{
    collections::HashMap,
    net::{TcpListener, TcpStream},
    sync::Arc,
    thread,
};

use crossbeam_channel::{Receiver, Sender, select, unbounded};
use lapce_rpc::{
    core::{CoreNotification, CoreRpc, CoreRpcHandler},
    terminal::{TermId, TerminalProfile},
};

use crate::{
    ptyd::{PtyBackend, Registry},
    ptyd_proto::{Request, Response, read_frame, write_frame},
    terminal::{Terminal, TerminalSender},
};

type ConnId = u64;

/// The daemon exits after this long with no live terminal and no client.
const IDLE_EXIT: std::time::Duration = std::time::Duration::from_secs(60);

enum Event {
    Frame(ConnId, Request),
    Closed(ConnId),
    Connected(ConnId, TcpStream),
}

struct RealPty {
    sender: TerminalSender,
    pid: Option<u32>,
}

impl PtyBackend for RealPty {
    fn write(&mut self, data: &[u8]) {
        self.sender.send(alacritty_terminal::event_loop::Msg::Input(
            std::borrow::Cow::Owned(data.to_vec()),
        ));
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        self.sender.send(alacritty_terminal::event_loop::Msg::Resize(
            alacritty_terminal::event::WindowSize {
                num_lines: rows,
                num_cols: cols,
                cell_width: 1,
                cell_height: 1,
            },
        ));
    }

    fn pid(&self) -> Option<u32> {
        self.pid
    }

    fn close(&mut self) {
        self.sender
            .send(alacritty_terminal::event_loop::Msg::Shutdown);
    }
}

fn spawn_real(request: &Request, core_rpc: &CoreRpcHandler) -> Result<Box<dyn PtyBackend>, String> {
    let Request::Spawn {
        term_id,
        program,
        args,
        cwd,
        cols,
        rows,
        env,
    } = request
    else {
        return Err("not a spawn request".to_string());
    };
    let profile = TerminalProfile {
        name: program.clone(),
        command: (!program.is_empty()).then(|| program.clone()),
        arguments: (!program.is_empty()).then(|| args.clone()),
        workdir: cwd.as_ref().and_then(|cwd| url::Url::from_file_path(cwd).ok()),
        environment: (!env.is_empty()).then(|| env.clone()),
        session_key: None,
    };
    let mut terminal = Terminal::new(
        TermId(*term_id),
        profile,
        *cols as usize,
        *rows as usize,
    )
    .map_err(|err| err.to_string())?;
    #[cfg(target_os = "windows")]
    let pid = terminal.pty.child_watcher().pid().map(|pid| pid.get());
    #[cfg(not(target_os = "windows"))]
    let pid = Some(terminal.pty.child().id());
    let sender = TerminalSender::new(terminal.tx.clone(), terminal.poller.clone());
    let rpc = core_rpc.clone();
    thread::spawn(move || terminal.run(rpc));
    Ok(Box::new(RealPty { sender, pid }))
}

/// Run the daemon on `listener` until the process is killed. `token` must be the first
/// frame (`Request::Hello`) of every connection.
pub fn serve(listener: TcpListener, token: String) {
    let core_rpc = CoreRpcHandler::new();
    let spawn_rpc = core_rpc.clone();
    let mut registry = Registry::new(Box::new(move |request| {
        spawn_real(request, &spawn_rpc)
    }));

    let (event_tx, event_rx): (Sender<Event>, Receiver<Event>) = unbounded();
    {
        let event_tx = event_tx.clone();
        let token = Arc::new(token);
        thread::spawn(move || {
            let mut next_conn: ConnId = 1;
            for stream in listener.incoming().flatten() {
                let conn = next_conn;
                next_conn += 1;
                let event_tx = event_tx.clone();
                let token = token.clone();
                thread::spawn(move || read_connection(conn, stream, &token, event_tx));
            }
        });
    }

    let mut writers: HashMap<ConnId, TcpStream> = HashMap::new();
    let mut attached: HashMap<u64, Vec<ConnId>> = HashMap::new();
    let mut idle_since: Option<std::time::Instant> = None;
    loop {
        select! {
            default(std::time::Duration::from_secs(5)) => {
                if registry.idle() && writers.is_empty() {
                    let since = *idle_since.get_or_insert_with(std::time::Instant::now);
                    if since.elapsed() > IDLE_EXIT {
                        return;
                    }
                } else {
                    idle_since = None;
                }
            }
            recv(event_rx) -> event => {
                let Ok(event) = event else { return };
                match event {
                    Event::Connected(conn, stream) => {
                        writers.insert(conn, stream);
                    }
                    Event::Closed(conn) => {
                        writers.remove(&conn);
                        for conns in attached.values_mut() {
                            conns.retain(|c| *c != conn);
                        }
                    }
                    Event::Frame(conn, request) => {
                        if let Request::Attach { term_id } = &request {
                            let conns = attached.entry(*term_id).or_default();
                            if !conns.contains(&conn) {
                                conns.push(conn);
                            }
                        }
                        for response in registry.handle(request) {
                            send(&mut writers, conn, &response);
                        }
                    }
                }
            }
            recv(core_rpc.rx()) -> msg => {
                let Ok(CoreRpc::Notification(note)) = msg else { continue };
                match *note {
                    CoreNotification::UpdateTerminal { term_id, content } => {
                        registry.output(term_id.0, &content);
                        for conn in attached.get(&term_id.0).cloned().unwrap_or_default() {
                            send(&mut writers, conn, &Response::Output {
                                term_id: term_id.0,
                                data: content.clone(),
                            });
                        }
                    }
                    CoreNotification::TerminalProcessStopped { term_id, exit_code } => {
                        registry.exited(term_id.0, exit_code);
                        for conn in attached.get(&term_id.0).cloned().unwrap_or_default() {
                            send(&mut writers, conn, &Response::Exited {
                                term_id: term_id.0,
                                code: exit_code,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

fn send(writers: &mut HashMap<ConnId, TcpStream>, conn: ConnId, response: &Response) {
    let failed = match writers.get_mut(&conn) {
        Some(stream) => write_frame(stream, response).is_err(),
        None => false,
    };
    if failed {
        writers.remove(&conn);
    }
}

fn read_connection(conn: ConnId, stream: TcpStream, token: &str, tx: Sender<Event>) {
    let Ok(mut reader) = stream.try_clone() else { return };
    // The first frame must be the shared secret; anything else drops the connection.
    match read_frame::<_, Request>(&mut reader) {
        Ok(Some(Request::Hello { token: given })) if given == token => {}
        _ => return,
    }
    if tx.send(Event::Connected(conn, stream)).is_err() {
        return;
    }
    while let Ok(Some(request)) = read_frame::<_, Request>(&mut reader) {
        if tx.send(Event::Frame(conn, request)).is_err() {
            return;
        }
    }
    let _ = tx.send(Event::Closed(conn));
}

#[cfg(test)]
mod tests {
    use std::{net::TcpStream, time::Duration};

    use super::*;

    fn start() -> (u16, String) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let token = "secret".to_string();
        let server_token = token.clone();
        thread::spawn(move || serve(listener, server_token));
        (port, token)
    }

    fn connect(port: u16, token: &str) -> TcpStream {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        write_frame(&mut stream, &Request::Hello { token: token.into() }).unwrap();
        stream
    }

    #[test]
    fn wrong_token_is_dropped() {
        let (port, _) = start();
        let mut stream = connect(port, "nope");
        write_frame(&mut stream, &Request::List).unwrap();
        assert!(matches!(
            read_frame::<_, Response>(&mut stream),
            Ok(None) | Err(_)
        ));
    }

    #[test]
    fn terminal_survives_a_disconnect_and_replays_on_reattach() {
        let (port, token) = start();
        let (program, args) = if cfg!(windows) {
            ("cmd.exe", vec!["/Q".to_string(), "/K".to_string()])
        } else {
            ("sh", vec![])
        };

        let mut first = connect(port, &token);
        write_frame(
            &mut first,
            &Request::Spawn {
                term_id: 41,
                program: program.into(),
                args,
                cwd: None,
                cols: 80,
                rows: 24,
                env: [("PTYD_ENV_MARK".to_string(), "env-marker-5".to_string())]
                    .into_iter()
                    .collect(),
            },
        )
        .unwrap();
        assert_eq!(
            read_frame::<_, Response>(&mut first).unwrap(),
            Some(Response::Spawned { term_id: 41 })
        );
        let spawn_pid = match read_frame::<_, Response>(&mut first).unwrap() {
            Some(Response::ProcessId { term_id: 41, pid }) => pid,
            other => panic!("expected a process id, got {other:?}"),
        };
        assert!(spawn_pid > 0);
        write_frame(
            &mut first,
            &Request::Write {
                term_id: 41,
                data: if cfg!(windows) {
                    b"echo daemon-marker-7 %PTYD_ENV_MARK%\r\n".to_vec()
                } else {
                    b"echo daemon-marker-7 $PTYD_ENV_MARK\r\n".to_vec()
                },
            },
        )
        .unwrap();
        // Give the shell time to run the command while the client is still attached,
        // then drop the client: the terminal must keep running.
        thread::sleep(Duration::from_secs(2));
        drop(first);

        let mut second = connect(port, &token);
        write_frame(&mut second, &Request::List).unwrap();
        assert_eq!(
            read_frame::<_, Response>(&mut second).unwrap(),
            Some(Response::Terminals { ids: vec![41] })
        );
        write_frame(&mut second, &Request::Attach { term_id: 41 }).unwrap();
        // Reattach reports the same shell process before replaying its output.
        assert_eq!(
            read_frame::<_, Response>(&mut second).unwrap(),
            Some(Response::ProcessId {
                term_id: 41,
                pid: spawn_pid
            })
        );
        match read_frame::<_, Response>(&mut second).unwrap() {
            Some(Response::Replay { term_id: 41, data }) => {
                let text = String::from_utf8_lossy(&data);
                assert!(text.contains("daemon-marker-7"), "replay was: {text}");
                assert!(text.contains("daemon-marker-7 env-marker-5"), "env not forwarded: {text}");
            }
            other => panic!("unexpected {other:?}"),
        }
        write_frame(&mut second, &Request::Close { term_id: 41 }).unwrap();
    }
}
