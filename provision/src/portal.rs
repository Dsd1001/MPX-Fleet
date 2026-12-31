//! What devices ask for, and the web pages of the users.

use crate::seal::question;
use crate::server::*;
use crate::store::{Row, begin, hash_token, list, random_hex, setting};
use mpx::crypto::{hex, sha256};
use mpx::fleet::api::now;
use mpx::seal::RELEASE;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::OnceLock;

/// How long the place of a device that is not heard of is kept.
fn forgotten() -> i64 {
    now() - 30 * 24 * 3600
}

pub const BAD_ACCOUNT: &str = "账号需要 2 到 64 个字符，不能有空格和特殊符号";

pub fn valid_account(name: &str) -> bool {
    (2..=64).contains(&name.chars().count()) && !name.chars().any(|c| c.is_ascii_whitespace() || c < ' ' || r#"<>"'&/\"#.contains(c))
}

pub fn hash_password(password: &str) -> Result<String> {
    if !(8..=72).contains(&password.len()) {
        return Err(invalid("密码需要 8 到 72 个字符"));
    }
    bcrypt::hash(password, 10).map_err(|e| problem(500, "internal", e.to_string()))
}

fn right(password: &str, hash: &str) -> bool {
    password.len() <= 72 && bcrypt::verify(password, hash).unwrap_or(false)
}

/// Is compared with when an account does not exist, so that both take the same
/// time.
static NOBODY: OnceLock<String> = OnceLock::new();

pub fn prepare() {
    NOBODY.get_or_init(|| hash_password("mpx-nobody").unwrap_or_default());
}

pub fn handle(v: &Server, c: &Call, method: &str, path: &[&str]) -> Option<Result> {
    Some(match (method, path) {
        ("GET", ["info"]) => info(v),
        ("POST", ["login"]) => login(v, c),
        ("POST", ["register"]) => register(v, c),
        ("POST", ["logout" | "reset" | "device" | "password"]) | ("GET", ["me"]) => v.signed_in(c).and_then(|(a, session)| match path[0] {
            "logout" => {
                v.db().execute("DELETE FROM sessions WHERE id=?", [session])?;
                Ok(json!({"ok": true}))
            }
            "me" => me(v, c, &a),
            "reset" => {
                let link = reset_link(&v.db(), a.id)?;
                Ok(json!({"subscription": v.subscription(&v.db(), c, &link)?}))
            }
            "device" => {
                let Identified { id } = c.read()?;
                let db = v.db();
                let tx = begin(&db)?;
                remove_device(&tx, a.id, id)?;
                tx.commit()?;
                Ok(json!({"ok": true}))
            }
            _ => change_password(v, c, &a, session),
        }),
        _ => return None,
    })
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Identified {
    pub id: i64,
}

fn name(db: &Connection) -> Result<String> {
    let set = setting(db, "name")?;
    Ok(if set.is_empty() { "MPX Provision".into() } else { set })
}

fn downloads(db: &Connection) -> Result<Vec<Row>> {
    Ok(list(db, "SELECT platform,version,url,sha256,notes FROM downloads ORDER BY platform", [])?)
}

fn info(v: &Server) -> Result {
    let db = v.db();
    Ok(json!({"name": name(&db)?, "downloads": downloads(&db)?}))
}

/// The page shows where the landings are on a device, and nothing that belongs
/// to the client alone.
fn me(v: &Server, c: &Call, a: &Account) -> Result {
    let db = v.db();
    let config = config(v, &db, a)?;
    let tunnels = config["tunnels"].as_array().into_iter().flatten();
    let landings: Vec<Value> = tunnels
        .flat_map(|t| {
            t["landings"]["entries"]
                .as_array()
                .into_iter()
                .flatten()
                .map(move |e| json!({"name": e["name"], "tunnel": t["name"], "listen_port": e["listen_port"]}))
        })
        .collect();
    Ok(json!({"account": config["account"], "landings": landings, "devices": devices(&db, a.id)?, "subscription": v.subscription(&db, c, &a.link)?}))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Entry {
    account: String,
    password: String,
    invite: String,
}

fn login(v: &Server, c: &Call) -> Result {
    let input: Entry = c.read()?;
    let keys = [format!("name:{}", input.account.to_lowercase()), format!("address:{}", v.address(c))];
    v.tries.check(&keys)?;
    let read = |r: &rusqlite::Row| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, bool>(2)?, r.get::<_, bool>(3)?));
    let found = v.db().query_row("SELECT id,password,disabled,admin FROM users WHERE name=?", [&input.account], read).optional()?;
    let hash = found.as_ref().map_or_else(|| NOBODY.get().map_or("", String::as_str), |f| &f.1);
    let good = right(&input.password, hash);
    let Some((id, _, disabled, admin)) = found.filter(|_| good) else {
        v.tries.failed(&keys);
        return Err(problem(401, "login_failed", "账号或密码不对"));
    };
    if disabled {
        return Err(problem(403, "account_disabled", "账号已停用，请联系管理员"));
    }
    let token = random_hex::<32>();
    let db = v.db();
    let tx = begin(&db)?;
    tx.execute("DELETE FROM sessions WHERE last_seen<?", [now() - WEB_SESSION])?;
    tx.execute("INSERT INTO sessions(token,user_id,last_seen) VALUES(?,?,?)", (hash_token(&token), id, now()))?;
    tx.commit()?;
    // admin only tells the web pages which one to open.
    Ok(json!({"token": token, "admin": admin}))
}

fn register(v: &Server, c: &Call) -> Result {
    let input: Entry = c.read()?;
    let keys = [format!("address:{}", v.address(c))];
    v.tries.check(&keys)?;
    if !valid_account(&input.account) {
        return Err(invalid(BAD_ACCOUNT));
    }
    let hash = hash_password(&input.password)?;
    let db = v.db();
    let tx = begin(&db)?;
    let query = "SELECT id,group_id,days,traffic_limit,device_limit FROM invites WHERE code=? AND uses>0 AND (expires_at=0 OR expires_at>?)";
    let read = |r: &rusqlite::Row| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?, r.get::<_, i64>(4)?));
    let Some((id, group, days, traffic, devices)) = tx.query_row(query, (input.invite.trim(), now()), read).optional()? else {
        v.tries.failed(&keys);
        return Err(invalid("邀请码无效或已用完"));
    };
    if tx.query_row("SELECT EXISTS(SELECT 1 FROM users WHERE name=?)", [&input.account], |r| r.get(0))? {
        return Err(invalid("这个账号已经有人用了"));
    }
    let expires = if days > 0 { now() + days * 24 * 3600 } else { 0 };
    tx.execute(
        "INSERT INTO users(name,password,group_id,expires_at,traffic_limit,device_limit,link,created_at) VALUES(?,?,?,?,?,?,?,?)",
        (&input.account, hash, group, expires, traffic, devices, random_hex::<24>(), now()),
    )?;
    tx.execute("UPDATE invites SET uses=uses-1 WHERE id=?", [id])?;
    tx.commit()?;
    Ok(json!({"ok": true}))
}

fn change_password(v: &Server, c: &Call, a: &Account, session: i64) -> Result {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Passwords {
        old: String,
        new: String,
    }
    let input: Passwords = c.read()?;
    let keys = [format!("name:{}", a.name.to_lowercase())];
    v.tries.check(&keys)?;
    let hash: String = v.db().query_row("SELECT password FROM users WHERE id=?", [a.id], |r| r.get(0))?;
    if !right(&input.old, &hash) {
        v.tries.failed(&keys);
        return Err(invalid("现在的密码不对"));
    }
    let next = hash_password(&input.new)?;
    // Whoever knew the old password is out of the web pages. The subscription
    // stays.
    let db = v.db();
    let tx = begin(&db)?;
    tx.execute("UPDATE users SET password=? WHERE id=?", (next, a.id))?;
    tx.execute("DELETE FROM sessions WHERE user_id=? AND id<>?", [a.id, session])?;
    tx.commit()?;
    Ok(json!({"ok": true}))
}

pub fn reset_link(db: &Connection, user: i64) -> Result<String> {
    let link = random_hex::<24>();
    let tx = begin(db)?;
    tx.execute("DELETE FROM devices WHERE user_id=?", [user])?;
    tx.execute("UPDATE users SET link=?, key_rotation=key_rotation+1 WHERE id=?", (&link, user))?;
    tx.commit()?;
    Ok(link)
}

pub fn devices(db: &Connection, user: i64) -> Result<Vec<Row>> {
    let query = "SELECT id,substr(device,1,8) device,platform,version,created_at,seen_at FROM devices WHERE user_id=? AND seen_at>? ORDER BY seen_at DESC";
    Ok(list(db, query, [user, forgotten()])?)
}

/// Changes the key as well, because a removed device still knows it.
pub fn remove_device(db: &Connection, user: i64, id: i64) -> Result<()> {
    written(db.execute("DELETE FROM devices WHERE id=? AND user_id=?", [id, user])?)?;
    db.execute("UPDATE users SET key_rotation=key_rotation+1 WHERE id=?", [user])?;
    Ok(())
}

pub fn written(rows: usize) -> Result<()> {
    if rows == 0 { Err(not_found()) } else { Ok(()) }
}

pub fn subscribe(v: &Server, c: &Call, token: &str) -> Result<Sealed> {
    let asked = v.client_key.as_ref().and_then(|k| question(c.header("authorization"), token, k, now()));
    let Some(q) = asked else { return Ok(None) };
    let answer = || {
        let db = v.db();
        let query = format!("SELECT {ACCOUNT} FROM users u LEFT JOIN groups g ON g.id=u.group_id WHERE u.link=?");
        let a = db.query_row(&query, [token], Account::read).optional()?.ok_or_else(|| problem(404, "not_found", "订阅链接无效或已重置"))?;
        if q.op == RELEASE {
            db.execute("DELETE FROM devices WHERE user_id=? AND device=?", (a.id, &q.device))?;
            return Ok(json!({"api": API}));
        }
        admit(&db, &a, [&q.device, &q.platform, &q.version])?;
        config(v, &db, &a)
    };
    let out = answer();
    Ok(Some((q.answer, out)))
}

/// Registers a device, if there is a place for it.
fn admit(db: &Connection, a: &Account, [device, platform, version]: [&str; 3]) -> Result<()> {
    let tx = begin(db)?;
    tx.execute("DELETE FROM devices WHERE user_id=? AND seen_at<=?", [a.id, forgotten()])?;
    let known =
        tx.query_row("SELECT seen_at,version FROM devices WHERE user_id=? AND device=?", (a.id, device), |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)));
    match known.optional()? {
        Some((seen, before)) if now() - seen > 600 || before != version => {
            tx.execute("UPDATE devices SET seen_at=?,platform=?,version=? WHERE user_id=? AND device=?", (now(), platform, version, a.id, device))?;
        }
        Some(_) => {}
        None => {
            let count: i64 = tx.query_row("SELECT COUNT(*) FROM devices WHERE user_id=?", [a.id], |r| r.get(0))?;
            if a.devices > 0 && count >= a.devices {
                let message =
                    format!("这条订阅最多登记 {} 台设备，现在已经满了，或者这台设备已被移除。请在不用的设备上取消订阅，或在面板里移除旧设备", a.devices);
                return Err(problem(403, "devices", message));
            }
            let query = "INSERT INTO devices(user_id,device,platform,version,created_at,seen_at) VALUES(?,?,?,?,?,?)";
            tx.execute(query, (a.id, device, platform, version, now(), now()))?;
        }
    }
    Ok(tx.commit()?)
}

#[derive(Serialize)]
struct Tunnel {
    schema_version: u8,
    kind: &'static str,
    id: String,
    name: String,
    tunnel: Transport,
    landings: Landings,
}
#[derive(Serialize)]
struct Transport {
    transport_key: String,
    scheduler_mode: String,
    relays: Vec<Relay>,
}
#[derive(Serialize)]
struct Relay {
    host: String,
    port: i64,
    #[serde(skip_serializing_if = "unknown")]
    download_mbps: f64,
    #[serde(skip_serializing_if = "unknown")]
    upload_mbps: f64,
}
fn unknown(mbps: &f64) -> bool {
    *mbps == 0.0
}
#[derive(Serialize)]
struct Landings {
    entries: Vec<Landing>,
}
#[derive(Serialize)]
struct Landing {
    route: String,
    name: String,
    listen_port: i64,
}

fn config(v: &Server, db: &Connection, a: &Account) -> Result {
    let mut status = a.status();
    let tunnels = if status == "active" { tunnels(v, db, a)? } else { vec![] };
    if status == "active" && tunnels.is_empty() {
        status = "no_group";
    }
    let tunnels = json!(tunnels);
    let revision = hex(&sha256(&[tunnels.to_string().as_bytes()])[..8]);
    Ok(json!({"api": API, "name": name(db)?, "downloads": downloads(db)?, "revision": revision, "interval": 60, "tunnels": tunnels,
        "account": {"name": a.name, "group": a.group_name, "status": status, "expires_at": a.expires, "device_limit": a.devices,
            "traffic": {"used": a.up + a.down, "limit": a.traffic}}}))
}

fn tunnels(v: &Server, db: &Connection, a: &Account) -> Result<Vec<Tunnel>> {
    let mut all: Vec<(i64, Tunnel)> = Vec::new();
    let mut entries = db.prepare_cached(
        "SELECT t.id,t.name,t.scheduler,l.id,l.name,l.local_port FROM landings l JOIN tunnels t ON t.id=l.tunnel_id
		JOIN landing_groups p ON p.landing_id=l.id WHERE p.group_id=? AND l.enabled AND t.enabled ORDER BY t.sort,t.id,l.sort,l.id",
    )?;
    let mut rows = entries.query([a.group])?;
    while let Some(r) = rows.next()? {
        let id: i64 = r.get(0)?;
        if all.last().is_none_or(|(last, _)| *last != id) {
            let transport = Transport { transport_key: v.user_key(a.id, a.rotation, id), scheduler_mode: r.get(2)?, relays: vec![] };
            all.push((
                id,
                Tunnel { schema_version: 4, kind: "tunnel", id: id.to_string(), name: r.get(1)?, tunnel: transport, landings: Landings { entries: vec![] } },
            ));
        }
        let landing = Landing { route: crate::exits::route(r.get(3)?), name: r.get(4)?, listen_port: r.get(5)? };
        all.last_mut().unwrap().1.landings.entries.push(landing);
    }
    let mut relays = db.prepare_cached("SELECT host,port,download_mbps,upload_mbps FROM relays WHERE enabled AND tunnel_id=? ORDER BY sort,id")?;
    for (id, t) in &mut all {
        // Only this way of scheduling needs the speeds.
        let speed = |mbps: f64| if t.tunnel.scheduler_mode == "weighted" { mbps } else { 0.0 };
        let found =
            relays.query_map([*id], |r| Ok(Relay { host: r.get(0)?, port: r.get(1)?, download_mbps: speed(r.get(2)?), upload_mbps: speed(r.get(3)?) }))?;
        t.tunnel.relays = found.collect::<rusqlite::Result<_>>()?;
    }
    Ok(all.into_iter().map(|(_, t)| t).filter(|t| !t.tunnel.relays.is_empty()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seal::shorten;

    #[test]
    fn words() {
        assert!(
            valid_account("小明")
                && valid_account("a.b@c")
                && !valid_account("a")
                && !valid_account("a b")
                && !valid_account("a/b")
                && !valid_account(&"x".repeat(65))
        );
        assert_eq!(shorten(" 小明小红 ", 3), "小明小");
        let hash = hash_password("correct horse").unwrap();
        assert!(right("correct horse", &hash) && !right("wrong horse", &hash));
        assert!(hash_password("short").is_err() && hash_password(&"x".repeat(73)).is_err());
    }
}
