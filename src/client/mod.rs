//! The side of a tunnel on a device: a session over all relays, and one local
//! port for every landing.

pub mod config;
pub mod run;
mod stats;

use crate::crypto::{parse_key, random};
use crate::error::{Error, Result};
use crate::handshake::{self, Hello, SessionId, tunnel_key};
use crate::net;
use crate::service;
use crate::session::carrier::{ms, since};
use crate::session::{Mode, Session, Stream};
use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Notify;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

const DIAL_TIME: Duration = Duration::from_secs(4);
const RETRY: Duration = ms(200);
const MAX_RETRY: Duration = Duration::from_secs(5);

/// Streams that are open before anyone needs them, which saves a round trip.
const POOL: usize = 16;
const POOL_AGE: Duration = Duration::from_secs(120);
const POOL_REFILL: Duration = Duration::from_secs(5);

/// The way over one relay. Download is in 0.1 Mbps, upload in bytes/s; both are
/// for the weighted mode.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub address: SocketAddr,
    pub download: Option<u16>,
    pub upload: f64,
}

/// A session that keeps its connections up by itself until it ends.
pub struct Link {
    pub session: Session,
    id: SessionId,
    key: [u8; 32],
    pool: Mutex<VecDeque<(Stream, Instant)>>,
    opening: AtomicUsize,
    taken: Notify,
    reorder_peak: AtomicUsize,
}

impl Link {
    /// Returns once the first relay works; the others follow.
    pub async fn dial(lines: &[Line], key: &str, mode: Mode) -> Result<Arc<Link>> {
        let key = tunnel_key(&parse_key(key)?);
        let id: SessionId = random();
        let mut failed = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            let hello = Hello { session: id, create: true, carrier: i as u64 + 1, generation: 0, capacity: line.download };
            let connected = async { handshake::connect(net::dial_relay(line.address, DIAL_TIME).await?, &key, &hello, None).await };
            let secured = match connected.await {
                Ok(s) => s,
                Err(e) => {
                    failed.push(e);
                    continue;
                }
            };
            let session = Session::new(false, mode, None);
            session.with(|core, now| failed.iter().enumerate().for_each(|(i, e)| core.dial_failed(i as u64 + 1, "", e, now)));
            let first = session.add(hello.carrier, String::new(), line.upload, secured)?;
            let link = Arc::new(Link {
                session,
                id,
                key,
                pool: Mutex::default(),
                opening: AtomicUsize::new(0),
                taken: Notify::new(),
                reorder_peak: AtomicUsize::new(0),
            });
            for (k, line) in lines.iter().enumerate() {
                tokio::spawn(link.clone().maintain(k as u64 + 1, line.clone(), (k == i).then(|| first.clone())));
            }
            tokio::spawn(link.clone().fill());
            return Ok(link);
        }
        Err(failed.pop().unwrap_or(Error::NoPaths))
    }

    async fn maintain(self: Arc<Self>, id: u64, line: Line, mut connection: Option<CancellationToken>) {
        let mut delay = RETRY;
        let done = self.session.token();
        while !done.is_cancelled() {
            if let Some(c) = connection.take() {
                tokio::select! {
                    _ = done.cancelled() => return,
                    _ = c.cancelled() => {}
                }
                delay = RETRY;
            }
            let (generation, peer) = self.session.with(|core, _| (core.next_generation(id), core.peer));
            let hello = Hello { session: self.id, create: false, carrier: id, generation, capacity: line.download };
            let dial = async {
                let c = net::dial_relay(line.address, DIAL_TIME).await?;
                let secured = handshake::connect(c, &self.key, &hello, peer).await?;
                self.session.add(id, String::new(), line.upload, secured)
            };
            let result = tokio::select! {
                _ = done.cancelled() => return,
                r = dial => r,
            };
            match result {
                Ok(c) => connection = Some(c),
                Err(e) => {
                    let lost = self.session.with(|core, now| {
                        core.dial_failed(id, "", &e, now);
                        core.no_paths.is_some() && since(core.no_paths, now) > 1.0
                    });
                    // The exit has restarted: only a new session helps.
                    if e == Error::SessionExpired && lost {
                        return self.session.close(e);
                    }
                    tokio::select! {
                        _ = done.cancelled() => return,
                        _ = sleep(delay) => {}
                    }
                    delay = MAX_RETRY.min(2 * delay);
                }
            }
        }
    }

    async fn fill(self: Arc<Self>) {
        let fill = async {
            loop {
                let missing = {
                    let mut pool = self.pool.lock().unwrap();
                    pool.retain(|(st, at)| at.elapsed() < POOL_AGE && st.check().is_ok());
                    POOL.saturating_sub(pool.len() + self.opening.load(Relaxed))
                };
                self.opening.fetch_add(missing, Relaxed);
                for _ in 0..missing {
                    let link = self.clone();
                    tokio::spawn(async move {
                        let opened = timeout(POOL_REFILL, link.session.open()).await;
                        link.opening.fetch_sub(1, Relaxed);
                        if let Ok(Ok(st)) = opened {
                            let mut pool = link.pool.lock().unwrap();
                            if pool.len() < POOL && !link.session.token().is_cancelled() {
                                pool.push_back((st, Instant::now()));
                            }
                        }
                    });
                }
                tokio::select! {
                    _ = sleep(POOL_REFILL) => {}
                    _ = self.taken.notified() => {}
                }
            }
        };
        tokio::select! {
            _ = self.session.done() => {}
            _ = fill => {}
        }
        self.pool.lock().unwrap().clear();
    }

    /// Opens a stream to a destination. This does not wait for the exit to
    /// reach it; its reply is the first thing to read.
    pub async fn open(&self, kind: u8, route: &str) -> Result<Stream> {
        let ready = loop {
            let next = self.pool.lock().unwrap().pop_front();
            match next {
                Some((st, at)) if at.elapsed() < POOL_AGE && st.check().is_ok() => break Some(st),
                Some(_) => {}
                None => break None,
            }
        };
        self.taken.notify_one();
        let st = match ready {
            Some(st) => st,
            None => self.session.open().await?,
        };
        st.write(service::request(kind, route)).await?;
        Ok(st)
    }

    /// Whether at least one relay works now.
    pub fn usable(&self) -> bool {
        self.session.with(|core, _| core.closed.is_none() && core.no_paths.is_none())
    }
}
