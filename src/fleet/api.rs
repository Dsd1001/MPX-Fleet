//! The subscription as the panel gives it, see api/README.md of MPX Fleet.

use crate::http;
use crate::seal::Request;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;

const API: i64 = 2;
const MAX_ANSWER: u64 = 4 << 20;

#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Account {
    pub name: String,
    pub group: String,
    pub status: String,
    pub expires_at: i64,
    pub traffic: Traffic,
    pub device_limit: i64,
}

#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Traffic {
    pub used: i64,
    pub limit: i64,
}

#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Subscription {
    pub api: i64,
    /// Of the panel.
    pub name: String,
    pub revision: String,
    pub interval: i64,
    pub account: Account,
    pub tunnels: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub downloads: Vec<Download>,
}

#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Download {
    pub platform: String,
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub notes: String,
}

/// An answer of the panel, or a mistake in what was entered. The code is
/// "failed" if the panel did not answer.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Failure {
    pub code: String,
    pub message: String,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

pub type Result<T> = std::result::Result<T, Failure>;

pub fn failure(code: &str, message: impl Into<String>) -> Failure {
    Failure { code: code.into(), message: message.into() }
}
pub fn invalid<T>(message: impl Into<String>) -> Result<T> {
    Err(failure("invalid", message))
}
fn failed<T>(message: impl Into<String>) -> Result<T> {
    Err(failure("failed", message))
}

pub const GONE: &str = "not_found";
fn gone<T>() -> Result<T> {
    Err(failure(GONE, "订阅链接已失效，请换成新的链接"))
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_secs() as i64)
}

/// Asks for the subscription once. Only a signed question gets the
/// configuration, and only this device can read the answer; a panel gives
/// everything else what it always did. ahead is how far the clock of the panel
/// is ahead of this one.
pub async fn fetch(device: [u8; 32], platform: &str, program: &str, link: &str, op: u8, ahead: &mut i64) -> Result<Subscription> {
    let mut again = false;
    loop {
        let at = now() + *ahead;
        let Some(q) = Request::new(device, &token(link), op, platform, program, at) else {
            return failed("这个程序没有客户端签名，不能读取订阅。请安装官方发布的版本");
        };
        let r = http::ask(link.to_owned(), Some(q.header.clone()), None, MAX_ANSWER).await.map_err(|e| failure("failed", e))?;
        if let Some(plain) = q.open(&r.body) {
            return read(&plain);
        }
        // The panel takes no questions from another time. Go by its clock.
        if let Some(theirs) = r.date.filter(|t| !again && (t - at).abs() > 60) {
            *ahead = theirs - now();
            again = true;
            continue;
        }
        #[derive(Deserialize)]
        struct Words {
            message: String,
        }
        // The words of Xboard for a link that nobody has.
        if r.status == 403 && serde_json::from_slice::<Words>(&r.body).is_ok_and(|w| w.message == "token is error") {
            return gone();
        }
        return failed(match r.status {
            200 => "这个链接里没有隧道。请确认链接是从面板里直接复制的，并且管理员已启用 MPX Fleet".into(),
            n => format!("面板返回 HTTP {n}"),
        });
    }
}

fn read(plain: &[u8]) -> Result<Subscription> {
    #[derive(Deserialize)]
    struct Problem {
        error: Option<Failure>,
    }
    match serde_json::from_slice::<Problem>(plain) {
        Ok(Problem { error: Some(e) }) if e.code == GONE => gone(),
        Ok(Problem { error: Some(e) }) => Err(e),
        _ => match serde_json::from_slice::<Subscription>(plain) {
            Err(_) => failed("面板的回复不完整"),
            Ok(s) if s.api != API => failed("面板的版本和这个客户端不配套，请更新客户端"),
            Ok(s) => Ok(s),
        },
    }
}

/// Splits a link into scheme and host, path, and query.
fn split(link: &str) -> (&str, &str, &str) {
    let link = link.split('#').next().unwrap_or("");
    let (place, query) = link.split_once('?').unwrap_or((link, ""));
    let host = place.find("://").map_or(0, |i| i + 3);
    let path = place[host..].find('/').map_or(place.len(), |i| host + i);
    (&place[..path], &place[path..], query)
}

/// Makes the address to ask from what someone pasted.
pub fn read_link(pasted: &str) -> Result<String> {
    let mut link = pasted.trim().to_owned();
    if !link.contains("://") {
        link.insert_str(0, "https://");
    }
    let (place, path, query) = split(&link);
    let host = place.strip_prefix("https://").or_else(|| place.strip_prefix("http://")).unwrap_or("");
    if host.is_empty() || path.trim_matches('/').is_empty() || link.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return invalid("这不是订阅链接。请在面板里复制完整的链接，以 https:// 开头");
    }
    // The flag says which other client the link was copied for.
    let rest: Vec<&str> = query.split('&').filter(|p| !p.is_empty() && p.split('=').next() != Some("flag")).collect();
    Ok(if rest.is_empty() { format!("{place}{path}") } else { format!("{place}{path}?{}", rest.join("&")) })
}

/// The part of a link that names the user. Xboard has it at the end or in the
/// query.
pub fn token(link: &str) -> String {
    let (_, path, query) = split(link);
    let named = query.split('&').find_map(|p| p.strip_prefix("token=")).filter(|t| !t.is_empty());
    named.unwrap_or_else(|| path.trim_end_matches('/').rsplit('/').next().unwrap_or("")).to_owned()
}

/// The part of a link that may be shown.
pub fn site(link: &str) -> &str {
    split(link).0.split_once("://").map_or("", |(_, host)| host.rsplit('@').next().unwrap_or(host))
}
