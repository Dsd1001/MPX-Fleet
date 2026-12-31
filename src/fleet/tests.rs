//! A panel in this process, and a device that has a subscription there.

use super::*;
use crate::crypto::{hex, random};
use crate::exit::{Exit, Route, User};
use crate::session::Mode;
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const KEY: &str = "0000000000000000000000000000000000000000000000000000000000000001";

#[derive(Default)]
struct Panel {
    status: Lock<String>,
    /// What was asked, by the number of the operation.
    asked: Lock<String>,
    late: AtomicI64,
    /// The relay, and the ports of the landings.
    ports: Lock<[u16; 3]>,
}

impl Panel {
    fn answer(&self, head: &str) -> (u16, String, Vec<u8>) {
        let path = head.split(' ').nth(1).unwrap();
        let at = api::now() - self.late.load(Relaxed);
        let status = self.status.lock().unwrap().clone();
        match path.split('?').next().unwrap() {
            "/s/abc" | "/s/xyz" => {
                let header = head.lines().find_map(|l| l.to_lowercase().starts_with("authorization: ").then(|| &l[15..]));
                let Some((op, seal)) = header.and_then(|h| seal::receive(h, &token(path), at)) else {
                    let date = httpdate::fmt_http_date(std::time::UNIX_EPOCH + Duration::from_secs(at as u64));
                    return (200, format!("Date: {date}\r\n"), b"dm1lc3M6Ly8=".to_vec());
                };
                self.asked.lock().unwrap().push_str(&op.to_string());
                let [relay, a, b] = *self.ports.lock().unwrap();
                let body = match status.as_str() {
                    "gone" => serde_json::json!({"error": {"code": "not_found", "message": "no"}}),
                    "full" => serde_json::json!({"error": {"code": "devices", "message": "full"}}),
                    s => {
                        let tunnel = serde_json::json!({"schema_version": 4, "kind": "tunnel", "id": "1", "name": "T",
                            "tunnel": {"transport_key": KEY, "scheduler_mode": "auto", "relays": [{"host": "127.0.0.1", "port": relay}]},
                            "landings": {"entries": [{"route": "l1", "name": "A", "listen_port": a}, {"route": "l2", "name": "B", "listen_port": b}]}});
                        serde_json::json!({"api": 2, "name": "P", "downloads": [{"platform": "linux", "version": "1.10.0", "url": "https://example.com/x"}],
                            "revision": s, "interval": 60, "account": {"name": "a", "status": s}, "tunnels": if s == "active" { vec![tunnel] } else { vec![] }})
                    }
                };
                (200, String::new(), seal(body.to_string().as_bytes()))
            }
            "/s/old" => (403, String::new(), br#"{"status":"fail","message":"token is error","data":null,"error":null}"#.to_vec()),
            "/s/plain" => (200, String::new(), b"dm1lc3M6Ly8=".to_vec()),
            _ => (404, String::new(), Vec::new()),
        }
    }

    async fn start() -> (Arc<Panel>, String, JoinHandle<()>) {
        let p = Arc::new(Panel { status: Lock::new("active".into()), ports: Lock::new([9, 21001, 21002]), ..Panel::default() });
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let site = format!("http://{}", l.local_addr().unwrap());
        let panel = p.clone();
        let task = tokio::spawn(async move {
            loop {
                let (mut c, _) = l.accept().await.unwrap();
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(c.read_u8().await.unwrap());
                }
                let (status, headers, body) = panel.answer(std::str::from_utf8(&head).unwrap());
                let head = format!("HTTP/1.1 {status} X\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                c.write_all(&[head.as_bytes(), &body].concat()).await.unwrap();
            }
        });
        (p, site, task)
    }
}

struct Device {
    dir: PathBuf,
    log: Arc<Lock<String>>,
}

impl Device {
    fn new() -> Self {
        Device { dir: std::env::temp_dir().join(format!("mpx-{}", hex(&random::<8>()))), log: Arc::default() }
    }
    fn open(&self, embedded: bool) -> Arc<Agent> {
        // SAFETY: every test sets the same value before it is read.
        unsafe { std::env::set_var("MPX_STORE_KEY", "ab".repeat(32)) };
        let log = self.log.clone();
        Agent::new(&self.dir, "linux", "1.9.0", embedded, Box::new(move |l| *log.lock().unwrap() += &format!("{l}\n"))).unwrap()
    }
}
impl Drop for Device {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn want(a: &Agent, c: Value, code: &str) {
    let text = c.to_string();
    let r = a.execute(serde_json::from_value(c).unwrap()).await;
    let got = r.error.clone().map_or(String::new(), |e| e.code);
    assert_eq!(got, code, "{text}: {:?}", r.error);
    assert_eq!(r.ok, code.is_empty());
}

macro_rules! want { ($a:expr, $code:expr, $($json:tt)*) => { want(&$a, serde_json::json!({$($json)*}), $code).await } }

#[tokio::test]
async fn subscription() {
    let (p, site, panel) = Panel::start().await;
    let set = |s: &str| *p.status.lock().unwrap() = s.into();
    let d = Device::new();
    let mut a = d.open(false);
    let link = |rest: &str| format!("{site}{rest}");
    want!(a, "invalid", "do": "connect");
    want!(a, "invalid", "do": "nothing");
    want!(a, "invalid", "do": "subscribe", "link": "");
    want!(a, "invalid", "do": "subscribe", "link": site);
    want!(a, "invalid", "do": "subscribe", "link": link("/s/old"));
    want!(a, "failed", "do": "subscribe", "link": link("/s/plain"));
    want!(a, "", "do": "subscribe", "link": format!(" {}\n", link("/s/abc")));
    want!(a, "invalid", "do": "port", "tunnel": "1", "route": "l1", "port": 21002);
    want!(a, "invalid", "do": "port", "tunnel": "1", "route": "l3", "port": 3000);
    want!(a, "invalid", "do": "port", "tunnel": "1", "route": "l1", "port": 80);
    want!(a, "invalid", "do": "port", "tunnel": "1", "route": "l1", "port": 70000);
    want!(a, "", "do": "port", "tunnel": "1", "route": "l1", "port": 21003);
    want!(a, "", "do": "port", "tunnel": "1", "route": "l2", "port": 21001);
    want!(a, "invalid", "do": "port", "tunnel": "1", "route": "l1", "port": 0); // l2 has it now
    a = d.open(false);
    let s = a.snapshot().await;
    let e = &s.tunnels[0].entries[0];
    assert!(s.subscribed && s.name == "P" && format!("http://{}", s.site) == site && s.tunnels.len() == 1 && s.tunnels[0].state == TunnelState::Off, "{s:?}");
    assert_eq!((e.port, e.panel_port), (21003, 21001));
    assert_eq!(s.update.unwrap().version, "1.10.0");
    for f in std::fs::read_dir(&d.dir).unwrap() {
        let data = std::fs::read(f.unwrap().path()).unwrap();
        assert!(!data.windows(3).any(|w| w == b"abc") && !data.windows(13).any(|w| w == b"transport_key"));
    }

    p.late.store(3 * 3600, Relaxed); // the clock of one of them is wrong
    want!(a, "", "do": "refresh");
    assert_eq!(a.snapshot().await.problem, "");
    p.late.store(0, Relaxed);
    set("expired");
    a.refresh(true).await;
    let s = a.snapshot().await;
    assert!(s.notice == "账号已到期" && s.tunnels.is_empty() && s.subscribed);
    set("gone");
    a.refresh(true).await;
    let s = a.snapshot().await;
    assert!(!s.subscribed && !s.problem.is_empty());
    set("active");
    want!(a, "", "do": "subscribe", "link": link("/s/abc"));
    set("full");
    a.refresh(true).await;
    let s = a.snapshot().await;
    assert!(!s.subscribed && s.problem == "full", "a removed device keeps its tunnels");
    want!(a, "devices", "do": "subscribe", "link": link("/s/abc"));
    set("active");
    want!(a, "", "do": "subscribe", "link": link("/s/xyz?flag=clash&x=1"));
    want!(a, "", "do": "port", "tunnel": "1", "route": "l1", "port": 21003);
    want!(a, "invalid", "do": "landing", "tunnel": "1", "route": "l3");
    want!(a, "", "do": "landing", "tunnel": "1", "route": "l1");
    want!(a, "", "do": "landing", "tunnel": "1", "route": "l2");
    want!(a, "", "do": "landing", "tunnel": "1", "route": "l2", "on": true);
    want!(a, "", "do": "subscribe", "link": link("/s/abc"));
    let s = a.snapshot().await;
    let e = &s.tunnels[0].entries;
    assert!(e[0].port == 21003 && e[0].off && !e[1].off, "another link of the same panel loses the settings");
    want!(a, "", "do": "unsubscribe");
    assert!(p.asked.lock().unwrap().ends_with('2'), "the place of the device was not given back");
    want!(a, "", "do": "subscribe", "link": link("/s/abc"));
    panel.abort();
    let _ = panel.await;
    a.refresh(true).await;
    let s = a.snapshot().await;
    assert!(s.subscribed && !s.problem.is_empty() && s.tunnels.len() == 1, "panel away: {s:?}");
    assert!(!d.log.lock().unwrap().contains("abc") && !s.problem.contains("abc"), "a secret in the log");
    want!(a, "", "do": "unsubscribe");
    assert!(!d.open(false).snapshot().await.subscribed);
}

fn free() -> u16 {
    free_port(&HashMap::new()).unwrap()
}

/// Everything together: a device, its tunnel, the exit and a destination.
#[tokio::test]
async fn whole_way() {
    let backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let to = backend.local_addr().unwrap().to_string();
    let udp = tokio::net::UdpSocket::bind(&to).await.unwrap();
    tokio::spawn(async move {
        loop {
            let (mut c, _) = backend.accept().await.unwrap();
            tokio::spawn(async move {
                let (mut r, mut w) = c.split();
                tokio::io::copy(&mut r, &mut w).await
            });
        }
    });
    tokio::spawn(async move {
        let mut b = [0; 2000];
        loop {
            let (n, from) = udp.recv_from(&mut b).await.unwrap();
            udp.send_to(&b[..n], from).await.unwrap();
        }
    });
    let start = async |port: u16, key: &str| {
        let exit = Exit::new(Mode::Auto);
        let route = |name: &str, to: &str| Route { name: name.into(), tcp: to.into(), udp: to.into() };
        exit.set_routes(vec![route("l1", &to), route("l2", "127.0.0.1:1")]).unwrap();
        exit.set_users(vec![User { id: "7".into(), key: key.into(), devices: 1, routes: Arc::new(["l1", "l2"].map(String::from).into()) }], 10).unwrap();
        let l = crate::net::listen(port).await.unwrap();
        let serving = exit.clone();
        tokio::spawn(async move { serving.serve(l).await });
        exit
    };
    let ports = [free(), free(), free()];
    let exit = start(ports[0], KEY).await;
    let (p, site, _panel) = Panel::start().await;
    *p.ports.lock().unwrap() = ports;
    let d = Device::new();
    let a = d.open(false);
    want!(a, "", "do": "subscribe", "link": format!("{site}/s/abc"));
    let stop = CancellationToken::new();
    let running = tokio::spawn({
        let (a, stop) = (a.clone(), stop.clone());
        async move { a.run(stop).await }
    });
    want!(a, "", "do": "connect");
    let until = async |state: TunnelState| {
        for _ in 0..400 {
            if a.snapshot().await.tunnels[0].state == state {
                return;
            }
            sleep(Duration::from_millis(25)).await;
        }
        panic!("never {state:?}: {:?}", a.snapshot().await);
    };
    until(TunnelState::Connected).await;
    let talk = async |port: u16| {
        let mut c = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        c.write_all(b"hello").await.unwrap();
        c.shutdown().await.unwrap();
        let mut got = Vec::new();
        c.read_to_end(&mut got).await.map(|_| got)
    };
    assert_eq!(talk(ports[1]).await.unwrap(), b"hello");
    assert!(talk(ports[2]).await.map_or(true, |g| g.is_empty()));
    let u = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    u.connect(("127.0.0.1", ports[1])).await.unwrap();
    let mut b = [0; 2000];
    for size in [0, 1, 1400] {
        u.send(&vec![7; size]).await.unwrap();
        assert_eq!(timeout(Duration::from_secs(5), u.recv(&mut b)).await.unwrap().unwrap(), size);
    }
    let usage = exit.usage()["7"].clone();
    assert_eq!((usage.devices, usage.up, usage.down), (1, 5 + 1401, 5 + 1401));

    // Another landing off, and another port, while the tunnel stays.
    let other = free();
    want!(a, "", "do": "port", "tunnel": "1", "route": "l1", "port": other);
    want!(a, "", "do": "landing", "tunnel": "1", "route": "l2");
    sleep(Duration::from_millis(100)).await;
    assert_eq!(talk(other).await.unwrap(), b"hello");
    assert!(TcpStream::connect(("127.0.0.1", ports[2])).await.is_err());
    assert_eq!(a.snapshot().await.tunnels[0].state, TunnelState::Connected);

    // The exit starts again, first with another key.
    exit.close();
    drop(exit);
    while a.snapshot().await.tunnels[0].paths > 0 {
        sleep(Duration::from_millis(25)).await;
    }
    sleep(Duration::from_millis(1100)).await; // gone for good
    let exit = start(ports[0], &KEY.replace('1', "2")).await;
    let refused = async {
        while a.snapshot().await.tunnels[0].reason != Some(Refusal::Key) {
            sleep(Duration::from_millis(25)).await;
        }
    };
    timeout(Duration::from_secs(15), refused).await.unwrap();
    exit.set_users(vec![User { id: "7".into(), key: KEY.into(), devices: 1, routes: Arc::new(["l1".to_owned()].into()) }], 10).unwrap();
    until(TunnelState::Connected).await;
    assert_eq!(talk(other).await.unwrap(), b"hello");
    want!(a, "", "do": "disconnect");
    assert!(TcpStream::connect(("127.0.0.1", other)).await.is_err());
    stop.cancel();
    running.await.unwrap();
}

#[tokio::test]
async fn embedded() {
    let (p, site, _panel) = Panel::start().await;
    let d = Device::new();
    let a = d.open(true);
    want!(a, "", "do": "subscribe", "link": format!("{site}/s/abc"));
    let ports = async |a: &Agent| a.snapshot().await.tunnels[0].entries.iter().map(|e| e.port).collect::<Vec<_>>();
    let first = ports(&a).await;
    assert!(first[0] != first[1] && !first.contains(&0) && !first.contains(&21001));
    assert_eq!(ports(&a).await, first);

    // Nobody asks the panel while it is not connected, and it does not connect
    // again by itself.
    want!(a, "", "do": "connect");
    let a = d.open(true);
    p.asked.lock().unwrap().clear();
    a.refresh(false).await;
    assert!(!a.snapshot().await.connect && p.asked.lock().unwrap().is_empty());
    a.refresh(true).await;
    assert!(!p.asked.lock().unwrap().is_empty());

    // Another program is faster: the landing moves.
    let taken = ports(&a).await[0];
    let _l = TcpListener::bind(("127.0.0.1", taken)).await.unwrap();
    let stop = CancellationToken::new();
    tokio::spawn({
        let (a, stop) = (a.clone(), stop.clone());
        async move { a.run(stop).await }
    });
    want!(a, "", "do": "connect");
    for _ in 0..200 {
        let now = ports(&a).await[0];
        if now != taken && TcpStream::connect(("127.0.0.1", now)).await.is_ok() {
            return stop.cancel();
        }
        sleep(Duration::from_millis(25)).await;
    }
    panic!("the landing stays on a port that is taken");
}

#[test]
fn words() {
    for (text, hidden) in [
        ("dial tcp 192.0.2.7:8849: refused", "dial tcp ***:8849: refused"),
        ("read tcp [2001:db8::1]:1->10.0.0.2:3: x", "read tcp ***:1->***:3: x"),
        ("listen tcp 127.0.0.1:21001: in use", "listen tcp 127.0.0.1:21001: in use"),
        ("版本 1.2.3，端口 [21001]", "版本 1.2.3，端口 [21001]"),
    ] {
        assert_eq!(hide(text), hidden);
    }
    assert!(number("1.10.0") > number("v1.9.12") && number("1.2") < number("1.2.1") && number("1.2.0-beta") == number("1.2.0"));
    assert_eq!(read_link("p.example.com/s/a?flag=clash&token=t&x=1#z").unwrap(), "https://p.example.com/s/a?token=t&x=1");
    assert_eq!(token("https://p/api?token=t"), "t");
    assert_eq!((token("https://p/s/abc/").as_str(), site("https://p:8/s/abc")), ("abc", "p:8"));
    for bad in ["", "https://", "https://p", "https://p/", "ftp://p/s/a", "https://p/s/a b"] {
        assert!(read_link(bad).is_err(), "{bad}");
    }
}
