//! Keeps one tunnel and its local ports as a configuration describes them.

use super::Link;
use super::config::{Config, Entry};
use crate::error::Error;
use crate::handshake::MAX_STREAMS;
use crate::service::{self, MAX_DATAGRAM, Messages, Meter, Moved, UDP_IDLE, bridge};
use crate::session::carrier::ms;
use crate::session::limits::Upload;
use bytes::Bytes;
use serde::Serialize;
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{Semaphore, mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{interval, sleep, timeout};
use tokio_util::sync::CancellationToken;

/// A connection made while the tunnel reconnects waits this long.
const SESSION_WAIT: Duration = Duration::from_secs(10);
const RETRY: Duration = ms(250);
const MAX_RETRY: Duration = Duration::from_secs(10);

/// The upload at home, in bytes/s, is shared by all lines and is often policed.
/// Staying below it keeps every line moving; downloads are not affected.
const UPLOAD: f64 = 50.0 * 125_000.0;

const MAX_FLOWS: usize = 512;
const FLOW_PACKETS: usize = 64;
const FLOW_BYTES: usize = 8 << 20;

/// One local port as it is now. Bytes are those of the applications.
#[derive(Serialize, Clone, Default, Debug)]
pub struct EntryStatus {
    pub route: String,
    pub name: String,
    pub listen_port: u16,
    pub connections: i64,
    pub sent: u64,
    pub received: u64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub last_error: String,
    /// While the port cannot be opened.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub port_error: String,
}

#[derive(Serialize, Clone, Default, Debug)]
pub struct LineStatus {
    pub id: u64,
    pub connected: bool,
    pub sent: u64,
    pub received: u64,
    pub rtt_ms: f64,
    pub goodput_bps: f64,
    pub errors: u64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub last_error: String,
    pub carrier_connections: u64,
}

#[derive(Serialize, Clone, Default, Debug)]
pub struct Stats {
    pub paths: usize,
    pub scheduler: &'static str,
    pub sent: u64,
    pub received: u64,
    pub retransmits: u64,
    pub pending_bytes: usize,
    pub reorder_bytes: usize,
    pub reorder_peak: usize,
    pub path_stats: Vec<LineStatus>,
}

#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Connecting,
    Listening,
    Stats,
    Reconnecting,
    ConfigApplied,
    Warning,
}

/// Why an exit that was reached does not let this device in.
#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    /// It does not know the key, or not any more.
    Key,
    /// Too many devices use it.
    Devices,
}

#[derive(Serialize, Clone, Debug)]
pub struct Event {
    pub kind: Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Refusal>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub message: String,
    pub entries: Vec<EntryStatus>,
    #[serde(flatten)]
    pub stats: Option<Stats>,
}

pub type Emit = Arc<dyn Fn(Event) + Send + Sync>;

struct Port {
    entry: Entry,
    /// The only part that may change in place.
    name: Mutex<String>,
    stop: CancellationToken,
    active: AtomicI64,
    sent: AtomicU64,
    received: AtomicU64,
    /// The last failure, and why the port is not open.
    errors: Mutex<(String, String)>,
}

impl Port {
    fn fail(&self, e: String) {
        self.errors.lock().unwrap().0 = e;
    }
    fn label(&self) -> String {
        self.name.lock().unwrap().clone()
    }
    fn status(&self) -> EntryStatus {
        let (last_error, port_error) = self.errors.lock().unwrap().clone();
        EntryStatus {
            route: self.entry.route.clone(),
            name: self.label(),
            listen_port: self.entry.listen_port,
            connections: self.active.load(Relaxed),
            sent: self.sent.load(Relaxed),
            received: self.received.load(Relaxed),
            last_error,
            port_error,
        }
    }
}

struct Active<'a>(&'a AtomicI64);
impl<'a> Active<'a> {
    fn new(n: &'a AtomicI64) -> Self {
        n.fetch_add(1, Relaxed);
        Active(n)
    }
}
impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Relaxed);
    }
}

struct Shared {
    emit: Emit,
    ports: Mutex<Vec<Arc<Port>>>,
    link: watch::Sender<Option<Arc<Link>>>,
}

/// Runs until stop. Every configuration from updates replaces the one before.
pub async fn run(config: Config, mut updates: mpsc::Receiver<Config>, stop: CancellationToken, emit: Emit) {
    let t = Arc::new(Shared { emit, ports: Mutex::default(), link: watch::Sender::new(None) });
    let mut tasks = HashMap::new();
    t.set_entries(&config, &mut tasks).await;
    let (tunnel, seen) = watch::channel(config.tunnel);
    let maintain = tokio::spawn(t.clone().maintain(seen, stop.clone()));
    loop {
        let next = tokio::select! {
            _ = stop.cancelled() => break,
            c = updates.recv() => c,
        };
        let Some(config) = next else {
            stop.cancelled().await;
            break;
        };
        t.set_entries(&config, &mut tasks).await;
        let changed = tunnel.send_if_modified(|old| {
            let changed = !old.same(&config.tunnel);
            *old = config.tunnel.clone();
            changed
        });
        t.tell(Kind::ConfigApplied, None, if changed { "隧道信息已更新，正在重新连接" } else { "落地已更新，隧道未中断" });
    }
    let _ = maintain.await;
    t.set_entries(&Config::default(), &mut tasks).await;
}

fn refusal(e: &Error) -> Option<Refusal> {
    match e {
        Error::Authentication => Some(Refusal::Key),
        Error::Resource(_) => Some(Refusal::Devices),
        _ => None,
    }
}

impl Shared {
    fn statuses(&self) -> Vec<EntryStatus> {
        self.ports.lock().unwrap().iter().map(|p| p.status()).collect()
    }

    fn tell(&self, kind: Kind, reason: Option<Refusal>, message: impl Into<String>) {
        (self.emit)(Event { kind, reason, message: message.into(), entries: self.statuses(), stats: None });
    }

    /// Opens, closes and keeps local ports so that they match the configuration.
    /// One that is unchanged keeps its connections and counters.
    async fn set_entries(self: &Arc<Self>, config: &Config, tasks: &mut HashMap<u16, JoinHandle<()>>) {
        let old = self.ports.lock().unwrap().clone();
        let want = &config.landings.entries;
        let same = |p: &Port, e: &Entry| p.entry.route == e.route && p.entry.listen_port == e.listen_port;
        for p in old.iter().filter(|p| !want.iter().any(|e| same(p, e))) {
            p.stop.cancel();
            if let Some(task) = tasks.remove(&p.entry.listen_port) {
                let _ = task.await; // the port may be used again right away
            }
        }
        let mut next = Vec::new();
        for e in want {
            if let Some(p) = old.iter().find(|p| same(p, e)) {
                *p.name.lock().unwrap() = e.label().to_owned();
                next.push(p.clone());
                continue;
            }
            let p = Arc::new(Port {
                entry: e.clone(),
                name: Mutex::new(e.label().to_owned()),
                stop: CancellationToken::new(),
                active: AtomicI64::new(0),
                sent: AtomicU64::new(0),
                received: AtomicU64::new(0),
                errors: Mutex::default(),
            });
            let (shared, port) = (self.clone(), p.clone());
            tasks.insert(e.listen_port, tokio::spawn(async move { shared.serve(port).await }));
            next.push(p);
        }
        *self.ports.lock().unwrap() = next;
    }

    /// Keeps one session alive until stop.
    async fn maintain(self: Arc<Self>, mut tunnel: watch::Receiver<super::config::Tunnel>, stop: CancellationToken) {
        let mut delay = RETRY;
        let mut first = true;
        while !stop.is_cancelled() {
            if std::mem::take(&mut first) {
                self.tell(Kind::Connecting, None, "正在建立隧道");
            }
            let c = tunnel.borrow_and_update().clone();
            let round = async {
                let (Ok(lines), Ok(mode)) = (c.lines(), c.mode()) else { return Err(Error::other("the configuration is invalid")) };
                let link = Link::dial(&lines, &c.transport_key, mode).await?;
                link.session.with(|core, _| core.upload = Upload::new(UPLOAD));
                let _guard = Hold(&self, link.clone());
                self.link.send_replace(Some(link.clone()));
                self.hold(&link).await;
                Ok(link.session.error())
            };
            let result = tokio::select! {
                _ = stop.cancelled() => return,
                _ = tunnel.changed() => None,
                r = round => Some(r),
            };
            match result {
                None => (delay, first) = (RETRY, true),
                Some(Ok(e)) => {
                    (delay, first) = (RETRY, true);
                    let why = e.map_or(String::new(), |e| format!("：{e}"));
                    self.tell(Kind::Reconnecting, None, format!("隧道中断，正在重新连接{why}"));
                }
                Some(Err(e)) => {
                    self.tell(Kind::Reconnecting, refusal(&e), format!("连不上隧道出口：{e}"));
                    tokio::select! {
                        _ = stop.cancelled() => return,
                        _ = tunnel.changed() => (delay, first) = (RETRY, true),
                        _ = sleep(delay) => delay = MAX_RETRY.min(2 * delay),
                    }
                }
            }
        }
    }

    /// Reports on a session until it ends.
    async fn hold(&self, link: &Link) {
        let mut every = interval(Duration::from_secs(1));
        let mut kind = Kind::Listening;
        loop {
            tokio::select! {
                _ = link.session.done() => return,
                _ = every.tick() => {}
            }
            (self.emit)(Event { kind, reason: None, message: String::new(), entries: self.statuses(), stats: Some(link.stats()) });
            kind = Kind::Stats;
        }
    }

    /// Owns one local port. If another program has it, that is reported and
    /// tried again; other ports keep working.
    async fn serve(&self, p: Arc<Port>) {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, p.entry.listen_port));
        let mut reported = false;
        while !p.stop.is_cancelled() {
            let opened = async { Ok::<_, std::io::Error>((TcpListener::bind(address).await?, UdpSocket::bind(address).await?)) };
            match opened.await {
                Ok((tcp, udp)) => {
                    reported = false;
                    p.errors.lock().unwrap().1.clear();
                    tokio::select! {
                        _ = p.stop.cancelled() => return,
                        _ = async { tokio::join!(self.serve_tcp(&p, tcp), self.serve_udp(&p, Arc::new(udp))) } => {}
                    }
                }
                Err(e) if !reported => {
                    reported = true;
                    p.errors.lock().unwrap().1 = e.to_string();
                    let text = format!("落地 {} 的本地端口 {} 不可用，会自动重试：{e}", p.label(), p.entry.listen_port);
                    self.tell(Kind::Warning, None, text);
                }
                Err(_) => {}
            }
            tokio::select! {
                _ = p.stop.cancelled() => return,
                _ = sleep(Duration::from_secs(2)) => {}
            }
        }
    }

    async fn serve_tcp(&self, p: &Arc<Port>, l: TcpListener) {
        let slots = Arc::new(Semaphore::new(MAX_STREAMS));
        let mut connections = JoinSet::new();
        loop {
            let accepted = tokio::select! {
                a = l.accept() => a,
                Some(_) = connections.join_next() => continue,
            };
            let Ok((c, _)) = accepted else {
                sleep(ms(100)).await; // out of files or memory; that passes
                continue;
            };
            let Ok(slot) = slots.clone().try_acquire_owned() else {
                p.fail("本地连接过多".into());
                continue;
            };
            let (p, mut links) = (p.clone(), Links(self.link.subscribe()));
            connections.spawn(async move {
                let _slot = slot;
                let _active = Active::new(&p.active);
                if let Err(e) = links.forward(&p, c).await {
                    p.fail(match e {
                        Error::RouteUnknown => "隧道出口还没有这个落地".into(),
                        Error::RouteUnreachable => "隧道出口连不上这个落地".into(),
                        e => e.to_string(),
                    });
                }
            });
        }
    }

    async fn serve_udp(&self, p: &Arc<Port>, socket: Arc<UdpSocket>) {
        let mut flows: HashMap<SocketAddr, mpsc::Sender<Bytes>> = HashMap::new();
        let mut tasks: JoinSet<SocketAddr> = JoinSet::new();
        let queued = Arc::new(AtomicUsize::new(0));
        let mut buffer = vec![0; 65536];
        loop {
            let (n, from) = tokio::select! {
                Some(ended) = tasks.join_next() => {
                    if let Ok(address) = ended && flows.get(&address).is_some_and(|f| f.is_closed()) {
                        flows.remove(&address);
                    }
                    continue;
                }
                r = socket.recv_from(&mut buffer) => match r {
                    Ok(r) => r,
                    Err(_) => {
                        // An application that is gone; Windows reports that here.
                        tokio::task::yield_now().await;
                        continue;
                    }
                },
            };
            let cost = n + 2;
            if n > MAX_DATAGRAM || queued.load(Relaxed) + cost > FLOW_BYTES {
                continue;
            }
            if flows.get(&from).is_none_or(|f| f.is_closed()) {
                if flows.len() >= MAX_FLOWS && !flows.contains_key(&from) {
                    continue;
                }
                let (tx, rx) = mpsc::channel(FLOW_PACKETS);
                flows.insert(from, tx);
                let mut links = Links(self.link.subscribe());
                let (p, socket, queued) = (p.clone(), socket.clone(), queued.clone());
                tasks.spawn(async move {
                    let _active = Active::new(&p.active);
                    let mut queue = Queue(rx, queued);
                    let _ = links.flow(&p, &socket, from, &mut queue).await;
                    from
                });
            }
            queued.fetch_add(cost, Relaxed);
            if flows[&from].try_send(Bytes::copy_from_slice(&buffer[..n])).is_err() {
                queued.fetch_sub(cost, Relaxed);
            }
        }
    }
}

/// Takes the session away from the local ports when it is over.
struct Hold<'a>(&'a Shared, Arc<Link>);
impl Drop for Hold<'_> {
    fn drop(&mut self) {
        self.0.link.send_replace(None);
        self.1.session.close(Error::Closed);
    }
}

/// Packets of one application, which count until they are gone.
struct Queue(mpsc::Receiver<Bytes>, Arc<AtomicUsize>);
impl Queue {
    async fn next(&mut self) -> Option<Bytes> {
        let b = self.0.recv().await?;
        self.1.fetch_sub(b.len() + 2, Relaxed);
        Some(b)
    }
}
impl Drop for Queue {
    fn drop(&mut self) {
        self.0.close();
        while let Ok(b) = self.0.try_recv() {
            self.1.fetch_sub(b.len() + 2, Relaxed);
        }
    }
}

struct Links(watch::Receiver<Option<Arc<Link>>>);

impl Links {
    /// The session, or the next one if every relay is down.
    async fn current(&mut self) -> Result<Arc<Link>, Error> {
        let found = async {
            loop {
                let now = self.0.borrow_and_update().clone();
                if let Some(l) = now.filter(|l| l.usable()) {
                    return l;
                }
                let _ = timeout(ms(20), self.0.changed()).await;
            }
        };
        timeout(SESSION_WAIT, found).await.map_err(|_| Error::other("隧道尚未连上"))
    }

    async fn forward(&mut self, p: &Port, c: TcpStream) -> Result<(), Error> {
        let _ = c.set_nodelay(true);
        let link = self.current().await?;
        let st = link.open(service::TCP, &p.entry.route).await?;
        drop(link);
        let r = bridge(&st, c, &mut Count(p), Messages::default(), true).await;
        // What an application breaks off is no problem of the tunnel.
        r.or_else(|e| if matches!(e, Error::RouteUnknown | Error::RouteUnreachable) { Err(e) } else { Ok(()) })
    }

    async fn flow(&mut self, p: &Port, socket: &UdpSocket, to: SocketAddr, queue: &mut Queue) -> Result<(), Error> {
        let link = self.current().await?;
        let st = link.open(service::UDP, &p.entry.route).await?;
        drop(link);
        let last = Moved::default();
        let up = async {
            while let Some(packet) = queue.next().await {
                service::send_datagram(&st, &packet).await?;
                p.sent.fetch_add(packet.len() as u64, Relaxed);
                last.now();
            }
            Ok(())
        };
        let down = async {
            let mut messages = Messages::default();
            service::read_reply(&st, &mut messages, service::UDP).await?;
            while let Some(packet) = messages.datagram(&st).await? {
                if let Ok(Ok(_)) = timeout(ms(200), socket.send_to(&packet, to)).await {
                    p.received.fetch_add(packet.len() as u64, Relaxed);
                }
                last.now();
            }
            Ok(())
        };
        tokio::select! {
            r = up => r,
            r = down => r,
            _ = last.idle(UDP_IDLE) => Ok(()),
        }
    }
}

struct Count<'a>(&'a Port);
impl Meter for Count<'_> {
    fn taken(&mut self, n: usize, _: &TcpStream) {
        self.0.sent.fetch_add(n as u64, Relaxed);
    }
    fn given(&mut self, n: usize) {
        self.0.received.fetch_add(n as u64, Relaxed);
    }
}
