//! One TCP connection of a session: what is queued on it, what it is known to
//! deliver, and how much may be underway on it.

use crate::wire::{Frame, MAX_PAYLOAD};
use std::collections::VecDeque;
use std::task::Waker;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// DATA frames given to a carrier that its socket has not taken yet.
pub const QUEUE: usize = 4;
pub const FAST_QUEUE: usize = 2;
pub const CONTROL_QUEUE: usize = 512;
pub const RELIABLE_QUEUE: usize = 64;

pub const MIN_BUDGET: usize = 2 * MAX_PAYLOAD;
pub const MAX_BUDGET: usize = 8 << 20;
const MIN_RATE: f64 = 65536.0;

/// Several clients share the relays. The floor of the flight is split between
/// the sessions that are busy on the same one.
const SOLO_FLOOR: f64 = 0.70;
const LEAN_FACTOR: f64 = 1.05;
const LEAN_SHARE: f64 = 0.90;
const MAX_STRETCH: f64 = 0.250;

pub const fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

pub fn secs(s: f64) -> Duration {
    Duration::from_secs_f64(s.max(0.0))
}

/// Seconds since at; a long time if it never happened.
pub fn since(at: Option<Instant>, now: Instant) -> f64 {
    at.map_or(f64::MAX, |t| now.saturating_duration_since(t).as_secs_f64())
}

/// Names a carrier for as long as its connection lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ref {
    pub slot: u16,
    pub epoch: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Role {
    #[default]
    Learning,
    Active,
    Probe,
    Backup,
}

/// What the modes auto and protect know about a carrier.
#[derive(Default)]
pub struct Standing {
    pub role: Role,
    pub epoch: usize,
    pub bad_epochs: u32,
    pub good_probes: u32,
    pub healthy_since: Option<Instant>,
    pub last_probe: Option<Instant>,
    pub probe_id: u64,
    pub acks: usize,
    pub progress_at: Option<Instant>,
    pub flight_at: Option<Instant>,
    pub recovery_at: usize,
}

pub struct Carrier {
    pub id: u64,
    pub epoch: u32,
    pub address: String,
    pub active: bool,
    /// Ends the tasks of the connection.
    pub stop: CancellationToken,
    /// The last frame to send when the connection ends because of an error.
    pub farewell: Option<Frame>,
    pub writer: Option<Waker>,

    pub highest_generation: u64,
    pub next_generation: u64,

    /// Transmission IDs with the generation they were queued with.
    pub queue: VecDeque<(u64, u32)>,
    pub fast: VecDeque<(u64, u32)>,
    pub reliable: VecDeque<(u64, u32)>,
    pub control: VecDeque<Frame>,
    pub streak: u32,
    pub turn: u32,
    pub burst: u32,

    pub outstanding: usize,
    pub queued: usize,
    pub control_outstanding: usize,

    pub rtt: f64,
    pub min_rtt: f64,
    pub goodput: f64,
    /// What the user says this line can send, in bytes/s; 0 is unknown.
    pub configured: f64,
    samples: [f64; 8],
    sample_index: usize,
    pub sample_count: usize,
    ack_bytes: u64,
    /// The clock of the receiver at the start of the current sample.
    remote_at: u64,
    pub last_ack: Option<Instant>,

    budget: usize,
    growth_ack: usize,
    pub budget_limited: bool,
    pub sample_limited: bool,
    startup_done: bool,

    pub timeout_streak: u32,
    pub last_timeout: Option<Instant>,
    pub penalty_until: Option<Instant>,
    pub penalty_span: Duration,

    pub ping_at: Option<Instant>,
    pub ping_id: u64,
    pub heard_at: Instant,
    /// The first DATA or PING without any answer since.
    pub silent_since: Option<Instant>,
    pub evacuated: bool,
    pub write_started: Option<Instant>,
    pub evacuated_write: Option<Instant>,
    /// The last ACK or PONG here, and when the newest DATA confirmed was sent.
    pub confirmed_at: Option<Instant>,
    pub confirmed_sent: Option<Instant>,
    /// Stuck, although the other carriers keep delivering.
    pub overtaken: bool,

    pub relay_sessions: usize,
    pub relay_checked: Option<Instant>,
    adaptive: usize,
    adaptive_at: Option<Instant>,
    lean: f64,
    stretch: f64,
    stretch_step: f64,
    stretch_wait: f64,
    stretch_trial: Option<Instant>,
    stretch_next: Option<Instant>,
    stretch_from: f64,

    pub standing: Standing,

    pub sent: u64,
    pub received: u64,
    pub errors: u64,
    pub connects: u64,
    pub last_error: String,
}

impl Carrier {
    pub fn new(id: u64, epoch: u32, address: String, configured: f64, now: Instant) -> Self {
        Carrier {
            id,
            epoch,
            address,
            active: true,
            stop: CancellationToken::new(),
            farewell: None,
            writer: None,
            highest_generation: 0,
            next_generation: 0,
            queue: VecDeque::with_capacity(QUEUE),
            fast: VecDeque::with_capacity(FAST_QUEUE),
            reliable: VecDeque::new(),
            control: VecDeque::new(),
            streak: 0,
            turn: 0,
            burst: 0,
            outstanding: 0,
            queued: 0,
            control_outstanding: 0,
            rtt: 0.050,
            min_rtt: 0.0,
            // An assumption, not zero: one short quiet moment at the start must
            // not decide which carrier is used.
            goodput: (4 << 20) as f64,
            configured,
            samples: [(4 << 20) as f64; 8],
            sample_index: 0,
            sample_count: 0,
            ack_bytes: 0,
            remote_at: 0,
            last_ack: None,
            budget: 0,
            growth_ack: 0,
            budget_limited: false,
            sample_limited: false,
            startup_done: false,
            timeout_streak: 0,
            last_timeout: None,
            penalty_until: None,
            penalty_span: Duration::ZERO,
            ping_at: None,
            ping_id: 0,
            heard_at: now,
            silent_since: None,
            evacuated: false,
            write_started: None,
            evacuated_write: None,
            confirmed_at: None,
            confirmed_sent: None,
            overtaken: false,
            relay_sessions: 0,
            relay_checked: None,
            adaptive: 0,
            adaptive_at: None,
            lean: 0.0,
            stretch: 0.0,
            stretch_step: 0.0,
            stretch_wait: 0.0,
            stretch_trial: None,
            stretch_next: None,
            stretch_from: 0.0,
            standing: Standing::default(),
            sent: 0,
            received: 0,
            errors: 0,
            connects: 0,
            last_error: String::new(),
        }
    }

    pub fn penalized(&self, now: Instant) -> bool {
        self.penalty_until.is_some_and(|t| now < t)
    }

    pub fn base_rtt(&self) -> f64 {
        if self.min_rtt > 0.0 { self.min_rtt } else { self.rtt.max(0.001) }
    }

    pub fn heard(&mut self, now: Instant) {
        self.heard_at = now;
        self.silent_since = None;
        self.evacuated = false;
    }

    pub fn confirmed(&mut self, now: Instant) {
        self.confirmed_at = Some(now);
        self.overtaken = false;
    }

    /// Whether it seems dead, long before the connection breaks. New work
    /// prefers others; any frame that arrives clears this.
    pub fn suspect(&self, now: Instant) -> bool {
        let limit = (3.0 * self.rtt).max(0.3).min((3.0 * self.min_rtt).max(1.0));
        self.overtaken || self.silent_since.is_some_and(|t| since(Some(t), now) > limit)
    }

    /// Whether the socket does not take data. Only the weighted mode asks.
    pub fn stalled(&self, now: Instant) -> bool {
        self.write_started.is_some_and(|t| since(Some(t), now) >= (2.0 * self.min_rtt).max(0.1))
    }

    pub fn release_flight(&mut self, data: bool, cost: usize) {
        let n = if data { &mut self.outstanding } else { &mut self.control_outstanding };
        *n = n.saturating_sub(cost);
    }

    pub fn release_queued(&mut self, data: bool, cost: usize) {
        if data {
            self.queued = self.queued.saturating_sub(cost);
        }
    }

    pub fn observe_rtt(&mut self, sample: f64) {
        if sample <= 0.0 {
            return;
        }
        if self.min_rtt == 0.0 {
            (self.min_rtt, self.rtt) = (sample, sample);
        } else {
            self.min_rtt = self.min_rtt.min(sample);
            self.rtt = 0.875 * self.rtt + 0.125 * sample;
        }
    }

    /// Takes the confirmation of DATA into account. stamp is the clock of the
    /// receiver in microseconds: only its differences matter, so that delays on
    /// the way back do not look like a slow line.
    pub fn observe_delivery(&mut self, now: Instant, sent_at: Option<Instant>, bytes: usize, stamp: u64) {
        if let Some(t) = sent_at {
            self.observe_rtt(since(Some(t), now));
        }
        self.last_ack = Some(now);
        if !self.startup_done {
            self.growth_ack += bytes;
            if self.sample_count >= 2 && self.min_rtt > 0.0 && self.rtt > 2.0 * self.min_rtt {
                self.startup_done = true;
            }
            if self.budget_limited && self.growth_ack >= self.flight_budget() {
                self.budget = MAX_BUDGET.min(2 * self.flight_budget());
                self.growth_ack = 0;
                self.budget_limited = false;
            }
            if self.budget >= MAX_BUDGET || self.sample_count >= 6 {
                self.startup_done = true;
            }
        }
        if stamp == 0 || stamp <= self.remote_at {
            return;
        }
        if self.remote_at == 0 || stamp - self.remote_at > 10_000_000 {
            self.remote_at = stamp;
            self.ack_bytes = 0;
            return;
        }
        self.ack_bytes += bytes as u64;
        let elapsed = (stamp - self.remote_at) as f64 / 1e6;
        if elapsed < self.min_rtt.max(0.1) {
            return;
        }
        let observed = self.ack_bytes as f64 / elapsed;
        let limited = std::mem::take(&mut self.sample_limited);
        self.ack_bytes = 0;
        self.remote_at = stamp;
        // A carrier that was not filled showed its use, not what it can do.
        if observed < self.goodput && !limited {
            return;
        }
        self.samples[self.sample_index] = observed.clamp(MIN_RATE, (1u64 << 30) as f64);
        self.sample_index = (self.sample_index + 1) % self.samples.len();
        self.goodput = self.samples.iter().copied().fold(MIN_RATE, f64::max);
        self.sample_count += 1;
        self.update_budget();
    }

    /// The best rate among samples that were really measured, and their number.
    pub fn measured(&self) -> (f64, usize) {
        let n = self.sample_count.min(self.samples.len());
        self.samples[..n].iter().filter(|&&r| r > 0.0).fold((0.0, 0), |(rate, n), &r| (r.max(rate), n + 1))
    }

    /// Called before the first DATA on an idle carrier.
    pub fn start_flight(&mut self, now: Instant) {
        if self.outstanding != 0 || since(self.last_ack, now) <= (3.0 * self.rtt).max(0.2) {
            return;
        }
        self.remote_at = 0;
        self.ack_bytes = 0;
        self.sample_limited = false;
        if self.last_ack.is_some() && since(self.last_ack, now) > 5.0 {
            self.budget = MIN_BUDGET;
            self.samples = [0.0; 8];
            self.sample_index = 0;
            self.startup_done = false;
            self.growth_ack = 0;
        }
    }

    /// After repeated timeouts.
    pub fn slow_down(&mut self) {
        self.goodput = (self.goodput * 0.5).max(MIN_RATE);
        self.samples = [0.0; 8];
        self.sample_index = 0;
        self.budget = MIN_BUDGET.max(self.flight_budget() / 2);
        self.startup_done = true;
    }

    pub fn flight_budget(&self) -> usize {
        self.budget.clamp(MIN_BUDGET, MAX_BUDGET)
    }

    fn update_budget(&mut self) {
        let rtt = if self.min_rtt > 0.0 { self.min_rtt } else { self.rtt }.clamp(0.001, 1.0);
        let feedback = self.rtt.max(rtt).min(4.0 * rtt);
        let want = (self.goodput.max(MIN_RATE) * (1.25 * feedback + 0.015)) as usize + 2 * MAX_PAYLOAD;
        let want = want.clamp(MIN_BUDGET, MAX_BUDGET);
        let current = self.flight_budget();
        self.budget = if want > current {
            want.min(2 * current)
        } else if want < current * 3 / 4 && (self.startup_done || self.sample_count == 0) {
            want.max(current * 3 / 4)
        } else {
            current
        };
    }

    fn rate_floor(&self) -> f64 {
        SOLO_FLOOR / self.relay_sessions.max(1) as f64
    }

    /// The flight for a line with a known rate. The rate is an upper bound, not
    /// a promise: measurements lower it, and so do signs of trouble.
    fn adaptive_target(&self, now: Instant) -> usize {
        let configured = self.configured;
        let base = if self.min_rtt > 0.0 { self.min_rtt } else { self.rtt }.clamp(0.001, 1.0);
        let mut rate = configured;
        if self.sample_count >= 3 && self.goodput >= MIN_RATE {
            rate = rate.min(self.goodput.max(self.rate_floor() * configured));
        }
        let mut factor: f64 = 1.65;
        if self.sample_count >= 2 {
            factor = if self.rtt > 2.0 * base { 1.25 } else { 1.50 };
        }
        if self.timeout_streak > 0 || self.penalized(now) {
            factor = factor.min(1.0);
        }
        if self.write_started.is_some_and(|t| since(Some(t), now) > (2.0 * base).max(0.1)) {
            factor = factor.min(0.85);
        }
        if self.outstanding > 0 && self.last_ack.is_some() && since(self.last_ack, now) > (4.0 * base).max(0.75) {
            factor = factor.min(1.0);
        }
        // A line that already delivers its rate gains nothing from a queue.
        factor -= self.lean * (factor - LEAN_FACTOR).max(0.0);
        let want = rate * (factor * base + 0.015 - 0.010 * self.lean) + configured * self.stretch;
        (want as usize + 2 * MAX_PAYLOAD).clamp(MIN_BUDGET, MAX_BUDGET)
    }

    /// Finds out why a full flight does not reach the share of the line. If the
    /// path became longer, more flight brings more rate and stays. If the line
    /// is just slower, it only brings delay and is taken back.
    fn update_stretch(&mut self, share: f64, now: Instant) {
        if self.goodput >= share {
            self.stretch_trial = None;
            if self.goodput >= 1.05 * share {
                self.stretch *= 0.99;
            }
        } else if self.timeout_streak > 0 || self.penalized(now) {
            self.stretch = 0.0;
            self.stretch_trial = None;
        } else if self.sample_count < 3 || self.lean > 0.0 || self.outstanding < self.adaptive * 9 / 10 {
            self.stretch_trial = None; // the application is the limit
        } else if self.stretch_trial.is_some() {
            if since(self.stretch_trial, now) < (4.0 * self.rtt).max(0.4) {
                return;
            }
            self.stretch_trial = None;
            if self.goodput >= 1.05 * self.stretch_from {
                self.stretch_wait = 0.0;
                return;
            }
            self.stretch = (self.stretch - self.stretch_step).max(0.0);
            self.stretch_wait = (2.0 * self.stretch_wait).clamp(2.0, 30.0);
            self.stretch_next = Some(now + secs(self.stretch_wait));
        } else if self.stretch_next.is_none_or(|t| now >= t) && self.stretch < MAX_STRETCH {
            self.stretch_step = (self.min_rtt / 2.0).max(0.010);
            self.stretch += self.stretch_step;
            self.stretch_from = self.goodput;
            self.stretch_trial = Some(now);
        }
    }

    /// The flight in weighted mode. Changes at most every 100 ms and in steps.
    pub fn adaptive_budget(&mut self, now: Instant) -> usize {
        if self.adaptive > 0 && since(self.adaptive_at, now) < 0.1 {
            return self.adaptive;
        }
        let share = LEAN_SHARE * self.configured / self.relay_sessions.max(1) as f64;
        self.lean = if self.sample_count >= 3 && self.goodput >= share { (self.lean + 0.1).min(1.0) } else { (self.lean - 0.25).max(0.0) };
        self.update_stretch(share, now);
        let target = self.adaptive_target(now);
        let old = self.adaptive;
        let step = (old / 4).max(MAX_PAYLOAD);
        self.adaptive = if old == 0 { target } else { target.clamp(old.saturating_sub(step), old + step) }.clamp(MIN_BUDGET, MAX_BUDGET);
        self.adaptive_at = Some(now);
        self.adaptive
    }

    /// The same without changing anything.
    pub fn adaptive_now(&self, now: Instant) -> usize {
        if self.adaptive > 0 { self.adaptive } else { self.adaptive_target(now) }
    }
}
