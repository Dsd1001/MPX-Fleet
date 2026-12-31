//! Limits outside a single session: a fixed upload rate, and the number of
//! sessions that are busy on the same relay.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const BURST: f64 = (128 << 10) as f64;

/// A limit for the DATA of a session over all lines together, for uplinks that
/// all lines share. Rate 0 does not limit.
#[derive(Default)]
pub struct Upload {
    pub rate: f64,
    tokens: f64,
    at: Option<Instant>,
}

impl Upload {
    pub fn new(rate: f64) -> Self {
        Upload { rate, tokens: BURST, at: None }
    }

    /// Whether DATA may be sent now. The last frame may overdraw.
    pub fn open(&mut self, now: Instant) -> bool {
        if self.rate <= 0.0 {
            return true;
        }
        let passed = self.at.map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f64());
        self.tokens = (self.tokens + self.rate * passed).min(BURST);
        self.at = Some(now);
        self.tokens > 0.0
    }

    pub fn charge(&mut self, bytes: usize) {
        if self.rate > 0.0 {
            self.tokens -= bytes as f64;
        }
    }
}

const BUSY: Duration = Duration::from_secs(1);

/// Counts the sessions that recently sent much through each relay. An exit has
/// one for all its sessions.
#[derive(Default)]
pub struct Relays(Mutex<HashMap<String, HashMap<u64, Instant>>>);

impl Relays {
    /// Notes the session if it is busy, and returns how many are, with it.
    pub fn observe(&self, relay: &str, session: u64, busy: bool, now: Instant) -> usize {
        let mut all = self.0.lock().unwrap();
        if busy {
            if !all.contains_key(relay) {
                all.insert(relay.to_owned(), HashMap::new());
            }
            all.get_mut(relay).unwrap().insert(session, now);
        }
        let Some(peers) = all.get_mut(relay) else { return 1 };
        peers.retain(|_, at| now.saturating_duration_since(*at) <= BUSY);
        let others = peers.keys().filter(|&&s| s != session).count();
        if peers.is_empty() {
            all.remove(relay);
        }
        others + 1
    }

    pub fn forget(&self, relay: &str, session: u64) {
        let mut all = self.0.lock().unwrap();
        if let Some(peers) = all.get_mut(relay) {
            peers.remove(&session);
            if peers.is_empty() {
                all.remove(relay);
            }
        }
    }
}
