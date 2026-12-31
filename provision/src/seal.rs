//! How official clients and exits talk to this panel without anyone else being
//! able to read along. The other half is seal.rs of the engine; see
//! api/README.md.

use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use mpx::crypto::{hex, unhex};
use mpx::seal::{Sealer, answer};
use ring::signature::{ED25519, UnparsedPublicKey};

pub const CLOCK_WINDOW: i64 = 300;

/// The public key of the official clients. MPX_CLIENT_PUBLIC_KEY is for whoever
/// builds a client of their own.
pub fn client_key() -> Option<Vec<u8>> {
    let given = std::env::var("MPX_CLIENT_PUBLIC_KEY").ok().filter(|k| !k.is_empty());
    unhex(given.as_deref().unwrap_or("850852bad604cda5d5b955bf3fe183743dd90c1d5f311b4496a169389dacc8b0")).filter(|k| k.len() == 32)
}

pub struct Question {
    pub op: u8,
    pub device: String,
    pub platform: String,
    pub version: String,
    pub answer: Sealer,
}

/// None if no official client asked for this very token just now.
pub fn question(header: &str, token: &str, key: &[u8], now: i64) -> Option<Question> {
    let p = BASE64_URL_SAFE_NO_PAD.decode(header.strip_prefix("Bearer ")?).ok()?;
    if p.len() < 58 + 64 || p.len() > 450 || p[0] != 1 {
        return None;
    }
    let (p, signature) = p.split_at(p.len() - 64);
    let signed = [b"client-request-1\n", token.as_bytes(), b"\n", p].concat();
    UnparsedPublicKey::new(&ED25519, key).verify(&signed, signature).ok()?;
    let at = i64::from_be_bytes(p[2..10].try_into().ok()?);
    if at.abs_diff(now) > CLOCK_WINDOW as u64 {
        return None;
    }
    let device: [u8; 32] = p[26..58].try_into().ok()?;
    let about = String::from_utf8_lossy(&p[58..]).into_owned();
    let (platform, version) = about.split_once('\0').unwrap_or((&about, ""));
    Some(Question {
        op: p[1],
        device: hex(&device),
        platform: shorten(platform, 32),
        version: shorten(version, 32),
        answer: answer(device, &p[10..26], token)?,
    })
}

pub fn shorten(s: &str, limit: usize) -> String {
    s.trim().chars().take(limit).collect()
}
