//! The state of a session. Nothing here waits or touches the network: every
//! method is called with the lock of the session held and gets the time, which
//! also lets tests run a session on a simulated network.

use super::carrier::{CONTROL_QUEUE, Carrier, Ref, Role, ms, since};
use super::limits::{Relays, Upload};
use super::stream::{LIGHT_BYTES, StreamState, Terminal, Wait};
use crate::error::{Error, Result, code};
use crate::handshake::{Limits, MAX_CARRIERS, MAX_STREAMS};
use crate::wire::{Frame, MAX_PAYLOAD, MAX_VARINT};
use bytes::{Buf, Bytes, BytesMut};
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::Arc;
use std::task::Waker;
use std::time::Instant;

/// What one stream may have underway, and a session as a whole.
pub const STREAM_WINDOW: u64 = 16 << 20;
const SESSION_LIMIT: u64 = 128 << 20;
const SESSION_WINDOW: u64 = 96 << 20;
const MIN_SESSION_WINDOW: u64 = 64 << 20;
/// Credit that goes with the request to open a stream.
pub const OPEN_WINDOW: u64 = 192 << 10;
/// A stream with less underway goes first when there is little room.
pub const YOUNG: u64 = 32 << 10;
const CREDIT_STEP: u64 = 128 << 10;

const MAX_PENDING: usize = 32768;
const MAX_CONTROLS: usize = 4 * MAX_STREAMS;
const MAX_TERMINAL: usize = 8192;
const REMEMBERED: u64 = 8192;
const MAX_AHEAD: u64 = 1 << 22;

const UPLOAD_QUEUE: usize = 2 << 20;
const UPLOAD_FREE: u64 = 256 << 10;
/// Lines that stop all the time must not be filled with second copies: these
/// may take 1/50 of what was delivered.
const RESEND_BURST: isize = 4 << 20;
const RESEND_SHARE: usize = 50;

pub type Ids<T> = HashMap<u64, T, BuildHasherDefault<IdHasher>>;

/// IDs are small numbers that the peer does not choose freely.
#[derive(Default)]
pub struct IdHasher(u64);
impl Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, _: &[u8]) {
        unreachable!()
    }
    fn write_u64(&mut self, v: u64) {
        self.0 = v.wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(29);
    }
}

/// How frames are spread over the carriers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Aggregate, and protect while a carrier is much worse than the others.
    #[default]
    Auto,
    Aggregate,
    Protect,
    /// By the rate that is configured for each line.
    Weighted,
}

impl Mode {
    pub fn parse(text: &str) -> Result<Mode> {
        match text {
            "" | "auto" => Ok(Mode::Auto),
            "aggregate" => Ok(Mode::Aggregate),
            "protect" => Ok(Mode::Protect),
            "weighted" => Ok(Mode::Weighted),
            _ => Err(Error::other("the scheduler must be auto, aggregate, protect or weighted")),
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Mode::Auto => "auto",
            Mode::Aggregate => "aggregate",
            Mode::Protect => "protect",
            Mode::Weighted => "weighted",
        }
    }
}

/// A frame that is sent until the peer confirms it.
pub struct Pending {
    pub frame: Frame,
    pub cost: usize,
    pub created: Instant,
    pub sent_at: Option<Instant>,
    pub path: Option<Ref>,
    /// The last carrier that did not deliver it in time.
    pub timed_out: Option<Ref>,
    /// Counts the times it was given to a carrier or taken back.
    pub generation: u32,
    pub attempts: u32,
    /// DATA of a stream that does not send in bulk.
    pub light: bool,
    pub charged: bool,
    /// Waits for a carrier.
    pub ready: bool,
}

impl Pending {
    pub fn is_data(&self) -> bool {
        matches!(self.frame, Frame::Data { .. })
    }
    pub fn fast(&self) -> bool {
        self.generation == 0 && (self.light || matches!(self.frame, Frame::Data { offset: 0, .. }))
    }
}

pub fn stream_of(f: &Frame) -> u64 {
    match f {
        Frame::Open { stream, .. }
        | Frame::OpenOk { stream, .. }
        | Frame::OpenReject { stream, .. }
        | Frame::Data { stream, .. }
        | Frame::Ack { stream, .. }
        | Frame::Credit { stream, .. }
        | Frame::Fin { stream, .. }
        | Frame::Reset { stream, .. }
        | Frame::Stop { stream, .. }
        | Frame::Consumed { stream, .. }
        | Frame::Probe { stream } => *stream,
        _ => 0,
    }
}

#[derive(Clone, Copy)]
enum Confirm {
    Ack(u64),
    OpenOk,
    Reject(u64),
}

/// A frame of the peer that it may still repeat.
struct Got {
    kind: u8,
    processed: bool,
    len: u32,
    stream: u64,
    value: u64,
    confirm: Option<Confirm>,
}

#[derive(Default)]
struct Credit {
    tx_committed: u64,
    peer_consumed: u64,
    peer_limit: u64,
    /// peer_limit, bounded by what the peer can store.
    send_limit: u64,
    rx_committed: u64,
    rx_consumed: u64,
    rx_limit: u64,
    window_at: Option<Instant>,
    window_consumed: u64,
}

impl Credit {
    fn room(&self) -> u64 {
        let limit = if self.send_limit != 0 { self.peer_limit.min(self.send_limit) } else { self.peer_limit };
        limit.saturating_sub(self.tx_committed)
    }
}

pub struct Core {
    pub server: bool,
    pub mode: Mode,
    /// What auto does now.
    pub effective: Mode,
    pub start: Instant,
    pub closed: Option<Error>,
    /// Tasks to wake once the lock is released.
    pub wakes: Vec<Waker>,
    /// Streams the peer opened since the last look.
    pub opened: Vec<u64>,
    pub driver: Option<Waker>,

    pub carriers: Vec<Carrier>,
    epochs: u32,
    pub peer: Option<Limits>,
    pub no_paths: Option<Instant>,

    pub streams: Ids<StreamState>,
    /// Streams that are not closed on this side.
    pub live: usize,
    terminal: Ids<Terminal>,
    terminal_order: VecDeque<u64>,
    seen: HashSet<u64, BuildHasherDefault<IdHasher>>,
    max_seen: u64,
    next_stream: u64,

    /// Unconfirmed frames by ID, starting with base. Everything below base is
    /// confirmed, and so is every empty place.
    pub pending: VecDeque<Option<Box<Pending>>>,
    pub base: u64,
    retire_sent: u64,
    pub data_frames: usize,
    pub control_frames: usize,
    pub controls: VecDeque<u64>,

    /// Streams with DATA that waits for a carrier, in turn.
    pub ring: VecDeque<u64>,
    pub fast_ring: VecDeque<u64>,
    pub bulk: u64,
    pub sequence: u64,
    pub ready_bytes: usize,
    pub tokens: usize,
    young: VecDeque<u64>,
    old: VecDeque<u64>,

    got: VecDeque<Option<Got>>,
    got_base: u64,
    processed_through: u64,

    credit: Credit,
    pub upload: Upload,
    pub admission: usize,
    pub resend_credit: isize,
    pub relays: Option<(Arc<Relays>, u64)>,
    last_sweep: Option<Instant>,
    scratch: Vec<u64>,

    pub healthy_since: Option<Instant>,
    pub recovery: u32,
    pub last_issue: Option<Instant>,
    pub restricted: bool,

    pub sent: u64,
    pub received: u64,
    pub retransmits: u64,
}

impl Core {
    pub fn new(server: bool, mode: Mode, now: Instant) -> Self {
        Core {
            server,
            mode,
            effective: if mode == Mode::Auto { Mode::Aggregate } else { mode },
            start: now,
            closed: None,
            wakes: Vec::new(),
            opened: Vec::new(),
            driver: None,
            carriers: Vec::new(),
            epochs: 0,
            peer: None,
            no_paths: Some(now),
            streams: Ids::default(),
            live: 0,
            terminal: Ids::default(),
            terminal_order: VecDeque::new(),
            seen: HashSet::default(),
            max_seen: 0,
            next_stream: 1,
            pending: VecDeque::new(),
            base: 1,
            retire_sent: 0,
            data_frames: 0,
            control_frames: 0,
            controls: VecDeque::new(),
            ring: VecDeque::new(),
            fast_ring: VecDeque::new(),
            bulk: 0,
            sequence: 0,
            ready_bytes: 0,
            tokens: super::schedule::TOKENS,
            young: VecDeque::new(),
            old: VecDeque::new(),
            got: VecDeque::new(),
            got_base: 1,
            processed_through: 0,
            credit: Credit { rx_limit: SESSION_WINDOW, ..Credit::default() },
            upload: Upload::default(),
            admission: 32 << 20,
            resend_credit: RESEND_BURST / 2,
            relays: None,
            last_sweep: None,
            scratch: Vec::new(),
            healthy_since: None,
            recovery: 0,
            last_issue: None,
            restricted: mode == Mode::Protect,
            sent: 0,
            received: 0,
            retransmits: 0,
        }
    }

    fn clock(&self, now: Instant) -> u64 {
        now.saturating_duration_since(self.start).as_micros() as u64
    }

    pub fn weighted(&self) -> bool {
        self.mode == Mode::Weighted
    }

    pub fn wake_driver(&mut self) {
        self.wakes.extend(self.driver.take());
    }

    // ---- Carriers

    /// The place of a carrier whose connection still lives.
    pub fn slot(&self, r: Ref) -> Option<usize> {
        let i = usize::from(r.slot);
        self.carriers.get(i).filter(|c| c.active && c.epoch == r.epoch).map(|_| i)
    }

    pub fn reference(&self, i: usize) -> Ref {
        Ref { slot: i as u16, epoch: self.carriers[i].epoch }
    }

    pub fn active(&self) -> usize {
        self.carriers.iter().filter(|c| c.active).count()
    }

    /// The generation for another try of a carrier.
    pub fn next_generation(&mut self, id: u64) -> u64 {
        match self.carriers.iter_mut().find(|c| c.id == id && c.connects > 0) {
            None => 0,
            Some(c) => {
                let next = c.next_generation.max(c.highest_generation + 1);
                c.next_generation = next + 1;
                next
            }
        }
    }

    /// Whether a carrier may join. Changes nothing.
    pub fn admit(&self, id: u64, generation: u64, peer: Limits) -> std::result::Result<(), u64> {
        if self.closed.is_some() {
            return Err(code::SESSION_NOT_FOUND);
        }
        if self.peer.is_some_and(|p| p != peer) {
            return Err(code::SESSION_CONFLICT);
        }
        let old = self.carriers.iter().find(|c| c.id == id && c.connects > 0);
        match old {
            None if generation != 0 => return Err(code::CARRIER_CONFLICT),
            Some(c) if generation <= c.highest_generation => return Err(code::CARRIER_CONFLICT),
            _ => {}
        }
        let limit = (MAX_CARRIERS as u64).min(peer.carriers) as usize;
        if !old.is_some_and(|c| c.active) && self.active() >= limit || old.is_none() && self.carriers.len() >= 256 {
            return Err(code::RESOURCE_LIMIT);
        }
        Ok(())
    }

    pub fn add_carrier(&mut self, id: u64, generation: u64, address: String, configured: f64, peer: Limits, now: Instant) -> Result<Ref> {
        self.admit(id, generation, peer).map_err(|c| match c {
            code::SESSION_NOT_FOUND => Error::Closed,
            code::RESOURCE_LIMIT => Error::Resource("carriers"),
            _ => Error::CarrierConflict,
        })?;
        self.peer.get_or_insert(peer);
        self.epochs += 1;
        let mut c = Carrier::new(id, self.epochs, address, configured, now);
        c.highest_generation = generation;
        c.next_generation = generation + 1;
        c.connects = 1;
        let i = match self.carriers.iter().position(|c| c.id == id) {
            Some(i) => {
                self.detach(i, Error::other("replaced by a new connection"), None, now);
                let old = &mut self.carriers[i];
                c.next_generation = c.next_generation.max(old.next_generation);
                c.connects += old.connects;
                (c.sent, c.received, c.errors) = (old.sent, old.received, old.errors);
                c.last_error = std::mem::take(&mut old.last_error);
                *old = c;
                i
            }
            None => {
                self.carriers.push(c);
                self.carriers.len() - 1
            }
        };
        self.no_paths = None;
        self.advertise_session(now, true);
        self.retire_sent = 0;
        self.advertise_retire(now);
        self.refresh_mode(now, false);
        self.dispatch(now);
        self.wake_writers();
        self.wake_driver();
        Ok(self.reference(i))
    }

    /// Notes that a line could not be connected.
    pub fn dial_failed(&mut self, id: u64, address: &str, error: &Error, now: Instant) {
        let i = self.carriers.iter().position(|c| c.id == id).unwrap_or_else(|| {
            let mut c = Carrier::new(id, 0, address.to_owned(), 0.0, now);
            c.active = false;
            self.carriers.push(c);
            self.carriers.len() - 1
        });
        let c = &mut self.carriers[i];
        if !c.active {
            c.errors += 1;
            c.last_error = error.to_string();
        }
    }

    /// Ends the connection of a carrier. What it had not delivered goes to the
    /// others.
    pub fn detach(&mut self, i: usize, error: Error, farewell: Option<Frame>, now: Instant) {
        if !self.carriers[i].active {
            return;
        }
        let r = self.reference(i);
        let c = &mut self.carriers[i];
        c.active = false;
        c.errors += 1;
        c.last_error = error.to_string();
        if farewell.is_none() {
            c.stop.cancel();
        }
        c.farewell = farewell;
        c.queue.clear();
        c.fast.clear();
        c.reliable.clear();
        c.control.clear();
        (c.outstanding, c.queued, c.control_outstanding) = (0, 0, 0);
        self.wakes.extend(c.writer.take());
        if let Some((relays, key)) = &self.relays {
            relays.forget(relay_host(&c.address), *key);
        }
        if self.closed.is_some() {
            return;
        }
        // Each goes to the front, so the oldest must come last.
        for k in (0..self.pending.len()).rev() {
            let Some(p) = self.pending[k].as_deref_mut().filter(|p| p.path == Some(r)) else { continue };
            self.retransmits += p.sent_at.is_some() as u64;
            p.path = None;
            p.sent_at = None;
            p.generation += 1;
            self.make_ready(self.base + k as u64, true);
        }
        self.refresh_mode(now, false);
        if self.active() == 0 {
            self.no_paths.get_or_insert(now);
            self.retire_sent = 0;
        }
        self.dispatch(now);
        self.wake_driver();
    }

    /// Ends the session. The frame, if any, is sent on that carrier or another.
    pub fn close(&mut self, error: Error, farewell: Option<(Option<Ref>, Frame)>, now: Instant) {
        if self.closed.is_some() {
            return;
        }
        self.closed = Some(error.clone());
        let mut last = farewell.map(|(r, f)| (r.and_then(|r| self.slot(r)).or_else(|| self.carriers.iter().position(|c| c.active)), f));
        for i in 0..self.carriers.len() {
            let f = last.take_if(|(at, _)| *at == Some(i)).map(|(_, f)| f);
            self.detach(i, error.clone(), f, now);
        }
        for st in self.streams.values_mut() {
            self.wakes.extend(st.opener.take());
            self.wakes.extend(st.reader.take());
            self.wakes.extend(st.writer.take());
        }
        self.streams.clear();
        self.terminal.clear();
        self.live = 0;
        self.pending.clear();
        self.got.clear();
        self.ring.clear();
        self.fast_ring.clear();
        self.controls.clear();
        self.opened.clear();
        self.ready_bytes = 0;
        self.wake_driver();
    }

    // ---- Sending frames that need no confirmation

    /// Sends a control frame on a carrier, or on the one that seems fastest.
    pub fn control(&mut self, to: Option<usize>, f: Frame, now: Instant) -> bool {
        let confirm = match f {
            Frame::Ack { id, time, .. } => Some((id, Confirm::Ack(time))),
            Frame::OpenOk { id, .. } => Some((id, Confirm::OpenOk)),
            Frame::OpenReject { id, code, .. } => Some((id, Confirm::Reject(code))),
            _ => None,
        };
        if let Some((id, c)) = confirm
            && let Some(Some(g)) = id.checked_sub(self.got_base).and_then(|k| self.got.get_mut(k as usize))
        {
            g.confirm = Some(c);
        }
        let direct = to.filter(|&i| self.carriers[i].active && self.carriers[i].control.len() < CONTROL_QUEUE);
        let Some(i) = direct.or_else(|| self.control_path(now)) else { return false };
        let c = &mut self.carriers[i];
        c.control.push_back(f);
        self.wakes.extend(c.writer.take());
        true
    }

    fn control_path(&self, now: Instant) -> Option<usize> {
        let mut best = None;
        for (i, c) in self.carriers.iter().enumerate().filter(|(_, c)| c.active && c.control.len() < CONTROL_QUEUE) {
            let mut tier = if c.penalized(now) {
                2
            } else if self.effective == Mode::Protect && c.standing.role != Role::Active {
                1
            } else {
                0
            };
            if self.weighted() && c.stalled(now) || c.suspect(now) {
                tier += 4;
            }
            let debt = c.outstanding + c.control_outstanding + 64 * (c.control.len() + 1);
            let score = (tier, c.base_rtt() / 2.0 + debt as f64 / c.goodput.max(65536.0));
            if best.is_none_or(|(s, _)| score < s) {
                best = Some((score, i));
            }
        }
        best.map(|(_, i)| i)
    }

    // ---- Frames that must arrive

    pub fn pending_mut(&mut self, id: u64) -> Option<&mut Pending> {
        let k = id.checked_sub(self.base)?;
        self.pending.get_mut(k as usize)?.as_deref_mut()
    }

    fn has_control_room(&self) -> bool {
        self.control_frames < MAX_CONTROLS
    }

    /// Gives a frame its ID and sends it once a carrier has room.
    fn queue(&mut self, make: impl FnOnce(u64) -> Frame, now: Instant) -> Option<u64> {
        let id = self.base + self.pending.len() as u64;
        let frame = make(id);
        let is_data = matches!(frame, Frame::Data { .. });
        if id >= MAX_VARINT || !is_data && !self.has_control_room() {
            return None;
        }
        let cost = 64 + if let Frame::Data { data, .. } = &frame { data.len() } else { 0 };
        let mut light = false;
        if let Some(st) = self.streams.get_mut(&stream_of(&frame)) {
            st.pending += 1;
            if is_data {
                light = st.light(cost, now);
                st.pending_data += 1;
            }
        }
        *(if is_data { &mut self.data_frames } else { &mut self.control_frames }) += 1;
        self.pending.push_back(Some(Box::new(Pending {
            frame,
            cost,
            created: now,
            sent_at: None,
            path: None,
            timed_out: None,
            generation: 0,
            attempts: 0,
            light,
            charged: false,
            ready: false,
        })));
        if self.data_frames + self.control_frames == 1 {
            self.wake_driver();
        }
        self.make_ready(id, false);
        Some(id)
    }

    /// Lets a frame wait for a carrier.
    pub fn make_ready(&mut self, id: u64, front: bool) {
        let weighted = self.weighted();
        let Some(p) = self.pending_mut(id).filter(|p| !p.ready) else { return };
        p.ready = true;
        let (cost, stream, fast) = (p.cost, stream_of(&p.frame), p.fast());
        if !p.is_data() {
            if front {
                self.controls.push_front(id)
            } else {
                self.controls.push_back(id)
            }
            return;
        }
        self.ready_bytes += cost;
        let st = self.streams.get_mut(&stream).expect("DATA has a stream until it is confirmed");
        let first = st.ready == 0;
        if first {
            st.queue.clear();
        }
        if front {
            st.queue.push_front(id)
        } else {
            st.queue.push_back(id)
        }
        st.ready += 1;
        if !st.in_ring {
            st.in_ring = true;
            if front { self.ring.push_front(stream) } else { self.ring.push_back(stream) }
        }
        if first && fast && weighted && !st.in_fast {
            st.in_fast = true;
            self.fast_ring.push_back(stream);
        }
        if st.ready >= 4 {
            self.bulk = stream;
        }
    }

    /// Notes that a frame does not wait any more. Its place in the queue is
    /// skipped later.
    pub fn unready(&mut self, id: u64) {
        let Some(p) = self.pending_mut(id).filter(|p| p.ready) else { return };
        p.ready = false;
        if !p.is_data() {
            return;
        }
        let (cost, stream) = (p.cost, stream_of(&p.frame));
        self.ready_bytes -= cost;
        if let Some(st) = self.streams.get_mut(&stream) {
            st.ready -= 1;
        }
    }

    /// Forgets a frame that is confirmed.
    fn settle(&mut self, id: u64, now: Instant) {
        self.unready(id);
        let Some(p) = id.checked_sub(self.base).and_then(|k| self.pending.get_mut(k as usize)).and_then(Option::take) else { return };
        let is_data = p.is_data();
        if p.charged && p.sent_at.is_none() {
            self.refund(p.cost);
        }
        *(if is_data { &mut self.data_frames } else { &mut self.control_frames }) -= 1;
        if let Some(st) = self.streams.get_mut(&stream_of(&p.frame)) {
            st.pending -= 1;
            st.pending_data -= is_data as usize;
        }
        if let Some(i) = p.path.and_then(|r| self.slot(r)) {
            self.carriers[i].release_flight(is_data, p.cost);
            if p.sent_at.is_none() {
                self.carriers[i].release_queued(is_data, p.cost);
            }
        }
        while let Some(None) = self.pending.front() {
            self.pending.pop_front();
            self.base += 1;
        }
        if self.base > self.retire_sent + 32 {
            self.advertise_retire(now);
        }
    }

    fn advertise_retire(&mut self, now: Instant) {
        let through = self.base - 1;
        if through > self.retire_sent && self.active() > 0 && self.control(None, Frame::Retire { through }, now) {
            self.retire_sent = through;
        }
    }

    // ---- What arrives

    pub fn handle(&mut self, r: Ref, f: Frame, now: Instant) -> Result<()> {
        let i = self.slot(r).filter(|_| self.closed.is_none()).ok_or(Error::Closed)?;
        self.carriers[i].heard(now);
        let general = matches!(f, Frame::Ping(_) | Frame::Pong(_) | Frame::Retire { .. } | Frame::SessionCredit { .. } | Frame::Probe { stream: 0 });
        if matches!(f, Frame::CarrierClose { .. } | Frame::SessionClose { .. }) {
            return Ok(()); // whoever reads the connection deals with these
        }
        if !general && stream_of(&f).is_multiple_of(2) {
            return Err(Error::violation("invalid stream ID"));
        }
        let (id, value, len) = match &f {
            Frame::Ping(v) => {
                self.control(Some(i), Frame::Pong(*v), now);
                return Ok(());
            }
            Frame::Pong(v) => {
                let c = &mut self.carriers[i];
                if *v == c.ping_id && c.ping_at.is_some() {
                    c.observe_rtt(since(c.ping_at, now));
                    c.confirmed(now);
                }
                return Ok(());
            }
            Frame::SessionCredit { consumed, maximum } => return self.session_credit(*consumed, *maximum),
            Frame::Retire { through } => return self.retire(*through),
            Frame::Credit { stream, consumed, maximum } => return self.stream_credit(*stream, *consumed, *maximum),
            Frame::Probe { stream } => {
                if self.streams.contains_key(stream) {
                    self.advertise_consumed(*stream, Some(i), now);
                } else if let Some(t) = self.terminal.get(stream) {
                    let f = Frame::Credit { stream: *stream, consumed: t.rx_final, maximum: t.rx_limit };
                    self.control(Some(i), f, now);
                }
                self.advertise_session(now, true);
                return Ok(());
            }
            Frame::OpenOk { stream, id } => return self.confirmed(i, *stream, *id, Confirm::OpenOk, now),
            Frame::Ack { stream, id, time } => return self.confirmed(i, *stream, *id, Confirm::Ack(*time), now),
            Frame::OpenReject { stream, id, code } => return self.rejected(*stream, *id, *code, now),
            Frame::Open { id, .. } => (*id, 0, 0),
            Frame::Data { id, offset, data, .. } => (*id, *offset, data.len()),
            Frame::Fin { id, size, .. } | Frame::Consumed { id, size, .. } | Frame::Reset { id, size, .. } => (*id, *size, 0),
            Frame::Stop { id, code, .. } => (*id, *code, 0),
            Frame::CarrierClose { .. } | Frame::SessionClose { .. } => unreachable!(),
        };
        // An answer to OPEN may still be missing long after it was processed.
        let again = matches!(f, Frame::Open { .. });
        if self.repeated(i, f.type_id() as u8, stream_of(&f), id, value, len as u32, again, now)? {
            return Ok(());
        }
        match f {
            Frame::Data { stream, offset, id, data } => self.on_data(i, stream, offset, id, data, now),
            Frame::Open { stream, id } => self.on_open(i, stream, id, now),
            Frame::Fin { stream, id, size } => self.on_fin(i, stream, id, size, now),
            Frame::Reset { stream, id, size, code } => self.on_reset(i, stream, id, size, code, now),
            Frame::Stop { stream, id, code } => self.on_stop(i, stream, id, code, now),
            Frame::Consumed { stream, id, size } => self.on_consumed(i, stream, id, size, now),
            _ => unreachable!(),
        }?;
        if let Some(Some(g)) = id.checked_sub(self.got_base).and_then(|k| self.got.get_mut(k as usize)) {
            g.processed = true;
        }
        while let Some(Some(Got { processed: true, .. })) = self.got.get((self.processed_through + 1 - self.got_base) as usize) {
            self.processed_through += 1;
        }
        Ok(())
    }

    /// Whether the peer already sent this frame. Then it only missed the answer.
    #[allow(clippy::too_many_arguments)]
    fn repeated(&mut self, i: usize, kind: u8, stream: u64, id: u64, value: u64, len: u32, again: bool, now: Instant) -> Result<bool> {
        let Some(k) = id.checked_sub(self.got_base) else { return Ok(true) };
        if k >= MAX_AHEAD {
            return Err(Error::transmission("transmission ID too far ahead"));
        }
        let k = k as usize;
        if k >= self.got.len() {
            self.got.resize_with(k + 1, || None);
        }
        let Some(g) = &self.got[k] else {
            self.got[k] = Some(Got { kind, processed: false, len, stream, value, confirm: None });
            return Ok(false);
        };
        if (g.kind, g.stream, g.value, g.len) != (kind, stream, value, len) {
            return Err(Error::transmission("transmission ID used for two frames"));
        }
        let Some(c) = g.confirm else { return Ok(g.processed && !again) };
        let f = match c {
            Confirm::Ack(time) => Frame::Ack { stream, id, time },
            Confirm::OpenOk => Frame::OpenOk { stream, id },
            Confirm::Reject(code) => Frame::OpenReject { stream, id, code },
        };
        self.control(Some(i), f, now);
        Ok(true)
    }

    fn retire(&mut self, through: u64) -> Result<()> {
        if through > self.processed_through {
            return Err(Error::transmission("retired a frame that was not processed"));
        }
        while self.got_base <= through {
            self.got.pop_front();
            self.got_base += 1;
        }
        Ok(())
    }

    /// Checks a confirmation for a frame that is not pending any more.
    fn stale(&self, id: u64) -> Result<()> {
        if id >= self.base + self.pending.len() as u64 { Err(Error::transmission("confirmation of a frame that was never sent")) } else { Ok(()) }
    }

    fn confirmed(&mut self, i: usize, stream: u64, id: u64, how: Confirm, now: Instant) -> Result<()> {
        self.carriers[i].confirmed(now);
        let here = self.reference(i);
        let Some(p) = self.pending_mut(id) else { return self.stale(id) };
        if stream_of(&p.frame) != stream {
            return Err(Error::transmission("confirmation for another stream"));
        }
        if matches!(p.frame, Frame::Open { .. }) != matches!(how, Confirm::OpenOk) {
            return Err(Error::transmission("wrong kind of confirmation"));
        }
        let (sent_at, first, bytes) = (p.sent_at, p.attempts == 1, p.cost - 64);
        let on_path = p.path == Some(here);
        let mut opened = false;
        match p.frame {
            Frame::Open { .. } => opened = true,
            Frame::Data { .. } if on_path => {
                self.resend_credit = RESEND_BURST.min(self.resend_credit + (bytes / RESEND_SHARE) as isize);
                let c = &mut self.carriers[i];
                c.confirmed_sent = sent_at;
                c.standing.progress_at = Some(now);
                c.timeout_streak = 0;
                c.last_timeout = None;
                if first {
                    let time = if let Confirm::Ack(time) = how { time } else { 0 };
                    c.observe_delivery(now, sent_at, bytes, time);
                    self.judge(i, id, now);
                    self.refill(bytes + 64);
                }
            }
            Frame::Fin { .. } => {
                if let Some(st) = self.streams.get_mut(&stream) {
                    st.fin_ack = true;
                }
            }
            Frame::Reset { size, .. } => {
                if let Some(st) = self.streams.get_mut(&stream) {
                    st.release_sent(size)?;
                    st.reset_ack = true;
                }
            }
            _ => {}
        }
        if let Some(st) = self.streams.get_mut(&stream) {
            st.progress_at = now;
            if opened && !st.closed {
                st.open = true;
                self.wakes.extend(st.opener.take());
                self.wakes.extend(st.writer.take());
                self.advertise_stream(stream, now);
            }
        }
        self.settle(id, now);
        if let Some(st) = self.streams.get_mut(&stream) {
            if st.fin_ack && st.pending_data == 0 {
                self.wakes.extend(st.writer.take());
            }
            if st.closed {
                self.try_retire(stream);
            }
        }
        Ok(())
    }

    fn rejected(&mut self, stream: u64, id: u64, code: u64, now: Instant) -> Result<()> {
        if !matches!(code, code::STREAM_LIMIT | code::RESOURCE_LIMIT | code::STREAM_STATE) {
            return Err(Error::violation("invalid reason to refuse a stream"));
        }
        let Some(p) = self.pending_mut(id) else { return self.stale(id) };
        if !matches!(p.frame, Frame::Open { stream: s, .. } if s == stream) {
            return Err(Error::transmission("refused something else than a stream"));
        }
        if let Some(st) = self.streams.get(&stream).filter(|st| !st.closed) {
            // Can only be the late answer to a copy of an accepted request.
            if st.open {
                return Ok(());
            }
            self.reset(stream, code, false, now);
        }
        self.settle(id, now);
        self.try_retire(stream);
        Ok(())
    }

    // ---- Credit

    /// What a peer that keeps DATA in pages can store for this many streams.
    fn page_window(streams: usize) -> u64 {
        let pages = (128usize << 20) / (40 << 10);
        (pages.saturating_sub(2 * streams) as u64 * MAX_PAYLOAD as u64).clamp(MIN_SESSION_WINDOW, SESSION_WINDOW)
    }

    fn session_credit(&mut self, consumed: u64, maximum: u64) -> Result<()> {
        let window = Self::page_window(self.live);
        let c = &mut self.credit;
        if maximum < consumed || maximum - consumed > SESSION_LIMIT || consumed > c.tx_committed {
            return Err(Error::flow("invalid session credit"));
        }
        if consumed >= c.peer_consumed && maximum >= c.peer_limit {
            let before = c.room();
            (c.peer_consumed, c.peer_limit) = (consumed, maximum);
            c.send_limit = c.send_limit.max(maximum.min(consumed + window));
            if c.room() > before {
                self.wake_writers();
            }
            Ok(())
        } else if consumed <= c.peer_consumed && maximum <= c.peer_limit {
            Ok(()) // overtaken on another carrier
        } else {
            Err(Error::flow("crossed session credit"))
        }
    }

    fn stream_credit(&mut self, stream: u64, consumed: u64, maximum: u64) -> Result<()> {
        let valid = maximum >= consumed && maximum - consumed <= STREAM_WINDOW;
        let Some(st) = self.streams.get_mut(&stream) else {
            return match self.terminal.get(&stream) {
                Some(t) if consumed > t.tx_final || !valid => Err(Error::violation("invalid credit for a retired stream")),
                _ => Ok(()),
            };
        };
        if !valid || consumed > st.tx_next {
            return Err(Error::flow("invalid stream credit"));
        }
        if consumed >= st.credit_consumed && maximum >= st.peer_limit {
            st.release_sent(consumed)?;
            (st.credit_consumed, st.peer_limit) = (consumed, maximum);
            if st.waiting == Some(Wait::Stream) {
                self.wakes.extend(st.writer.take());
            }
            if st.closed {
                self.try_retire(stream);
            }
            Ok(())
        } else if consumed <= st.credit_consumed && maximum <= st.peer_limit {
            Ok(())
        } else {
            Err(Error::flow("crossed stream credit"))
        }
    }

    pub fn advertise_session(&mut self, now: Instant, force: bool) {
        if self.closed.is_some() {
            return;
        }
        let c = &mut self.credit;
        // From 70% of the memory in use on, less and less new credit is given.
        // What was promised stays.
        let pressure = 100 * (c.rx_committed - c.rx_consumed) / SESSION_LIMIT;
        let target = SESSION_WINDOW * (95u64.saturating_sub(pressure)).min(25) / 25;
        c.rx_limit = c.rx_limit.max(c.rx_consumed + target);
        let news = c.rx_consumed - c.window_consumed;
        let due = if news > 0 { 0.050 } else { 1.0 };
        if !force && news < CREDIT_STEP && since(c.window_at, now) < due {
            return;
        }
        let f = Frame::SessionCredit { consumed: c.rx_consumed, maximum: c.rx_limit };
        c.window_at = Some(now);
        c.window_consumed = c.rx_consumed;
        self.control(None, f, now);
    }

    fn advertise_stream(&mut self, stream: u64, now: Instant) {
        let Some(st) = self.streams.get_mut(&stream).filter(|st| st.open && !st.closed) else { return };
        if st.stopped.is_none() {
            st.rx_limit = st.rx_limit.max(st.rx_read + STREAM_WINDOW);
        }
        self.advertise_consumed(stream, None, now);
    }

    /// Tells what was read, without new credit.
    fn advertise_consumed(&mut self, stream: u64, to: Option<usize>, now: Instant) {
        let Some(st) = self.streams.get_mut(&stream) else { return };
        st.window_at = Some(now);
        st.window_sent = st.rx_read;
        let f = Frame::Credit { stream, consumed: st.rx_read, maximum: st.rx_limit.max(st.rx_read) };
        self.control(to, f, now);
    }

    /// Accounts for DATA, or a final size, up to end.
    fn commit(&mut self, stream: u64, end: u64) -> Result<()> {
        let st = self.streams.get_mut(&stream).unwrap();
        if st.rx_fin.is_some_and(|fin| end > fin) {
            return Err(Error::final_size("DATA after the end of the stream"));
        }
        if end > st.rx_limit {
            return Err(Error::flow("DATA beyond the credit of the stream"));
        }
        if end <= st.rx_high {
            return Ok(());
        }
        let c = &mut self.credit;
        let more = end - st.rx_high;
        if c.rx_committed + more > c.rx_limit {
            return Err(Error::flow("DATA beyond the credit of the session"));
        }
        c.rx_committed += more;
        st.rx_high = end;
        Ok(())
    }

    /// Accounts for n bytes that will not be needed any more.
    fn consume(&mut self, n: u64, now: Instant) {
        if n > 0 {
            self.credit.rx_consumed += n;
            self.advertise_session(now, false);
        }
    }

    // ---- Receiving

    fn on_data(&mut self, i: usize, stream: u64, offset: u64, id: u64, data: Bytes, now: Instant) -> Result<()> {
        let end = offset + data.len() as u64;
        self.carriers[i].received += data.len() as u64;
        let mut time = 0;
        match self.streams.get(&stream) {
            None => match self.terminal.get(&stream) {
                Some(t) if end > t.rx_final => return Err(Error::final_size("DATA after the end of a retired stream")),
                None if !self.was_seen(stream) => return Err(Error::state("DATA for an unknown stream")),
                _ => {}
            },
            Some(st) if !st.open && !st.closed && self.server => return Err(Error::state("DATA before the stream is accepted")),
            Some(st) => {
                if end > st.rx_read {
                    self.commit(stream, end)?;
                    let st = self.streams.get_mut(&stream).unwrap();
                    if st.stopped.is_some() {
                        self.discard(stream, now);
                    } else {
                        if st.store(offset, data) {
                            self.wakes.extend(st.reader.take());
                        }
                        if st.scattered() {
                            self.reset(stream, code::RESOURCE_LIMIT, true, now);
                        }
                    }
                }
                time = self.clock(now);
            }
        }
        self.control(Some(i), Frame::Ack { stream, id, time }, now);
        Ok(())
    }

    /// Throws away what was received and whatever is missing before it.
    fn discard(&mut self, stream: u64, now: Instant) {
        let Some(st) = self.streams.get_mut(&stream) else { return };
        let n = st.rx_high - st.rx_read;
        st.drop_received();
        self.consume(n, now);
        self.advertise_consumed(stream, None, now);
    }

    /// Takes received DATA, at most max bytes. None at the end of the stream;
    /// zero if there is nothing yet.
    pub fn read(&mut self, stream: u64, max: usize, out: &mut Vec<Bytes>, now: Instant) -> Result<Option<usize>> {
        let st = self.stream(stream)?;
        if let Some(e) = &st.read_error {
            return Err(e.clone());
        }
        let n = st.take(max, out);
        if n == 0 {
            if st.rx_fin == Some(st.rx_read) {
                self.finish_receive(stream, now);
                return Ok(None);
            }
            return Ok(Some(0));
        }
        let (read, limit, sent) = (st.rx_read, st.rx_limit, st.window_sent);
        self.received += n as u64;
        self.consume(n as u64, now);
        self.finish_receive(stream, now);
        if read - sent >= CREDIT_STEP || limit - read <= STREAM_WINDOW / 2 {
            self.advertise_stream(stream, now);
        }
        Ok(Some(n))
    }

    // ---- Opening

    fn was_seen(&self, stream: u64) -> bool {
        self.seen.contains(&stream) || stream + REMEMBERED <= self.max_seen
    }

    fn remember(&mut self, stream: u64) {
        self.seen.insert(stream);
        self.max_seen = self.max_seen.max(stream);
        if self.seen.len() as u64 > REMEMBERED {
            let low = self.max_seen.saturating_sub(REMEMBERED);
            self.seen.retain(|&s| s > low);
        }
    }

    fn new_stream(&mut self, stream: u64, now: Instant) -> &mut StreamState {
        self.live += 1;
        self.streams.entry(stream).insert_entry(StreamState::new(now)).into_mut()
    }

    /// The state of a stream that is open for the application.
    pub fn stream(&mut self, stream: u64) -> Result<&mut StreamState> {
        if let Some(e) = &self.closed {
            return Err(e.clone());
        }
        match self.streams.get_mut(&stream) {
            Some(st) if st.closed => Err(st.error.clone().unwrap_or(Error::Closed)),
            Some(st) => Ok(st),
            None => Err(self.terminal.get(&stream).and_then(|t| t.error.clone()).unwrap_or(Error::Closed)),
        }
    }

    /// Starts to open a stream, as the client.
    pub fn open(&mut self, now: Instant) -> Result<u64> {
        if let Some(e) = &self.closed {
            return Err(e.clone());
        }
        let limit = self.peer.map_or(MAX_STREAMS, |p| p.streams as usize).min(MAX_STREAMS);
        if self.server || self.streams.len() >= limit {
            return Err(Error::Resource("streams"));
        }
        if !self.has_control_room() || self.next_stream > MAX_VARINT {
            return Err(Error::Resource("control_pending_frames"));
        }
        let stream = self.next_stream;
        self.next_stream += 2;
        self.remember(stream);
        // The peer may use this much before it hears about more.
        self.new_stream(stream, now).rx_limit = OPEN_WINDOW;
        let id = self.queue(|id| Frame::Open { stream, id }, now).ok_or(Error::Resource("control_pending_frames"))?;
        self.streams.get_mut(&stream).unwrap().open_id = id;
        self.dispatch(now);
        Ok(stream)
    }

    fn on_open(&mut self, i: usize, stream: u64, id: u64, now: Instant) -> Result<()> {
        if !self.server {
            return Err(Error::state("the exit opened a stream"));
        }
        let same = |known: u64| if known == 0 || known == id { Ok(()) } else { Err(Error::transmission("stream opened twice")) };
        let answer = if let Some(st) = self.streams.get(&stream) {
            same(st.open_id)?;
            if st.open {
                Some(Frame::OpenOk { stream, id })
            } else if st.closed {
                Some(Frame::OpenReject { stream, id, code: code::STREAM_STATE })
            } else {
                None
            }
        } else if let Some(t) = self.terminal.get(&stream) {
            same(t.open_id)?;
            Some(if t.opened { Frame::OpenOk { stream, id } } else { Frame::OpenReject { stream, id, code: code::STREAM_STATE } })
        } else if self.was_seen(stream) {
            None
        } else if self.streams.len() >= MAX_STREAMS {
            Some(Frame::OpenReject { stream, id, code: code::STREAM_LIMIT })
        } else {
            self.remember(stream);
            self.new_stream(stream, now).open_id = id;
            self.opened.push(stream);
            None
        };
        if let Some(f) = answer {
            self.control(Some(i), f, now);
        }
        Ok(())
    }

    /// Accepts a stream of the client.
    pub fn accept(&mut self, stream: u64, now: Instant) -> Result<()> {
        let st = self.stream(stream)?;
        st.open = true;
        let id = st.open_id;
        self.advertise_stream(stream, now);
        self.control(None, Frame::OpenOk { stream, id }, now);
        Ok(())
    }

    // ---- Writing

    fn max_data(&self) -> usize {
        self.peer.map_or(MAX_PAYLOAD, |p| (p.payload.min(p.record - 32) as usize).clamp(1, MAX_PAYLOAD))
    }

    /// How much of left a stream may send now, or what it waits for.
    fn allowance(&self, st: &StreamState, left: usize, ready_bytes: usize) -> std::result::Result<usize, Wait> {
        if !st.open {
            return Err(Wait::Open);
        }
        if self.active() == 0 {
            return Err(Wait::Session);
        }
        if st.peer_limit <= st.tx_next {
            return Err(Wait::Stream);
        }
        let n = (left.min(self.max_data()) as u64).min(st.peer_limit - st.tx_next).min(self.credit.room()) as usize;
        let underway = st.tx_next - st.peer_consumed;
        let frames = if underway < YOUNG { MAX_PENDING } else { MAX_PENDING - MAX_STREAMS };
        if n == 0 || self.data_frames >= frames || ready_bytes + 64 + n > self.ceiling(underway) {
            return Err(Wait::Session);
        }
        Ok(n)
    }

    /// How many bytes may wait for a carrier, for a stream with this much
    /// underway. Only DATA that waits counts, not what is on its way.
    fn ceiling(&self, underway: u64) -> usize {
        let reserve = (4 << 20).min(self.admission / 4);
        let limited = self.upload.rate > 0.0;
        if underway < if limited { UPLOAD_FREE } else { YOUNG } {
            return self.admission + reserve;
        }
        let limit = self.admission - reserve;
        if limited { limit.min(UPLOAD_QUEUE) } else { limit }
    }

    /// Takes as much of data as fits. If that is nothing, the writer of the
    /// stream is woken once it is worth another try.
    pub fn write(&mut self, stream: u64, data: &mut Bytes, now: Instant) -> Result<usize> {
        let mut total = 0;
        while !data.is_empty() {
            let st = self.stream(stream)?;
            if st.write_fin || st.send_reset.is_some() {
                return if total > 0 { Ok(total) } else { Err(Error::Closed) };
            }
            let st = &self.streams[&stream];
            let offset = st.tx_next;
            match self.allowance(st, data.len(), self.ready_bytes) {
                Ok(n) => {
                    if self.merge(stream, &data[..n], now) {
                        data.advance(n);
                    } else {
                        let part = data.split_to(n);
                        self.queue(|id| Frame::Data { stream, offset, id, data: part }, now).ok_or(Error::Resource("packet_ids"))?;
                    }
                    self.streams.get_mut(&stream).unwrap().tx_next += n as u64;
                    self.credit.tx_committed += n as u64;
                    self.sent += n as u64;
                    total += n;
                }
                Err(why) => {
                    if total == 0 {
                        self.wait(stream, why);
                    }
                    break;
                }
            }
        }
        if total > 0 {
            self.dispatch(now);
        }
        Ok(total)
    }

    /// Adds data to the last frame of the stream if no carrier has it yet. A
    /// carrier takes a few frames, not bytes: without this, a source that comes
    /// in small pieces would leave every line mostly empty.
    fn merge(&mut self, stream: u64, more: &[u8], now: Instant) -> bool {
        let max = self.max_data();
        let st = &self.streams[&stream];
        let (next, used) = (st.tx_next, st.light_used);
        let Some(&id) = st.queue.back().filter(|_| st.ready > 0) else { return false };
        let Some(p) = self.pending_mut(id).filter(|p| p.ready && p.generation == 0) else { return false };
        // Only a small answer may use the fast lane; bulk DATA must not join it.
        if p.fast() && used + more.len() > LIGHT_BYTES {
            return false;
        }
        let Frame::Data { offset, data, .. } = &mut p.frame else { return false };
        if *offset + data.len() as u64 != next || data.len() + more.len() > max {
            return false;
        }
        let mut b = std::mem::take(data).try_into_mut().unwrap_or_else(|b| {
            let mut m = BytesMut::with_capacity(max);
            m.extend_from_slice(&b);
            m
        });
        b.extend_from_slice(more);
        *data = b.freeze();
        p.cost += more.len();
        self.ready_bytes += more.len();
        self.streams.get_mut(&stream).unwrap().light(more.len(), now);
        true
    }

    fn wait(&mut self, stream: u64, why: Wait) {
        let st = self.streams.get_mut(&stream).unwrap();
        st.waiting = Some(why);
        if why == Wait::Session && !st.in_line {
            st.in_line = true;
            if st.tx_next - st.peer_consumed < YOUNG { self.young.push_back(stream) } else { self.old.push_back(stream) }
        }
    }

    /// Wakes the writers that can go on now, as many as there is room for.
    pub fn wake_writers(&mut self) {
        let mut ready = self.ready_bytes;
        for young in [true, false] {
            for _ in 0..32 {
                let Some(&id) = (if young { &self.young } else { &self.old }).front() else { break };
                if let Some(st) = self.streams.get(&id).filter(|st| !st.closed) {
                    match self.allowance(st, MAX_PAYLOAD, ready) {
                        Ok(n) => ready += n + 64,
                        Err(Wait::Session) => break,
                        Err(_) => {}
                    }
                }
                if young {
                    self.young.pop_front()
                } else {
                    self.old.pop_front()
                };
                if let Some(st) = self.streams.get_mut(&id) {
                    st.in_line = false;
                    self.wakes.extend(st.writer.take());
                }
            }
        }
    }

    // ---- Ending streams

    /// Ends the sending direction. True once everything has arrived.
    pub fn finish(&mut self, stream: u64, now: Instant) -> Result<bool> {
        let room = self.has_control_room();
        let st = self.stream(stream)?;
        if st.send_reset.is_some() {
            return Err(Error::Closed);
        }
        if st.fin_ack && st.pending_data == 0 {
            return Ok(true);
        }
        st.finishing = true;
        if !st.write_fin && st.open && room {
            st.write_fin = true;
            let size = st.tx_next;
            self.queue(|id| Frame::Fin { stream, id, size }, now);
            self.dispatch(now);
        }
        Ok(false)
    }

    /// The application needs the stream no more.
    pub fn close_stream(&mut self, stream: u64, now: Instant) {
        let Some(st) = self.streams.get_mut(&stream).filter(|st| !st.closed) else { return };
        if st.write_fin && st.fin_ack && st.pending_data == 0 && st.rx_fin == Some(st.rx_read) {
            st.closed = true;
            st.error = Some(Error::Closed);
            self.live -= 1;
            self.advertise_consumed(stream, None, now);
            self.finish_receive(stream, now);
            self.try_retire(stream);
        } else {
            self.reset(stream, code::NO_ERROR, true, now);
        }
        self.dispatch(now);
    }

    /// Ends both directions. send is false if the peer never accepted the stream.
    pub fn reset(&mut self, stream: u64, code: u64, send: bool, now: Instant) {
        let Some(st) = self.streams.get_mut(&stream).filter(|st| !st.closed) else { return };
        st.closed = true;
        st.error = Some(reset_error(code));
        self.live -= 1;
        self.wakes.extend(st.opener.take());
        self.wakes.extend(st.reader.take());
        self.wakes.extend(st.writer.take());
        if !send && st.tx_next == 0 && st.rx_high == 0 {
            st.rx_fin = Some(0);
            st.stopped = Some(code);
            st.send_reset = Some(code);
            st.reset_ack = true;
        } else {
            self.reset_send(stream, code, now);
            self.stop_receive(stream, code, now);
            self.try_retire(stream);
        }
    }

    fn reset_send(&mut self, stream: u64, code: u64, now: Instant) {
        let st = self.streams.get_mut(&stream).unwrap();
        st.send_reset.get_or_insert(code);
        self.wakes.extend(st.writer.take());
        self.termination(stream, now);
    }

    fn stop_receive(&mut self, stream: u64, code: u64, now: Instant) {
        let st = self.streams.get_mut(&stream).unwrap();
        st.stopped.get_or_insert(code);
        st.read_error.get_or_insert(reset_error(code));
        self.wakes.extend(st.reader.take());
        self.discard(stream, now);
        self.termination(stream, now);
    }

    /// Queues RESET and STOP if they are due and there was no room before.
    fn termination(&mut self, stream: u64, now: Instant) {
        let Some(st) = self.streams.get(&stream) else { return };
        let size = st.tx_next;
        let reset = st.send_reset.filter(|_| !st.reset_queued && !st.reset_ack);
        let stop = st.stopped.filter(|_| st.rx_fin.is_none() && !st.stop_queued);
        if let Some(code) = reset {
            let done = self.queue(|id| Frame::Reset { stream, id, size, code }, now).is_some();
            self.streams.get_mut(&stream).unwrap().reset_queued = done;
        }
        if let Some(code) = stop {
            let done = self.queue(|id| Frame::Stop { stream, id, code }, now).is_some();
            self.streams.get_mut(&stream).unwrap().stop_queued = done;
        }
    }

    /// Tells the peer once that everything was read. The credit that does the
    /// same may get lost.
    fn finish_receive(&mut self, stream: u64, now: Instant) {
        let room = self.has_control_room();
        let Some(st) = self.streams.get_mut(&stream) else { return };
        if room && st.stopped.is_none() && st.rx_fin == Some(st.rx_read) && !st.consumed_queued {
            st.consumed_queued = true;
            let size = st.rx_read;
            self.queue(|id| Frame::Consumed { stream, id, size }, now);
            self.dispatch(now);
        }
    }

    /// Replaces a stream by a small record when both sides are done with it.
    fn try_retire(&mut self, stream: u64) {
        let Some(st) = self.streams.get(&stream) else { return };
        let received = st.rx_fin == Some(st.rx_read) && (st.stopped.is_some() || st.consumed_queued);
        let sent = st.peer_consumed == st.tx_next && if st.send_reset.is_some() { st.reset_ack } else { st.write_fin && st.fin_ack };
        if !st.closed || !received || !sent || st.pending > 0 {
            return;
        }
        let st = self.streams.remove(&stream).unwrap();
        let t = Terminal {
            tx_final: st.tx_next,
            rx_final: st.rx_read,
            rx_limit: st.rx_limit.max(st.rx_read),
            open_id: st.open_id,
            opened: st.open,
            error: st.error,
        };
        self.remember_terminal(stream, t);
    }

    fn remember_terminal(&mut self, stream: u64, t: Terminal) {
        if self.terminal.insert(stream, t).is_none() {
            self.terminal_order.push_back(stream);
            if self.terminal_order.len() > MAX_TERMINAL {
                let old = self.terminal_order.pop_front().unwrap();
                self.terminal.remove(&old);
            }
        }
        self.remember(stream);
    }

    fn final_size(&mut self, stream: u64, size: u64) -> Result<()> {
        let st = &self.streams[&stream];
        if size < st.rx_high || size > st.rx_limit || st.rx_fin.is_some_and(|fin| fin != size) {
            return Err(Error::final_size("contradicting end of a stream"));
        }
        self.commit(stream, size)?;
        self.streams.get_mut(&stream).unwrap().rx_fin = Some(size);
        Ok(())
    }

    fn on_fin(&mut self, i: usize, stream: u64, id: u64, size: u64, now: Instant) -> Result<()> {
        if !self.streams.contains_key(&stream) {
            if let Some(t) = self.terminal.get(&stream) {
                if size != t.rx_final {
                    return Err(Error::final_size("other end of a retired stream"));
                }
                let f = Frame::Credit { stream, consumed: t.rx_final, maximum: t.rx_limit };
                self.control(Some(i), f, now);
            }
            self.control(Some(i), Frame::Ack { stream, id, time: 0 }, now);
            return Ok(());
        }
        self.final_size(stream, size)?;
        let st = self.streams.get_mut(&stream).unwrap();
        self.wakes.extend(st.reader.take());
        if st.stopped.is_some() || st.closed {
            self.discard(stream, now);
        } else if st.rx_read == size {
            self.advertise_consumed(stream, Some(i), now);
            self.finish_receive(stream, now);
        }
        let time = self.clock(now);
        self.control(Some(i), Frame::Ack { stream, id, time }, now);
        self.try_retire(stream);
        Ok(())
    }

    fn on_reset(&mut self, i: usize, stream: u64, id: u64, size: u64, code: u64, now: Instant) -> Result<()> {
        if self.streams.contains_key(&stream) {
            self.final_size(stream, size)?;
            let st = self.streams.get_mut(&stream).unwrap();
            st.stopped.get_or_insert(code);
            st.read_error = Some(reset_error(code));
            self.wakes.extend(st.reader.take());
            let cancelled = !st.open && !st.closed;
            self.discard(stream, now);
            self.control(Some(i), Frame::Ack { stream, id, time: 0 }, now);
            if cancelled {
                self.reset(stream, code, true, now);
            }
            self.try_retire(stream);
            return Ok(());
        }
        match self.terminal.get(&stream) {
            Some(t) if t.rx_final != size => return Err(Error::final_size("other end of a retired stream")),
            None if !self.was_seen(stream) => {
                // Overtook the request to open the stream on another carrier.
                // The record keeps that request from having any effect.
                if !self.server || size != 0 {
                    return Err(Error::state("reset of an unknown stream"));
                }
                self.remember_terminal(stream, Terminal::default());
                self.queue(|id| Frame::Reset { stream, id, size: 0, code }, now);
            }
            _ => {}
        }
        self.control(Some(i), Frame::Ack { stream, id, time: 0 }, now);
        Ok(())
    }

    fn on_stop(&mut self, i: usize, stream: u64, id: u64, code: u64, now: Instant) -> Result<()> {
        if self.streams.contains_key(&stream) {
            self.reset_send(stream, code, now);
        } else if let Some(t) = self.terminal.get(&stream) {
            let size = t.tx_final;
            if !self.pending.iter().flatten().any(|p| matches!(p.frame, Frame::Reset { stream: s, .. } if s == stream)) {
                self.queue(|id| Frame::Reset { stream, id, size, code }, now);
            }
        } else if self.server && !self.was_seen(stream) && self.streams.len() < MAX_STREAMS {
            self.remember(stream);
            self.new_stream(stream, now);
            self.reset(stream, code, true, now);
        }
        self.control(Some(i), Frame::Ack { stream, id, time: 0 }, now);
        Ok(())
    }

    fn on_consumed(&mut self, i: usize, stream: u64, id: u64, size: u64, now: Instant) -> Result<()> {
        if let Some(st) = self.streams.get_mut(&stream) {
            if !st.write_fin && st.send_reset.is_none() {
                return Err(Error::state("everything consumed before the end"));
            }
            if size != st.tx_next {
                return Err(Error::final_size("consumed another size"));
            }
            st.release_sent(size)?;
        } else if self.terminal.get(&stream).is_some_and(|t| t.tx_final != size) {
            return Err(Error::final_size("consumed another size of a retired stream"));
        }
        self.control(Some(i), Frame::Ack { stream, id, time: 0 }, now);
        self.try_retire(stream);
        Ok(())
    }

    // ---- Time

    /// Does what is due. Call it every 10 ms while anything is unconfirmed, and
    /// a few times a second otherwise.
    pub fn tick(&mut self, now: Instant) {
        if self.closed.is_some() {
            return;
        }
        if self.no_paths.is_some_and(|t| since(Some(t), now) > 30.0) {
            return self.close(Error::NoPaths, None, now);
        }
        if since(self.last_sweep, now) >= 0.050 {
            self.last_sweep = Some(now);
            self.sweep(now);
        }
        self.evacuate_overtaken(now);
        self.dispatch(now);
        self.wake_writers();
    }

    pub fn busy(&self) -> bool {
        self.data_frames + self.control_frames > 0
    }

    fn sweep(&mut self, now: Instant) {
        for i in 0..self.carriers.len() {
            let c = &self.carriers[i];
            if c.active && (since(Some(c.heard_at), now) > 10.0 || c.write_started.is_some_and(|t| since(Some(t), now) > 5.0)) {
                self.detach(i, Error::Timeout, None, now);
            }
        }
        self.advertise_session(now, false);
        self.advertise_retire(now);
        self.sweep_mode(now);
        self.evacuate(now);
        self.sweep_pending(now);
        for i in 0..self.carriers.len() {
            if self.carriers[i].active && since(self.carriers[i].ping_at, now) >= 1.0 {
                self.ping(i, now);
            }
        }
        let mut ids = std::mem::take(&mut self.scratch);
        ids.clear();
        ids.extend(self.streams.keys());
        for &id in &ids {
            let Some(st) = self.streams.get(&id) else { continue };
            let age = since(st.window_at, now);
            if st.closed {
                self.termination(id, now);
                self.finish_receive(id, now);
                if age >= 1.0 {
                    self.advertise_consumed(id, None, now);
                    self.control(None, Frame::Probe { stream: id }, now);
                }
                self.try_retire(id);
                continue;
            }
            if st.open && (age >= 1.0 || st.rx_read != st.window_sent && age >= 0.050) {
                self.advertise_stream(id, now);
            }
            self.termination(id, now);
            self.finish_receive(id, now);
            if self.streams.get(&id).is_some_and(|st| st.finishing && !st.write_fin) {
                let _ = self.finish(id, now);
            }
        }
        self.scratch = ids;
    }

    pub fn ping(&mut self, i: usize, now: Instant) {
        let id = self.clock(now).max(1);
        let c = &mut self.carriers[i];
        c.ping_at = Some(now);
        c.ping_id = id;
        if c.control.len() < CONTROL_QUEUE {
            c.silent_since.get_or_insert(now);
            self.control(Some(i), Frame::Ping(id), now);
        }
    }

    fn sweep_pending(&mut self, now: Instant) {
        // Age alone is no failure: DATA of a slow stream may wait for long. A
        // stream ends when nothing of it was confirmed for that time.
        let mut stuck = Vec::new();
        for k in (0..self.pending.len()).rev() {
            let Some(p) = &self.pending[k] else { continue };
            let id = self.base + k as u64;
            if since(Some(p.created), now) > 30.0 {
                let stream = stream_of(&p.frame);
                if self.streams.get(&stream).is_some_and(|st| !st.closed && since(Some(st.progress_at), now) > 30.0) {
                    stuck.push(stream);
                }
            }
            let (Some(r), Some(sent)) = (p.path, p.sent_at) else { continue };
            let i = usize::from(r.slot);
            let c = &mut self.carriers[i];
            // The second attempt uses another carrier if there is one, so it
            // does not wait longer for the failure of this one.
            let rto = (4.0 * c.rtt).max(0.3) * f64::from(1u32 << p.attempts.saturating_sub(2).min(5));
            let rto = rto.min(20.0);
            if since(Some(sent), now) <= rto {
                continue;
            }
            let (is_data, cost) = (p.is_data(), p.cost);
            c.release_flight(is_data, cost);
            if is_data {
                // One late receipt can have harmless reasons. Only the second in
                // a row, with a pause and no delivery in between, counts.
                let fresh = since(c.last_timeout, now) >= (rto / 2.0).max(0.45);
                if fresh {
                    c.timeout_streak += 1;
                    c.last_timeout = Some(now);
                    c.errors += 1;
                    c.last_error = "a confirmation is late; sent again".into();
                }
                if fresh && c.timeout_streak >= 2 && !c.penalized(now) {
                    c.slow_down();
                    c.timeout_streak = 1;
                    c.last_error = "confirmations are late repeatedly; used less for now".into();
                    self.penalize(i, now);
                    self.mode_issue(i, now);
                }
            }
            self.take_back(id, r);
            self.retransmits += 1;
        }
        for stream in stuck {
            self.reset(stream, code::INTERNAL, true, now);
        }
    }

    /// Lets a frame wait for another carrier than r.
    pub fn take_back(&mut self, id: u64, r: Ref) {
        if let Some(p) = self.pending_mut(id) {
            p.timed_out = Some(r);
            p.path = None;
            p.generation += 1;
            p.sent_at = None;
            self.make_ready(id, true);
        }
    }

    /// Pauses a carrier, longer each time it fails soon after it is used again.
    /// If most have trouble the whole way is slow, and pausing does not help.
    fn penalize(&mut self, i: usize, now: Instant) {
        let recent = |c: &Carrier| c.penalty_until.is_some_and(|t| now < t || now - t <= c.penalty_span.max(ms(10_000)));
        let (mut all, mut troubled) = (0, 0);
        for (_, c) in self.carriers.iter().enumerate().filter(|(k, c)| *k != i && c.active) {
            all += 1;
            troubled += recent(c) as usize;
        }
        let again = recent(&self.carriers[i]) && 2 * troubled < all;
        let c = &mut self.carriers[i];
        c.penalty_span = if again { (2 * c.penalty_span).clamp(ms(2000), ms(16_000)) } else { ms(2000) };
        c.penalty_until = Some(now + c.penalty_span);
    }
}

pub fn relay_host(address: &str) -> &str {
    address.rsplit_once(':').map_or(address, |(host, _)| host)
}

fn reset_error(code: u64) -> Error {
    match code {
        code::RESOURCE_LIMIT | code::STREAM_LIMIT => Error::Resource("remote_stream_limit"),
        code::NO_ERROR => Error::Closed,
        _ => Error::Reset(code),
    }
}
