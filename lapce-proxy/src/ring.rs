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
}

impl RingBuffer {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            bytes: VecDeque::with_capacity(capacity.min(64 * 1024)),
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
        let data = &data[data.len().saturating_sub(self.capacity)..];
        let overflow = (self.bytes.len() + data.len()).saturating_sub(self.capacity);
        self.bytes.drain(..overflow);
        self.bytes.extend(data);
    }

    /// Copy of the buffered output, oldest first, to replay on attach.
    pub fn snapshot(&self) -> Vec<u8> {
        self.bytes.iter().copied().collect()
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
}
