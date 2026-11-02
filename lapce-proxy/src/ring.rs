//! Bounded byte history for terminal reattachment (see `docs/daemon.md`).
//!
//! The daemon keeps the most recent output of each PTY here and replays it to a client
//! that attaches later. Old bytes are dropped first; the buffer never grows past its
//! capacity.

use std::collections::VecDeque;

#[derive(Debug)]
pub struct RingBuffer {
    capacity: usize,
    bytes: VecDeque<u8>,
    /// True once old bytes have been dropped, so the oldest byte may be mid-sequence.
    truncated: bool,
}

impl RingBuffer {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            bytes: VecDeque::with_capacity(capacity.min(64 * 1024)),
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
        // Only the last `capacity` bytes of `data` can survive.
        let kept = &data[data.len().saturating_sub(self.capacity)..];
        let overflow = (self.bytes.len() + kept.len()).saturating_sub(self.capacity);
        if overflow > 0 || kept.len() < data.len() {
            self.truncated = true;
        }
        self.bytes.drain(..overflow);
        self.bytes.extend(kept);
    }

    /// Copy of the buffered output, oldest first, to replay on attach.
    ///
    /// Once old bytes have been dropped the start can sit inside a UTF-8 character or a
    /// CSI sequence (`ESC [ 31;1 m`). Replaying that tail would print stray bytes or
    /// leave the terminal parsing a half sequence, so it is trimmed first.
    pub fn snapshot(&self) -> Vec<u8> {
        let mut out: Vec<u8> = self.bytes.iter().copied().collect();
        if self.truncated {
            let mut start = 0;
            // UTF-8 continuation bytes with no leading byte.
            while start < out.len() && (0x80..0xC0).contains(&out[start]) {
                start += 1;
            }
            // Digits and `;` closed by a CSI final byte: the tail of `ESC [ ... m`.
            let mut end = start;
            while end < out.len() && (b'0'..=b';').contains(&out[end]) {
                end += 1;
            }
            if end > start && end < out.len() && (0x40..=0x7E).contains(&out[end]) {
                start = end + 1;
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
    fn untruncated_history_is_replayed_verbatim() {
        let mut ring = RingBuffer::new(64);
        ring.push(b"12 apples\n");
        assert_eq!(ring.snapshot(), b"12 apples\n");
    }
}
