//! A session: many streams over several TCP connections at once.

pub mod carrier;
pub mod core;
pub mod limits;
pub mod schedule;
pub mod stream;

use crate::crypto::Sealer;
use crate::error::{Error, Result, Scope, code};
use crate::handshake::Secured;
use crate::wire::Frame;
use bytes::Bytes;
use carrier::{Ref, ms};
use schedule::Take;
use std::future::poll_fn;
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWriteExt};
use tokio::net::tcp::OwnedWriteHalf;
use tokio::sync::mpsc;
use tokio::time::{sleep_until, timeout};
use tokio_util::sync::CancellationToken;

pub use core::{Core, Mode};

const TICK: Duration = ms(10);
/// While nothing is unconfirmed.
const IDLE_TICK: Duration = ms(200);

struct Inner {
    core: Mutex<Core>,
    done: CancellationToken,
    accepted: Option<mpsc::UnboundedSender<Stream>>,
}

/// Cloning gives another handle to the same session. It ends with close or when
/// all its carriers are gone for too long, not when handles are dropped.
#[derive(Clone)]
pub struct Session(Arc<Inner>);

impl Session {
    /// A session without carriers. Streams that the peer opens go to accepted.
    pub fn new(server: bool, mode: Mode, accepted: Option<mpsc::UnboundedSender<Stream>>) -> Self {
        let core = Core::new(server, mode, Instant::now());
        let s = Session(Arc::new(Inner { core: Mutex::new(core), done: CancellationToken::new(), accepted }));
        tokio::spawn(s.clone().drive());
        s
    }

    /// Runs f with the state, and wakes whoever can go on afterwards.
    pub fn with<T>(&self, f: impl FnOnce(&mut Core, Instant) -> T) -> T {
        let mut core = self.0.core.lock().unwrap();
        let result = f(&mut core, Instant::now());
        let wakes = if core.wakes.is_empty() { Vec::new() } else { std::mem::take(&mut core.wakes) };
        let opened = if core.opened.is_empty() { Vec::new() } else { std::mem::take(&mut core.opened) };
        let closed = core.closed.is_some();
        drop(core);
        wakes.into_iter().for_each(|w| w.wake());
        if closed {
            self.0.done.cancel();
        }
        for id in opened {
            let st = Stream { session: self.clone(), id };
            if let Some(to) = &self.0.accepted {
                let _ = to.send(st); // a stream nobody takes is closed again
            }
        }
        result
    }

    pub fn close(&self, error: Error) {
        self.with(|core, now| core.close(error, None, now));
    }

    /// Resolves when the session is over.
    pub async fn done(&self) {
        self.0.done.cancelled().await;
    }

    pub fn token(&self) -> &CancellationToken {
        &self.0.done
    }

    pub fn error(&self) -> Option<Error> {
        self.with(|core, _| core.closed.clone())
    }

    async fn drive(self) {
        let mut last = Instant::now();
        loop {
            let mut busy = self.with(|core, now| {
                core.tick(now);
                (core.closed.is_none()).then_some(core.busy())
            });
            while let Some(b) = busy {
                let due = last + if b { TICK } else { IDLE_TICK };
                let changed = poll_fn(|cx| {
                    let mut core = self.0.core.lock().unwrap();
                    if core.closed.is_some() || core.busy() && !b {
                        return Poll::Ready(());
                    }
                    core.driver = Some(cx.waker().clone());
                    Poll::Pending
                });
                tokio::select! {
                    _ = changed => busy = self.with(|core, _| core.closed.is_none().then_some(true)),
                    _ = sleep_until(due.into()) => break,
                }
            }
            if busy.is_none() {
                return;
            }
            last = Instant::now();
        }
    }

    /// Adds a connection after its handshake. configured is the rate in bytes/s
    /// this side may send with, if it is known. Returns a token that ends with
    /// the connection.
    pub fn add(&self, id: u64, address: String, configured: f64, c: Secured) -> Result<CancellationToken> {
        let (r, stop) = self.with(|core, now| {
            let r = core.add_carrier(id, c.generation, address, configured, c.peer, now)?;
            Ok::<_, Error>((r, core.carriers[usize::from(r.slot)].stop.clone()))
        })?;
        tokio::spawn(self.clone().write_carrier(r, stop.clone(), c.sealer, c.writer));
        tokio::spawn(self.clone().read_carrier(r, stop.clone(), c.opener));
        Ok(stop)
    }

    fn drop_carrier(&self, r: Ref, error: Error) {
        let farewell = match &error {
            Error::Protocol(reason) | Error::Failure { scope: Scope::Carrier, reason, .. } => {
                Some(Frame::CarrierClose { code: error.code(), trigger: 0, reason: reason.to_string() })
            }
            _ => None,
        };
        self.with(|core, now| {
            if let Some(i) = core.slot(r) {
                core.detach(i, error, farewell, now);
            }
        });
    }

    async fn write_carrier(self, r: Ref, stop: CancellationToken, mut sealer: Sealer, mut w: OwnedWriteHalf) {
        let mut frames = Vec::with_capacity(crate::crypto::BATCH_FRAMES + 2);
        loop {
            let next = poll_fn(|cx| {
                self.with(|core, now| match core.take(r, &mut frames, now) {
                    Take::Wait => {
                        core.carriers[usize::from(r.slot)].writer = Some(cx.waker().clone());
                        Poll::Pending
                    }
                    t => Poll::Ready(t),
                })
            });
            if let Take::End(last) = next.await {
                if let Some(b) = last.as_ref().and_then(|f| sealer.seal(std::slice::from_ref(f)).ok()) {
                    let _ = timeout(ms(250), w.write_all(b)).await;
                }
                break;
            }
            let written = match sealer.seal(&frames) {
                Err(e) => Err(e),
                Ok(b) => {
                    frames.clear(); // confirmed DATA must not stay in memory here
                    tokio::select! {
                        biased;
                        done = w.write_all(b) => done.map_err(Error::from),
                        _ = stop.cancelled() => break,
                    }
                }
            };
            if let Err(e) = written {
                self.drop_carrier(r, e);
                break;
            }
        }
        stop.cancel();
    }

    async fn read_carrier<R: AsyncRead + Unpin>(self, r: Ref, stop: CancellationToken, mut opener: crate::crypto::Opener<R>) {
        loop {
            let first = tokio::select! {
                biased;
                _ = stop.cancelled() => return,
                f = opener.next() => f,
            };
            let first = match first {
                Ok(f) => f,
                Err(e) => return self.drop_carrier(r, e),
            };
            let go_on = self.with(|core, now| {
                let mut next = Some(first);
                while let Some(f) = next {
                    let result = match f {
                        Frame::CarrierClose { code, reason, .. } => {
                            if let Some(i) = core.slot(r) {
                                core.detach(i, remote_close("line", code, &reason), None, now);
                            }
                            return false;
                        }
                        Frame::SessionClose { code, reason, .. } => {
                            core.close(remote_close("session", code, &reason), None, now);
                            return false;
                        }
                        f => core.handle(r, f, now),
                    };
                    match result {
                        Ok(()) => {}
                        Err(Error::Closed) => return false,
                        Err(e) => {
                            let last = Frame::SessionClose { code: e.code(), trigger: 0, reason: e.to_string() };
                            core.close(e, Some((Some(r), last)), now);
                            return false;
                        }
                    }
                    next = opener.ready();
                }
                core.dispatch(now);
                true
            });
            if !go_on {
                return;
            }
        }
    }

    /// Opens a stream. The future can be dropped at any time.
    pub async fn open(&self) -> Result<Stream> {
        let id = self.with(|core, now| core.open(now))?;
        let st = Stream { session: self.clone(), id };
        poll_fn(|cx| {
            st.session
                .with(|core, _| {
                    let s = core.stream(id)?;
                    if s.open {
                        return Ok(true);
                    }
                    s.opener = Some(cx.waker().clone());
                    Ok(false)
                })
                .map_or_else(|e: Error| Poll::Ready(Err(e)), |open| if open { Poll::Ready(Ok(())) } else { Poll::Pending })
        })
        .await?;
        Ok(st)
    }
}

fn remote_close(what: &str, code: u64, reason: &str) -> Error {
    if code == code::NO_ERROR && reason.is_empty() { Error::Closed } else { Error::Remote(format!("the other side closed the {what} (0x{code:x}): {reason}")) }
}

/// One stream. Dropping it closes both directions at once; what finish has not
/// waited for may be lost.
pub struct Stream {
    session: Session,
    id: u64,
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.session.with(|core, now| core.close_stream(self.id, now));
    }
}

impl Stream {
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Whether it can still be used.
    pub fn check(&self) -> Result<()> {
        self.session.with(|core, _| core.stream(self.id).map(|_| ()))
    }

    /// Lets the peer know that the stream is taken.
    pub fn accept(&self) -> Result<()> {
        self.session.with(|core, now| core.accept(self.id, now))
    }

    /// Ends both directions with an error.
    pub fn reset(&self, code: u64) {
        self.session.with(|core, now| core.reset(self.id, code, true, now));
    }

    /// Waits for DATA and takes at most max bytes of it. False at the end.
    pub async fn read(&self, max: usize, out: &mut Vec<Bytes>) -> Result<bool> {
        poll_fn(|cx| {
            self.session.with(|core, now| match core.read(self.id, max, out, now) {
                Err(e) => Poll::Ready(Err(e)),
                Ok(None) => Poll::Ready(Ok(false)),
                Ok(Some(0)) => {
                    core.stream(self.id)?.reader = Some(cx.waker().clone());
                    Poll::Pending
                }
                Ok(Some(_)) => Poll::Ready(Ok(true)),
            })
        })
        .await
    }

    /// Hands over all of data. This waits for room, not for the delivery.
    pub async fn write(&self, mut data: Bytes) -> Result<()> {
        while !data.is_empty() {
            poll_fn(|cx| {
                self.session.with(|core, now| match core.write(self.id, &mut data, now) {
                    Ok(0) => {
                        core.stream(self.id)?.writer = Some(cx.waker().clone());
                        Poll::Pending
                    }
                    other => Poll::Ready(other.map(|_| ())),
                })
            })
            .await?;
        }
        Ok(())
    }

    /// Ends the sending direction, and waits until everything has arrived.
    pub async fn finish(&self) -> Result<()> {
        poll_fn(|cx| {
            self.session.with(|core, now| match core.finish(self.id, now) {
                Ok(false) => {
                    core.stream(self.id)?.writer = Some(cx.waker().clone());
                    Poll::Pending
                }
                other => Poll::Ready(other.map(|_| ())),
            })
        })
        .await
    }
}

#[cfg(test)]
mod tests;
