//! How a device and an exit talk to a panel without anyone in between, or anyone
//! else who has the address, reading along. See
//! api/README.md of MPX Fleet.

use crate::crypto::{random, sha256, unhex};
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::hmac;
use ring::signature::Ed25519KeyPair;
use x25519_dalek::{PublicKey, StaticSecret};

fn key(b: &[u8; 32]) -> LessSafeKey {
    LessSafeKey::new(UnboundKey::new(&AES_256_GCM, b).unwrap())
}

/// A nonce of 12 bytes and the encrypted text; bound must be the same for
/// unlock.
pub fn lock(k: &[u8; 32], plain: &[u8], bound: &[u8]) -> Vec<u8> {
    let nonce: [u8; 12] = random();
    let mut out = Vec::with_capacity(plain.len() + 28);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(plain);
    let tag = key(k).seal_in_place_separate_tag(Nonce::assume_unique_for_key(nonce), Aad::from(bound), &mut out[12..]).unwrap();
    out.extend_from_slice(tag.as_ref());
    out
}

pub fn unlock(k: &[u8; 32], sealed: &[u8], bound: &[u8]) -> Option<Vec<u8>> {
    let (nonce, text) = sealed.split_first_chunk::<12>()?;
    let mut text = text.to_vec();
    let n = key(k).open_in_place(Nonce::assume_unique_for_key(*nonce), Aad::from(bound), &mut text).ok()?.len();
    text.truncate(n);
    Some(text)
}

/// What an exit and its panel share. The secret is the part of the sync address
/// after #, which is never sent.
pub struct Exit([u8; 32]);

impl Exit {
    pub fn new(secret: &str) -> Self {
        Exit(sha256(&[b"exit-key-1\n", secret.as_bytes()]))
    }
    pub fn seal(&self, report: &[u8]) -> Vec<u8> {
        lock(&self.0, report, b"exit-request-1")
    }
    /// Opens the answer to a sealed body.
    pub fn open(&self, body: &[u8], answer: &[u8]) -> Option<Vec<u8>> {
        unlock(&self.0, answer, &[b"exit-answer-1", &body[..12]].concat())
    }
    /// For the last answer, on the disk of the exit.
    pub fn keep(&self, plain: &[u8]) -> Vec<u8> {
        lock(&self.0, plain, b"exit-kept-1")
    }
    pub fn kept(&self, data: &[u8]) -> Option<Vec<u8>> {
        unlock(&self.0, data, b"exit-kept-1")
    }
    /// The side of the panel, for tests.
    pub fn receive(&self, body: &[u8]) -> Option<Vec<u8>> {
        unlock(&self.0, body, b"exit-request-1")
    }
    pub fn answer(&self, body: &[u8], plain: &[u8]) -> Vec<u8> {
        lock(&self.0, plain, &[b"exit-answer-1", &body[..12]].concat())
    }
}

/// The configuration; asking for it also registers the device.
pub const GET: u8 = 1;
/// This device needs its place no more.
pub const RELEASE: u8 = 2;

/// The key that official packages sign with, put in when they are built, in two
/// halves. Without it a program cannot ask a panel. It keeps out other software;
/// it does not stop someone who takes the program apart.
fn client_key() -> Option<Ed25519KeyPair> {
    let (a, b) = if cfg!(test) { (&"11".repeat(32)[..], &"22".repeat(32)[..]) } else { (option_env!("MPX_CLIENT_KEY_A")?, option_env!("MPX_CLIENT_KEY_B")?) };
    let seed: Vec<u8> = unhex(a)?.iter().zip(unhex(b)?).map(|(a, b)| std::hint::black_box(a ^ b)).collect();
    Ed25519KeyPair::from_seed_unchecked(&seed).ok()
}

fn answer_key(shared: &[u8], panel: &[u8], device: &[u8], nonce: &[u8], token: &str) -> [u8; 32] {
    let mut m = hmac::Context::with_key(&hmac::Key::new(hmac::HMAC_SHA256, shared));
    [b"client-answer-1", panel, device, nonce, token.as_bytes()].iter().for_each(|p| m.update(p));
    m.sign().as_ref().try_into().unwrap()
}

/// One signed question about the subscription with this token.
pub struct Request {
    token: String,
    device: StaticSecret,
    nonce: [u8; 16],
    /// Goes into Authorization.
    pub header: String,
}

impl Request {
    /// None if this program has no client key.
    pub fn new(device: [u8; 32], token: &str, op: u8, platform: &str, program: &str, now: i64) -> Option<Request> {
        let key = client_key()?;
        let device = StaticSecret::from(device);
        let nonce: [u8; 16] = random();
        let mut p = vec![1, op];
        p.extend_from_slice(&now.to_be_bytes());
        p.extend_from_slice(&nonce);
        p.extend_from_slice(PublicKey::from(&device).as_bytes());
        p.extend_from_slice(format!("{platform}\0{program}").as_bytes());
        let signature = key.sign(&[b"client-request-1\n", token.as_bytes(), b"\n", &p[..]].concat());
        p.extend_from_slice(signature.as_ref());
        Some(Request { token: token.to_owned(), device, nonce, header: format!("Bearer {}", BASE64_URL_SAFE_NO_PAD.encode(p)) })
    }

    /// None if the answer is anything else, such as the ordinary subscription.
    pub fn open(&self, answer: &[u8]) -> Option<Vec<u8>> {
        let (panel, sealed) = answer.split_first_chunk::<32>()?;
        let shared = self.device.diffie_hellman(&PublicKey::from(*panel));
        let own = PublicKey::from(&self.device);
        unlock(&answer_key(shared.as_bytes(), panel, own.as_bytes(), &self.nonce, &self.token), sealed, b"")
    }
}

pub type Sealer = Box<dyn Fn(&[u8]) -> Vec<u8> + Send + Sync>;

/// The side of the panel, for tests: what is asked, and what seals the answer.
pub fn receive(header: &str, token: &str, now: i64) -> Option<(u8, Sealer)> {
    use ring::signature::{ED25519, KeyPair, UnparsedPublicKey};
    let p = BASE64_URL_SAFE_NO_PAD.decode(header.strip_prefix("Bearer ")?).ok()?;
    let (body, signature) = p.split_at_checked(p.len().checked_sub(64)?)?;
    let at = i64::from_be_bytes(body.get(2..10)?.try_into().ok()?);
    let key = client_key()?;
    let good = UnparsedPublicKey::new(&ED25519, key.public_key().as_ref()).verify(&[b"client-request-1\n", token.as_bytes(), b"\n", body].concat(), signature);
    if good.is_err() || (now - at).abs() > 300 {
        return None;
    }
    Some((body[1], answer(body[26..58].try_into().ok()?, &body[10..26], token)?))
}

/// Seals answers of a panel to a device that asked. None for a device key that
/// anyone could have made up.
pub fn answer(device: [u8; 32], nonce: &[u8], token: &str) -> Option<Sealer> {
    let once = StaticSecret::from(random::<32>());
    let shared = once.diffie_hellman(&PublicKey::from(device));
    if !shared.was_contributory() {
        return None;
    }
    let panel = PublicKey::from(&once);
    let key = answer_key(shared.as_bytes(), panel.as_bytes(), &device, nonce, token);
    Some(Box::new(move |plain: &[u8]| [&panel.as_bytes()[..], &lock(&key, plain, b"")].concat()))
}
