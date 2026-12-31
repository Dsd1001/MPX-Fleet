//! Integers and frames as they are on the wire, before encryption.

use crate::error::{Error, Result};
use bytes::Bytes;

pub const MAX_PAYLOAD: usize = 32 << 10;
pub const MAX_RECORD: usize = 64 << 10;
pub const MAX_VARINT: u64 = (1 << 62) - 1;
const MAX_REASON: usize = 256;

const ENCODING: Error = Error::Protocol("malformed frame");

pub fn varint_len(v: u64) -> usize {
    match v {
        0..=0x3f => 1,
        0x40..=0x3fff => 2,
        0x4000..=0x3fff_ffff => 4,
        _ => 8,
    }
}

/// Appends v, which must not be above MAX_VARINT.
pub fn put_varint(out: &mut Vec<u8>, v: u64) {
    debug_assert!(v <= MAX_VARINT);
    match varint_len(v) {
        1 => out.push(v as u8),
        2 => out.extend_from_slice(&(v as u16 | 0x4000).to_be_bytes()),
        4 => out.extend_from_slice(&(v as u32 | 0x8000_0000).to_be_bytes()),
        _ => out.extend_from_slice(&(v | 0xc000_0000_0000_0000).to_be_bytes()),
    }
}

/// Reads an integer and the number of bytes it took. Only the shortest form of
/// a value is valid.
pub fn get_varint(b: &[u8]) -> Result<(u64, usize)> {
    let first = *b.first().ok_or(ENCODING)?;
    let n = 1usize << (first >> 6);
    let raw = b.get(..n).ok_or(ENCODING)?;
    let v = raw[1..].iter().fold(u64::from(first & 0x3f), |v, &x| v << 8 | u64::from(x));
    if varint_len(v) != n {
        return Err(ENCODING);
    }
    Ok((v, n))
}

/// A cursor over the integers of a frame body.
pub(crate) struct Fields<'a>(pub &'a [u8]);

impl Fields<'_> {
    pub fn next(&mut self) -> Result<u64> {
        let (v, n) = get_varint(self.0)?;
        self.0 = &self.0[n..];
        Ok(v)
    }
    fn id(&mut self) -> Result<u64> {
        match self.next()? {
            0 => Err(ENCODING),
            v => Ok(v),
        }
    }
    pub fn end(&self) -> Result<()> {
        if self.0.is_empty() { Ok(()) } else { Err(ENCODING) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    Ping(u64),
    Pong(u64),
    CarrierClose { code: u64, trigger: u64, reason: String },
    SessionClose { code: u64, trigger: u64, reason: String },
    Open { stream: u64, id: u64 },
    OpenOk { stream: u64, id: u64 },
    OpenReject { stream: u64, id: u64, code: u64 },
    Data { stream: u64, offset: u64, id: u64, data: Bytes },
    Ack { stream: u64, id: u64, time: u64 },
    Credit { stream: u64, consumed: u64, maximum: u64 },
    Fin { stream: u64, id: u64, size: u64 },
    Reset { stream: u64, id: u64, size: u64, code: u64 },
    Stop { stream: u64, id: u64, code: u64 },
    Consumed { stream: u64, id: u64, size: u64 },
    Retire { through: u64 },
    SessionCredit { consumed: u64, maximum: u64 },
    Probe { stream: u64 },
}

use Frame::*;

impl Frame {
    pub fn type_id(&self) -> u64 {
        match self {
            Ping(_) => 0x01,
            Pong(_) => 0x02,
            CarrierClose { .. } => 0x03,
            SessionClose { .. } => 0x04,
            Open { .. } => 0x10,
            OpenOk { .. } => 0x11,
            OpenReject { .. } => 0x12,
            Data { .. } => 0x13,
            Ack { .. } => 0x14,
            Credit { .. } => 0x15,
            Fin { .. } => 0x16,
            Reset { .. } => 0x17,
            Stop { .. } => 0x18,
            Consumed { .. } => 0x19,
            Retire { .. } => 0x1a,
            SessionCredit { .. } => 0x20,
            Probe { .. } => 0x21,
        }
    }

    /// The integers of the body and the bytes after them.
    fn body(&self) -> ([u64; 4], usize, &[u8]) {
        match self {
            Ping(v) | Pong(v) | Retire { through: v } | Probe { stream: v } => ([*v, 0, 0, 0], 1, &[]),
            CarrierClose { code, trigger, reason } | SessionClose { code, trigger, reason } => {
                let reason = clip(reason);
                ([*code, *trigger, reason.len() as u64, 0], 3, reason.as_bytes())
            }
            Open { stream, id } | OpenOk { stream, id } => ([*stream, *id, 0, 0], 2, &[]),
            Data { stream, offset, id, data } => ([*stream, *offset, *id, 0], 3, data),
            Credit { stream, consumed, maximum } => ([*stream, *consumed, *maximum, 0], 3, &[]),
            Reset { stream, id, size, code } => ([*stream, *id, *size, *code], 4, &[]),
            SessionCredit { consumed, maximum } => ([*consumed, *maximum, 0, 0], 2, &[]),
            OpenReject { stream, id, code: v }
            | Ack { stream, id, time: v }
            | Fin { stream, id, size: v }
            | Stop { stream, id, code: v }
            | Consumed { stream, id, size: v } => ([*stream, *id, *v, 0], 3, &[]),
        }
    }

    pub fn encoded_len(&self) -> usize {
        let (fields, n, tail) = self.body();
        let body = fields[..n].iter().map(|&v| varint_len(v)).sum::<usize>() + tail.len();
        1 + varint_len(body as u64) + body
    }

    pub fn encode(&self, out: &mut Vec<u8>) {
        let (fields, n, tail) = self.body();
        let body = fields[..n].iter().map(|&v| varint_len(v)).sum::<usize>() + tail.len();
        put_varint(out, self.type_id());
        put_varint(out, body as u64);
        for &v in &fields[..n] {
            put_varint(out, v);
        }
        out.extend_from_slice(tail);
    }

    /// Frames that must not be sent: they would end the session at the peer.
    pub fn sendable(&self, max_payload: usize) -> bool {
        let (fields, n, _) = self.body();
        let size = match self {
            Data { data, .. } => !data.is_empty() && data.len() <= max_payload,
            _ => true,
        };
        size && fields[..n].iter().all(|&v| v <= MAX_VARINT)
    }

    /// Decodes one frame, or returns None for an extension this side does not know.
    fn decode(kind: u64, body: &Bytes) -> Result<Option<Frame>> {
        let mut f = Fields(body);
        let frame = match kind {
            0x01 => Ping(f.next()?),
            0x02 => Pong(f.next()?),
            0x03 | 0x04 => {
                let (code, trigger, n) = (f.next()?, f.next()?, f.next()?);
                if n > MAX_REASON as u64 || n as usize != f.0.len() {
                    return Err(ENCODING);
                }
                let reason = std::str::from_utf8(f.0).map_err(|_| ENCODING)?.to_owned();
                f.0 = &[];
                if kind == 0x03 { CarrierClose { code, trigger, reason } } else { SessionClose { code, trigger, reason } }
            }
            0x10 => Open { stream: f.id()?, id: f.id()? },
            0x11 => OpenOk { stream: f.id()?, id: f.id()? },
            0x12 => OpenReject { stream: f.id()?, id: f.id()?, code: f.next()? },
            0x13 => {
                let (stream, offset, id) = (f.id()?, f.next()?, f.id()?);
                let n = f.0.len();
                if n == 0 || n > MAX_PAYLOAD {
                    return Err(ENCODING);
                }
                f.0 = &[];
                Data { stream, offset, id, data: body.slice(body.len() - n..) }
            }
            0x14 => Ack { stream: f.id()?, id: f.id()?, time: f.next()? },
            0x15 => {
                let (stream, consumed, maximum) = (f.id()?, f.next()?, f.next()?);
                if maximum < consumed {
                    return Err(ENCODING);
                }
                Credit { stream, consumed, maximum }
            }
            0x16 => Fin { stream: f.id()?, id: f.id()?, size: f.next()? },
            0x17 => Reset { stream: f.id()?, id: f.id()?, size: f.next()?, code: f.next()? },
            0x18 => Stop { stream: f.id()?, id: f.id()?, code: f.next()? },
            0x19 => Consumed { stream: f.id()?, id: f.id()?, size: f.next()? },
            0x1a => Retire { through: f.next()? },
            0x20 => {
                let (consumed, maximum) = (f.next()?, f.next()?);
                if maximum < consumed {
                    return Err(ENCODING);
                }
                SessionCredit { consumed, maximum }
            }
            0x21 => Probe { stream: f.next()? },
            0x40..=0x3fff => return Ok(None),
            _ => return Err(ENCODING),
        };
        f.end()?;
        Ok(Some(frame))
    }
}

fn clip(reason: &str) -> &str {
    &reason[..reason.floor_char_boundary(MAX_REASON)]
}

/// Passes every frame of a decrypted record to each. Padding and unknown
/// extensions are skipped.
pub fn parse_frames(record: &Bytes, mut each: impl FnMut(Frame)) -> Result<()> {
    if record.is_empty() {
        return Err(ENCODING);
    }
    let mut at = 0;
    while at < record.len() {
        let (kind, n) = get_varint(&record[at..])?;
        at += n;
        let (size, n) = get_varint(&record[at..])?;
        at += n;
        if size > (record.len() - at) as u64 {
            return Err(ENCODING);
        }
        let end = at + size as usize;
        if kind != 0
            && let Some(f) = Frame::decode(kind, &record.slice(at..end))?
        {
            each(f);
        }
        at = end;
    }
    Ok(())
}
