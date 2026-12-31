//! The exit of a tunnel: it accepts the lines of all clients, finds out whose
//! key they use, and connects their streams to the destinations.

use crate::crypto::{parse_key, same};
use crate::error::{Error, Result, code};
use crate::handshake::{self, SessionId, tunnel_key};
use crate::net::{REFRESH, Target, prepare, valid_route};
use crate::service::{self, Messages, Meter, Moved, bridge};
use crate::session::carrier::since;
use crate::session::limits::Relays;
use crate::session::{Mode, Session, Stream};
use socket2::SockRef;
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

pub const MAX_SESSIONS: usize = 1024;
pub const MAX_USERS: usize = 20_000;
const MAX_UDP_FLOWS: usize = 1024;

/// A client opens streams ahead of use, and may take its time to name a
/// destination.
const REQUEST_TIME: Duration = Duration::from_secs(180);

/// Handshakes at once, and for each address how many at once, in a row, and per
/// second. All devices of all users arrive through the same few relays.
const HANDSHAKES: usize = 512;
const SOURCE_HANDSHAKES: usize = 64;
const SOURCE_BURST: f64 = 128.0;
const SOURCE_RATE: f64 = 64.0;
const MAX_SOURCES: usize = 4096;

pub struct Route {
    pub name: String,
    pub tcp: String,
    pub udp: String,
}

struct RouteEntry {
    config: Route,
    tcp: Arc<Target>,
    udp: Arc<Target>,
}

/// Someone who may use the exit. Devices bounds the sessions, 0 does not.
pub struct User {
    pub id: String,
    pub key: String,
    pub devices: usize,
    pub routes: Arc<HashSet<String>>,
}

struct UserEntry {
    user: User,
    key: [u8; 32],
}

#[derive(Default)]
struct Users {
    list: Vec<Arc<UserEntry>>,
    by_id: HashMap<String, Arc<UserEntry>>,
}

impl Users {
    /// Whether u still exists with its key and every permission.
    fn covers(&self, u: &UserEntry) -> bool {
        self.by_id
            .get(&u.user.id)
            .is_some_and(|now| same(&now.key, &u.key) && (Arc::ptr_eq(&now.user.routes, &u.user.routes) || u.user.routes.is_subset(&now.user.routes)))
    }
}

/// Bytes of a user, seen from the client. Only ever grows.
#[derive(Default)]
struct Traffic {
    up: AtomicU64,
    down: AtomicU64,
}

struct Client {
    session: Session,
    user: Arc<UserEntry>,
    serving: Arc<AtomicI64>,
}

struct Source {
    active: usize,
    tokens: f64,
    at: Instant,
}

#[derive(Default)]
struct Registry {
    clients: HashMap<SessionId, Client>,
    max_sessions: usize,
    handshakes: usize,
    sources: HashMap<IpAddr, Source>,
}

struct Inner {
    mode: Mode,
    stop: CancellationToken,
    users: RwLock<Arc<Users>>,
    routes: RwLock<Arc<HashMap<String, Arc<RouteEntry>>>>,
    registry: Mutex<Registry>,
    traffic: Mutex<HashMap<String, Arc<Traffic>>>,
    relays: Arc<Relays>,
    sessions: AtomicU64,
    bulk: AtomicI64,
}

#[derive(Clone)]
pub struct Exit(Arc<Inner>);

/// What one user does now and has used since the start of the exit.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Usage {
    pub devices: usize,
    pub connections: i64,
    pub up: u64,
    pub down: u64,
}

impl Exit {
    pub fn new(mode: Mode) -> Self {
        let exit = Exit(Arc::new(Inner {
            mode,
            stop: CancellationToken::new(),
            users: RwLock::default(),
            routes: RwLock::default(),
            registry: Mutex::new(Registry { max_sessions: MAX_SESSIONS, ..Registry::default() }),
            traffic: Mutex::default(),
            relays: Arc::default(),
            sessions: AtomicU64::new(1),
            bulk: AtomicI64::new(0),
        }));
        let refresh = exit.clone();
        tokio::spawn(async move {
            while !refresh.0.stop.is_cancelled() {
                tokio::select! {
                    _ = refresh.0.stop.cancelled() => return,
                    _ = sleep(REFRESH) => refresh.look_up(),
                }
            }
        });
        exit
    }

    fn look_up(&self) {
        for r in self.0.routes.read().unwrap().values().cloned() {
            tokio::spawn(async move { tokio::join!(r.tcp.refresh(), r.udp.refresh()) });
        }
    }

    /// Replaces the destinations. Open connections are not touched.
    pub fn set_routes(&self, routes: Vec<Route>) -> Result<()> {
        let old = self.0.routes.read().unwrap().clone();
        let mut new = HashMap::new();
        for r in routes {
            if !valid_route(&r.name) || new.contains_key(&r.name) {
                return Err(Error::other(format!("route name {:?} is invalid or repeated", r.name)));
            }
            let entry = match old.get(&r.name).filter(|o| o.config.tcp == r.tcp && o.config.udp == r.udp) {
                Some(same) => same.clone(),
                None => {
                    let tcp = Arc::new(Target::new(&r.tcp)?);
                    let udp = if r.udp == r.tcp { tcp.clone() } else { Arc::new(Target::new(&r.udp)?) };
                    Arc::new(RouteEntry { config: r, tcp, udp })
                }
            };
            new.insert(entry.config.name.clone(), entry);
        }
        *self.0.routes.write().unwrap() = Arc::new(new);
        self.look_up();
        Ok(())
    }

    /// Replaces the users. Sessions of those that are gone, have another key or
    /// lost a destination end; a client that is still allowed comes back by
    /// itself. Nobody else notices.
    pub fn set_users(&self, users: Vec<User>, max_sessions: usize) -> Result<()> {
        if users.len() > MAX_USERS {
            return Err(Error::other(format!("more than {MAX_USERS} users")));
        }
        let old = self.0.users.read().unwrap().clone();
        let mut new = Users::default();
        let mut keys = HashSet::new();
        for user in users {
            let bad = |what: &str| Error::other(format!("user {:?} {what}", user.id));
            if user.id.is_empty() || new.by_id.contains_key(&user.id) {
                return Err(bad("is invalid or repeated"));
            }
            let key = match old.by_id.get(&user.id).filter(|o| o.user.key == user.key) {
                Some(o) => o.key,
                None => tunnel_key(&parse_key(&user.key).map_err(|_| bad("has an invalid key"))?),
            };
            if !keys.insert(key) {
                return Err(bad("has the key of another user"));
            }
            let entry = Arc::new(UserEntry { user, key });
            new.by_id.insert(entry.user.id.clone(), entry.clone());
            new.list.push(entry);
        }
        let mut end = Vec::new();
        {
            // Under the lock, so that nobody can join by the old list later.
            let mut registry = self.0.registry.lock().unwrap();
            registry.max_sessions = max_sessions.clamp(1, MAX_SESSIONS);
            for c in registry.clients.values_mut() {
                if new.covers(&c.user) {
                    c.user = new.by_id[&c.user.user.id].clone();
                } else {
                    end.push(c.session.clone());
                }
            }
            *self.0.users.write().unwrap() = Arc::new(new);
        }
        end.iter().for_each(|s| s.close(Error::Closed));
        Ok(())
    }

    pub fn usage(&self) -> HashMap<String, Usage> {
        let mut all: HashMap<String, Usage> = HashMap::new();
        for (id, t) in self.0.traffic.lock().unwrap().iter() {
            let u = Usage { up: t.up.load(Relaxed), down: t.down.load(Relaxed), ..Usage::default() };
            if u.up + u.down > 0 {
                all.insert(id.clone(), u);
            }
        }
        for c in self.0.registry.lock().unwrap().clients.values() {
            if !gone(&c.session) {
                let u = all.entry(c.user.user.id.clone()).or_default();
                u.devices += 1;
                u.connections += c.serving.load(Relaxed);
            }
        }
        all
    }

    pub fn close(&self) {
        self.0.stop.cancel();
        let clients = std::mem::take(&mut self.0.registry.lock().unwrap().clients);
        clients.values().for_each(|c| c.session.close(Error::Closed));
    }

    /// Accepts connections until the exit is closed.
    pub async fn serve(&self, listener: TcpListener) -> Result<()> {
        loop {
            let accepted = tokio::select! {
                _ = self.0.stop.cancelled() => return Ok(()),
                a = listener.accept() => a,
            };
            match accepted {
                Ok((c, from)) => {
                    let source = from.ip().to_canonical();
                    if !self.0.registry.lock().unwrap().admit(source) {
                        continue;
                    }
                    let exit = self.clone();
                    tokio::spawn(async move {
                        prepare(&c);
                        tokio::select! {
                            _ = exit.0.stop.cancelled() => {}
                            _ = exit.attach(c, from.to_string()) => {}
                        }
                        exit.0.registry.lock().unwrap().release(source);
                    });
                }
                // Out of files or memory; that passes.
                Err(_) => sleep(Duration::from_millis(100)).await,
            }
        }
    }

    async fn attach(&self, c: TcpStream, from: String) -> Result<()> {
        let h = handshake::accept(c).await?;
        let hello = h.hello.clone();
        // Looks first and changes nothing: nobody has shown a key yet.
        let (refusal, owner) = {
            let mut registry = self.0.registry.lock().unwrap();
            registry.clients.retain(|_, c| !c.session.token().is_cancelled());
            match (registry.clients.get(&hello.session), hello.create) {
                (_, true) if hello.generation != 0 => (Some(code::CARRIER_CONFLICT), None),
                (Some(_), true) => (Some(code::SESSION_CONFLICT), None),
                (None, true) => ((registry.clients.len() >= registry.max_sessions).then_some(code::RESOURCE_LIMIT), None),
                (None, false) => (Some(code::SESSION_NOT_FOUND), None),
                (Some(c), false) => (c.session.with(|core, _| core.admit(hello.carrier, hello.generation, h.limits)).err(), Some(c.user.clone())),
            }
        };
        if let Some(code) = refusal {
            return Err(h.refuse(code).await);
        }
        let mut user = owner;
        let secured = h
            .finish(|h0, proof| {
                if let Some(u) = &user {
                    return handshake::prove(&u.key, h0, proof).ok_or(code::AUTHENTICATION_FAILED);
                }
                let users = self.0.users.read().unwrap().clone();
                let found = users.list.iter().find_map(|u| handshake::prove(&u.key, h0, proof).map(|secret| (u, secret)));
                let (u, secret) = found.ok_or(code::AUTHENTICATION_FAILED)?;
                if self.0.registry.lock().unwrap().fits(u).is_none() {
                    return Err(code::RESOURCE_LIMIT);
                }
                user = Some(u.clone());
                Ok(secret)
            })
            .await?;
        let mut replaced = None;
        let session = if hello.create {
            let mut registry = self.0.registry.lock().unwrap();
            // The list may have changed during the handshake.
            let users = self.0.users.read().unwrap().clone();
            let user = user.filter(|u| users.covers(u)).and_then(|u| users.by_id.get(&u.user.id).cloned()).ok_or(Error::Authentication)?;
            if registry.clients.contains_key(&hello.session) || registry.clients.len() >= registry.max_sessions || self.0.stop.is_cancelled() {
                return Err(Error::Resource("sessions"));
            }
            if let Some(quiet) = registry.fits(&user).ok_or(Error::Resource("devices"))? {
                replaced = registry.clients.remove(&quiet);
            }
            let mode = if self.0.mode == Mode::Auto && hello.capacity.is_some() { Mode::Weighted } else { self.0.mode };
            let (tx, rx) = mpsc::unbounded_channel();
            let session = Session::new(true, mode, Some(tx));
            let serving = Arc::new(AtomicI64::new(0));
            let key = self.0.sessions.fetch_add(1, Relaxed);
            session.with(|core, _| core.relays = Some((self.0.relays.clone(), key)));
            let traffic = self.0.traffic.lock().unwrap().entry(user.user.id.clone()).or_default().clone();
            let service = Service { exit: self.clone(), id: hello.session, serving: serving.clone(), traffic, udp: Arc::default() };
            tokio::spawn(service.run(session.clone(), rx));
            registry.clients.insert(hello.session, Client { session: session.clone(), user, serving });
            session
        } else {
            let registry = self.0.registry.lock().unwrap();
            registry.clients.get(&hello.session).ok_or(Error::SessionExpired)?.session.clone()
        };
        if let Some(c) = replaced {
            c.session.close(Error::Closed);
        }
        let rate = f64::from(hello.capacity.unwrap_or(0)) * 12_500.0;
        session.add(hello.carrier, from, rate, secured)?;
        Ok(())
    }
}

/// Whether the device behind a session seems to be gone. It then makes room for
/// another one of the same user.
fn gone(s: &Session) -> bool {
    s.with(|core, now| match core.no_paths {
        _ if core.closed.is_some() => true,
        Some(t) => since(Some(t), now) >= 0.2,
        None => core.carriers.iter().filter(|c| c.active).all(|c| c.silent_since.is_some_and(|t| since(Some(t), now) >= 3.0)),
    })
}

impl Registry {
    fn admit(&mut self, from: IpAddr) -> bool {
        let from = match from {
            IpAddr::V6(ip) => IpAddr::V6((u128::from(ip) >> 64 << 64).into()),
            ip => ip,
        };
        let now = Instant::now();
        if self.handshakes >= HANDSHAKES {
            return false;
        }
        if !self.sources.contains_key(&from) && self.sources.len() >= MAX_SOURCES {
            self.sources.retain(|_, s| s.active > 0 || now - s.at <= Duration::from_secs(60));
            if self.sources.len() >= MAX_SOURCES {
                return false;
            }
        }
        let s = self.sources.entry(from).or_insert(Source { active: 0, tokens: SOURCE_BURST, at: now });
        s.tokens = SOURCE_BURST.min(s.tokens + (now - s.at).as_secs_f64() * SOURCE_RATE);
        s.at = now;
        if s.active >= SOURCE_HANDSHAKES || s.tokens < 1.0 {
            return false;
        }
        s.tokens -= 1.0;
        s.active += 1;
        self.handshakes += 1;
        true
    }

    fn release(&mut self, from: IpAddr) {
        let from = match from {
            IpAddr::V6(ip) => IpAddr::V6((u128::from(ip) >> 64 << 64).into()),
            ip => ip,
        };
        self.handshakes -= 1;
        if let Some(s) = self.sources.get_mut(&from) {
            s.active -= 1;
        }
    }

    /// Whether one more session fits the user, and which one must go for it.
    fn fits(&self, u: &UserEntry) -> Option<Option<SessionId>> {
        let own = || self.clients.iter().filter(|(_, c)| c.user.user.id == u.user.id && !c.session.token().is_cancelled());
        let count = own().count();
        if u.user.devices == 0 || count < u.user.devices {
            return Some(None);
        }
        if count > u.user.devices {
            return None;
        }
        own().find(|(_, c)| gone(&c.session)).map(|(id, _)| Some(*id))
    }
}

/// Serves the streams of one session.
#[derive(Clone)]
struct Service {
    exit: Exit,
    id: SessionId,
    serving: Arc<AtomicI64>,
    traffic: Arc<Traffic>,
    udp: Arc<Mutex<usize>>,
}

struct Count<'a>(&'a AtomicI64);
impl<'a> Count<'a> {
    fn new(n: &'a AtomicI64) -> Self {
        n.fetch_add(1, Relaxed);
        Count(n)
    }
}
impl Drop for Count<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Relaxed);
    }
}

impl Service {
    async fn run(self, session: Session, mut streams: mpsc::UnboundedReceiver<Stream>) {
        loop {
            tokio::select! {
                _ = session.done() => break,
                st = streams.recv() => {
                    let Some(st) = st else { break };
                    let service = self.clone();
                    tokio::spawn(async move {
                        let done = st.session().token().clone();
                        tokio::select! {
                            _ = done.cancelled() => {}
                            _ = service.serve(&st) => {}
                        }
                    });
                }
            }
        }
        let mut registry = self.exit.0.registry.lock().unwrap();
        if registry.clients.get(&self.id).is_some_and(|c| c.session.token().is_cancelled()) {
            registry.clients.remove(&self.id);
        }
    }

    /// The destination if the user may use it.
    fn route(&self, name: &str) -> Option<Arc<RouteEntry>> {
        let allowed = self.exit.0.registry.lock().unwrap().clients.get(&self.id).is_some_and(|c| c.user.user.routes.contains(name));
        if allowed { self.exit.0.routes.read().unwrap().get(name).cloned() } else { None }
    }

    async fn serve(&self, st: &Stream) -> Result<()> {
        st.accept()?;
        let mut messages = Messages::default();
        let (kind, name) = timeout(REQUEST_TIME, service::read_request(st, &mut messages)).await.map_err(|_| Error::Timeout)??;
        let refuse = async |status| {
            service::reply(st, kind, status).await?;
            st.finish().await?;
            // The client closes once it has read this.
            timeout(REQUEST_TIME, st.read(1, &mut Vec::new())).await.map_err(|_| Error::Timeout)?.map(|_| ())
        };
        let Some(route) = self.route(&name) else { return refuse(service::NO_ROUTE).await };
        match kind {
            service::PROBE => refuse(service::OK).await,
            service::TCP => {
                let Ok(c) = route.tcp.dial().await else { return refuse(service::UNREACHABLE).await };
                service::reply(st, kind, service::OK).await?;
                let _serving = Count::new(&self.serving);
                let mut meter = Backend::new(self);
                bridge(st, c, &mut meter, messages, false).await
            }
            service::UDP => {
                let _flow = Flow::new(&self.udp);
                if *self.udp.lock().unwrap() > MAX_UDP_FLOWS {
                    return refuse(service::TOO_MANY).await;
                }
                let Ok(s) = route.udp.dial_udp().await else { return refuse(service::UNREACHABLE).await };
                service::reply(st, kind, service::OK).await?;
                let _serving = Count::new(&self.serving);
                self.datagrams(st, s, messages).await
            }
            _ => refuse(service::BAD_KIND).await,
        }
    }

    async fn datagrams(&self, st: &Stream, s: UdpSocket, mut messages: Messages) -> Result<()> {
        let last = Moved::default();
        let up = async {
            while let Some(packet) = messages.datagram(st).await? {
                timeout(Duration::from_millis(200), s.send(&packet)).await.map_err(|_| Error::Timeout)??;
                self.traffic.up.fetch_add(packet.len() as u64, Relaxed);
                last.now();
            }
            Err(Error::Closed)
        };
        let down = async {
            loop {
                // No memory while nothing arrives.
                s.readable().await?;
                let mut buffer = vec![0; 65536];
                while let Ok(n) = s.try_recv(&mut buffer) {
                    if n <= service::MAX_DATAGRAM {
                        service::send_datagram(st, &buffer[..n]).await?;
                        self.traffic.down.fetch_add(n as u64, Relaxed);
                        last.now();
                    }
                }
                s.take_error()?.map_or(Ok(()), Err)?;
            }
        };
        tokio::select! {
            r = up => r,
            r = down => r,
            _ = last.idle(service::UDP_IDLE) => Err(Error::Timeout),
        }
    }
}

struct Flow<'a>(&'a Mutex<usize>);
impl<'a> Flow<'a> {
    fn new(n: &'a Mutex<usize>) -> Self {
        *n.lock().unwrap() += 1;
        Flow(n)
    }
}
impl Drop for Flow<'_> {
    fn drop(&mut self) {
        *self.0.lock().unwrap() -= 1;
    }
}

const BUFFERS: usize = 4 << 20;
const MIN_BUFFER: usize = 32 << 10;
const MAX_BUFFER: usize = 2 << 20;
const CROWD: i64 = 4;
const CHECK: Duration = Duration::from_millis(100);

/// Counts the bytes of a connection to a destination, and sizes its receive
/// buffer. The kernel would let every one grow to many megabytes, so that a few
/// downloads fill the line behind the exit for as long as that takes, and small
/// answers get lost. Those that download a lot therefore share a fixed total.
struct Backend<'a> {
    service: &'a Service,
    at: Instant,
    bytes: usize,
    bulk: bool,
    size: usize,
}

/// With a lower limit of the kernel, a fixed size would only be slower.
fn buffers_allowed() -> bool {
    static ALLOWED: OnceLock<bool> = OnceLock::new();
    *ALLOWED.get_or_init(|| std::fs::read_to_string("/proc/sys/net/core/rmem_max").is_ok_and(|s| s.trim().parse::<usize>().is_ok_and(|n| n >= MAX_BUFFER)))
}

impl<'a> Backend<'a> {
    fn new(service: &'a Service) -> Self {
        Backend { service, at: Instant::now(), bytes: 0, bulk: false, size: 0 }
    }

    fn set_bulk(&mut self, bulk: bool) {
        if bulk != self.bulk {
            self.bulk = bulk;
            self.service.exit.0.bulk.fetch_add(if bulk { 1 } else { -1 }, Relaxed);
        }
    }
}

impl Drop for Backend<'_> {
    fn drop(&mut self) {
        self.set_bulk(false);
    }
}

impl Meter for Backend<'_> {
    fn taken(&mut self, n: usize, c: &TcpStream) {
        self.service.traffic.down.fetch_add(n as u64, Relaxed);
        self.bytes += n;
        let passed = self.at.elapsed();
        if passed < CHECK {
            return;
        }
        let busy = self.bytes >= 32 << 10 && passed < 10 * CHECK;
        (self.at, self.bytes) = (Instant::now(), 0);
        if !buffers_allowed() {
            return;
        }
        self.set_bulk(busy);
        let bulk = self.service.exit.0.bulk.load(Relaxed);
        if self.size == 0 && (!busy || bulk < CROWD) {
            return;
        }
        let want = if busy { (BUFFERS / bulk.max(1) as usize).clamp(MIN_BUFFER, MAX_BUFFER) } else { MAX_BUFFER };
        if want.abs_diff(self.size) > self.size / 4 && SockRef::from(c).set_recv_buffer_size(want).is_ok() {
            self.size = want;
        }
    }
    fn given(&mut self, n: usize) {
        self.service.traffic.up.fetch_add(n as u64, Relaxed);
    }
}
