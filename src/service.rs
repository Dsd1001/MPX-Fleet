//! What a tunnel does with a stream: the client asks for a destination, and
//! both sides then pass bytes or datagrams on.

use crate::error::{Error, Result};
use crate::session::Stream;
use bytes::{Buf, BufMut, Bytes, BytesMut};
use std::io::{self, IoSlice};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::net::tcp::{ReadHalf, WriteHalf};
use tokio::time::{sleep_until, timeout};

pub const PROBE: u8 = 0;
pub const TCP: u8 = 1;
/// Datagrams with a length of two bytes before each.
pub const UDP: u8 = 2;

pub const OK: u8 = 0;
pub const NO_UDP: u8 = 1;
pub const BAD_KIND: u8 = 2;
pub const UNREACHABLE: u8 = 3;
pub const TOO_MANY: u8 = 4;
pub const NO_ROUTE: u8 = 5;

pub const MAX_DATAGRAM: usize = 65507;
pub const UDP_IDLE: Duration = Duration::from_secs(60);
const DATAGRAM_TIME: Duration = Duration::from_secs(10);

const TCP_IDLE: Duration = Duration::from_secs(15 * 60);
const WRITE_TIME: Duration = Duration::from_secs(45);
const MIN_CHUNK: usize = 4 << 10;
const MAX_CHUNK: usize = 64 << 10;
const TAKE: usize = 256 << 10;

/// Reads a stream as a sequence of messages.
#[derive(Default)]
pub struct Messages {
    buffer: BytesMut,
    chunks: Vec<Bytes>,
}

impl Messages {
    /// Exactly n bytes, or None if the stream ends before the first.
    pub async fn take(&mut self, st: &Stream, n: usize) -> Result<Option<Bytes>> {
        while self.buffer.len() < n {
            if !st.read(TAKE, &mut self.chunks).await? {
                return if self.buffer.is_empty() { Ok(None) } else { Err(Error::Protocol("the stream ended early")) };
            }
            self.chunks.drain(..).for_each(|b| self.buffer.extend_from_slice(&b));
        }
        Ok(Some(self.buffer.split_to(n).freeze()))
    }

    async fn exact(&mut self, st: &Stream, n: usize) -> Result<Bytes> {
        self.take(st, n).await?.ok_or(Error::Closed)
    }

    pub async fn datagram(&mut self, st: &Stream) -> Result<Option<Bytes>> {
        let Some(mut n) = self.take(st, 2).await? else { return Ok(None) };
        match n.get_u16() as usize {
            0 => Ok(Some(Bytes::new())),
            n if n > MAX_DATAGRAM => Err(Error::Protocol("datagram too long")),
            n => self.exact(st, n).await.map(Some),
        }
    }

    /// What arrived after the last message.
    pub fn rest(self) -> Bytes {
        self.buffer.freeze()
    }
}

pub async fn send_datagram(st: &Stream, packet: &[u8]) -> Result<()> {
    let mut b = BytesMut::with_capacity(2 + packet.len());
    b.put_u16(packet.len() as u16);
    b.extend_from_slice(packet);
    timeout(DATAGRAM_TIME, st.write(b.freeze())).await.map_err(|_| Error::Timeout)?
}

/// The request at the start of a stream.
pub fn request(kind: u8, route: &str) -> Bytes {
    let mut b = BytesMut::with_capacity(6 + route.len());
    b.extend_from_slice(b"MPS2");
    b.extend_from_slice(&[kind, route.len() as u8]);
    b.extend_from_slice(route.as_bytes());
    b.freeze()
}

pub async fn read_request(st: &Stream, m: &mut Messages) -> Result<(u8, String)> {
    let head = m.exact(st, 6).await?;
    if &head[..4] != b"MPS2" {
        return Err(Error::Protocol("unknown request"));
    }
    let name = if head[5] == 0 { Bytes::new() } else { m.exact(st, head[5].into()).await? };
    Ok((head[4], String::from_utf8_lossy(&name).into_owned()))
}

pub async fn reply(st: &Stream, kind: u8, status: u8) -> Result<()> {
    st.write(Bytes::copy_from_slice(&[b'M', b'P', b'A', b'1', kind, status])).await
}

pub async fn read_reply(st: &Stream, m: &mut Messages, kind: u8) -> Result<()> {
    let b = m.exact(st, 6).await?;
    if &b[..4] != b"MPA1" || b[4] != kind {
        return Err(Error::Protocol("unknown reply"));
    }
    match b[5] {
        OK => Ok(()),
        NO_UDP if kind != TCP => Err(Error::UdpUnsupported),
        UNREACHABLE => Err(Error::RouteUnreachable),
        NO_ROUTE => Err(Error::RouteUnknown),
        n => Err(Error::other(format!("the exit refused the request ({n})"))),
    }
}

/// Learns about the bytes that pass a bridge.
pub trait Meter {
    /// From the local connection into the tunnel.
    fn taken(&mut self, n: usize, c: &TcpStream);
    /// The other way.
    fn given(&mut self, n: usize);
}

/// Passes bytes between a local connection and a stream until both directions
/// have ended, something fails, or nothing moved for a long time. A client
/// first reads the reply to its request.
pub async fn bridge(st: &Stream, mut c: TcpStream, meter: &mut impl Meter, mut messages: Messages, expect_reply: bool) -> Result<()> {
    let (r, mut w) = c.split();
    let last = Moved::default();
    let meter = Mutex::new(meter);
    let up = async {
        copy_in(r, st, |n, c| {
            last.now();
            meter.lock().unwrap().taken(n, c);
        })
        .await
    };
    let down = async {
        if expect_reply {
            read_reply(st, &mut messages, TCP).await?;
        }
        let first = messages.rest();
        copy_out(st, &mut w, first, |n| {
            last.now();
            meter.lock().unwrap().given(n);
        })
        .await
    };
    tokio::select! {
        r = async { tokio::try_join!(up, down) } => r.map(|_| ()),
        _ = last.idle(TCP_IDLE) => Err(Error::Timeout),
    }
}

/// When something last moved.
pub struct Moved(Mutex<Instant>);

impl Default for Moved {
    fn default() -> Self {
        Moved(Mutex::new(Instant::now()))
    }
}

impl Moved {
    pub fn now(&self) {
        *self.0.lock().unwrap() = Instant::now();
    }

    /// Returns once nothing has moved for so long.
    pub async fn idle(&self, limit: Duration) {
        loop {
            let end = *self.0.lock().unwrap() + limit;
            if end <= Instant::now() {
                return;
            }
            sleep_until(end.into()).await;
        }
    }
}

async fn copy_in(r: ReadHalf<'_>, st: &Stream, mut count: impl FnMut(usize, &TcpStream)) -> Result<()> {
    let mut size = MIN_CHUNK;
    let mut buffer = BytesMut::new();
    loop {
        r.readable().await?;
        if buffer.capacity() < size / 2 {
            buffer = BytesMut::with_capacity(size);
        }
        let room = buffer.capacity();
        let n = match r.try_read_buf(&mut buffer) {
            Ok(0) => return st.finish().await,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e.into()),
        };
        count(n, r.as_ref());
        // Unconfirmed DATA must not keep much more memory than it needs.
        let data = if n < room / 2 {
            let b = Bytes::copy_from_slice(&buffer);
            buffer.clear();
            if n < size / 8 && size > MIN_CHUNK {
                size /= 2;
                buffer = BytesMut::new();
            }
            b
        } else {
            if n == room {
                size = MAX_CHUNK.min(2 * size);
            }
            buffer.split().freeze()
        };
        st.write(data).await?;
    }
}

async fn copy_out(st: &Stream, w: &mut WriteHalf<'_>, first: Bytes, mut count: impl FnMut(usize)) -> Result<()> {
    let mut chunks = Vec::new();
    if !first.is_empty() {
        chunks.push(first);
    }
    loop {
        let mut at = 0;
        while at < chunks.len() {
            let mut slices = [IoSlice::new(&[]); 16];
            let k = (chunks.len() - at).min(slices.len());
            for (s, b) in slices.iter_mut().zip(&chunks[at..]) {
                *s = IoSlice::new(b);
            }
            let mut n = timeout(WRITE_TIME, w.write_vectored(&slices[..k])).await.map_err(|_| Error::Timeout)??;
            if n == 0 {
                return Err(Error::Closed);
            }
            count(n);
            while at < chunks.len() && n >= chunks[at].len() {
                n -= chunks[at].len();
                chunks[at] = Bytes::new();
                at += 1;
            }
            if n > 0 {
                chunks[at].advance(n);
            }
        }
        chunks.clear();
        if !st.read(TAKE, &mut chunks).await? {
            w.shutdown().await?;
            return Ok(());
        }
    }
}
