//! Key schedule and encrypted records.

use crate::error::{Error, Result};
use crate::wire::{self, Frame, MAX_RECORD};
use bytes::Bytes;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::rand::SecureRandom;
use ring::{digest, hmac};
use std::collections::VecDeque;
use tokio::io::{AsyncRead, AsyncReadExt, BufReader};

/// A key must be replaced after this many records.
const RECORD_LIMIT: u64 = 1 << 24;
const TAG: usize = 16;
const HEADER: usize = 5;

/// One write carries at most this much.
pub const BATCH_BYTES: usize = 256 << 10;
pub const BATCH_FRAMES: usize = 64;

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0; N];
    ring::rand::SystemRandom::new().fill(&mut b).expect("the system has no random numbers");
    b
}

pub fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut h = hmac::Context::with_key(&hmac::Key::new(hmac::HMAC_SHA256, key));
    parts.iter().for_each(|p| h.update(p));
    h.sign().as_ref().try_into().unwrap()
}

pub fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = digest::Context::new(&digest::SHA256);
    parts.iter().for_each(|p| h.update(p));
    h.finish().as_ref().try_into().unwrap()
}

pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |d, (x, y)| std::hint::black_box(d | (x ^ y))) == 0
}

pub fn parse_key(text: &str) -> Result<[u8; 32]> {
    unhex(text).and_then(|b| b.try_into().ok()).ok_or_else(|| Error::other("a key has 64 hexadecimal characters"))
}

pub fn new_key() -> String {
    hex(&random::<32>())
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn unhex(text: &str) -> Option<Vec<u8>> {
    let digits: Option<Vec<u8>> = text.chars().map(|c| c.to_digit(16).map(|d| d as u8)).collect();
    digits.filter(|d| d.len() % 2 == 0).map(|d| d.chunks(2).map(|p| p[0] << 4 | p[1]).collect())
}

/// HKDF-Expand-Label of the specification, for at most 32 bytes.
pub fn expand_label<const N: usize>(secret: &[u8], label: &str, context: &[u8]) -> [u8; N] {
    const { assert!(N <= 32) };
    let head = [0, N as u8, 5 + label.len() as u8];
    let block = hmac(secret, &[&head, b"mpx4 ", label.as_bytes(), &[context.len() as u8], context, &[1]]);
    block[..N].try_into().unwrap()
}

pub fn handshake_secret(key: &[u8], h0: &[u8]) -> [u8; 32] {
    let early = hmac(&[0; 32], &[key]);
    expand_label(&early, "handshake", h0)
}

pub fn finished(handshake_secret: &[u8], client: bool, transcript: &[u8]) -> [u8; 32] {
    let label = if client { "client finished" } else { "server finished" };
    hmac(&expand_label::<32>(handshake_secret, label, &[]), &[transcript])
}

struct Direction {
    key: LessSafeKey,
    iv: [u8; 12],
    counter: u64,
}

impl Direction {
    fn new(handshake_secret: &[u8], label: &str, h2: &[u8]) -> Self {
        let secret: [u8; 32] = expand_label(handshake_secret, label, h2);
        Self::with(expand_label(&secret, "key", &[]), expand_label(&secret, "iv", &[]))
    }

    fn with(key: [u8; 32], iv: [u8; 12]) -> Self {
        Direction { key: LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &key).unwrap()), iv, counter: 0 }
    }

    fn nonce(&self) -> Result<Nonce> {
        if self.counter >= RECORD_LIMIT {
            return Err(Error::Protocol("too many records on one connection"));
        }
        let mut n = self.iv;
        n[4..].iter_mut().zip(self.counter.to_be_bytes()).for_each(|(a, b)| *a ^= b);
        Ok(Nonce::assume_unique_for_key(n))
    }
}

/// Turns frames into encrypted records.
pub struct Sealer {
    direction: Direction,
    max_payload: usize,
    max_record: usize,
    buffer: Vec<u8>,
}

impl Sealer {
    /// Encrypts frames into as few records as fit. The result is valid until
    /// the next call and must be sent completely, or the connection is lost.
    pub fn seal(&mut self, frames: &[Frame]) -> Result<&[u8]> {
        self.buffer.clear();
        let mut rest = frames;
        while !rest.is_empty() {
            let (mut size, mut count) = (0, 0);
            for f in rest {
                let n = f.encoded_len();
                if !f.sendable(self.max_payload) || n > self.max_record {
                    return Err(Error::Protocol("invalid frame to send"));
                }
                if size + n > self.max_record {
                    break;
                }
                size += n;
                count += 1;
            }
            let start = self.buffer.len();
            self.buffer.push(0);
            wire::put_varint(&mut self.buffer, size as u64);
            let body = self.buffer.len();
            rest[..count].iter().for_each(|f| f.encode(&mut self.buffer));
            rest = &rest[count..];
            let nonce = self.direction.nonce()?;
            let (header, plain) = self.buffer[start..].split_at_mut(body - start);
            let tag = self.direction.key.seal_in_place_separate_tag(nonce, Aad::from(&*header), plain).map_err(|_| Error::Protocol("record not encrypted"))?;
            self.buffer.extend_from_slice(tag.as_ref());
            self.direction.counter += 1;
        }
        Ok(&self.buffer)
    }
}

/// Reads and decrypts records.
pub struct Opener<R> {
    direction: Direction,
    reader: BufReader<R>,
    frames: VecDeque<Frame>,
}

impl<R: AsyncRead + Unpin> Opener<R> {
    /// The next frame. Dropping this before it is done loses the connection.
    pub async fn next(&mut self) -> Result<Frame> {
        loop {
            if let Some(f) = self.frames.pop_front() {
                return Ok(f);
            }
            self.record().await?;
        }
    }

    /// A frame that is already here.
    pub fn ready(&mut self) -> Option<Frame> {
        self.frames.pop_front()
    }

    async fn record(&mut self) -> Result<()> {
        let mut header = [0; HEADER];
        self.reader.read_exact(&mut header[..2]).await?;
        if header[0] != 0 {
            return Err(Error::Protocol("unknown record flags"));
        }
        let n = 1 << (header[1] >> 6);
        if n > 4 {
            return Err(Error::Protocol("record too long"));
        }
        self.reader.read_exact(&mut header[2..1 + n]).await?;
        let (size, _) = wire::get_varint(&header[1..1 + n])?;
        if size == 0 || size > MAX_RECORD as u64 {
            return Err(Error::Protocol("invalid record length"));
        }
        let size = size as usize;
        let mut body = Vec::with_capacity(size + TAG);
        while body.len() < size + TAG {
            let missing = (size + TAG - body.len()) as u64;
            if (&mut self.reader).take(missing).read_buf(&mut body).await? == 0 {
                return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
            }
        }
        let nonce = self.direction.nonce()?;
        self.direction.key.open_in_place(nonce, Aad::from(&header[..1 + n]), &mut body).map_err(|_| Error::Authentication)?;
        self.direction.counter += 1;
        body.truncate(size);
        let record = Bytes::from(body);
        let frames = &mut self.frames;
        wire::parse_frames(&record, |mut f| {
            if let Frame::Data { data, .. } = &mut f {
                // A small part must not keep a large record in memory.
                if data.len() < size / 2 {
                    *data = Bytes::copy_from_slice(data);
                }
            }
            frames.push_back(f);
        })
    }
}

/// Both directions of a connection after the handshake.
pub fn secure<R: AsyncRead + Unpin>(
    reader: BufReader<R>,
    secret: &[u8],
    h2: &[u8],
    client: bool,
    max_payload: usize,
    max_record: usize,
) -> (Sealer, Opener<R>) {
    let ours = Direction::new(secret, "client application", h2);
    let theirs = Direction::new(secret, "server application", h2);
    let (tx, rx) = if client { (ours, theirs) } else { (theirs, ours) };
    (Sealer { direction: tx, max_payload, max_record, buffer: Vec::new() }, Opener { direction: rx, reader, frames: VecDeque::new() })
}
