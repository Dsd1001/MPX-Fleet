//! How a carrier starts: both sides prove the key and agree on limits.

use crate::crypto::{self, Opener, Sealer};
use crate::error::{Error, Result, Scope, code};
use crate::wire::{self, Fields, MAX_PAYLOAD, MAX_RECORD};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::time::timeout;

pub const MAX_STREAMS: usize = 2048;
pub const MAX_CARRIERS: usize = 8;
const VERSION: u64 = 4;
/// Tunnels put this before the MPX/4 handshake.
const ENVELOPE: &[u8; 8] = b"MPTU\0\0\0\x02";
const PREFACE: &[u8; 5] = b"MPX\0\x04";
const FIRST_MESSAGE: Duration = Duration::from_millis(1500);
const WHOLE: Duration = Duration::from_secs(5);

const CLIENT_INIT: u64 = 1;
const SERVER_INIT: u64 = 2;
const CLIENT_FINISHED: u64 = 3;
const SERVER_FINISHED: u64 = 4;
const VERSION_NEGOTIATION: u64 = 5;
const REJECT: u64 = 6;

const INVALID: Error = Error::Protocol("malformed handshake");

pub type SessionId = [u8; 16];

/// The key of tunnels is derived, so that another use of the same key cannot
/// be mistaken for one.
pub fn tunnel_key(key: &[u8; 32]) -> [u8; 32] {
    crypto::hmac(key, &[b"mptcp-userspace/product-services/v2/mpx-key"])
}

/// What one side is ready to receive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub payload: u64,
    pub record: u64,
    pub streams: u64,
    pub carriers: u64,
}

const OURS: Limits = Limits { payload: MAX_PAYLOAD as u64, record: MAX_RECORD as u64, streams: MAX_STREAMS as u64, carriers: MAX_CARRIERS as u64 };

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hello {
    pub session: SessionId,
    pub create: bool,
    pub carrier: u64,
    pub generation: u64,
    /// What this line can carry to the client, in units of 0.1 Mbps.
    pub capacity: Option<u16>,
}

#[derive(Debug, Default)]
struct Params {
    session: Option<SessionId>,
    action: u64,
    carrier: u64,
    generation: u64,
    nonce: Option<[u8; 32]>,
    payload: u64,
    record: u64,
    streams: u64,
    carriers: u64,
    capacity: Option<u16>,
}

fn param(out: &mut Vec<u8>, kind: u64, critical: bool, value: &[u8]) {
    wire::put_varint(out, kind);
    out.push(critical as u8);
    wire::put_varint(out, value.len() as u64);
    out.extend_from_slice(value);
}

fn number(out: &mut Vec<u8>, kind: u64, critical: bool, value: u64) {
    let mut v = Vec::with_capacity(8);
    wire::put_varint(&mut v, value);
    param(out, kind, critical, &v);
}

fn put_limits(out: &mut Vec<u8>, l: Limits) {
    number(out, 0x07, false, l.payload);
    number(out, 0x08, false, l.record);
    number(out, 0x09, false, l.streams);
    number(out, 0x0a, true, l.carriers);
}

fn client_init(h: &Hello, nonce: &[u8; 32], limits: Limits) -> Vec<u8> {
    let mut b = Vec::with_capacity(128);
    param(&mut b, 0x01, false, &h.session);
    number(&mut b, 0x02, false, !h.create as u64);
    number(&mut b, 0x03, false, h.carrier);
    number(&mut b, 0x04, false, h.generation);
    param(&mut b, 0x05, false, nonce);
    put_limits(&mut b, limits);
    if let Some(c) = h.capacity {
        number(&mut b, 0x40, false, c.into());
    }
    message(CLIENT_INIT, &b)
}

fn server_init(nonce: &[u8; 32], limits: Limits) -> Vec<u8> {
    let mut b = Vec::with_capacity(64);
    param(&mut b, 0x06, false, nonce);
    put_limits(&mut b, limits);
    message(SERVER_INIT, &b)
}

fn message(kind: u64, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 3);
    wire::put_varint(&mut out, kind);
    wire::put_varint(&mut out, body.len() as u64);
    out.extend_from_slice(body);
    out
}

fn reject(code: u64) -> Vec<u8> {
    let mut b = Vec::new();
    wire::put_varint(&mut b, code);
    message(REJECT, &b)
}

fn parse_params(mut b: &[u8], client: bool) -> Result<Params> {
    let mut p = Params::default();
    let mut last = None;
    while !b.is_empty() {
        let (kind, n) = wire::get_varint(b)?;
        let critical = match b.get(n) {
            Some(0) => false,
            Some(1) => true,
            _ => return Err(INVALID),
        };
        let (size, m) = wire::get_varint(&b[n + 1..])?;
        let start = n + 1 + m;
        if size > (b.len() - start) as u64 || last.is_some_and(|l| kind <= l) {
            return Err(INVALID);
        }
        last = Some(kind);
        let value = &b[start..start + size as usize];
        b = &b[start + size as usize..];
        let int = |low: u64, high: u64| -> Result<u64> {
            let mut f = Fields(value);
            let v = f.next()?;
            f.end()?;
            if (low..=high).contains(&v) { Ok(v) } else { Err(INVALID) }
        };
        let known = matches!(kind, 0x01..=0x0a | 0x40);
        if known && critical != (kind == 0x0a) || matches!(kind, 0x01..=0x05) && !client || kind == 0x06 && client {
            return Err(INVALID);
        }
        match kind {
            0x01 => p.session = Some(value.try_into().map_err(|_| INVALID)?),
            0x02 => p.action = int(0, 1)?,
            0x03 => p.carrier = int(1, u64::MAX)?,
            0x04 => p.generation = int(0, u64::MAX)?,
            0x05 | 0x06 => p.nonce = Some(value.try_into().map_err(|_| INVALID)?),
            0x07 => p.payload = int(1, MAX_PAYLOAD as u64)?,
            0x08 => p.record = int(1024, MAX_RECORD as u64)?,
            0x09 => p.streams = int(1, MAX_STREAMS as u64)?,
            0x0a => p.carriers = int(1, u64::MAX)?,
            0x40 => p.capacity = Some(int(1, 65535)? as u16),
            _ if critical => {
                return Err(Error::Failure { code: code::UNSUPPORTED_PARAMETER, scope: Scope::Handshake, reason: "unknown critical handshake parameter" });
            }
            _ => {}
        }
    }
    let zero = |v: Option<&[u8]>| v.is_none_or(|v| v.iter().all(|&x| x == 0));
    if p.payload == 0 || p.record == 0 || p.streams == 0 || p.carriers == 0 || zero(p.nonce.as_ref().map(|n| &n[..])) {
        return Err(INVALID);
    }
    if client && (p.carrier == 0 || zero(p.session.as_ref().map(|n| &n[..]))) {
        return Err(INVALID);
    }
    Ok(p)
}

impl Params {
    fn limits(&self) -> Limits {
        Limits { payload: self.payload, record: self.record, streams: self.streams, carriers: self.carriers }
    }
}

/// The codes a REJECT may carry.
fn rejection(code: u64) -> Error {
    match code {
        code::SESSION_NOT_FOUND => Error::SessionExpired,
        code::RESOURCE_LIMIT => Error::Resource("handshake_resource_limit"),
        code::AUTHENTICATION_FAILED => Error::Authentication,
        code::CARRIER_CONFLICT => Error::CarrierConflict,
        code::INTERNAL | code::PROTOCOL_VIOLATION | code::SESSION_CONFLICT | code::UNSUPPORTED_PARAMETER => {
            Error::Failure { code, scope: Scope::Handshake, reason: "the other side refused the connection" }
        }
        0..0x40 => Error::Protocol("invalid reason of a refusal"),
        _ => Error::Failure { code, scope: Scope::Handshake, reason: "the other side refused the connection" },
    }
}

fn read_code(body: &[u8]) -> Error {
    let mut f = Fields(body);
    match f.next().and_then(|c| f.end().map(|_| c)) {
        Ok(c) => rejection(c),
        Err(e) => e,
    }
}

type Reader = BufReader<OwnedReadHalf>;

async fn read_varint(r: &mut Reader, raw: &mut Vec<u8>) -> Result<u64> {
    let start = raw.len();
    raw.push(r.read_u8().await?);
    let n = 1 << (raw[start] >> 6);
    raw.resize(start + n, 0);
    r.read_exact(&mut raw[start + 1..]).await?;
    Ok(wire::get_varint(&raw[start..])?.0)
}

/// Returns the type, the whole message and where its body starts.
async fn read_message(r: &mut Reader) -> Result<(u64, Vec<u8>, usize)> {
    let mut raw = Vec::with_capacity(128);
    let kind = read_varint(r, &mut raw).await?;
    let size = read_varint(r, &mut raw).await?;
    if size > 4096 {
        return Err(INVALID);
    }
    let start = raw.len();
    raw.resize(start + size as usize, 0);
    r.read_exact(&mut raw[start..]).await?;
    Ok((kind, raw, start))
}

/// A connection after the handshake.
pub struct Secured {
    pub sealer: Sealer,
    pub opener: Opener<OwnedReadHalf>,
    pub writer: OwnedWriteHalf,
    pub peer: Limits,
    pub generation: u64,
}

fn split(c: TcpStream) -> (Reader, OwnedWriteHalf) {
    let (r, w) = c.into_split();
    (BufReader::with_capacity(64 << 10, r), w)
}

/// Starts a carrier as the client. The peer must have the limits it had when
/// the session was created.
pub async fn connect(c: TcpStream, key: &[u8; 32], hello: &Hello, expected: Option<Limits>) -> Result<Secured> {
    timeout(WHOLE, connect_inner(c, key, hello, expected)).await.map_err(|_| Error::Timeout)?
}

async fn connect_inner(c: TcpStream, key: &[u8; 32], hello: &Hello, expected: Option<Limits>) -> Result<Secured> {
    let (mut r, mut w) = split(c);
    let ci = client_init(hello, &crypto::random(), OURS);
    w.write_all(&[&ENVELOPE[..], PREFACE, &ci].concat()).await?;
    let (kind, si, at) = read_message(&mut r).await?;
    match kind {
        SERVER_INIT => {}
        REJECT => return Err(read_code(&si[at..])),
        VERSION_NEGOTIATION => return Err(Error::Protocol("the other side has another protocol version")),
        _ => return Err(INVALID),
    }
    let peer = parse_params(&si[at..], false)?.limits();
    if expected.is_some_and(|e| e != peer) {
        return Err(Error::Failure { code: code::SESSION_CONFLICT, scope: Scope::Handshake, reason: "the limits of the other side changed" });
    }
    let h0 = crypto::sha256(&[PREFACE, &ci, &si]);
    let secret = crypto::handshake_secret(key, &h0);
    let cf = message(CLIENT_FINISHED, &crypto::finished(&secret, true, &h0));
    w.write_all(&cf).await?;
    let (kind, sf, at) = read_message(&mut r).await.map_err(|_| Error::Authentication)?;
    if kind == REJECT {
        return Err(read_code(&sf[at..]));
    }
    let h1 = crypto::sha256(&[PREFACE, &ci, &si, &cf]);
    if kind != SERVER_FINISHED || !crypto::same(&sf[at..], &crypto::finished(&secret, false, &h1)) {
        return Err(Error::Authentication);
    }
    let h2 = crypto::sha256(&[PREFACE, &ci, &si, &cf, &sf]);
    let (sealer, opener) = crypto::secure(r, &secret, &h2, true, peer.payload as usize, peer.record as usize);
    Ok(Secured { sealer, opener, writer: w, peer, generation: hello.generation })
}

/// A client that has said what it wants, but not proved anything yet.
pub struct Incoming {
    r: Reader,
    w: OwnedWriteHalf,
    init: Vec<u8>,
    pub hello: Hello,
    pub limits: Limits,
}

/// An error and what to tell the client about it.
struct WithAnswer(Error, Option<Vec<u8>>);

impl<E: Into<Error>> From<E> for WithAnswer {
    fn from(e: E) -> Self {
        WithAnswer(e.into(), None)
    }
}

/// Reads the first message of a client.
pub async fn accept(c: TcpStream) -> Result<Incoming> {
    let (mut r, mut w) = split(c);
    let first = async {
        let mut start = [0; 12];
        r.read_exact(&mut start).await?;
        if start[..8] != ENVELOPE[..] || start[8..] != PREFACE[..4] {
            return Err(WithAnswer(INVALID, None));
        }
        let version = read_varint(&mut r, &mut Vec::new()).await?;
        if version != VERSION {
            return Err(WithAnswer(Error::Protocol("unknown protocol version"), Some(message(VERSION_NEGOTIATION, &[1, VERSION as u8]))));
        }
        let violation = |e| WithAnswer(e, Some(reject(code::PROTOCOL_VIOLATION)));
        let (kind, raw, at) = read_message(&mut r).await.map_err(violation)?;
        if kind != CLIENT_INIT {
            return Err(violation(INVALID));
        }
        match parse_params(&raw[at..], true) {
            Ok(p) => Ok((p, raw)),
            Err(e) => {
                let c = if let Error::Failure { code, .. } = &e { *code } else { code::PROTOCOL_VIOLATION };
                Err(WithAnswer(e, Some(reject(c))))
            }
        }
    };
    match timeout(FIRST_MESSAGE, first).await {
        Err(_) => Err(Error::Timeout),
        Ok(Err(WithAnswer(e, answer))) => {
            if let Some(b) = answer {
                let _ = timeout(FIRST_MESSAGE, w.write_all(&b)).await;
            }
            Err(e)
        }
        Ok(Ok((p, init))) => {
            let hello = Hello { session: p.session.unwrap(), create: p.action == 0, carrier: p.carrier, generation: p.generation, capacity: p.capacity };
            Ok(Incoming { r, w, init, hello, limits: p.limits() })
        }
    }
}

impl Incoming {
    /// Refuses the client without looking at its key.
    pub async fn refuse(mut self, code: u64) -> Error {
        let _ = timeout(Duration::from_millis(250), self.w.write_all(&reject(code))).await;
        rejection(code)
    }

    /// Lets verify find the key behind the client's proof. It gets the
    /// transcript hash and the proof, and returns the handshake secret or the
    /// code to refuse the client with.
    pub async fn finish(self, verify: impl FnOnce(&[u8; 32], &[u8]) -> std::result::Result<[u8; 32], u64>) -> Result<Secured> {
        timeout(WHOLE, self.finish_inner(verify)).await.map_err(|_| Error::Timeout)?
    }

    async fn finish_inner(mut self, verify: impl FnOnce(&[u8; 32], &[u8]) -> std::result::Result<[u8; 32], u64>) -> Result<Secured> {
        let si = server_init(&crypto::random(), OURS);
        self.w.write_all(&si).await?;
        let h0 = crypto::sha256(&[PREFACE, &self.init, &si]);
        let proof = read_message(&mut self.r).await;
        let result = match &proof {
            Ok((CLIENT_FINISHED, raw, at)) if raw.len() - at == 32 => verify(&h0, &raw[*at..]),
            _ => Err(code::AUTHENTICATION_FAILED),
        };
        let secret = match result {
            Ok(s) => s,
            Err(code) => return Err(self.refuse(code).await),
        };
        let cf = proof?.1;
        let h1 = crypto::sha256(&[PREFACE, &self.init, &si, &cf]);
        let sf = message(SERVER_FINISHED, &crypto::finished(&secret, false, &h1));
        self.w.write_all(&sf).await?;
        let h2 = crypto::sha256(&[PREFACE, &self.init, &si, &cf, &sf]);
        let (sealer, opener) = crypto::secure(self.r, &secret, &h2, false, self.limits.payload as usize, self.limits.record as usize);
        Ok(Secured { sealer, opener, writer: self.w, peer: self.limits, generation: self.hello.generation })
    }
}

/// The secret of a handshake if the proof was made with this key.
pub fn prove(key: &[u8; 32], h0: &[u8; 32], proof: &[u8]) -> Option<[u8; 32]> {
    let secret = crypto::handshake_secret(key, h0);
    crypto::same(proof, &crypto::finished(&secret, true, h0)).then_some(secret)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{Frame, get_varint, put_varint};
    use bytes::Bytes;
    use crypto::{hex, unhex};
    use serde_json::Value;

    fn vectors(name: &str) -> Value {
        let path = format!("{}/testdata/{name}.json", env!("CARGO_MANIFEST_DIR"));
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }
    fn bin(v: &Value) -> Vec<u8> {
        unhex(v.as_str().unwrap()).unwrap()
    }
    fn int(v: &Value) -> u64 {
        v.as_str().unwrap().parse().unwrap()
    }

    #[test]
    fn varints() {
        let d = vectors("varint");
        for v in d["vectors"].as_array().unwrap() {
            let (raw, want) = (bin(&v["hex"]), int(&v["value"]));
            let mut out = Vec::new();
            put_varint(&mut out, want);
            assert_eq!(out, raw);
            assert_eq!(get_varint(&raw).unwrap(), (want, raw.len()));
        }
        for v in d["invalid"].as_array().unwrap() {
            assert!(get_varint(&bin(&v["hex"])).is_err(), "{v}");
        }
    }

    #[test]
    fn frames() {
        let mut n = 0;
        for v in vectors("frame-encoding")["vectors"].as_array().unwrap() {
            let raw = Bytes::from(bin(&v["hex"]));
            let mut got = Vec::new();
            wire::parse_frames(&raw, |f| got.push(f)).unwrap();
            if raw[0] == 0 {
                assert!(got.is_empty());
                continue;
            }
            let mut out = Vec::new();
            got[0].encode(&mut out);
            assert_eq!((got.len(), hex(&out), got[0].encoded_len()), (1, hex(&raw), raw.len()));
            n += 1;
            for end in 0..raw.len() {
                assert!(wire::parse_frames(&raw.slice(..end), |_| {}).is_err());
            }
        }
        assert!(n > 15);
        let f = Frame::Data { stream: 1, offset: 32768, id: 7, data: "hello".into() };
        let mut out = Vec::new();
        f.encode(&mut out);
        assert_eq!(hex(&out), "130b01800080000768656c6c6f");
    }

    #[test]
    fn key_schedule() {
        let d = vectors("key-schedule");
        let (i, o) = (&d["inputs"], &d["derived"]);
        let (ci, si) = (bin(&i["client_init_hex"]), bin(&i["server_init_hex"]));
        assert_eq!(bin(&i["connection_preface_hex"]), PREFACE);
        let key: [u8; 32] = bin(&i["transport_key_hex"]).try_into().unwrap();
        let h0 = crypto::sha256(&[PREFACE, &ci, &si]);
        assert_eq!(hex(&h0), o["h0_hex"]);
        let secret = crypto::handshake_secret(&key, &h0);
        assert_eq!(hex(&secret), o["handshake_secret_hex"]);
        let cf = message(CLIENT_FINISHED, &crypto::finished(&secret, true, &h0));
        assert_eq!(hex(&cf), o["client_finished_hex"]);
        assert_eq!(prove(&key, &h0, &cf[2..]), Some(secret));
        assert_eq!(prove(&[1; 32], &h0, &cf[2..]), None);
        let h1 = crypto::sha256(&[PREFACE, &ci, &si, &cf]);
        let sf = message(SERVER_FINISHED, &crypto::finished(&secret, false, &h1));
        assert_eq!(hex(&sf), o["server_finished_hex"]);
        let h2 = crypto::sha256(&[PREFACE, &ci, &si, &cf, &sf]);
        assert_eq!(hex(&h2), o["h2_hex"]);

        // Encoding gives the same bytes.
        let hello =
            Hello { session: bin(&d["decoded_handshake"]["session_id_hex"]).try_into().unwrap(), create: true, carrier: 1, generation: 0, capacity: None };
        let nonce = bin(&d["decoded_handshake"]["client_nonce_hex"]).try_into().unwrap();
        assert_eq!(client_init(&hello, &nonce, Limits { carriers: 96, ..OURS }), ci);
        let p = parse_params(&ci[3..], true).unwrap();
        assert_eq!((p.session, p.action, p.carrier, p.limits().carriers), (Some(hello.session), 0, 1, 96));
        let nonce = bin(&d["decoded_handshake"]["server_nonce_hex"]).try_into().unwrap();
        assert_eq!(server_init(&nonce, Limits { carriers: 128, ..OURS }), si);
        assert_eq!(parse_params(&si[2..], false).unwrap().limits().carriers, 128);
        assert!(parse_params(&si[2..], true).is_err() && parse_params(&ci[3..], false).is_err());
    }

    #[test]
    fn records() {
        let d = vectors("key-schedule");
        let o = &d["derived"];
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let (secret, h2) = (bin(&o["handshake_secret_hex"]), bin(&o["h2_hex"]));
        let pair = |data: &'static [u8], client| crypto::secure(BufReader::new(data), &secret, &h2, client, MAX_PAYLOAD, MAX_RECORD);
        let (mut sealer, _) = pair(&[], true);
        let mut wire = Vec::new();
        let frames = [Frame::Data { stream: 1, offset: 32768, id: 7, data: "hello".into() }, Frame::Ping(1)];
        for (f, r) in frames.iter().zip(vectors("secure-record")["records"].as_array().unwrap()) {
            let b = sealer.seal(std::slice::from_ref(f)).unwrap().to_vec();
            assert_eq!(hex(&b), r["wire_record_hex"]);
            wire.extend(b);
        }
        let good: &'static [u8] = wire.leak();
        let (_, mut opener) = pair(good, false);
        runtime.block_on(async {
            for f in &frames {
                assert_eq!(&opener.next().await.unwrap(), f);
            }
            assert!(opener.next().await.is_err());
        });
        for at in 0..good.len() {
            let mut bad = good.to_vec();
            bad[at] ^= 1;
            let (_, mut opener) = pair(bad.leak(), false);
            let both = runtime.block_on(async { opener.next().await.is_ok() && opener.next().await.is_ok() });
            assert!(!both, "byte {at} may change");
        }
    }

    #[test]
    fn large_batches() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let frames: Vec<Frame> =
            (1..9).map(|i| Frame::Data { stream: i, offset: i << 20, id: i, data: vec![i as u8; if i % 3 == 0 { 100 } else { MAX_PAYLOAD }].into() }).collect();
        let (mut sealer, _) = crypto::secure(BufReader::new(&[][..]), &[1; 32], &[2; 32], true, MAX_PAYLOAD, MAX_RECORD);
        let wire = sealer.seal(&frames).unwrap().to_vec();
        let (_, mut opener) = crypto::secure(BufReader::new(&wire[..]), &[1; 32], &[2; 32], false, MAX_PAYLOAD, MAX_RECORD);
        runtime.block_on(async {
            for f in &frames {
                assert_eq!(&opener.next().await.unwrap(), f);
            }
        });
        let long = Frame::Data { stream: 1, offset: 0, id: 1, data: vec![0; MAX_PAYLOAD + 1].into() };
        assert!(sealer.seal(&[long]).is_err());
    }

    #[test]
    fn parameters() {
        let ci = |change: &dyn Fn(&mut Vec<u8>)| {
            let h = Hello { session: [1; 16], create: false, carrier: 4_000_000_000, generation: 3, capacity: Some(500) };
            let raw = client_init(&h, &[7; 32], OURS);
            let mut b = raw[3..].to_vec();
            change(&mut b);
            parse_params(&b, true)
        };
        let p = ci(&|_| {}).unwrap();
        assert_eq!((p.action, p.carrier, p.generation, p.capacity), (1, 4_000_000_000, 3, Some(500)));
        assert!(ci(&|b| param(b, 0x41, false, b"later")).is_ok());
        assert!(matches!(ci(&|b| param(b, 0x41, true, b"later")), Err(Error::Failure { code: code::UNSUPPORTED_PARAMETER, .. })));
        assert!(ci(&|b| param(b, 0x40, false, &[1])).is_err());
        for bad in [0x4001u16, 0x4000] {
            assert!(
                ci(&|b| {
                    let n = b.len();
                    b[n - 2..].copy_from_slice(&bad.to_be_bytes())
                })
                .is_err()
            );
        }
        for v in vectors("handshake-reject")["encoding_cases"].as_array().unwrap() {
            let raw = bin(&v["wire_hex"]);
            assert_eq!(reject(raw[2].into()), raw);
            assert!(!matches!(read_code(&raw[2..]), Error::Protocol(_)));
        }
        for bad in [0, 4, 8, 9, 10, 14, 15, 16] {
            assert!(matches!(read_code(&[bad]), Error::Protocol(_)));
        }
    }

    #[tokio::test]
    async fn both_sides() {
        let key = [9; 32];
        for (client_key, ok) in [(key, true), ([8; 32], false)] {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let c = TcpStream::connect(l.local_addr().unwrap()).await.unwrap();
            let s = l.accept().await.unwrap().0;
            let hello = Hello { session: [5; 16], create: true, carrier: 2, generation: 0, capacity: Some(1) };
            let server = async {
                let i = accept(s).await?;
                assert_eq!(i.hello, hello);
                i.finish(|h0, proof| prove(&key, h0, proof).ok_or(code::AUTHENTICATION_FAILED)).await
            };
            let (a, b) = tokio::join!(connect(c, &client_key, &hello, Some(OURS)), server);
            if !ok {
                assert_eq!((a.err(), b.err()), (Some(Error::Authentication), Some(Error::Authentication)));
                continue;
            }
            let (mut a, mut b) = (a.unwrap(), b.unwrap());
            for (from, to) in [(true, 1), (false, 2)] {
                let (x, y) = if from { (&mut a, &mut b) } else { (&mut b, &mut a) };
                x.writer.write_all(x.sealer.seal(&[Frame::Ping(to)]).unwrap()).await.unwrap();
                assert_eq!(y.opener.next().await.unwrap(), Frame::Ping(to));
            }
        }
    }
}
