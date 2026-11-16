//! Bounded byte history for terminal reattachment (see `docs/daemon.md`).
//!
//! The daemon keeps the most recent output of each PTY here and replays it to a client
//! that attaches later. Old bytes are dropped first; the buffer never grows past its
//! capacity.

use std::collections::VecDeque;

/// Where the byte stream is between escape sequences.
///
/// A replay starts at an arbitrary byte, which can sit inside a colour code, a window
/// title (`OSC`) or a device-control string. Feeding each dropped byte through this
/// machine keeps the state at the replay boundary, so `snapshot` can skip the rest of a
/// cut sequence instead of replaying its tail.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ScanState {
    #[default]
    Ground,
    /// The previous byte was `ESC`.
    Escape,
    /// Inside `ESC [ ...`, up to a final byte in `0x40..=0x7E`.
    Csi,
    /// Inside `ESC ] ...`, up to `BEL` or `ESC \`.
    Osc,
    /// The previous byte was `ESC` inside an OSC payload.
    OscEscape,
    /// Inside `ESC P`, `ESC X`, `ESC ^` or `ESC _`, up to `ESC \`.
    String,
    /// The previous byte was `ESC` inside a string payload.
    StringEscape,
}

impl ScanState {
    fn advance(self, byte: u8) -> Self {
        match self {
            ScanState::Ground => {
                if byte == 0x1b {
                    ScanState::Escape
                } else {
                    ScanState::Ground
                }
            }
            ScanState::Escape => match byte {
                b'[' => ScanState::Csi,
                b']' => ScanState::Osc,
                b'P' | b'X' | b'^' | b'_' => ScanState::String,
                0x1b => ScanState::Escape,
                _ => ScanState::Ground,
            },
            ScanState::Csi => match byte {
                0x1b => ScanState::Escape,
                0x40..=0x7e => ScanState::Ground,
                _ => ScanState::Csi,
            },
            ScanState::Osc => match byte {
                0x07 => ScanState::Ground,
                0x1b => ScanState::OscEscape,
                _ => ScanState::Osc,
            },
            ScanState::OscEscape => match byte {
                b'\\' => ScanState::Ground,
                0x1b => ScanState::OscEscape,
                _ => ScanState::Osc,
            },
            ScanState::String => match byte {
                0x1b => ScanState::StringEscape,
                _ => ScanState::String,
            },
            ScanState::StringEscape => match byte {
                b'\\' => ScanState::Ground,
                0x1b => ScanState::StringEscape,
                _ => ScanState::String,
            },
        }
    }
}

#[derive(Debug)]
pub struct RingBuffer {
    capacity: usize,
    bytes: VecDeque<u8>,
    /// State of the stream just before `bytes[0]`, i.e. after every dropped byte.
    scan: ScanState,
    /// True once old bytes have been dropped, so the oldest byte may be mid-character.
    truncated: bool,
}

impl RingBuffer {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            bytes: VecDeque::with_capacity(capacity.min(64 * 1024)),
            scan: ScanState::Ground,
            truncated: false,
        }
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn push(&mut self, data: &[u8]) {
        if self.capacity == 0 {
            return;
        }
        for &byte in data {
            if self.bytes.len() >= self.capacity {
                if let Some(front) = self.bytes.pop_front() {
                    // Every byte leaves in order, so the scan state always describes the
                    // stream immediately before the oldest byte still held.
                    self.scan = self.scan.advance(front);
                    self.truncated = true;
                }
            }
            self.bytes.push_back(byte);
        }
    }

    /// Copy of the buffered output, oldest first, to replay on attach.
    ///
    /// The replay starts at an arbitrary byte: inside a UTF-8 character (`ESC` never
    /// occurs in one), or inside a sequence such as `ESC [ 31;1 m` or a window-title
    /// `OSC`. Replaying a partial sequence prints stray bytes and leaves the terminal
    /// parsing them as payload — a cut `OSC` swallows every following byte until its
    /// terminator — so the rest of the cut sequence is dropped first.
    pub fn snapshot(&self) -> Vec<u8> {
        let mut out: Vec<u8> = self.bytes.iter().copied().collect();

        if self.scan != ScanState::Ground {
            let mut state = self.scan;
            let mut start = 0;
            while start < out.len() && state != ScanState::Ground {
                state = state.advance(out[start]);
                start += 1;
            }
            if state != ScanState::Ground {
                // The buffer ends inside a sequence that has not finished yet, so it
                // holds no complete output to replay.
                return Vec::new();
            }
            out.drain(..start);
        } else if self.truncated {
            // UTF-8 continuation bytes with no leading byte.
            let mut start = 0;
            while start < out.len() && (0x80..0xc0).contains(&out[start]) {
                start += 1;
            }
            out.drain(..start);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::RingBuffer;

    #[test]
    fn keeps_everything_under_capacity() {
        let mut ring = RingBuffer::new(8);
        ring.push(b"abc");
        ring.push(b"de");
        assert_eq!(ring.snapshot(), b"abcde");
    }

    #[test]
    fn drops_oldest_bytes_first() {
        let mut ring = RingBuffer::new(4);
        ring.push(b"abc");
        ring.push(b"def");
        assert_eq!(ring.snapshot(), b"cdef");
        assert_eq!(ring.len(), 4);
    }

    #[test]
    fn oversized_write_keeps_only_its_tail() {
        let mut ring = RingBuffer::new(3);
        ring.push(b"xy");
        ring.push(b"123456");
        assert_eq!(ring.snapshot(), b"456");
    }

    #[test]
    fn zero_capacity_stores_nothing() {
        let mut ring = RingBuffer::new(0);
        ring.push(b"abc");
        assert!(ring.is_empty());
    }

    #[test]
    fn replay_skips_a_cut_utf8_character() {
        let mut ring = RingBuffer::new(3);
        // 61 62 c3 a9 63 64: the 3-byte window starts on the continuation byte a9.
        ring.push(&[0x61, 0x62, 0xc3, 0xa9, 0x63, 0x64]);
        assert_eq!(ring.snapshot(), b"cd");
    }

    #[test]
    fn replay_skips_the_tail_of_a_cut_csi_sequence() {
        let mut ring = RingBuffer::new(9);
        ring.push(b"\x1b[31;1mhello");
        // The window starts at `1;1mhello`; the dangling parameters and `m` are dropped.
        assert_eq!(ring.snapshot(), b"hello");
    }

    #[test]
    fn replay_skips_the_tail_of_a_cut_osc_title() {
        let mut ring = RingBuffer::new(9);
        ring.push(b"\x1b]0;My Title\x07hello");
        // The window starts inside the title; the BEL is its terminator, not output.
        assert_eq!(ring.snapshot(), b"hello");
    }

    #[test]
    fn replay_skips_a_cut_osc_ended_by_string_terminator() {
        let mut ring = RingBuffer::new(8);
        ring.push(b"\x1b]2;title\x1b\\hello");
        assert_eq!(ring.snapshot(), b"hello");
    }

    #[test]
    fn replay_drops_an_unfinished_sequence() {
        let mut ring = RingBuffer::new(6);
        ring.push(b"\x1b]0;unfinished title");
        assert!(ring.snapshot().is_empty());
    }

    #[test]
    fn state_survives_fragmented_writes() {
        let mut ring = RingBuffer::new(8);
        ring.push(b"\x1b]0;lo");
        ring.push(b"ng title\x07ok");
        assert_eq!(ring.snapshot(), b"ok");
    }

    #[test]
    fn untruncated_history_is_replayed_verbatim() {
        let mut ring = RingBuffer::new(64);
        ring.push(b"12 apples\n");
        assert_eq!(ring.snapshot(), b"12 apples\n");

        // A complete sequence inside the window is replayable, not trimmed.
        let mut ring = RingBuffer::new(64);
        ring.push(b"\x1b[32mgreen\x1b[0m");
        assert_eq!(ring.snapshot(), b"\x1b[32mgreen\x1b[0m");
    }
}
