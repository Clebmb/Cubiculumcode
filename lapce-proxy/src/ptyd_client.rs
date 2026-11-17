//! Client side of the terminal daemon (see `docs/daemon.md`).
//!
//! `DaemonClient::connect` reads the daemon's info file and authenticates. Output and
//! exits arrive on a reader thread as `Response`s through a channel, so the proxy can
//! forward them to the app exactly like output from a local PTY. Callers fall back to
//! owning PTYs themselves when `connect` returns `None`.

use std::{
    fs,
    io,
    net::TcpStream,
    path::Path,
    thread,
    time::Duration,
};

use crossbeam_channel::{Receiver, unbounded};
use serde::Deserialize;

use crate::ptyd_proto::{Request, Response, read_frame, write_frame};

#[derive(Deserialize)]
struct Info {
    port: u16,
    token: String,
}

pub struct DaemonClient {
    stream: TcpStream,
    responses: Receiver<Response>,
}

impl DaemonClient {
    /// Connect using the daemon's info file. `None` when the file is missing or stale,
    /// the daemon is not listening, or the token is refused.
    pub fn connect(info_file: &Path) -> Option<Self> {
        let info: Info = serde_json::from_slice(&fs::read(info_file).ok()?).ok()?;
        let mut stream = TcpStream::connect_timeout(
            &([127, 0, 0, 1], info.port).into(),
            Duration::from_millis(500),
        )
        .ok()?;
        write_frame(&mut stream, &Request::Hello { token: info.token }).ok()?;

        let mut reader = stream.try_clone().ok()?;
        let (tx, responses) = unbounded();
        thread::spawn(move || {
            while let Ok(Some(response)) = read_frame::<_, Response>(&mut reader) {
                if tx.send(response).is_err() {
                    return;
                }
            }
        });
        Some(Self { stream, responses })
    }

    pub fn send(&mut self, request: &Request) -> io::Result<()> {
        write_frame(&mut self.stream, request)
    }

    /// Responses in arrival order: replies, live output and exits.
    pub fn responses(&self) -> &Receiver<Response> {
        &self.responses
    }
}

#[cfg(test)]
mod tests {
    use std::{net::TcpListener, thread, time::Duration};

    use super::*;
    use crate::ptyd_server::serve;

    fn start(dir: &Path) -> std::path::PathBuf {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let info = dir.join("ptyd.json");
        fs::write(&info, format!("{{\"port\":{port},\"token\":\"t0k\"}}")).unwrap();
        thread::spawn(move || serve(listener, "t0k".into()));
        info
    }

    #[test]
    fn missing_or_stale_info_means_no_daemon() {
        let dir = std::env::temp_dir().join("cubiculumcode-ptyd-test-missing");
        fs::create_dir_all(&dir).unwrap();
        assert!(DaemonClient::connect(&dir.join("nope.json")).is_none());
        let stale = dir.join("stale.json");
        fs::write(&stale, "{\"port\":1,\"token\":\"x\"}").unwrap();
        assert!(DaemonClient::connect(&stale).is_none());
    }

    #[test]
    fn client_spawns_and_streams_live_output() {
        let dir = std::env::temp_dir().join("cubiculumcode-ptyd-test-live");
        fs::create_dir_all(&dir).unwrap();
        let info = start(&dir);
        let mut client = DaemonClient::connect(&info).expect("daemon reachable");
        let (program, args) = if cfg!(windows) {
            ("cmd.exe", vec!["/Q".to_string(), "/K".to_string()])
        } else {
            ("sh", vec![])
        };
        client
            .send(&Request::Spawn {
                term_id: 77,
                program: program.into(),
                args,
                cwd: None,
                cols: 80,
                rows: 24,
                env: Default::default(),
            })
            .unwrap();
        client.send(&Request::Attach { term_id: 77 }).unwrap();
        client
            .send(&Request::Write {
                term_id: 77,
                data: b"echo live-marker-9\r\n".to_vec(),
            })
            .unwrap();

        let mut seen = String::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < deadline && !seen.contains("live-marker-9") {
            if let Ok(Response::Output { data, .. } | Response::Replay { data, .. }) =
                client.responses().recv_timeout(Duration::from_millis(200))
            {
                seen.push_str(&String::from_utf8_lossy(&data));
            }
        }
        assert!(seen.contains("live-marker-9"), "saw: {seen}");
        client.send(&Request::Close { term_id: 77 }).unwrap();
    }
}
