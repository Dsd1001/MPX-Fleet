//! What survives a restart. The subscription and the keys are only ever written
//! encrypted; device_key, one for each system, says where the key for that is.

use super::api::Subscription;
use crate::crypto::{hex, random, unhex};
use crate::seal::{lock, unlock};
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;
use std::io::{self, ErrorKind};
use std::path::Path;

/// Lets the app that starts the agent bring the key, from a safe place only it
/// can reach.
const KEY_VARIABLE: &str = "MPX_STORE_KEY";
const FORMAT: &[u8] = b"state-1";

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(default)]
pub struct State {
    /// The key of this device, for the panel. It never leaves it.
    #[serde(serialize_with = "to_text", deserialize_with = "from_text")]
    pub device: Vec<u8>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub link: String,
    pub connect: bool,
    /// "tunnel/route": the port chosen on this device.
    pub ports: BTreeMap<String, u16>,
    /// "tunnel/route": the landings switched off on this device.
    pub off: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config: Option<Subscription>,
}

fn to_text<S: Serializer>(b: &[u8], s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&BASE64_STANDARD.encode(b))
}
fn from_text<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
    let text = Option::<String>::deserialize(d)?.unwrap_or_default();
    BASE64_STANDARD.decode(text).map_err(serde::de::Error::custom)
}

impl State {
    /// Empty for a file that cannot be read any more: then the subscription has
    /// to be added again.
    pub fn load(dir: &Path, key: &[u8; 32]) -> io::Result<State> {
        let mut s = match std::fs::read(dir.join("state.bin")) {
            Ok(data) => unlock(key, &data, FORMAT).and_then(|plain| serde_json::from_slice(&plain).ok()).unwrap_or_default(),
            Err(e) if e.kind() == ErrorKind::NotFound => State::default(),
            Err(e) => return Err(e),
        };
        // Version 1.0.0 kept everything readable.
        let old = dir.join("state.json");
        if let Ok(data) = std::fs::read(&old) {
            if s.link.is_empty() {
                s = serde_json::from_slice(&data).unwrap_or(s);
                s.config = None;
            }
            s.save(dir, key)?;
            std::fs::remove_file(old)?;
        }
        if s.device.len() != 32 {
            s.device = random::<32>().to_vec();
        }
        Ok(s)
    }

    pub fn save(&self, dir: &Path, key: &[u8; 32]) -> io::Result<()> {
        write_file(&dir.join("state.bin"), &lock(key, &serde_json::to_vec(self)?, FORMAT))
    }
}

/// Replaces a file at once. Only the owner may read it.
pub fn write_file(path: &Path, data: &[u8]) -> io::Result<()> {
    let next = path.with_file_name(format!("new-{}", hex(&random::<6>())));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(&next).and_then(|mut f| io::Write::write_all(&mut f, data)).and_then(|_| std::fs::rename(&next, path));
    if written.is_err() {
        let _ = std::fs::remove_file(next);
    }
    written
}

/// What the state is encrypted with.
pub fn store_key(dir: &Path) -> io::Result<[u8; 32]> {
    match std::env::var(KEY_VARIABLE).ok().filter(|t| !t.is_empty()) {
        Some(text) => unhex(&text).and_then(|k| k.try_into().ok()).ok_or_else(|| io::Error::other("本机的加密密钥不对")),
        None => device_key(dir),
    }
}

/// The key is in the keychain of the user. The tool of the system keeps it, so
/// that an update of the app does not make macOS ask for permission again.
#[cfg(target_os = "macos")]
fn device_key(dir: &Path) -> io::Result<[u8; 32]> {
    use std::process::{Command, Stdio};
    const SERVICE: &str = "MPX Fleet";
    const NOT_FOUND: i32 = 44;
    let place = std::path::absolute(dir)?;
    let account = place.to_str().ok_or(ErrorKind::InvalidInput)?;
    let out = Command::new("/usr/bin/security").args(["find-generic-password", "-s", SERVICE, "-a", account, "-w"]).output()?;
    if out.status.success() {
        if let Some(key) = unhex(String::from_utf8_lossy(&out.stdout).trim()).and_then(|k| k.try_into().ok()) {
            return Ok(key);
        }
    } else if out.status.code() != Some(NOT_FOUND) {
        return Err(io::Error::other("打不开钥匙串，请解锁后重试"));
    }
    let key: [u8; 32] = random();
    // Over standard input, because everyone can see the arguments.
    let mut c = Command::new("/usr/bin/security").arg("-i").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
    let quoted = account.replace('\\', "\\\\").replace('"', "\\\"");
    io::Write::write_all(&mut c.stdin.take().unwrap(), format!("add-generic-password -U -s \"{SERVICE}\" -a \"{quoted}\" -w {}\n", hex(&key)).as_bytes())?;
    if c.wait()?.success() { Ok(key) } else { Err(io::Error::other("没有存进钥匙串，请解锁后重试")) }
}

/// A server has no safe place for a key. It lies next to the state, only for the
/// owner, and is worth nothing on another machine.
#[cfg(not(any(target_os = "macos", windows)))]
fn device_key(dir: &Path) -> io::Result<[u8; 32]> {
    use ring::hmac;
    let path = dir.join("key");
    let kept = match std::fs::read(&path) {
        Ok(k) if k.len() == 32 => k,
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {
            let k = random::<32>().to_vec();
            write_file(&path, &k)?;
            k
        }
    };
    let machine = std::fs::read_to_string("/etc/machine-id").unwrap_or_default();
    let tag = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &kept), format!("machine|{}", machine.trim()).as_bytes());
    Ok(tag.as_ref().try_into().unwrap())
}

/// The key lies next to the state, encrypted by Windows for this user on this
/// computer (DPAPI).
#[cfg(windows)]
fn device_key(dir: &Path) -> io::Result<[u8; 32]> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData};
    fn dpapi(protect: bool, data: &[u8]) -> io::Result<Vec<u8>> {
        let from = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr().cast_mut() };
        let mut to = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        use std::ptr::null;
        // SAFETY: from is only read, and to belongs to us until LocalFree.
        unsafe {
            let ok = if protect {
                CryptProtectData(&from, null(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut to)
            } else {
                CryptUnprotectData(&from, std::ptr::null_mut(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut to)
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            let out = std::slice::from_raw_parts(to.pbData, to.cbData as usize).to_vec();
            LocalFree(to.pbData.cast());
            Ok(out)
        }
    }
    let path = dir.join("key");
    match std::fs::read(&path) {
        // One that was copied from elsewhere cannot be opened: start again.
        Ok(data) => {
            if let Some(key) = dpapi(false, &data).ok().and_then(|k| k.try_into().ok()) {
                return Ok(key);
            }
        }
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        Err(_) => {}
    }
    let key: [u8; 32] = random();
    let data = dpapi(true, &key).map_err(|e| io::Error::other(format!("Windows 没有加密本机密钥：{e}")))?;
    write_file(&path, &data)?;
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_version() {
        let dir = std::env::temp_dir().join(format!("mpx-{}", hex(&random::<8>())));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("state.json"), r#"{"link":"https://p.example.com/s/abc","connect":true,"ports":{"1/l1":3000},"config":{"api":1}}"#).unwrap();
        let s = State::load(&dir, &[0; 32]).unwrap();
        assert!(!s.link.is_empty() && s.connect && s.ports["1/l1"] == 3000 && s.config.is_none());
        assert!(!dir.join("state.json").exists());
        assert_eq!(State::load(&dir, &[0; 32]).unwrap().link, s.link);
        assert_eq!(State::load(&dir, &[1; 32]).unwrap().link, "");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
