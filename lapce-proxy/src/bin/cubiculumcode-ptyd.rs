//! Terminal daemon entry point: `cubiculumcode-ptyd <info-file>`.
//!
//! Binds a loopback port, writes `{"port":..,"token":..}` to `<info-file>` (replacing
//! any stale one) and serves until killed. See `docs/daemon.md`.

use std::{
    collections::hash_map::RandomState,
    hash::{BuildHasher, Hasher},
    net::TcpListener,
    path::PathBuf,
};

fn random_token() -> String {
    // Two independently keyed SipHash outputs: 128 bits seeded by the OS.
    let mut token = String::new();
    for _ in 0..2 {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u32(std::process::id());
        token.push_str(&format!("{:016x}", hasher.finish()));
    }
    token
}

fn main() {
    let Some(info_file) = std::env::args_os().nth(1).map(PathBuf::from) else {
        eprintln!("usage: cubiculumcode-ptyd <info-file>");
        std::process::exit(2);
    };
    let listener = match TcpListener::bind("127.0.0.1:0") {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!("cannot bind: {err}");
            std::process::exit(1);
        }
    };
    let port = listener.local_addr().map(|addr| addr.port()).unwrap_or(0);
    let token = random_token();
    let info = format!("{{\"port\":{port},\"token\":\"{token}\"}}");
    if let Err(err) = std::fs::write(&info_file, info) {
        eprintln!("cannot write {}: {err}", info_file.display());
        std::process::exit(1);
    }
    lapce_proxy::ptyd_server::serve(listener, token);
}
