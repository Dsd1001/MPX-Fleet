//! Which frame goes on which carrier, and when.

use super::carrier::{Carrier, FAST_QUEUE, MAX_BUDGET, QUEUE, RELIABLE_QUEUE, Ref, Role, since};
use super::core::{Core, Mode, OPEN_WINDOW, relay_host};
use crate::crypto::{BATCH_BYTES, BATCH_FRAMES};
use crate::wire::{Frame, MAX_PAYLOAD};
use std::collections::VecDeque;
use std::time::Instant;

/// What small answers may send ahead of bulk DATA before anything of it is
/// confirmed.
pub const TOKENS: usize = 256 << 10;
const BUSY_TOKENS: usize = 64 << 10;

/// The sum of all flights in weighted mode.
const MAX_FLIGHT: usize = 48 << 20;
const CONTROL_BUDGET: usize = 16 << 10;
const CONTROL_BURST: u32 = 16;
const FAST_BURST: u32 = 4;
/// Flight of a carrier that protect does not know yet.
const LEARNING_DEBT: usize = 4 * (MAX_PAYLOAD + 64);

pub enum Take {
    /// There are frames to send.
    Some,
    Wait,
    /// The connection is over, after this frame if there is one.
    End(Option<Frame>),
}

impl Core {
    // ---- Tokens of the fast lane

    fn token_cap(&self) -> usize {
        if self.streams.len() >= 64 || self.ready_bytes >= 8 << 20 { BUSY_TOKENS } else { TOKENS }
    }

    pub fn refund(&mut self, cost: usize) {
        self.tokens = (self.tokens + cost).min(self.token_cap());
    }

    pub fn refill(&mut self, cost: usize) {
        self.refund((cost / 8).max(1));
    }

    // ---- Choosing a carrier

    fn responsive_except(&self, avoid: Option<usize>, now: Instant) -> bool {
        let good = |c: &Carrier| c.active && !c.penalized(now) && !c.suspect(now) && !(self.weighted() && c.stalled(now));
        self.carriers.iter().enumerate().any(|(i, c)| Some(i) != avoid && good(c))
    }

    fn eligible(&mut self, i: usize) -> bool {
        let c = &mut self.carriers[i];
        match c.standing.role {
            Role::Active => true,
            Role::Learning if c.outstanding + MAX_PAYLOAD + 64 > LEARNING_DEBT => {
                c.sample_limited = true;
                false
            }
            Role::Learning => true,
            _ => false,
        }
    }

    /// A carrier for DATA that last timed out on avoid.
    fn path(&mut self, avoid: Option<Ref>, now: Instant) -> Option<usize> {
        let preferred = |c: &Carrier| c.active && matches!(c.standing.role, Role::Active | Role::Learning);
        let restricted = self.restricted && self.carriers.iter().any(preferred);
        if restricted {
            // Carriers that are out get a frame now and then to prove themselves.
            let due = |c: &Carrier| {
                let period = match c.standing.role {
                    Role::Probe => 1.0,
                    Role::Backup => 5.0,
                    _ => return false,
                };
                c.active && !c.penalized(now) && c.outstanding == 0 && c.queue.len() < QUEUE && since(c.standing.last_probe, now) >= period
            };
            let probe = self.carriers.iter().enumerate().filter(|(_, c)| due(c)).min_by_key(|(_, c)| c.standing.last_probe);
            if let Some((i, _)) = probe {
                return Some(i);
            }
        }
        self.aggregate(avoid, restricted, now)
    }

    fn aggregate(&mut self, avoid: Option<Ref>, restricted: bool, now: Instant) -> Option<usize> {
        let weighted = self.weighted();
        let n = self.carriers.len();
        if weighted && self.carriers.iter().filter(|c| c.active).map(|c| c.outstanding).sum::<usize>() >= MAX_FLIGHT {
            return None;
        }
        let mut healthy = false;
        let mut avoid = avoid.and_then(|r| self.slot(r));
        let mut alternative = avoid.is_none();
        for i in 0..n {
            let usable = self.carriers[i].active && !self.carriers[i].penalized(now) && (!restricted || self.eligible(i));
            healthy |= usable;
            alternative |= usable && Some(i) != avoid && self.carriers[i].timeout_streak == 0 && !self.carriers[i].suspect(now);
        }
        if !alternative {
            avoid = None;
        }
        let responsive = self.responsive_except(None, now);
        let mut best = None;
        let (mut best_score, mut earliest) = (f64::MAX, f64::MAX);
        for i in 0..n {
            let c = &self.carriers[i];
            if !c.active || Some(i) == avoid || responsive && c.suspect(now) || healthy && c.penalized(now) || restricted && !self.eligible(i) {
                continue;
            }
            self.count_relay(i, now);
            let c = &mut self.carriers[i];
            let configured = weighted && c.configured > 0.0;
            let rate = if configured { c.configured } else { c.goodput.max(65536.0) };
            // The flight already includes what waits in queues; the measured
            // round trip time would count that twice.
            let base = if c.min_rtt > 0.0 { c.min_rtt } else { c.rtt };
            let score = base / 2.0 + (c.outstanding + MAX_PAYLOAD) as f64 / rate;
            earliest = earliest.min(score);
            let budget = if configured { c.adaptive_budget(now) } else { c.flight_budget() };
            if c.outstanding >= budget {
                c.budget_limited = true;
                c.sample_limited = true;
                continue;
            }
            if c.queue.len() >= QUEUE || weighted && c.stalled(now) {
                continue;
            }
            if score < best_score {
                (best, best_score) = (Some(i), score);
            }
        }
        // Better to wait for a much faster carrier than to use this one.
        if !weighted && best_score > earliest + 0.025 {
            return None;
        }
        best
    }

    fn count_relay(&mut self, i: usize, now: Instant) {
        let Some((relays, key)) = &self.relays else { return };
        let c = &mut self.carriers[i];
        if !(self.mode == Mode::Weighted && c.configured > 0.0) || since(c.relay_checked, now) < 0.1 {
            return;
        }
        c.relay_checked = Some(now);
        // Small requests build no queue; only a well filled flight counts.
        let busy = c.outstanding >= (4 * MAX_PAYLOAD).max(c.adaptive_now(now) / 2);
        c.relay_sessions = relays.observe(relay_host(&c.address), *key, busy, now);
    }

    /// The quickest carrier with a reserved place, for a small answer.
    fn fast_path(&self, cost: usize, now: Instant) -> Option<usize> {
        if self.carriers.iter().filter(|c| c.active).map(|c| c.outstanding).sum::<usize>() + cost >= MAX_FLIGHT {
            return None;
        }
        let mut best = None;
        for (i, c) in self.carriers.iter().enumerate() {
            if !c.active || c.configured <= 0.0 || c.penalized(now) || c.stalled(now) || c.suspect(now) || c.fast.len() >= FAST_QUEUE {
                continue;
            }
            if c.outstanding + cost > MAX_BUDGET.min(c.adaptive_now(now) + 2 * MAX_PAYLOAD) {
                continue;
            }
            let score = c.base_rtt() + 0.20 * (c.outstanding + cost) as f64 / c.configured.max(65536.0) + 0.008 * c.fast.len() as f64;
            if best.is_none_or(|(s, _)| score < s) {
                best = Some((score, i));
            }
        }
        best.map(|(_, i)| i)
    }

    // ---- Giving frames to carriers

    /// The oldest DATA of a stream that waits.
    fn head(&mut self, stream: u64) -> Option<u64> {
        loop {
            let st = self.streams.get(&stream).filter(|st| st.ready > 0)?;
            let id = *st.queue.front()?;
            if self.pending_mut(id).is_some_and(|p| p.ready) {
                return Some(id);
            }
            self.streams.get_mut(&stream).unwrap().queue.pop_front();
        }
    }

    pub fn dispatch(&mut self, now: Instant) {
        if self.closed.is_some() || self.active() == 0 {
            return;
        }
        self.dispatch_controls(now);
        let before = self.ready_bytes;
        while self.dispatch_fast(now) {}
        while !self.ring.is_empty() && self.upload.open(now) {
            let stream = self.ring[0];
            let Some(id) = self.head(stream) else {
                self.ring.pop_front();
                if let Some(st) = self.streams.get_mut(&stream) {
                    st.in_ring = false;
                }
                continue;
            };
            if !self.dispatch_data(stream, id, now) {
                break;
            }
            self.ring.rotate_left(1);
            // A stream with much to send gets another turn now and then.
            self.sequence += 1;
            if self.sequence.is_multiple_of(8) && self.streams.get(&self.bulk).is_some_and(|st| st.ready >= 4) {
                let bulk = self.bulk;
                if let Some(id) = self.head(bulk)
                    && !self.dispatch_data(bulk, id, now)
                {
                    break;
                }
            }
        }
        if self.ready_bytes < before {
            self.wake_writers();
        }
    }

    fn dispatch_data(&mut self, stream: u64, id: u64, now: Instant) -> bool {
        let avoid = self.pending_mut(id).and_then(|p| p.timed_out);
        let Some(i) = self.path(avoid, now) else { return false };
        self.assign(stream, id, i, false, now);
        true
    }

    fn dispatch_fast(&mut self, now: Instant) -> bool {
        let Some(&stream) = self.fast_ring.front() else { return false };
        self.tokens = self.tokens.min(self.token_cap());
        let id = self.head(stream);
        let cost = id.and_then(|id| self.pending_mut(id)).filter(|p| p.fast()).map(|p| p.cost);
        let (Some(id), Some(cost)) = (id, cost) else {
            self.fast_ring.pop_front();
            if let Some(st) = self.streams.get_mut(&stream) {
                st.in_fast = false;
            }
            return true;
        };
        if cost > self.tokens {
            return false;
        }
        let Some(i) = self.fast_path(cost, now) else { return false };
        self.tokens -= cost;
        self.pending_mut(id).unwrap().charged = true;
        self.assign(stream, id, i, true, now);
        true
    }

    fn assign(&mut self, stream: u64, id: u64, i: usize, fast: bool, now: Instant) {
        self.unready(id);
        self.streams.get_mut(&stream).unwrap().queue.pop_front();
        let r = self.reference(i);
        let p = self.pending_mut(id).unwrap();
        p.path = Some(r);
        p.generation += 1;
        p.sent_at = None;
        let (cost, generation) = (p.cost, p.generation);
        let protect = self.effective == Mode::Protect;
        let c = &mut self.carriers[i];
        c.start_flight(now);
        c.outstanding += cost;
        c.queued += cost;
        (if fast { &mut c.fast } else { &mut c.queue }).push_back((id, generation));
        if protect && matches!(c.standing.role, Role::Probe | Role::Backup) {
            c.standing.last_probe = Some(now);
            c.standing.probe_id = id;
        }
        self.wakes.extend(c.writer.take());
        self.upload.charge(cost);
    }

    fn dispatch_controls(&mut self, now: Instant) {
        while let Some(&id) = self.controls.front() {
            let Some((cost, timed_out)) = self.pending_mut(id).filter(|p| p.ready).map(|p| (p.cost, p.timed_out)) else {
                self.controls.pop_front();
                continue;
            };
            let mut best = None;
            for (i, c) in self.carriers.iter().enumerate() {
                if !c.active || c.reliable.len() >= RELIABLE_QUEUE || c.control_outstanding + cost > CONTROL_BUDGET {
                    continue;
                }
                let avoid = self.weighted() && c.stalled(now) || c.suspect(now) || timed_out == Some(self.reference(i));
                let score = (avoid, c.control_outstanding);
                if best.is_none_or(|(s, _)| score < s) {
                    best = Some((score, i));
                }
            }
            let Some((_, i)) = best else { return };
            self.controls.pop_front();
            self.unready(id);
            let r = self.reference(i);
            let p = self.pending_mut(id).unwrap();
            p.path = Some(r);
            p.generation += 1;
            p.sent_at = None;
            let generation = p.generation;
            let c = &mut self.carriers[i];
            c.control_outstanding += cost;
            c.reliable.push_back((id, generation));
            self.wakes.extend(c.writer.take());
        }
    }

    // ---- What a connection sends next

    /// Fills a batch. Called by the writer of a connection when everything
    /// before has been written.
    pub fn take(&mut self, r: Ref, out: &mut Vec<Frame>, now: Instant) -> Take {
        let i = usize::from(r.slot);
        let c = &mut self.carriers[i];
        if c.epoch != r.epoch {
            return Take::End(None);
        }
        c.write_started = None;
        c.evacuated_write = None;
        if !c.active {
            return Take::End(c.farewell.take());
        }
        let mut wire = 0;
        loop {
            let before = out.len();
            while out.len() < BATCH_FRAMES - 1 && wire + MAX_PAYLOAD + 64 <= BATCH_BYTES && self.take_one(i, r, out, &mut wire, now) {}
            if out.len() == before {
                break;
            }
            self.dispatch(now);
        }
        if out.is_empty() {
            return Take::Wait;
        }
        self.carriers[i].write_started = Some(now);
        Take::Some
    }

    /// Alternates between both kinds of controls, and lets DATA through after a
    /// few of them.
    fn take_one(&mut self, i: usize, r: Ref, out: &mut Vec<Frame>, wire: &mut usize, now: Instant) -> bool {
        let c = &mut self.carriers[i];
        c.turn = c.turn.wrapping_add(1);
        let (id, generation) = if c.streak >= CONTROL_BURST && !c.queue.is_empty() {
            c.streak = 0;
            c.queue.pop_front().unwrap()
        } else if !c.control.is_empty() && (c.turn % 2 == 1 || c.reliable.is_empty()) {
            c.streak += 1;
            let f = c.control.pop_front().unwrap();
            *wire += 32;
            out.push(f);
            return true;
        } else if let Some(t) = c.reliable.pop_front() {
            c.streak += 1;
            t
        } else if !c.fast.is_empty() && (c.burst < FAST_BURST || c.queue.is_empty()) {
            c.streak = 0;
            c.burst += 1;
            c.fast.pop_front().unwrap()
        } else if let Some(t) = c.queue.pop_front() {
            c.streak = 0;
            c.burst = 0;
            t
        } else {
            return false;
        };
        let Some(p) = self.pending_mut(id).filter(|p| p.path == Some(r) && p.generation == generation) else { return true };
        p.sent_at = Some(now);
        p.attempts += 1;
        let (f, cost, is_data) = (p.frame.clone(), p.cost, p.is_data());
        *wire += cost;
        let c = &mut self.carriers[i];
        if is_data {
            if c.outstanding == c.queued {
                c.standing.flight_at = Some(now);
            }
            c.release_queued(true, cost);
            c.silent_since.get_or_insert(now);
            c.sent += (cost - 64) as u64;
        }
        let opened = if let Frame::Open { stream, .. } = f { Some(stream) } else { None };
        out.push(f);
        if let Some(stream) = opened {
            // On the same connection the credit cannot overtake the request.
            if let Some(st) = self.streams.get(&stream).filter(|st| !st.closed) {
                out.push(Frame::Credit { stream, consumed: st.rx_read, maximum: st.rx_limit.max(OPEN_WINDOW) });
                *wire += 32;
            }
            // The answer may take long. A ping tells a slow target apart from a
            // carrier that is gone.
            if since(self.carriers[i].ping_at, now) >= 0.1 {
                self.ping(i, now);
            }
        }
        true
    }

    // ---- Moving work away from carriers that are stuck

    /// Lets other carriers send what this one has not sent yet or, with sent,
    /// everything that is unconfirmed. The peer ignores second copies.
    fn move_away(&mut self, i: usize, sent: bool, now: Instant) {
        let r = self.reference(i);
        for k in (0..self.pending.len()).rev() {
            let Some(p) = self.pending[k].as_deref().filter(|p| p.path == Some(r) && (sent || p.sent_at.is_none())) else { continue };
            let (is_data, cost, was_sent) = (p.is_data(), p.cost, p.sent_at.is_some());
            let c = &mut self.carriers[i];
            c.release_flight(is_data, cost);
            if was_sent {
                self.retransmits += 1;
            } else {
                c.release_queued(is_data, cost);
            }
            self.take_back(self.base + k as u64, r);
        }
        let (keep, others): (VecDeque<Frame>, VecDeque<Frame>) =
            std::mem::take(&mut self.carriers[i].control).into_iter().partition(|f| matches!(f, Frame::Ping(_) | Frame::Pong(_)));
        self.carriers[i].control = keep;
        for f in others {
            self.control(None, f, now);
        }
    }

    pub fn evacuate(&mut self, now: Instant) {
        for i in 0..self.carriers.len() {
            let c = &self.carriers[i];
            let suspect = c.suspect(now) && !c.evacuated;
            let started = c.write_started.filter(|t| c.evacuated_write != Some(*t) && since(Some(*t), now) >= (2.0 * c.min_rtt).max(0.3));
            if !c.active || !suspect && started.is_none() || !self.responsive_except(Some(i), now) {
                continue;
            }
            let c = &mut self.carriers[i];
            c.evacuated |= suspect;
            c.evacuated_write = started.or(c.evacuated_write);
            self.move_away(i, suspect, now);
        }
    }

    /// One lost packet can hold a connection for a few hundred ms, with all
    /// streams that have a part there. Load makes confirmations late, but they
    /// keep coming; a carrier without any, while most others confirm what was
    /// sent later, is stuck.
    fn is_overtaken(&self, i: usize, now: Instant) -> bool {
        let c = &self.carriers[i];
        if !c.active || c.outstanding == 0 || c.overtaken || since(c.confirmed_at, now) < 0.045 {
            return false;
        }
        let r = Some(self.reference(i));
        let sent = self.pending.iter().flatten().filter(|p| p.path == r && p.is_data()).filter_map(|p| p.sent_at).min();
        let Some(oldest) = sent.filter(|&t| since(Some(t), now) >= c.rtt + 0.0225) else { return false };
        let (mut ahead, mut others) = (0, 0);
        for o in self.carriers.iter().filter(|o| o.epoch != c.epoch && o.active && !o.overtaken && o.outstanding > 0) {
            others += 1;
            ahead += (since(o.confirmed_at, now) <= 0.025 && o.confirmed_sent.is_some_and(|t| t > oldest)) as usize;
        }
        ahead > 0 && 2 * ahead > others
    }

    pub fn evacuate_overtaken(&mut self, now: Instant) {
        for i in 0..self.carriers.len() {
            if self.resend_credit > 0 && self.is_overtaken(i, now) && self.responsive_except(Some(i), now) {
                self.carriers[i].overtaken = true;
                self.resend_credit -= self.carriers[i].outstanding as isize;
                self.move_away(i, true, now);
            }
        }
    }

    // ---- The modes auto and protect

    fn adapts(&self) -> bool {
        matches!(self.mode, Mode::Auto | Mode::Protect)
    }

    /// The best rate and round trip time among carriers that are measured.
    fn reference_values(&self, now: Instant) -> Option<(f64, f64)> {
        let known = self.carriers.iter().filter(|c| c.active && !c.penalized(now) && c.measured().1 >= 3);
        let (rate, rtt) = known.fold((0.0, f64::MAX), |(rate, rtt), c| (c.measured().0.max(rate), c.base_rtt().min(rtt)));
        (rate > 0.0).then_some((rate, rtt))
    }

    fn target_role(&self, i: usize, now: Instant) -> Role {
        let c = &self.carriers[i];
        let (rate, samples) = c.measured();
        let Some((best_rate, best_rtt)) = self.reference_values(now).filter(|_| samples >= 3) else { return Role::Learning };
        let rtt = c.base_rtt();
        if rtt > 3.0 * best_rtt {
            return Role::Backup;
        }
        let slow = rate < 0.50 * best_rate;
        if slow && rtt <= 2.0 * best_rtt {
            // Equal carriers may get uneven work at first.
            if self.mode == Mode::Auto && c.standing.role == Role::Learning && samples < 5 {
                return Role::Learning;
            }
            // It could not show more with the flight it was allowed.
            if c.standing.role == Role::Active && ((c.flight_budget() + MAX_PAYLOAD + 64) as f64) < 0.50 * best_rate * rtt.max(c.rtt) {
                return Role::Active;
            }
        }
        if rate < 0.15 * best_rate {
            Role::Backup
        } else if slow || rtt > 2.0 * best_rtt {
            Role::Probe
        } else {
            Role::Active
        }
    }

    fn set_role(&mut self, i: usize, role: Role, now: Instant) {
        let s = &mut self.carriers[i].standing;
        if s.role != role {
            s.role = role;
            s.bad_epochs = 0;
            s.good_probes = 0;
            s.healthy_since = None;
            s.probe_id = 0;
            s.last_probe = Some(now);
        }
    }

    /// Judges a carrier by a confirmation of DATA that was sent once.
    pub fn judge(&mut self, i: usize, id: u64, now: Instant) {
        let c = &mut self.carriers[i];
        c.standing.acks += 1;
        let before = c.standing.role;
        let probed = c.standing.probe_id == id;
        if probed {
            c.standing.probe_id = 0;
        }
        let advanced = c.sample_count > c.standing.epoch;
        c.standing.epoch = c.sample_count;
        if !self.adapts() {
            if advanced && self.carriers[i].sample_count >= 3 {
                self.set_role(i, Role::Active, now);
            }
            return;
        }
        if advanced {
            let target = self.target_role(i, now);
            let s = &mut self.carriers[i].standing;
            if s.role == Role::Learning && target != Role::Learning {
                self.set_role(i, target, now);
            } else if target == Role::Active {
                s.bad_epochs = 0;
            } else if target != Role::Learning {
                s.bad_epochs += 1;
                s.good_probes = 0;
                s.healthy_since = None;
                if s.bad_epochs >= 3 && (s.role == Role::Active || target == Role::Backup) {
                    self.set_role(i, target, now);
                }
            }
        }
        // Too slow to ever get enough work for a measurement.
        let c = &self.carriers[i];
        if c.standing.role == Role::Learning
            && c.standing.acks >= 3
            && c.min_rtt > 0.0
            && let Some((_, best)) = self.reference_values(now)
            && c.base_rtt() > 2.0 * best
        {
            self.set_role(i, if c.base_rtt() > 3.0 * best { Role::Backup } else { Role::Probe }, now);
        }
        if probed {
            if self.target_role(i, now) == Role::Active && !self.carriers[i].penalized(now) {
                if self.carriers[i].standing.role == Role::Backup {
                    self.set_role(i, Role::Probe, now);
                }
                let s = &mut self.carriers[i].standing;
                if s.role == Role::Probe {
                    let start = *s.healthy_since.get_or_insert(now);
                    s.good_probes += 1;
                    if s.good_probes >= 3 && since(Some(start), now) >= 2.0 {
                        self.set_role(i, Role::Active, now);
                    }
                }
            } else {
                let s = &mut self.carriers[i].standing;
                s.good_probes = 0;
                s.healthy_since = None;
            }
        }
        if advanced || probed || self.carriers[i].standing.role != before {
            self.refresh_mode(now, advanced);
        }
    }

    /// A carrier failed to deliver.
    pub fn mode_issue(&mut self, i: usize, now: Instant) {
        // Without anything to compare with, a slow start is no evidence.
        if !self.adapts() || self.mode == Mode::Auto && self.effective == Mode::Aggregate && self.reference_values(now).is_none() {
            return;
        }
        self.last_issue = Some(now);
        self.set_role(i, Role::Backup, now);
        self.refresh_mode(now, false);
    }

    pub fn sweep_mode(&mut self, now: Instant) {
        if !self.adapts() {
            return;
        }
        for i in 0..self.carriers.len() {
            let c = &self.carriers[i];
            let progress = c.standing.progress_at.or(c.last_ack).max(c.standing.flight_at);
            if c.active && c.outstanding > c.queued && progress.is_some() && since(progress, now) > (4.0 * c.base_rtt()).max(0.5) {
                self.mode_issue(i, now);
            }
        }
    }

    /// Decides whether auto protects now, and when it stops.
    pub fn refresh_mode(&mut self, now: Instant, advanced: bool) {
        if !self.adapts() {
            self.restricted = false;
            return;
        }
        if self.mode == Mode::Auto {
            let active = || self.carriers.iter().filter(|c| c.active);
            let learning = active().any(|c| c.standing.role == Role::Learning);
            let degraded = active().any(|c| matches!(c.standing.role, Role::Probe | Role::Backup));
            let good = |c: &Carrier| c.standing.role == Role::Active && c.measured().1 >= 3 && !c.penalized(now);
            let all_good = active().next().is_some() && active().all(good);
            if degraded && !learning {
                self.effective = Mode::Protect;
            }
            if self.effective == Mode::Protect {
                if !all_good {
                    self.healthy_since = None;
                    self.recovery = 0;
                } else if self.healthy_since.is_none() {
                    self.healthy_since = Some(now);
                    self.recovery = 0;
                    self.mark_recovery();
                } else if advanced {
                    if self.carriers.iter().filter(|c| c.active).all(|c| c.sample_count > c.standing.recovery_at) {
                        self.recovery += 1;
                        self.mark_recovery();
                    }
                    if self.recovery >= 5 && since(self.healthy_since, now) >= 2.0 && since(self.last_issue, now) >= 2.0 {
                        self.effective = Mode::Aggregate;
                    }
                }
            }
        }
        self.restricted = self.effective == Mode::Protect;
    }

    fn mark_recovery(&mut self) {
        for c in self.carriers.iter_mut().filter(|c| c.active) {
            c.standing.recovery_at = c.sample_count;
        }
    }
}
