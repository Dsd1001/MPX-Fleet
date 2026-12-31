use crate::seal::client_key;
use crate::store::{Store, hash_token, setting};
use crate::{admin, exits, portal};
use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Redirect, Response};
use mpx::fleet::api::now;
use rusqlite::{Connection, OptionalExtension, Row};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::ops::Deref;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const API: u8 = 2;
const LARGEST: usize = 8 << 20;

/// What the caller may know of an error.
#[derive(Debug)]
pub struct Problem {
    pub status: u16,
    pub code: &'static str,
    pub message: String,
}

pub type Result<T = Value> = std::result::Result<T, Problem>;

pub fn problem(status: u16, code: &'static str, message: impl Into<String>) -> Problem {
    Problem { status, code, message: message.into() }
}
pub fn invalid(message: impl Into<String>) -> Problem {
    problem(400, "invalid", message)
}
pub fn not_found() -> Problem {
    problem(404, "not_found", "没有找到")
}
fn unauthorized() -> Problem {
    problem(401, "unauthorized", "登录已失效，请重新登录")
}
impl Problem {
    pub fn json(&self) -> Value {
        json!({"error": {"code": self.code, "message": self.message}})
    }
}

pub struct Server {
    store: Store,
    trust_proxy: bool,
    tls: bool,
    pub client_key: Option<Vec<u8>>,
    pub live: Mutex<exits::Live>,
    pub tries: Limiter,
}

impl Deref for Server {
    type Target = Store;
    fn deref(&self) -> &Store {
        &self.store
    }
}

/// A request with its whole body.
pub struct Call {
    pub method: Method,
    pub uri: Uri,
    pub headers: HeaderMap,
    pub body: Bytes,
    peer: SocketAddr,
}

impl Call {
    pub fn header(&self, name: &str) -> &str {
        self.headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or_default()
    }

    /// Names are found in any case, and null is the same as nothing.
    pub fn read<T: DeserializeOwned>(&self) -> Result<T> {
        read(&self.body)
    }

    pub fn query(&self, name: &str) -> String {
        let all = self.uri.query().unwrap_or_default().split('&').filter_map(|p| p.split_once('='));
        all.into_iter().find(|(n, _)| *n == name).map(|(_, v)| decode(v)).unwrap_or_default()
    }
}

pub fn read<T: DeserializeOwned>(data: &[u8]) -> Result<T> {
    fn clean(v: Value) -> Value {
        match v {
            Value::Object(m) => m.into_iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.to_lowercase(), clean(v))).collect(),
            Value::Array(a) => a.into_iter().map(clean).collect(),
            v => v,
        }
    }
    serde_json::from_slice(data).and_then(|v| serde_json::from_value(clean(v))).map_err(|e| invalid(format!("请求内容不对：{e}")))
}

fn decode(text: &str) -> String {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, tail @ ..] = rest {
        let hex = tail.get(..2).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        (rest, _) = match (first, hex) {
            (b'%', Some(b)) => (&tail[2..], out.push(b)),
            (b'+', _) => (tail, out.push(b' ')),
            (b, _) => (tail, out.push(*b)),
        };
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub struct Account {
    pub id: i64,
    pub group: i64,
    pub expires: i64,
    pub traffic: i64,
    pub devices: i64,
    pub up: i64,
    pub down: i64,
    pub rotation: i64,
    pub name: String,
    pub link: String,
    pub group_name: String,
    pub admin: bool,
    pub disabled: bool,
}

/// From users u with groups g.
pub const ACCOUNT: &str = "u.id, COALESCE(u.group_id,0), u.expires_at, u.traffic_limit, u.device_limit, u.up, u.down, u.key_rotation, u.name, u.link, COALESCE(g.name,''), u.admin, u.disabled";

impl Account {
    pub fn read(r: &Row) -> rusqlite::Result<Account> {
        Ok(Account {
            id: r.get(0)?,
            group: r.get(1)?,
            expires: r.get(2)?,
            traffic: r.get(3)?,
            devices: r.get(4)?,
            up: r.get(5)?,
            down: r.get(6)?,
            rotation: r.get(7)?,
            name: r.get(8)?,
            link: r.get(9)?,
            group_name: r.get(10)?,
            admin: r.get(11)?,
            disabled: r.get(12)?,
        })
    }

    pub fn status(&self) -> &'static str {
        match self {
            a if a.disabled => "disabled",
            a if a.expires > 0 && a.expires <= now() => "expired",
            a if a.traffic > 0 && a.up + a.down >= a.traffic => "traffic",
            a if a.group == 0 => "no_group",
            _ => "active",
        }
    }
}

pub const WEB_SESSION: i64 = 7 * 24 * 3600;

impl Server {
    pub fn new(store: Store, trust_proxy: bool, tls: bool) -> Server {
        portal::prepare();
        Server { store, trust_proxy, tls, client_key: client_key(), live: Mutex::default(), tries: Limiter::default() }
    }

    /// The account and the session of a web page.
    pub fn signed_in(&self, c: &Call) -> Result<(Account, i64)> {
        let token = c.header("authorization").strip_prefix("Bearer ").ok_or_else(unauthorized)?;
        let db = self.db();
        let query =
            format!("SELECT {ACCOUNT}, s.id, s.last_seen FROM sessions s JOIN users u ON u.id=s.user_id LEFT JOIN groups g ON g.id=u.group_id WHERE s.token=?");
        let found = db.query_row(&query, [hash_token(token)], |r| Ok((Account::read(r)?, r.get(13)?, r.get::<_, i64>(14)?))).optional()?;
        let ago = |seen| now() - seen;
        let (account, session, seen) = found.filter(|f| ago(f.2) <= WEB_SESSION).ok_or_else(unauthorized)?;
        if ago(seen) > 30 {
            db.execute("UPDATE sessions SET last_seen=? WHERE id=?", [now(), session])?;
        }
        Ok((account, session))
    }

    pub fn address(&self, c: &Call) -> String {
        if self.trust_proxy {
            // The proxy next to us appends the address it saw itself.
            let last = c.header("x-forwarded-for").rsplit(',').next().unwrap_or_default().trim();
            if !last.is_empty() {
                return last.to_owned();
            }
        }
        c.peer.ip().to_canonical().to_string()
    }

    /// How clients and exits reach this panel.
    pub fn public_url(&self, db: &Connection, c: &Call) -> Result<String> {
        let set = setting(db, "public_url")?;
        if !set.is_empty() {
            return Ok(set);
        }
        let secure = self.tls || self.trust_proxy && c.header("x-forwarded-proto") == "https";
        Ok(format!("{}://{}", if secure { "https" } else { "http" }, c.header("host")))
    }

    pub fn subscription(&self, db: &Connection, c: &Call, link: &str) -> Result<String> {
        Ok(format!("{}/s/{link}", self.public_url(db, c)?))
    }
}

/// Slows down guessing: ten failures in ten minutes for one name or one
/// address.
#[derive(Default)]
pub struct Limiter(Mutex<HashMap<String, Vec<Instant>>>);

impl Limiter {
    pub fn check(&self, keys: &[String]) -> Result<()> {
        let mut seen = self.0.lock().unwrap();
        for k in keys {
            let Some(times) = seen.get_mut(k) else { continue };
            times.retain(|t| t.elapsed() < Duration::from_secs(600));
            match times.len() {
                0 => drop(seen.remove(k)),
                10.. => return Err(problem(429, "rate_limited", "尝试次数太多，请十分钟后再试")),
                _ => {}
            }
        }
        Ok(())
    }
    pub fn failed(&self, keys: &[String]) {
        let mut seen = self.0.lock().unwrap();
        if seen.len() > 50000 {
            seen.clear();
        }
        for k in keys {
            seen.entry(k.clone()).or_default().push(Instant::now());
        }
    }
}

pub fn router(v: Arc<Server>) -> Router {
    Router::new().fallback(entry).with_state(v)
}

/// From http to https.
pub fn redirect(domain: &str) -> Router {
    let domain = domain.to_owned();
    Router::new().fallback(async move |uri: Uri| Redirect::temporary(&format!("https://{domain}{}", uri.path_and_query().map_or("/", |p| p.as_str()))))
}

async fn entry(State(v): State<Arc<Server>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, r: Request) -> Response {
    let (parts, body) = r.into_parts();
    let mut answer = match tokio::time::timeout(Duration::from_secs(60), to_bytes(body, LARGEST)).await {
        Ok(Ok(body)) => {
            let c = Call { method: parts.method, uri: parts.uri, headers: parts.headers, body, peer };
            // Passwords and the database are work for a thread that may wait.
            tokio::task::spawn_blocking(move || dispatch(&v, &c)).await.unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
        Ok(Err(_)) => StatusCode::PAYLOAD_TOO_LARGE.into_response(),
        Err(_) => StatusCode::REQUEST_TIMEOUT.into_response(),
    };
    for (name, value) in [
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        ("x-frame-options", "DENY"),
        ("content-security-policy", "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'"),
    ] {
        answer.headers_mut().insert(name, HeaderValue::from_static(value));
    }
    answer
}

fn nothing() -> Response {
    (StatusCode::NOT_FOUND, [(header::CONTENT_TYPE, "text/plain; charset=utf-8")], "404 page not found\n").into_response()
}

const NO_STORE: (header::HeaderName, &str) = (header::CACHE_CONTROL, "no-store");

fn dispatch(v: &Arc<Server>, c: &Call) -> Response {
    // A request for a proxy has no path at all.
    let path: Vec<&str> = c.uri.path().strip_prefix('/').unwrap_or_default().split('/').collect();
    let result = match (c.method.as_str(), &path[..]) {
        // What only the right program may know is here. Everyone else gets the
        // same as for any other address.
        ("GET", ["s", token]) => return sealed(portal::subscribe(v, c, token)),
        ("POST", ["api", "v1", "sync", id]) => return sealed(exits::sync(v, c, id)),
        (method, ["api", "portal", rest @ ..]) => portal::handle(v, c, method, rest),
        (method, ["api", "admin", rest @ ..]) => admin::handle(v, c, method, rest),
        ("GET" | "HEAD", _) => return page(c.uri.path()),
        _ => None,
    };
    match result {
        None => nothing(),
        Some(r) => {
            let (status, out) = r.map_or_else(|p| (p.status, p.json()), |out| (200, out));
            let kind = (header::CONTENT_TYPE, "application/json; charset=utf-8");
            (StatusCode::from_u16(status).unwrap(), [kind, NO_STORE], format!("{out}\n")).into_response()
        }
    }
}

/// What seals the answer, if the question was understood, and the answer.
pub type Sealed = Option<(mpx::seal::Sealer, Result)>;

fn sealed(answer: Result<Sealed>) -> Response {
    let Ok(Some((seal, out))) = answer else { return nothing() };
    let out = out.unwrap_or_else(|p| p.json());
    let kind = (header::CONTENT_TYPE, "application/octet-stream");
    ([kind, NO_STORE], Body::from(seal(out.to_string().as_bytes()))).into_response()
}

macro_rules! file {
    ($kind:expr, $name:expr) => {
        ([(header::CONTENT_TYPE, concat!($kind, "; charset=utf-8"))], &include_bytes!(concat!("../web/", $name))[..]).into_response()
    };
}

fn page(path: &str) -> Response {
    match path {
        "/healthz" => "ok\n".into_response(),
        "/admin" => Redirect::to("/admin/").into_response(),
        "/admin/" => file!("text/html", "admin.html"),
        "/" => file!("text/html", "index.html"),
        "/admin.js" => file!("text/javascript", "admin.js"),
        "/app.js" => file!("text/javascript", "app.js"),
        "/portal.js" => file!("text/javascript", "portal.js"),
        "/app.css" => file!("text/css", "app.css"),
        "/icon.svg" => file!("image/svg+xml", "icon.svg"),
        _ => nothing(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words() {
        assert_eq!(decode("a%20b+c%E7%8B%97%"), "a b c狗%");
        #[derive(serde::Deserialize)]
        #[serde(default)]
        struct T {
            id: i64,
            name: String,
        }
        impl Default for T {
            fn default() -> Self {
                T { id: 7, name: "x".into() }
            }
        }
        let t: T = read(br#"{"ID":null,"Name":"y","more":1}"#).unwrap();
        assert_eq!((t.id, t.name.as_str()), (7, "y"));
        assert!(read::<T>(br#"{"id":"1"}"#).is_err());
        let l = Limiter::default();
        let k = ["a".to_owned()];
        (0..10).for_each(|_| {
            l.check(&k).unwrap();
            l.failed(&k);
        });
        assert!(l.check(&k).is_err() && l.check(&["b".to_owned()]).is_ok());
    }
}
