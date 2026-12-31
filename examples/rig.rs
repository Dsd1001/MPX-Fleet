//! For tests on one computer: a panel for one exit, and what the exit connects
//! to. Prints the configuration of the exit and of a client.
//!
//! rig <directory> <exit port> <relay port,...>

use mpx::seal::Exit;
use serde_json::json;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::Arc;
use std::sync::mpsc::sync_channel;
use std::thread::{sleep, spawn};
use std::time::{Duration, Instant};

const SECRET: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
const KEY: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c4b5a69788796a5b4c3d2e1f0";

/// The first eight bytes say how much to send back; the rest is only counted,
/// and answered with one byte.
fn serve(mut c: TcpStream) -> std::io::Result<()> {
    c.set_nodelay(true)?;
    let mut head = [0; 8];
    let zeros = vec![0xa5; 256 << 10];
    let mut buffer = vec![0; 256 << 10];
    loop {
        c.read_exact(&mut head)?;
        let n = i64::from_be_bytes(head);
        if n >= 0 {
            let mut n = n as usize;
            while n > 0 {
                let k = n.min(zeros.len());
                c.write_all(&zeros[..k])?;
                n -= k;
            }
        } else {
            let mut n = -n as usize;
            while n > 0 {
                let k = n.min(buffer.len());
                n -= c.read(&mut buffer[..k]).and_then(|k| if k == 0 { Err(std::io::ErrorKind::UnexpectedEof.into()) } else { Ok(k) })?;
            }
            c.write_all(&[1])?;
        }
    }
}

/// One direction of a relay: DELAY ms one way, and RATE Mbit/s if it is given.
fn pass(mut from: TcpStream, mut to: TcpStream) {
    let number = |name| std::env::var(name).ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
    let (delay, rate) = (Duration::from_secs_f64(number("DELAY") / 1000.0), number("RATE") * 125_000.0);
    // Holds about as much as a line does.
    let (tx, rx) = sync_channel::<(Instant, Vec<u8>)>(if rate > 0.0 { ((rate * (delay.as_secs_f64() + 0.05)) as usize >> 14) + 1 } else { 64 });
    spawn(move || {
        // Otherwise macOS wakes background programs late, to save power.
        #[cfg(target_os = "macos")]
        // SAFETY: only concerns this thread.
        unsafe {
            libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
        }
        for (due, b) in rx {
            sleep(due.saturating_duration_since(Instant::now()));
            if to.write_all(&b).is_err() {
                break;
            }
        }
        let _ = to.shutdown(std::net::Shutdown::Both);
    });
    let mut free = Instant::now();
    let mut buffer = vec![0; if rate > 0.0 || !delay.is_zero() { 16 << 10 } else { 256 << 10 }];
    while let Ok(n) = from.read(&mut buffer) {
        if rate > 0.0 {
            free = free.max(Instant::now()) + Duration::from_secs_f64(n as f64 / rate);
        } else {
            free = Instant::now();
        }
        if n == 0 || tx.send((free + delay, buffer[..n].to_vec())).is_err() {
            break;
        }
    }
    let _ = from.shutdown(std::net::Shutdown::Both);
}

fn relay(port: u16, exit: u16) {
    let l = TcpListener::bind(("127.0.0.1", port)).unwrap();
    spawn(move || {
        for c in l.incoming().flatten() {
            if let Ok(e) = TcpStream::connect(("127.0.0.1", exit)) {
                let _ = (c.set_nodelay(true), e.set_nodelay(true));
                // BREAK: about how many seconds a connection lasts.
                if let Some(b) = std::env::var("BREAK").ok().and_then(|b| b.parse::<f64>().ok()) {
                    let c = c.try_clone().unwrap();
                    let lasts = b * (0.5 + f64::from(mpx::crypto::random::<1>()[0]) / 256.0);
                    spawn(move || {
                        sleep(Duration::from_secs_f64(lasts));
                        c.shutdown(std::net::Shutdown::Both)
                    });
                }
                let (c2, e2) = (c.try_clone().unwrap(), e.try_clone().unwrap());
                spawn(|| pass(c, e));
                spawn(|| pass(e2, c2));
            }
        }
    });
}

fn panel(mut c: TcpStream, exit: &Exit, answer: &str, subscription: &str) -> Option<()> {
    let mut data = Vec::new();
    let mut buffer = [0; 65536];
    let end = loop {
        let n = c.read(&mut buffer).ok().filter(|&n| n > 0)?;
        data.extend_from_slice(&buffer[..n]);
        if let Some(i) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    let head = String::from_utf8_lossy(&data[..end]).into_owned();
    if head.starts_with("GET /s/t ") {
        let header = head.lines().find_map(|l| l.to_lowercase().starts_with("authorization: ").then(|| &l[15..]))?;
        let (op, seal) = mpx::seal::receive(header, "t", mpx::fleet::api::now())?;
        eprintln!("device asks {op}");
        let sealed = seal(subscription.as_bytes());
        c.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", sealed.len()).as_bytes()).ok()?;
        return c.write_all(&sealed).ok();
    }
    let head = head.to_lowercase();
    let length: usize = head.lines().find_map(|l| l.strip_prefix("content-length:"))?.trim().parse().ok()?;
    while data.len() < end + length {
        let n = c.read(&mut buffer).ok().filter(|&n| n > 0)?;
        data.extend_from_slice(&buffer[..n]);
    }
    let body = &data[end..end + length];
    eprintln!("report {}", String::from_utf8(exit.receive(body)?).ok()?);
    let sealed = exit.answer(body, answer.as_bytes());
    c.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", sealed.len()).as_bytes()).ok()?;
    c.write_all(&sealed).ok()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (directory, port) = (&args[1], args[2].parse::<u16>().unwrap());
    let backend = TcpListener::bind("127.0.0.1:0").unwrap();
    let target = backend.local_addr().unwrap().to_string();
    let udp = UdpSocket::bind(&target).unwrap();
    spawn(move || {
        let mut b = [0; 65536];
        loop {
            if let Ok((n, from)) = udp.recv_from(&mut b) {
                let _ = udp.send_to(&b[..n], from);
            }
        }
    });
    spawn(move || backend.incoming().flatten().for_each(|c| drop(spawn(|| serve(c)))));

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let sync = format!("http://{}/exit/x#{SECRET}", listener.local_addr().unwrap());
    let answer = json!({"api": 2, "revision": "1", "interval": 2, "listen": port, "scheduler": std::env::var("MODE").unwrap_or("auto".into()),
        "routes": [{"name": "a", "tcp": target}, {"name": "gone", "tcp": "127.0.0.1:1"}], "access": [{"routes": ["a", "gone"]}],
        "users": [{"id": "7", "key": KEY, "devices": 2, "access": 0}]});
    std::fs::write(format!("{directory}/exit.json"), json!({"sync": sync}).to_string()).unwrap();
    let relays: Vec<_> = args[3].split(',').map(|p| json!({"host": "127.0.0.1", "port": p.parse::<u16>().unwrap(), "download_mbps": 1000})).collect();
    let client = json!({"schema_version": 4, "kind": "tunnel", "id": "1", "name": "T",
        "tunnel": {"transport_key": KEY, "scheduler_mode": std::env::var("MODE").unwrap_or("auto".into()), "relays": relays},
        "landings": {"entries": [{"route": "a", "name": "A", "listen_port": port + 1}, {"route": "gone", "name": "B", "listen_port": port + 2}]}});
    std::fs::write(format!("{directory}/client.json"), client.to_string()).unwrap();
    args[3].split(',').for_each(|p| relay(p.parse().unwrap(), port));
    let subscription = json!({"api": 2, "name": "P", "revision": "1", "interval": 10, "tunnels": [client], "account": {"name": "a", "group": "g", "status": "active",
        "expires_at": 1900000000, "traffic": {"used": 5, "limit": 1 << 30}, "device_limit": 3}, "downloads": [{"platform": "linux", "version": "9.0.0", "url": "https://example.com/x", "sha256": "", "notes": ""}]});
    std::fs::write(format!("{directory}/link"), format!("http://{}/s/t", listener.local_addr().unwrap())).unwrap();
    println!("ready");
    let exit = Arc::new(Exit::new(SECRET));
    for c in listener.incoming().flatten() {
        panel(c, &exit, &answer.to_string(), &subscription.to_string());
    }
}
