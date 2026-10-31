//! Wire protocol between the proxy and the terminal daemon (see `docs/daemon.md`).
//!
//! Each message is a 4-byte big-endian length followed by that many bytes of JSON.
//! Terminal output travels as bytes, so it is hex-free here: `Output` carries `Vec<u8>`.

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

/// Refuse frames larger than this so a corrupt length cannot allocate without bound.
pub const MAX_FRAME: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    /// Must be the first frame of a connection: the shared secret.
    Hello { token: String },
    /// Start a new PTY running `program` in `cwd`.
    Spawn {
        term_id: u64,
        program: String,
        args: Vec<String>,
        cwd: Option<String>,
        cols: u16,
        rows: u16,
        /// Extra environment for the shell (profile environment).
        #[serde(default)]
        env: std::collections::HashMap<String, String>,
    },
    /// Reattach: reply with the buffered output, then stream live output.
    Attach { term_id: u64 },
    Write { term_id: u64, data: Vec<u8> },
    Resize { term_id: u64, cols: u16, rows: u16 },
    Close { term_id: u64 },
    /// Ids of the terminals the daemon still holds.
    List,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Response {
    Spawned { term_id: u64 },
    /// The shell's OS process id, sent after `Spawned` and before a `Replay`.
    ProcessId { term_id: u64, pid: u32 },
    /// Buffered history, oldest first, sent once after `Attach`.
    Replay { term_id: u64, data: Vec<u8> },
    Output { term_id: u64, data: Vec<u8> },
    Exited { term_id: u64, code: Option<i32> },
    Terminals { ids: Vec<u64> },
    Error { message: String },
}

pub fn write_frame<W: Write, T: Serialize>(out: &mut W, msg: &T) -> io::Result<()> {
    let body = serde_json::to_vec(msg)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    if body.len() > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large"));
    }
    out.write_all(&(body.len() as u32).to_be_bytes())?;
    out.write_all(&body)
}

/// Read one frame; `Ok(None)` means the peer closed cleanly between frames.
pub fn read_frame<R: Read, T: for<'de> Deserialize<'de>>(
    input: &mut R,
) -> io::Result<Option<T>> {
    let mut len = [0u8; 4];
    match input.read_exact(&mut len) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(err),
    }
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large"));
    }
    let mut body = vec![0u8; len];
    input.read_exact(&mut body)?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_in_order() {
        let mut wire = Vec::new();
        write_frame(&mut wire, &Request::Attach { term_id: 7 }).unwrap();
        write_frame(&mut wire, &Request::Write { term_id: 7, data: vec![0, 255, 27] })
            .unwrap();
        let mut cursor = io::Cursor::new(wire);
        assert_eq!(
            read_frame::<_, Request>(&mut cursor).unwrap(),
            Some(Request::Attach { term_id: 7 })
        );
        assert_eq!(
            read_frame::<_, Request>(&mut cursor).unwrap(),
            Some(Request::Write { term_id: 7, data: vec![0, 255, 27] })
        );
        assert_eq!(read_frame::<_, Request>(&mut cursor).unwrap(), None);
    }

    #[test]
    fn oversized_length_is_rejected_without_allocating() {
        let wire = (MAX_FRAME as u32 + 1).to_be_bytes().to_vec();
        let err = read_frame::<_, Request>(&mut io::Cursor::new(wire)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn truncated_body_is_an_error_not_a_clean_close() {
        let mut wire = Vec::new();
        write_frame(&mut wire, &Response::Terminals { ids: vec![1, 2] }).unwrap();
        wire.truncate(wire.len() - 2);
        assert!(read_frame::<_, Response>(&mut io::Cursor::new(wire)).is_err());
    }

    #[test]
    fn garbage_body_is_invalid_data() {
        let mut wire = 3u32.to_be_bytes().to_vec();
        wire.extend_from_slice(b"xyz");
        let err = read_frame::<_, Response>(&mut io::Cursor::new(wire)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
}
