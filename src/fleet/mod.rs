//! A device of MPX Fleet: it has a subscription, asks for it again and again,
//! and runs one tunnel for each item in it. The panel behind it may be MPX
//! Provision or Xboard.

pub mod api;
pub mod store;
mod view;

use crate::client::config::{Config, Entry};
use crate::client::run::{Event, Kind, Refusal, run};
use crate::net::around;
use crate::seal;
use api::{Download, Failure, GONE, Result, Subscription, fetch, invalid, read_link, site, token};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as Lock, MutexGuard, Weak};
use std::time::{Duration, Instant};
use store::State;
use tokio::sync::{Mutex, Notify, mpsc};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;
pub use view::{Entry as EntryView, Line as LineView, Snapshot, TunnelState, TunnelView};

const RETRY: Duration = Duration::from_secs(15);
const HOUR: Duration = Duration::from_secs(3600);
/// Between two requests because an exit does not know the key.
const KEY_PAUSE: Duration = Duration::from_secs(5);

pub type Log = Box<dyn Fn(&str) + Send + Sync>;

pub struct Agent {
    me: Weak<Agent>,
    dir: PathBuf,
    /// Which download would update this client.
    platform: String,
    version: String,
    secret: [u8; 32],
    /// The program has its own switch and its own ports, as a proxy client does:
    /// every landing gets a free local port, and nothing connects, or asks the
    /// panel, before the program says so.
    embedded: bool,
    /// Gets a line for whatever a user may want to know later, never a secret.
    log: Log,
    kick: Notify,
    rekey: Lock<Option<Instant>>,
    /// One request at a time. Holds how far the panel is ahead of this device.
    asking: Mutex<i64>,
    inner: Mutex<Inner>,
}

struct Inner {
    state: State,
    /// Why the panel could not be asked.
    problem: String,
    runners: BTreeMap<String, Runner>,
    /// Ends all tunnels; None while the agent does not run.
    running: Option<CancellationToken>,
    /// Embedded: ports by "tunnel/route" that were free when they were chosen.
    free: HashMap<String, u16>,
}

struct Runner {
    config: Config,
    stop: CancellationToken,
    updates: mpsc::Sender<Config>,
    task: JoinHandle<()>,
    seen: Arc<Lock<Seen>>,
}

/// What a tunnel has said.
struct Seen {
    name: String,
    state: TunnelState,
    text: String,
    reason: Option<Refusal>,
    last: Option<Event>,
}

/// One request to the agent. See docs/INTEGRATION.zh-CN.md of MPX Fleet.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Command {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    #[serde(rename = "do")]
    pub what: String,
    pub link: String,
    pub tunnel: String,
    pub route: String,
    pub port: i64,
    pub on: bool,
    pub direct: bool,
}

#[derive(Serialize, Deserialize)]
pub struct Reply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<Failure>,
}

/// Why an account gets no tunnels.
fn status_message(status: &str) -> &'static str {
    match status {
        "active" => "",
        "disabled" => "账号已停用，请联系管理员",
        "expired" => "账号已到期",
        "traffic" => "流量已用完",
        "no_group" => "还没有可以使用的落地，请联系管理员",
        _ => "账号暂时不能使用",
    }
}

/// Reads the configuration, and says why a tunnel in it cannot be used.
fn tunnels(state: &State) -> Vec<(Config, Option<String>)> {
    let all = state.config.iter().flat_map(|c| &c.tunnels).enumerate();
    all.map(|(i, raw)| {
        let text = raw.to_string();
        let (mut c, mut bad) = match Config::read(&text) {
            Ok(c) => (c, None),
            Err(e) => (Config { id: raw["id"].as_str().unwrap_or("").into(), name: raw["name"].as_str().unwrap_or("").into(), ..Config::default() }, Some(e)),
        };
        if c.id.is_empty() {
            c.id = (i + 1).to_string();
        }
        if bad.is_none() {
            bad = c.check().err();
        }
        (c, bad.map(|e| hide(&e)))
    })
    .collect()
}

fn key(tunnel: &str, route: &str) -> String {
    format!("{tunnel}/{route}")
}

/// Takes the addresses of others out of a message. The ones of this device may
/// help whoever reads it.
fn hide(text: &str) -> String {
    let own = |s: &str| s.trim_matches(['[', ']']).parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified());
    let mut out = String::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let v4 = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
        let v4 = rest[..v4].trim_end_matches('.');
        let v6 = rest.strip_prefix('[').and_then(|r| r.find(']').map(|end| &r[..end]));
        let found = if v4.split('.').count() >= 4 && !v4.starts_with('.') {
            v4
        } else if let Some(inner) = v6.filter(|s| s.contains(':') && s.chars().all(|c| c.is_ascii_alphanumeric() || ":.%_".contains(c))) {
            &rest[..inner.len() + 2]
        } else {
            // A number that is none is passed on whole.
            let n = v4.len().max(c.len_utf8());
            out.push_str(&rest[..n]);
            rest = &rest[n..];
            continue;
        };
        out.push_str(if own(found) { found } else { "***" });
        rest = &rest[found.len()..];
    }
    out
}

/// A local port that nobody uses, for TCP and UDP.
fn free_port(taken: &HashMap<String, u16>) -> Option<u16> {
    (0..50).find_map(|_| {
        let l = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
        let port = l.local_addr().ok()?.port();
        std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, port)).ok()?;
        (!taken.values().any(|&p| p == port)).then_some(port)
    })
}

impl Inner {
    /// The landings with the ports of this device.
    fn entries(&mut self, c: &Config, embedded: bool) -> Vec<Entry> {
        let mut entries = c.landings.entries.clone();
        for e in &mut entries {
            let k = key(&c.id, &e.route);
            if let Some(&port) = self.state.ports.get(&k) {
                e.listen_port = port;
            } else if embedded {
                if !self.free.contains_key(&k) {
                    let port = free_port(&self.free);
                    port.map(|p| self.free.insert(k.clone(), p));
                }
                e.listen_port = self.free.get(&k).copied().unwrap_or(0);
            }
        }
        entries
    }
}

fn lock(s: &Lock<Seen>) -> MutexGuard<'_, Seen> {
    s.lock().unwrap()
}

impl Agent {
    /// Opens the folder where this device keeps its subscription.
    pub fn new(dir: &Path, platform: &str, version: &str, embedded: bool, log: Log) -> std::io::Result<Arc<Agent>> {
        let mut folder = std::fs::DirBuilder::new();
        folder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
        folder.create(dir)?;
        let secret = store::store_key(dir)?;
        let mut state = State::load(dir, &secret)?;
        state.connect &= !embedded;
        let inner = Inner { state, problem: String::new(), runners: BTreeMap::new(), running: None, free: HashMap::new() };
        Ok(Arc::new_cyclic(|me| Agent {
            me: me.clone(),
            dir: dir.to_owned(),
            platform: platform.into(),
            version: version.into(),
            secret,
            embedded,
            log,
            kick: Notify::new(),
            rekey: Lock::default(),
            asking: Mutex::new(0),
            inner: Mutex::new(inner),
        }))
    }

    /// Keeps the configuration fresh and the tunnels running until stop.
    pub async fn run(&self, stop: CancellationToken) {
        {
            let mut inner = self.inner.lock().await;
            inner.running = Some(stop.child_token());
            self.apply(&mut inner).await;
        }
        let fresh = async {
            loop {
                let wait = self.refresh(false).await;
                tokio::select! {
                    _ = self.kick.notified() => {}
                    _ = sleep(wait) => {}
                }
            }
        };
        tokio::select! {
            _ = stop.cancelled() => {}
            () = fresh => {}
        }
        let mut inner = self.inner.lock().await;
        inner.running = None;
        self.apply(&mut inner).await;
    }

    /// Asks the panel once and returns when to ask again. While an embedded
    /// agent is not connected it only does so when asked to.
    async fn refresh(&self, asked: bool) -> Duration {
        let mut ahead = self.asking.lock().await;
        let (link, idle, device) = {
            let inner = self.inner.lock().await;
            (inner.state.link.clone(), self.embedded && !inner.state.connect, inner.state.device.clone())
        };
        if link.is_empty() || idle && !asked {
            return HOUR;
        }
        let result = self.fetch(&device, &link, seal::GET, &mut ahead).await;
        let mut inner = self.inner.lock().await;
        match result {
            Err(e) if e.code == GONE || e.code == "devices" => {
                // It may have been removed in the panel.
                self.forget(&mut inner, &e.message).await;
                HOUR
            }
            Err(e) => {
                if inner.problem.is_empty() {
                    (self.log)(&format!("{e}。正在使用上次的配置"));
                }
                inner.problem = e.message;
                RETRY
            }
            Ok(c) => {
                if !std::mem::take(&mut inner.problem).is_empty() {
                    (self.log)("已重新连上面板");
                }
                let next = Duration::from_secs(c.interval.clamp(10, 3600) as u64);
                self.set_config(&mut inner, c).await;
                next
            }
        }
    }

    async fn fetch(&self, device: &[u8], link: &str, op: u8, ahead: &mut i64) -> Result<Subscription> {
        fetch(device.try_into().unwrap_or_default(), &self.platform, &self.version, link, op, ahead).await
    }

    async fn set_config(&self, inner: &mut Inner, c: Subscription) {
        let old = inner.state.config.replace(c.clone());
        let old = old.as_ref();
        if old.is_some_and(|o| o.revision == c.revision && o.account == c.account && o.name == c.name && o.downloads == c.downloads) {
            return;
        }
        self.save(inner);
        if old.is_none_or(|o| o.revision != c.revision) {
            (self.log)("已取到新的配置");
        }
        let message = status_message(&c.account.status);
        if !message.is_empty() && old.is_none_or(|o| o.account.status != c.account.status) {
            (self.log)(message);
        }
        self.apply(inner).await;
    }

    fn save(&self, inner: &Inner) {
        if let Err(e) = inner.state.save(&self.dir, &self.secret) {
            (self.log)(&format!("设置没有保存：{e}"));
        }
    }

    /// Forgets the subscription and says why.
    async fn forget(&self, inner: &mut Inner, message: &str) {
        inner.state = State { device: std::mem::take(&mut inner.state.device), ..State::default() };
        inner.problem = message.to_owned();
        self.save(inner);
        self.apply(inner).await;
        if !message.is_empty() {
            (self.log)(message);
        }
    }

    /// Makes what runs match the configuration.
    async fn apply(&self, inner: &mut Inner) {
        let mut want = BTreeMap::new();
        if inner.running.is_some() && inner.state.connect {
            for (mut c, _) in tunnels(&inner.state).into_iter().filter(|(_, bad)| bad.is_none()) {
                c.landings.entries = inner.entries(&c, self.embedded);
                c.landings.entries.retain(|e| !inner.state.off.contains(&key(&c.id, &e.route)));
                want.insert(c.id.clone(), c);
            }
        }
        // First those that end, so that their ports are free.
        let ended: Vec<String> = inner.runners.keys().filter(|id| !want.contains_key(*id)).cloned().collect();
        for r in ended.iter().filter_map(|id| inner.runners.remove(id)) {
            r.stop.cancel();
            let _ = r.task.await;
        }
        let Some(parent) = inner.running.clone() else { return };
        for (id, c) in want {
            if let Some(r) = inner.runners.get_mut(&id) {
                if r.config != c {
                    r.config = c.clone();
                    lock(&r.seen).name = c.name.clone();
                    let _ = r.updates.send(c).await;
                }
                continue;
            }
            let seen = Arc::new(Lock::new(Seen { name: c.name.clone(), state: TunnelState::Connecting, text: String::new(), reason: None, last: None }));
            let (updates, receiver) = mpsc::channel(1);
            let (stop, me, on, tunnel) = (parent.child_token(), self.me.clone(), seen.clone(), id.clone());
            let emit = Arc::new(move |e| {
                if let Some(agent) = me.upgrade() {
                    agent.event(&tunnel, &on, e);
                }
            });
            let task = tokio::spawn(run(c.clone(), receiver, stop.clone(), emit));
            inner.runners.insert(id, Runner { config: c, stop, updates, task, seen });
        }
    }

    /// May be called while someone waits for the tunnel with the lock on inner.
    fn event(&self, tunnel: &str, seen: &Lock<Seen>, mut e: Event) {
        e.message = hide(&e.message);
        let mut line = None;
        {
            let mut s = lock(seen);
            let before = s.state;
            match e.kind {
                Kind::Listening | Kind::Stats => {
                    (s.state, s.reason) = (TunnelState::Connected, None);
                    s.text.clear();
                    if before != TunnelState::Connected {
                        line = Some("已连接".to_owned());
                    }
                }
                Kind::Connecting => {
                    s.state = TunnelState::Connecting;
                    s.text.clear();
                }
                Kind::Reconnecting => {
                    (s.state, s.reason) = (TunnelState::Reconnecting, e.reason);
                    let text = match e.reason {
                        Some(Refusal::Key) => {
                            self.want_key();
                            "密钥已更换，正在取新的配置".into()
                        }
                        Some(Refusal::Devices) => "同时在线的设备太多".into(),
                        None => e.message.clone(),
                    };
                    if before == TunnelState::Connected || s.text != text {
                        line = Some(text.clone());
                    }
                    s.text = text;
                }
                Kind::Warning | Kind::ConfigApplied => line = Some(e.message.clone()),
            }
            line = line.map(|l| format!("{}：{l}", s.name));
            let taken: Vec<(String, u16)> =
                e.entries.iter().filter(|p| self.embedded && !p.port_error.is_empty()).map(|p| (key(tunnel, &p.route), p.listen_port)).collect();
            if !taken.is_empty()
                && let Some(me) = self.me.upgrade()
            {
                tokio::spawn(async move { me.move_ports(taken).await });
            }
            // Another port does not change the lines.
            match (&mut s.last, e.stats.is_some()) {
                (Some(last), false) => last.entries = e.entries,
                (last, _) => *last = Some(e),
            }
        }
        if let Some(line) = line {
            (self.log)(&line);
        }
    }

    fn want_key(&self) {
        let mut at = self.rekey.lock().unwrap();
        if at.is_none_or(|t| t.elapsed() > KEY_PAUSE) {
            *at = Some(Instant::now());
            self.kick.notify_one();
        }
    }

    /// Chooses again for landings whose port another program took first.
    async fn move_ports(&self, taken: Vec<(String, u16)>) {
        let mut inner = self.inner.lock().await;
        for (k, port) in taken {
            if inner.free.get(&k) == Some(&port) {
                inner.free.remove(&k);
            }
        }
        self.apply(&mut inner).await;
    }

    /// Carries out one command.
    pub async fn execute(&self, c: Command) -> Reply {
        let result = self.dispatch(&c).await;
        let ok = result.is_ok();
        let (data, error) = match result {
            Ok(data) => (data, None),
            Err(e) => (None, Some(e)),
        };
        Reply { id: c.id, ok, data, error }
    }

    async fn dispatch(&self, c: &Command) -> Result<Option<Value>> {
        let shown = async || serde_json::to_value(self.snapshot().await).ok();
        match c.what.as_str() {
            "state" => return Ok(shown().await),
            "refresh" => {
                self.refresh(true).await;
                return Ok(shown().await);
            }
            "subscribe" => self.subscribe(&c.link).await?,
            "unsubscribe" => {
                let mut ahead = self.asking.lock().await;
                let (link, device) = {
                    let mut inner = self.inner.lock().await;
                    let old = (inner.state.link.clone(), inner.state.device.clone());
                    self.forget(&mut inner, "").await;
                    old
                };
                self.release(&device, &link, &mut ahead).await;
            }
            "connect" | "disconnect" => {
                around::set(c.direct);
                self.connect(c.what == "connect").await?;
            }
            "port" => self.set_port(&c.tunnel, &c.route, c.port).await?,
            "landing" => self.set_landing(&c.tunnel, &c.route, c.on).await?,
            other => return invalid(format!("不认识的命令：{other}")),
        }
        Ok(None)
    }

    /// Gives the place of this device back. If the panel does not hear it, the
    /// place is free after some weeks.
    async fn release(&self, device: &[u8], link: &str, ahead: &mut i64) {
        if !link.is_empty() {
            let _ = timeout(Duration::from_secs(5), self.fetch(device, link, seal::RELEASE, ahead)).await;
        }
    }

    /// Takes over a subscription once it has arrived.
    async fn subscribe(&self, pasted: &str) -> Result<()> {
        let link = read_link(pasted)?;
        let mut ahead = self.asking.lock().await;
        let device = self.inner.lock().await.state.device.clone();
        let c = match self.fetch(&device, &link, seal::GET, &mut ahead).await {
            Err(e) if e.code == GONE => return invalid("订阅链接无效或已重置，请重新复制"),
            c => c?,
        };
        let old = {
            let mut inner = self.inner.lock().await;
            let same = site(&link) == site(&inner.state.link);
            let old = std::mem::take(&mut inner.state);
            inner.state = State { device: device.clone(), link: link.clone(), connect: old.connect, ..State::default() };
            if same {
                (inner.state.ports, inner.state.off) = (old.ports, old.off); // the same panel, with another link
            }
            inner.problem.clear();
            (self.log)(&format!("已添加订阅 {}", c.name));
            self.set_config(&mut inner, c).await;
            old.link
        };
        self.kick.notify_one();
        // Otherwise it is the same place, under another name of the panel.
        if site(&old) != site(&link) && token(&old) != token(&link) {
            self.release(&device, &old, &mut ahead).await;
        }
        Ok(())
    }

    async fn connect(&self, on: bool) -> Result<()> {
        let mut inner = self.inner.lock().await;
        if on && inner.state.link.is_empty() {
            return invalid("请先添加订阅");
        }
        if inner.state.connect != on {
            inner.state.connect = on;
            self.save(&inner);
            (self.log)(if on { "开始连接" } else { "已断开" });
            if self.embedded && on {
                self.kick.notify_one();
            }
        }
        self.apply(&mut inner).await;
        Ok(())
    }

    /// Chooses the local port of a landing on this device; 0 is the one of the
    /// panel.
    async fn set_port(&self, tunnel: &str, route: &str, port: i64) -> Result<()> {
        let Some(port) = u16::try_from(port).ok().filter(|&p| p == 0 || p >= 1024) else {
            return invalid("端口要在 1024-65535 之间");
        };
        let mut inner = self.inner.lock().await;
        let all = tunnels(&inner.state);
        let landings = || all.iter().flat_map(|(c, _)| c.landings.entries.iter().map(move |e| (c, e)));
        let Some((_, own)) = landings().find(|(c, e)| c.id == tunnel && e.route == route) else {
            return invalid("没有这个落地");
        };
        let wanted = if port == 0 { own.listen_port } else { port };
        for (c, _) in &all {
            for e in inner.entries(c, self.embedded) {
                if e.listen_port == wanted && (c.id != tunnel || e.route != route) {
                    return invalid(format!("端口 {wanted} 已经给“{}”用了", e.name));
                }
            }
        }
        if port == 0 {
            inner.state.ports.remove(&key(tunnel, route));
        } else {
            inner.state.ports.insert(key(tunnel, route), port);
        }
        self.save(&inner);
        self.apply(&mut inner).await;
        Ok(())
    }

    /// Switches a landing on or off on this device.
    async fn set_landing(&self, tunnel: &str, route: &str, on: bool) -> Result<()> {
        let mut inner = self.inner.lock().await;
        if !tunnels(&inner.state).iter().any(|(c, _)| c.id == tunnel && c.landings.entries.iter().any(|e| e.route == route)) {
            return invalid("没有这个落地");
        }
        let k = key(tunnel, route);
        inner.state.off.retain(|o| *o != k);
        if !on {
            inner.state.off.push(k);
        }
        self.save(&inner);
        self.apply(&mut inner).await;
        Ok(())
    }

    /// The newer client in the subscription, if there is one.
    fn update(&self, state: &State) -> Option<Download> {
        let newer = |d: &&Download| d.platform == self.platform && number(&d.version) > number(&self.version) && d.url.starts_with("http");
        state.config.as_ref()?.downloads.iter().find(newer).cloned()
    }
}

/// Of versions such as 1.2.10.
fn number(version: &str) -> [u32; 3] {
    let mut out = [0; 3];
    for (o, part) in out.iter_mut().zip(version.trim_start_matches('v').split('.')) {
        let digits = part.find(|c: char| !c.is_ascii_digit()).unwrap_or(part.len());
        *o = part[..digits].parse().unwrap_or(0);
        if digits < part.len() {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests;
