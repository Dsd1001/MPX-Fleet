//! What the panel says, and how to ask it. See api/README.md of MPX Fleet.

use mpx::exit::{MAX_SESSIONS, Route, User};
use mpx::net::{split_destination, valid_route};
use mpx::session::Mode;
use mpx::{http, seal};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

const API: i64 = 2;
const MAX_DOCUMENT: u64 = 16 << 20;

/// New panels may add fields, so unknown ones are ignored.
#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct Document {
    pub api: i64,
    pub revision: String,
    pub unchanged: bool,
    pub interval: u64,
    pub listen: u16,
    pub scheduler: String,
    pub max_sessions: usize,
    #[serde(deserialize_with = "or_empty")]
    pub routes: Vec<RouteItem>,
    #[serde(deserialize_with = "or_empty")]
    pub access: Vec<Access>,
    #[serde(deserialize_with = "or_empty")]
    pub users: Vec<UserItem>,
    pub error: Option<Failure>,
}

fn or_empty<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<T>, D::Error> {
    Ok(Option::deserialize(d)?.unwrap_or_default())
}

#[derive(Deserialize, Default, Clone)]
pub struct Failure {
    pub message: String,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct RouteItem {
    pub name: String,
    pub tcp: String,
    pub udp: String,
}

/// A set of routes that many users share.
#[derive(Deserialize, Default, Clone)]
pub struct Access {
    #[serde(default, deserialize_with = "or_empty")]
    pub routes: Vec<String>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct UserItem {
    pub id: String,
    pub key: String,
    pub devices: usize,
    pub access: usize,
}

impl Document {
    pub fn mode(&self) -> Mode {
        Mode::parse(&self.scheduler).unwrap_or_default()
    }

    pub fn routes(&self) -> Vec<Route> {
        let route = |r: &RouteItem| Route { name: r.name.clone(), tcp: r.tcp.clone(), udp: if r.udp.is_empty() { r.tcp.clone() } else { r.udp.clone() } };
        self.routes.iter().map(route).collect()
    }

    pub fn users(&self) -> Vec<User> {
        let access: Vec<Arc<HashSet<String>>> = self.access.iter().map(|a| Arc::new(a.routes.iter().cloned().collect())).collect();
        self.users.iter().map(|u| User { id: u.id.clone(), key: u.key.clone(), devices: u.devices, routes: access[u.access].clone() }).collect()
    }
}

pub fn decode(data: &[u8]) -> Result<Document, String> {
    let mut d: Document = serde_json::from_slice(data).map_err(|e| format!("面板返回的内容不是有效的 JSON：{e}"))?;
    if let Some(e) = d.error {
        return Err(e.message);
    }
    if d.api != API {
        return Err(format!("面板使用的接口版本是 {}，这个出口程序只支持 {API}", d.api));
    }
    if d.unchanged {
        return Ok(d);
    }
    if d.listen < 1024 {
        return Err("监听端口需要在 1024..65535 之间".into());
    }
    Mode::parse(&d.scheduler).map_err(|e| e.to_string())?;
    if d.max_sessions > MAX_SESSIONS {
        return Err(format!("最多在线设备数需要在 1..{MAX_SESSIONS} 之间"));
    }
    if d.max_sessions == 0 {
        d.max_sessions = MAX_SESSIONS;
    }
    if d.routes.len() > 32 {
        return Err("一条隧道最多 32 个落地".into());
    }
    let mut seen = HashSet::new();
    for r in &d.routes {
        if !valid_route(&r.name) || !seen.insert(&r.name) {
            return Err(format!("落地标识 {:?} 无效或重复", r.name));
        }
        let invalid = |e| format!("落地 {} 的地址无效：{e}", r.name);
        let (host, port) = split_destination(&r.tcp).map_err(invalid)?;
        if !r.udp.is_empty() {
            split_destination(&r.udp).map_err(invalid)?;
        }
        if port == d.listen && (host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())) {
            return Err(format!("落地 {} 指向隧道自己的端口", r.name));
        }
    }
    if let Some(u) = d.users.iter().find(|u| u.access >= d.access.len()) {
        return Err(format!("用户 {} 的权限无效", u.id));
    }
    Ok(d)
}

/// Sent with every request. up and down count since the start of this process,
/// which boot names, so a lost answer never counts anything twice.
#[derive(Serialize, Default, Clone)]
pub struct Report {
    pub time: u64,
    pub version: &'static str,
    pub boot: String,
    pub revision: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub problem: String,
    pub users: Vec<ReportUser>,
}

#[derive(Serialize, Default, Clone)]
pub struct ReportUser {
    pub id: String,
    pub devices: usize,
    pub connections: i64,
    pub up: u64,
    pub down: u64,
}

pub fn check_address(address: &str) -> Result<(), String> {
    let rest = address.strip_prefix("https://").or_else(|| address.strip_prefix("http://"));
    let good = rest.and_then(|r| r.split_once('#')).is_some_and(|(place, secret)| {
        let (host, path) = place.split_once('/').unwrap_or((place, ""));
        !host.is_empty() && !path.trim_matches('/').is_empty() && secret.len() >= 32
    });
    if good { Ok(()) } else { Err("同步地址无效，请在后台的隧道页面重新复制".into()) }
}

/// Reports to the panel and returns its answer, also as it was sent.
pub async fn exchange(address: &str, mut report: Report) -> Result<(Document, Vec<u8>), String> {
    report.time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs());
    report.version = env!("CARGO_PKG_VERSION");
    let (place, secret) = address.split_once('#').unwrap_or((address, ""));
    let key = seal::Exit::new(secret);
    let body = key.seal(&serde_json::to_vec(&report).map_err(|e| e.to_string())?);
    let answer = http::ask(place.to_owned(), None, Some(body.clone()), MAX_DOCUMENT).await?;
    match answer.status {
        200 => {}
        404 => return Err("面板不认识这个同步地址，隧道可能已删除或重置了地址".into()),
        n => return Err(format!("面板返回了 HTTP {n}")),
    }
    let plain = key.open(&body, &answer.body).ok_or("面板的回复打不开。请在后台重新复制完整的同步地址，包括 # 后面的部分")?;
    Ok((decode(&plain)?, plain))
}
