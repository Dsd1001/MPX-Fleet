//! Sockets, destinations and names.

use crate::error::{Error, Result};
use socket2::{SockRef, TcpKeepalive};
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, TcpSocket, TcpStream, UdpSocket, lookup_host};
use tokio::time::timeout;

#[cfg_attr(windows, path = "around_windows.rs")]
#[cfg_attr(not(windows), path = "around_other.rs")]
pub mod around;

pub const DIAL_TIME: Duration = Duration::from_secs(5);
const LOOKUP_TIME: Duration = Duration::from_secs(3);
/// How often a name is looked up again while it is in the configuration.
pub const REFRESH: Duration = Duration::from_secs(30);
const RETRY_LOOKUP: Duration = Duration::from_secs(1);

pub fn prepare(c: &TcpStream) {
    let _ = c.set_nodelay(true);
    let every = Duration::from_secs(15);
    let _ = SockRef::from(c).set_tcp_keepalive(&TcpKeepalive::new().with_time(every).with_interval(every));
}

pub async fn dial(address: SocketAddr, limit: Duration) -> Result<TcpStream> {
    let c = timeout(limit, TcpStream::connect(address)).await.map_err(|_| Error::Timeout)??;
    prepare(&c);
    Ok(c)
}

/// Connects to a relay.
pub async fn dial_relay(address: SocketAddr, limit: Duration) -> Result<TcpStream> {
    let s = if address.is_ipv4() { TcpSocket::new_v4()? } else { TcpSocket::new_v6()? };
    around::prepare(&SockRef::from(&s), address);
    let c = timeout(limit, s.connect(address)).await.map_err(|_| Error::Timeout)??;
    prepare(&c);
    Ok(c)
}

/// Every connection through a tunnel needs a socket on both sides, more than
/// most systems allow by default. Returns how many files may be open now; Windows
/// has no such limit.
pub fn raise_file_limit() -> Option<u64> {
    #[cfg(not(unix))]
    return None;
    #[cfg(unix)]
    // SAFETY: both calls only touch the struct.
    unsafe {
        let mut l = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut l) != 0 {
            return None;
        }
        for want in [l.rlim_max, 65536, 10240] {
            let next = libc::rlimit { rlim_cur: want.min(l.rlim_max), ..l };
            if next.rlim_cur <= l.rlim_cur {
                break;
            }
            if libc::setrlimit(libc::RLIMIT_NOFILE, &next) == 0 {
                l = next;
                break;
            }
        }
        #[allow(clippy::useless_conversion)] // another type on some systems
        Some(l.rlim_cur.into())
    }
}

/// BBR where the kernel has it: one lost packet would make CUBIC give up speed
/// that the line still has. Accepted connections inherit it from the listener.
#[cfg(target_os = "linux")]
fn use_bbr(s: SockRef<'_>) {
    let _ = s.set_tcp_congestion(b"cubic");
    let _ = s.set_tcp_congestion(b"bbr");
}
#[cfg(not(target_os = "linux"))]
fn use_bbr(_: SockRef<'_>) {}

pub async fn listen(port: u16) -> Result<TcpListener> {
    let l = TcpListener::bind(("0.0.0.0", port)).await?;
    use_bbr(SockRef::from(&l));
    Ok(l)
}

fn usable(ip: IpAddr) -> bool {
    !ip.is_unspecified() && !ip.is_multicast()
}

fn valid_domain(host: &str) -> bool {
    let word = |s: &str| {
        (1..=63).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') && !s.starts_with('-') && !s.ends_with(['-', '_'])
    };
    let labels: Vec<&str> = host.strip_suffix('.').unwrap_or(host).split('.').collect();
    let last = labels[labels.len() - 1];
    host == "localhost"
        || host.len() <= 253
            && labels.len() >= 2
            && labels.iter().all(|l| word(l))
            && last.len() >= 2
            && last.starts_with(|c: char| c.is_ascii_alphabetic())
            && !last.contains('_')
}

/// Splits "IP:port" or "domain:port" and checks both.
pub fn split_destination(address: &str) -> Result<(&str, u16)> {
    let (host, port) = address.rsplit_once(':').ok_or_else(|| Error::other(format!("missing port in {address:?}")))?;
    let port = port.parse().ok().filter(|&p| p > 0).ok_or_else(|| Error::other(format!("invalid port in {address:?}")))?;
    let host = match host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        Some(h) if h.contains(':') => h,
        None if !host.contains(':') => host,
        _ => return Err(Error::other(format!("invalid address {address:?}"))),
    };
    match host.parse::<IpAddr>() {
        Ok(ip) if !usable(ip) => Err(Error::other(format!("{address:?} is not a unicast address"))),
        Err(_) if !valid_domain(host) => Err(Error::other(format!("{address:?} needs an IP address or a domain name"))),
        _ => Ok((host, port)),
    }
}

/// A route name, which stands for a destination only the exit knows.
pub fn valid_route(name: &str) -> bool {
    (1..=32).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// One destination. A name is looked up ahead of use and again in the
/// background, so connections do not wait for it, and a failing lookup leaves
/// the last good answer in place.
pub struct Target {
    host: String,
    port: u16,
    fixed: bool,
    lookup: tokio::sync::Mutex<Option<Instant>>,
    addresses: Mutex<Vec<SocketAddr>>,
}

impl Target {
    pub fn new(address: &str) -> Result<Target> {
        let (host, port) = split_destination(address)?;
        let ip = host.parse::<IpAddr>().ok();
        let addresses = Mutex::new(ip.map(|ip| SocketAddr::new(ip, port)).into_iter().collect());
        Ok(Target { host: host.to_owned(), port, fixed: ip.is_some(), lookup: tokio::sync::Mutex::new(None), addresses })
    }

    fn known(&self) -> Vec<SocketAddr> {
        self.addresses.lock().unwrap().clone()
    }

    /// Looks the name up, unless that was just done.
    pub async fn refresh(&self) -> Result<()> {
        if self.fixed {
            return Ok(());
        }
        let mut tried = self.lookup.lock().await;
        if tried.is_some_and(|t| t.elapsed() < RETRY_LOOKUP) {
            return Ok(());
        }
        let found = timeout(LOOKUP_TIME, lookup_host((self.host.as_str(), self.port))).await;
        *tried = Some(Instant::now());
        let mut new: Vec<SocketAddr> =
            found.map_err(|_| Error::Timeout)??.map(|a| SocketAddr::new(a.ip().to_canonical(), a.port())).filter(|a| usable(a.ip())).collect();
        new.sort_by_key(|a| a.is_ipv6());
        if new.is_empty() {
            return Err(Error::other(format!("{} has no usable address", self.host)));
        }
        let mut old = self.addresses.lock().unwrap();
        if let Some(i) = old.first().and_then(|first| new.iter().position(|a| a == first)) {
            new.swap(0, i); // stay with the address in use
        }
        *old = new;
        Ok(())
    }

    async fn resolve(&self) -> Result<Vec<SocketAddr>> {
        if self.known().is_empty() {
            self.refresh().await?;
        }
        let a = self.known();
        if a.is_empty() { Err(Error::other(format!("{} is unknown", self.host))) } else { Ok(a) }
    }

    pub async fn dial(&self) -> Result<TcpStream> {
        timeout(DIAL_TIME, async {
            let addresses = self.resolve().await?;
            let result = self.dial_any(&addresses).await;
            if result.is_err() && !self.fixed {
                // The destination may just have moved.
                let _ = self.refresh().await;
                let again = self.known();
                if again != addresses {
                    return self.dial_any(&again).await;
                }
            }
            result
        })
        .await
        .map_err(|_| Error::Timeout)?
    }

    async fn dial_any(&self, addresses: &[SocketAddr]) -> Result<TcpStream> {
        let mut last = Error::Timeout;
        for (i, &a) in addresses.iter().enumerate() {
            let limit = if i + 1 < addresses.len() { DIAL_TIME / 3 } else { DIAL_TIME };
            match dial(a, limit).await {
                Ok(c) => {
                    if !a.ip().is_loopback() {
                        use_bbr(SockRef::from(&c));
                    }
                    let mut known = self.addresses.lock().unwrap();
                    if let Some(k) = known.iter().position(|&k| k == a) {
                        known.swap(0, k);
                    }
                    return Ok(c);
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// A socket that only talks to this destination.
    pub async fn dial_udp(&self) -> Result<UdpSocket> {
        let to = self.resolve().await?[0];
        let any: SocketAddr = if to.is_ipv4() { ([0, 0, 0, 0], 0).into() } else { ([0u16; 8], 0).into() };
        let s = UdpSocket::bind(any).await?;
        s.connect(to).await?;
        Ok(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destinations() {
        for good in ["1.2.3.4:80", "[2001:db8::1]:443", "example.com:1", "a-b.c_d.example.com.:65535", "localhost:8080"] {
            assert!(split_destination(good).is_ok(), "{good}");
        }
        for bad in [
            "1.2.3.4",
            "1.2.3.4:0",
            "0.0.0.0:80",
            "224.0.0.1:80",
            "2001:db8::1:443",
            "example:80",
            "a..com:80",
            "-a.com:80",
            "a.c:1",
            "a.com:65536",
            ":80",
            "a b.com:1",
            "[1.2.3.4]:80",
        ] {
            assert!(split_destination(bad).is_err(), "{bad}");
        }
        assert!(valid_route("hk-1_a") && !valid_route("") && !valid_route("A") && !valid_route(&"a".repeat(33)));
    }

    #[tokio::test]
    async fn names() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let t = Target::new(&format!("localhost:{}", l.local_addr().unwrap().port())).unwrap();
        t.dial().await.unwrap();
        t.dial_udp().await.unwrap();
    }
}
