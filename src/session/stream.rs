//! One stream of a session.

use super::carrier::since;
use crate::error::{Error, Result};
use bytes::{Bytes, BytesMut};
use std::collections::{BTreeMap, VecDeque};
use std::task::Waker;
use std::time::Instant;

/// A stream is light while it sends little: the start of an answer, and
/// connections that never send much, such as games or calls.
pub const LIGHT_BYTES: usize = 64 << 10;
const LIGHT_RATE: f64 = (512 << 10) as f64;
/// Smaller parts are copied together instead of being kept one by one.
const SMALL: usize = 4 << 10;

/// What a writer waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    Open,
    /// Credit of the stream itself.
    Stream,
    /// Anything all streams share.
    Session,
}

/// What stays of a stream that is done.
#[derive(Default)]
pub struct Terminal {
    pub tx_final: u64,
    pub rx_final: u64,
    pub rx_limit: u64,
    pub open_id: u64,
    pub opened: bool,
    pub error: Option<Error>,
}

pub struct StreamState {
    pub open: bool,
    /// Closed for the application; the peer may not know yet.
    pub closed: bool,
    pub error: Option<Error>,
    pub open_id: u64,
    pub progress_at: Instant,
    pub opener: Option<Waker>,
    pub reader: Option<Waker>,
    pub writer: Option<Waker>,

    pub tx_next: u64,
    pub peer_consumed: u64,
    pub credit_consumed: u64,
    pub peer_limit: u64,
    pub write_fin: bool,
    pub finishing: bool,
    pub fin_ack: bool,
    pub send_reset: Option<u64>,
    pub reset_queued: bool,
    pub reset_ack: bool,
    /// Unconfirmed frames, and how many of them are DATA.
    pub pending: usize,
    pub pending_data: usize,
    pub light_used: usize,
    light_at: Option<Instant>,

    /// DATA that waits for a carrier. IDs that no longer wait are skipped.
    pub queue: VecDeque<u64>,
    pub ready: usize,
    pub in_ring: bool,
    pub in_fast: bool,
    pub waiting: Option<Wait>,
    pub in_line: bool,

    pub rx_read: u64,
    rx_contiguous: u64,
    pub rx_high: u64,
    pub rx_limit: u64,
    pub rx_fin: Option<u64>,
    chunks: VecDeque<Bytes>,
    tail: BytesMut,
    ahead: BTreeMap<u64, Bytes>,
    pub stopped: Option<u64>,
    pub stop_queued: bool,
    pub read_error: Option<Error>,
    pub consumed_queued: bool,
    pub window_at: Option<Instant>,
    pub window_sent: u64,
}

impl StreamState {
    /// DATA that waits for something before it.
    pub fn ahead_bytes(&self) -> usize {
        self.ahead.values().map(Bytes::len).sum()
    }

    pub fn new(now: Instant) -> Self {
        StreamState {
            open: false,
            closed: false,
            error: None,
            open_id: 0,
            progress_at: now,
            opener: None,
            reader: None,
            writer: None,
            tx_next: 0,
            peer_consumed: 0,
            credit_consumed: 0,
            peer_limit: 0,
            write_fin: false,
            finishing: false,
            fin_ack: false,
            send_reset: None,
            reset_queued: false,
            reset_ack: false,
            pending: 0,
            pending_data: 0,
            light_used: 0,
            light_at: None,
            queue: VecDeque::new(),
            ready: 0,
            in_ring: false,
            in_fast: false,
            waiting: None,
            in_line: false,
            rx_read: 0,
            rx_contiguous: 0,
            rx_high: 0,
            rx_limit: 0,
            rx_fin: None,
            chunks: VecDeque::new(),
            tail: BytesMut::new(),
            ahead: BTreeMap::new(),
            stopped: None,
            stop_queued: false,
            read_error: None,
            consumed_queued: false,
            window_at: None,
            window_sent: 0,
        }
    }

    /// Charges a new frame, and tells whether the stream is light.
    pub fn light(&mut self, cost: usize, now: Instant) -> bool {
        if self.pending_data <= 2 && self.light_at.is_some() {
            let back = since(self.light_at, now).min(1.0) * LIGHT_RATE;
            self.light_used = self.light_used.saturating_sub(back as usize);
        }
        self.light_at = Some(now);
        self.light_used = (self.light_used + cost).min(2 * LIGHT_BYTES);
        self.light_used <= LIGHT_BYTES
    }

    /// The peer has read everything up to consumed.
    pub fn release_sent(&mut self, consumed: u64) -> Result<()> {
        if consumed > self.tx_next {
            return Err(Error::flow("consumed more than was sent"));
        }
        self.peer_consumed = self.peer_consumed.max(consumed);
        Ok(())
    }

    fn append(&mut self, data: Bytes) {
        self.rx_contiguous += data.len() as u64;
        if data.len() < SMALL {
            self.tail.extend_from_slice(&data);
        } else {
            if !self.tail.is_empty() {
                self.chunks.push_back(self.tail.split().freeze());
            }
            self.chunks.push_back(data);
        }
    }

    /// Keeps DATA that is within the credit. True if there is more to read now.
    pub fn store(&mut self, mut offset: u64, mut data: Bytes) -> bool {
        let before = self.rx_contiguous;
        if offset < before {
            let skip = (before - offset).min(data.len() as u64);
            data = data.slice(skip as usize..);
            offset += skip;
        }
        if data.is_empty() {
            return false;
        }
        if offset > before {
            self.store_ahead(offset, data);
            return false;
        }
        self.append(data);
        while let Some(e) = self.ahead.first_entry().filter(|e| *e.key() <= self.rx_contiguous) {
            let (at, data) = e.remove_entry();
            let skip = self.rx_contiguous - at;
            if skip < data.len() as u64 {
                self.append(data.slice(skip as usize..));
            }
        }
        true
    }

    /// Keeps the parts of DATA that are not there yet.
    fn store_ahead(&mut self, mut offset: u64, mut data: Bytes) {
        while !data.is_empty() {
            let covered = self.ahead.range(..=offset).next_back().map_or(0, |(at, d)| at + d.len() as u64);
            if covered > offset {
                let skip = (covered - offset).min(data.len() as u64);
                data = data.slice(skip as usize..);
                offset += skip;
                continue;
            }
            let next = self.ahead.range(offset..).next().map_or(u64::MAX, |(at, _)| *at);
            let n = (next - offset).min(data.len() as u64);
            self.ahead.insert(offset, data.slice(..n as usize));
            data = data.slice(n as usize..);
            offset += n;
        }
    }

    /// Whether what arrived too early consists of unreasonably many parts.
    pub fn scattered(&self) -> bool {
        self.ahead.len() > 1 << 16
    }

    /// Takes chunks in order, at most max bytes together.
    pub fn take(&mut self, max: usize, out: &mut Vec<Bytes>) -> usize {
        let mut n = 0;
        while n < max {
            let mut b = match self.chunks.pop_front() {
                Some(b) => b,
                None if !self.tail.is_empty() => self.tail.split().freeze(),
                None => break,
            };
            if b.len() > max - n {
                let rest = b.split_off(max - n);
                self.chunks.push_front(rest);
            }
            n += b.len();
            out.push(b);
        }
        self.rx_read += n as u64;
        n
    }

    pub fn drop_received(&mut self) {
        self.chunks.clear();
        self.tail = BytesMut::new();
        self.ahead.clear();
        self.rx_read = self.rx_high;
        self.rx_contiguous = self.rx_high;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every order and overlap gives the same bytes.
    #[test]
    fn reassembly() {
        let text: Vec<u8> = (0..60_000u32).map(|i| (i * 7 + i / 251) as u8).collect();
        let mut seed = 1u64;
        let mut random = move |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        for round in 0..300 {
            let mut st = StreamState::new(Instant::now());
            let mut parts = Vec::new();
            let mut at = 0;
            while at < text.len() {
                let n = 1 + random(if round % 2 == 0 { 9000 } else { 900 }) as usize;
                let end = (at + n).min(text.len());
                parts.push((at, (end + random(300) as usize).min(text.len())));
                if random(5) == 0 {
                    parts.push((at.saturating_sub(random(500) as usize), end));
                }
                at = end;
            }
            for i in (1..parts.len()).rev() {
                parts.swap(i, random(i as u64 + 1) as usize);
            }
            let (mut got, mut out) = (Vec::new(), Vec::new());
            for (a, b) in parts {
                st.rx_high = st.rx_high.max(b as u64);
                st.store(a as u64, Bytes::copy_from_slice(&text[a..b]));
                if random(3) == 0 {
                    st.take(1 + random(20_000) as usize, &mut out);
                }
            }
            st.take(usize::MAX, &mut out);
            out.iter().for_each(|b| got.extend_from_slice(b));
            assert!(got == text && st.ahead.is_empty() && st.rx_read == text.len() as u64);
        }
    }
}
