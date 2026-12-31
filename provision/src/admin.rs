//! The web pages of the administrator.

use crate::VERSION;
use crate::exits::{EXIT_NAME, address};
use crate::portal::{BAD_ACCOUNT, Identified, devices, hash_password, remove_device, reset_link, valid_account, written};
use crate::server::*;
use crate::store::{Row, begin, list, random_hex, setting};
use mpx::fleet::api::now;
use mpx::net::split_destination;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::net::Ipv4Addr;
use std::sync::Arc;

pub fn handle(v: &Arc<Server>, c: &Call, method: &str, path: &[&str]) -> Option<Result> {
    let run: fn(&Arc<Server>, &Call, &Account, &[&str]) -> Result = match (method, path) {
        ("GET", ["overview"]) => |v, _, _, _| overview(v),
        ("GET", ["groups"]) => |v, _, _, _| {
            all(
                v,
                "SELECT g.id,g.name,g.note,(SELECT COUNT(*) FROM users WHERE group_id=g.id) users,(SELECT COUNT(*) FROM landing_groups WHERE group_id=g.id) landings FROM groups g ORDER BY g.id",
            )
        },
        ("POST", ["groups", "save"]) => |v, c, a, _| change(v, c, a, save_group),
        ("GET", ["invites"]) => |v, _, _, _| all(v, "SELECT i.*,g.name group_name FROM invites i LEFT JOIN groups g ON g.id=i.group_id ORDER BY i.id DESC"),
        ("POST", ["invites", "save"]) => |v, c, a, _| change(v, c, a, make_invites),
        ("GET", ["settings"]) => |v, c, _, _| {
            let db = v.db();
            let name = Some(setting(&db, "name")?).filter(|n| !n.is_empty()).unwrap_or_else(|| "MPX Provision".into());
            Ok(json!({"name": name, "public_url": setting(&db, "public_url")?, "detected_url": v.public_url(&db, c)?, "version": VERSION}))
        },
        ("POST", ["settings", "save"]) => |v, c, a, _| change(v, c, a, save_settings),
        ("POST", ["downloads", "save"]) => |v, c, a, _| change(v, c, a, save_download),
        ("GET", ["logs"]) => |v, _, _, _| all(v, "SELECT at,admin,action FROM logs ORDER BY id DESC LIMIT 300"),
        ("GET", ["users"]) => |v, c, _, _| users(v, c),
        ("POST", ["users", "save"]) => |v, c, a, _| change(v, c, a, save_user),
        ("POST", ["users", "batch"]) => |v, c, a, _| make_users(v, c, a),
        ("POST", ["users", "reset-traffic"]) => |v, c, a, _| {
            change(v, c, a, |db, Identified { id }| {
                written(db.execute("UPDATE users SET up=0,down=0 WHERE id=?", [id])?)?;
                Ok(format!("清零用户 {id} 的流量"))
            })
        },
        ("GET", ["users", _, "detail"]) => |v, c, _, path| user(v, c, path[1].parse().unwrap_or_default()),
        ("POST", ["users", "device-remove"]) => |v, c, a, _| {
            change(v, c, a, |db, i: DeviceInput| {
                remove_device(db, i.user, i.id)?;
                Ok(format!("移除用户 {} 的一台设备", i.user))
            })
        },
        ("POST", ["users", "reset-link"]) => |v, c, a, _| {
            let Identified { id } = c.read()?;
            let db = v.db();
            let link = reset_link(&db, id)?;
            write_log(&db, &a.name, &format!("重置用户 {id} 的订阅链接和密钥"))?;
            Ok(json!({"subscription": v.subscription(&db, c, &link)?}))
        },
        ("GET", ["tunnels"]) => |v, c, _, _| tunnels(v, c),
        ("POST", ["tunnels", "save"]) => |v, c, a, _| change(v, c, a, save_tunnel),
        ("POST", ["tunnels", "reset"]) => |v, c, a, _| {
            change(v, c, a, |db, Identified { id }| {
                written(db.execute("UPDATE tunnels SET token=? WHERE id=?", (random_hex::<24>(), id))?)?;
                Ok(format!("重置隧道 {id} 的同步地址"))
            })
        },
        ("GET", ["relays"]) => |v, _, _, _| relays(v),
        ("POST", ["relays", "check"]) => |v, _, _, _| {
            tokio::runtime::Handle::current().block_on(v.check_relays());
            Ok(json!({"ok": true}))
        },
        ("POST", ["relays", "save"]) => |v, c, a, _| change(v, c, a, save_relay),
        ("GET", ["landings"]) => |v, _, _, _| landings(v),
        ("POST", ["landings", "save"]) => |v, c, a, _| change(v, c, a, save_landing),
        ("POST", ["groups" | "invites" | "users" | "tunnels" | "relays" | "landings", "delete"]) => {
            |v, c, a, path| change(v, c, a, |db, i| remove(db, path[0], i))
        }
        _ => return None,
    };
    Some(v.signed_in(c).and_then(|(a, _)| {
        if !a.admin || a.disabled {
            return Err(problem(403, "forbidden", "需要用管理员账号登录网页"));
        }
        run(v, c, &a, path)
    }))
}

fn all(v: &Server, query: &str) -> Result {
    Ok(json!(list(&v.db(), query, [])?))
}

/// Changes something, all of it or nothing, and keeps what was done in the log.
fn change<T: DeserializeOwned>(v: &Server, c: &Call, a: &Account, f: impl FnOnce(&Connection, T) -> Result<String>) -> Result {
    let input = c.read()?;
    let db = v.db();
    let tx = begin(&db)?;
    let action = f(&tx, input)?;
    write_log(&tx, &a.name, &action)?;
    tx.commit()?;
    Ok(json!({"ok": true}))
}

fn write_log(db: &Connection, admin: &str, action: &str) -> Result<()> {
    db.execute("INSERT INTO logs(at,admin,action) VALUES(?,?,?)", (now(), admin, action))?;
    db.execute("DELETE FROM logs WHERE id<=(SELECT MAX(id)-2000 FROM logs)", [])?;
    Ok(())
}

fn remove(db: &Connection, table: &str, Identified { id }: Identified) -> Result<String> {
    let (what, column) = match table {
        "groups" => ("权限组", "name"),
        "invites" => ("邀请码", "code"),
        "users" => ("用户", "name"),
        "tunnels" => ("隧道", "name"),
        "relays" => ("中转机", "name"),
        _ => ("落地", "name"),
    };
    let name: Option<String> = db.query_row(&format!("SELECT {column} FROM {table} WHERE id=?"), [id], |r| r.get(0)).optional()?;
    let name = name.ok_or_else(not_found)?;
    if table == "users" {
        keep_admin(db, id)?;
    }
    db.execute(&format!("DELETE FROM {table} WHERE id=?"), [id])?;
    Ok(format!("删除{what} {name}"))
}

/// Refuses what would lock everyone out.
fn keep_admin(db: &Connection, without: i64) -> Result<()> {
    let others: i64 = db.query_row("SELECT COUNT(*) FROM users WHERE admin AND NOT disabled AND id<>?", [without], |r| r.get(0))?;
    if others == 0 { Err(invalid("至少要保留一个能登录的管理员")) } else { Ok(()) }
}

fn need_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if (1..=64).contains(&name.chars().count()) { Ok(name) } else { Err(invalid("请填写名称（最多 64 个字）")) }
}

/// What comes after http:// or https://.
fn web_address(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    (!rest.is_empty() && !rest.starts_with(['/', '?', '#']) && !rest.contains(char::is_whitespace)).then_some(rest)
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct GroupInput {
    id: i64,
    name: String,
    note: String,
}

fn save_group(db: &Connection, i: GroupInput) -> Result<String> {
    let name = need_name(&i.name)?;
    if i.id == 0 {
        db.execute("INSERT INTO groups(name,note) VALUES(?,?)", (name, i.note))?;
    } else {
        written(db.execute("UPDATE groups SET name=?,note=? WHERE id=?", (name, i.note, i.id))?)?;
    }
    Ok(format!("保存权限组 {name}"))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct InviteInput {
    group_id: Option<i64>,
    uses: i64,
    days: i64,
    count: i64,
    traffic: i64,
    devices: i64,
    expires: i64,
    note: String,
}

fn make_invites(db: &Connection, i: InviteInput) -> Result<String> {
    let count = if i.count == 0 { 1 } else { i.count };
    if i.uses < 1 || !(0..=100_000).contains(&i.days) || i.traffic < 0 || i.devices < 0 || !(1..=200).contains(&count) {
        return Err(invalid("请检查填写的数字"));
    }
    for _ in 0..count {
        let query = "INSERT INTO invites(code,group_id,uses,days,traffic_limit,device_limit,expires_at,note) VALUES(?,?,?,?,?,?,?,?)";
        db.execute(query, (random_hex::<8>(), i.group_id, i.uses, i.days, i.traffic, i.devices, i.expires, &i.note))?;
    }
    Ok(format!("生成 {count} 个邀请码"))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SettingsInput {
    name: String,
    public_url: String,
}

fn save_settings(db: &Connection, i: SettingsInput) -> Result<String> {
    let name = need_name(&i.name)?;
    let url = i.public_url.trim().trim_end_matches('/');
    if !url.is_empty() && web_address(url).is_none_or(|host| host.contains(['/', '?', '#'])) {
        return Err(invalid("面板地址需要是 https://域名 或 http://IP:端口"));
    }
    for pair in [("name", name), ("public_url", url)] {
        db.execute("INSERT OR REPLACE INTO settings VALUES(?,?)", pair)?;
    }
    Ok("修改系统设置".into())
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct DownloadInput {
    platform: String,
    version: String,
    url: String,
    sha256: String,
    notes: String,
}

fn save_download(db: &Connection, i: DownloadInput) -> Result<String> {
    if !["windows", "macos", "android", "linux", "ios", "other"].contains(&i.platform.as_str()) {
        return Err(invalid("平台无效"));
    }
    if i.url.is_empty() {
        db.execute("DELETE FROM downloads WHERE platform=?", [&i.platform])?;
        return Ok(format!("取消 {} 的下载", i.platform));
    }
    if web_address(&i.url).is_none() {
        return Err(invalid("下载地址无效"));
    }
    if i.version.trim().is_empty() {
        return Err(invalid("请填写版本号"));
    }
    db.execute("INSERT OR REPLACE INTO downloads VALUES(?,?,?,?,?)", (&i.platform, i.version.trim(), i.url, i.sha256.trim(), i.notes))?;
    Ok(format!("设置 {} 的下载", i.platform))
}

fn overview(v: &Server) -> Result {
    let db = v.db();
    let counts = "SELECT (SELECT COUNT(*) FROM users) users, (SELECT COUNT(*) FROM tunnels) tunnels, (SELECT COUNT(*) FROM landings) landings,
		(SELECT COALESCE(SUM(up+down),0) FROM traffic WHERE day=date('now','localtime')) today";
    let mut out = json!(list(&db, counts, [])?.remove(0));
    out["days"] =
        json!(list(&db, "SELECT day,SUM(up) up,SUM(down) down FROM traffic WHERE day>date('now','localtime','-30 days') GROUP BY day ORDER BY day", [])?);
    let top = "SELECT u.name,SUM(t.up+t.down) used FROM traffic t JOIN users u ON u.id=t.user_id WHERE t.day=date('now','localtime') GROUP BY u.id ORDER BY used DESC LIMIT 10";
    out["top"] = json!(list(&db, top, [])?);
    let live = v.live.lock().unwrap();
    let users: HashSet<i64> = live.online().flat_map(|e| e.users.keys().copied()).collect();
    out["online_users"] = users.len().into();
    out["online_devices"] = live.online().flat_map(|e| e.users.values()).sum::<i64>().into();
    out["online_exits"] = live.online().count().into();
    Ok(out)
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct UserInput {
    id: i64,
    count: i64,
    name: String,
    password: String,
    group_id: Option<i64>,
    admin: bool,
    disabled: bool,
    expires_at: i64,
    traffic_limit: i64,
    device_limit: i64,
    note: String,
}

impl UserInput {
    fn check(&mut self) -> Result<()> {
        self.group_id = self.group_id.filter(|&g| g != 0);
        self.name = self.name.trim().to_owned();
        if !valid_account(&self.name) {
            return Err(invalid(BAD_ACCOUNT));
        }
        if self.expires_at < 0 || self.traffic_limit < 0 || !(0..=1000).contains(&self.device_limit) {
            return Err(invalid("到期时间、流量或设备数不对"));
        }
        Ok(())
    }

    fn insert(&self, db: &Connection, name: &str, hash: &str) -> Result<()> {
        let query =
            "INSERT INTO users(name,password,group_id,admin,disabled,expires_at,traffic_limit,device_limit,note,link,created_at) VALUES(?,?,?,?,?,?,?,?,?,?,?)";
        let limits = (self.expires_at, self.traffic_limit, self.device_limit);
        db.execute(query, params![name, hash, self.group_id, self.admin, self.disabled, limits.0, limits.1, limits.2, self.note, random_hex::<24>(), now()])?;
        Ok(())
    }
}

fn save_user(db: &Connection, mut i: UserInput) -> Result<String> {
    i.check()?;
    let hash = if i.password.is_empty() && i.id != 0 { None } else { Some(hash_password(&i.password)?) };
    if i.id == 0 {
        i.insert(db, &i.name, &hash.unwrap_or_default())?;
        return Ok(format!("新建用户 {}", i.name));
    }
    if !i.admin || i.disabled {
        let was: Option<bool> = db.query_row("SELECT admin AND NOT disabled FROM users WHERE id=?", [i.id], |r| r.get(0)).optional()?;
        if was.ok_or_else(not_found)? {
            keep_admin(db, i.id)?;
        }
    }
    let query = "UPDATE users SET name=?,group_id=?,admin=?,disabled=?,expires_at=?,traffic_limit=?,device_limit=?,note=? WHERE id=?";
    written(db.execute(query, (&i.name, i.group_id, i.admin, i.disabled, i.expires_at, i.traffic_limit, i.device_limit, &i.note, i.id))?)?;
    if let Some(hash) = hash {
        db.execute("UPDATE users SET password=? WHERE id=?", (hash, i.id))?;
        db.execute("DELETE FROM sessions WHERE user_id=?", [i.id])?;
    }
    Ok(format!("修改用户 {}", i.name))
}

fn make_users(v: &Server, c: &Call, a: &Account) -> Result {
    let mut i: UserInput = c.read()?;
    if !(1..=500).contains(&i.count) {
        return Err(invalid("一次可以新建 1 到 500 个用户"));
    }
    i.admin = false;
    let base = i.name.trim().to_owned();
    i.name = format!("{base}001");
    i.check()?;
    let numbers: Vec<i64> = (1..=i.count).collect();
    // Hashing a password is slow on purpose.
    let made: Vec<(String, String, Result<String>)> = std::thread::scope(|s| {
        let make = |n: &i64| {
            let password = random_hex::<6>();
            let hash = hash_password(&password);
            (format!("{base}{n:03}"), password, hash)
        };
        let work: Vec<_> = numbers.chunks(numbers.len().div_ceil(8)).map(|part| s.spawn(move || part.iter().map(make).collect::<Vec<_>>())).collect();
        work.into_iter().flat_map(|w| w.join().unwrap_or_default()).collect()
    });
    let db = v.db();
    let tx = begin(&db)?;
    let mut items = Vec::new();
    for (name, password, hash) in made {
        if !valid_account(&name) {
            return Err(invalid(BAD_ACCOUNT));
        }
        i.insert(&tx, &name, &hash?)?;
        items.push(json!({"name": name, "password": password}));
    }
    write_log(&tx, &a.name, &format!("批量新建 {} 个用户 {base}…", i.count))?;
    tx.commit()?;
    Ok(json!({"items": items}))
}

fn users(v: &Server, c: &Call) -> Result {
    let (search, group) = (c.query("q").trim().to_owned(), c.query("group").parse::<i64>().unwrap_or(-1));
    let page = c.query("page").parse::<i64>().unwrap_or_default().clamp(0, 1 << 40);
    let filter = "(?1='' OR instr(lower(u.name),lower(?1)) OR instr(lower(u.note),lower(?1))) AND (?2=-1 OR u.group_id=?2)";
    let db = v.db();
    let total: i64 = db.query_row(&format!("SELECT COUNT(*) FROM users u WHERE {filter}"), (&search, group), |r| r.get(0))?;
    let query = format!(
        "SELECT u.id,u.name,u.group_id,g.name group_name,u.admin,u.disabled,u.expires_at,u.traffic_limit,u.device_limit,u.up,u.down,u.note,u.created_at
		FROM users u LEFT JOIN groups g ON g.id=u.group_id WHERE {filter} ORDER BY u.id DESC LIMIT 50 OFFSET ?3"
    );
    let mut items = list(&db, &query, (&search, group, page * 50))?;
    let live = v.live.lock().unwrap();
    for i in &mut items {
        // A device is on every tunnel.
        let online = i["id"].as_i64().and_then(|id| live.online().filter_map(|e| e.users.get(&id)).max());
        i.insert("online".into(), online.copied().unwrap_or(0).into());
    }
    Ok(json!({"total": total, "items": items}))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct DeviceInput {
    id: i64,
    user: i64,
}

fn user(v: &Server, c: &Call, id: i64) -> Result {
    let db = v.db();
    let link: Option<String> = db.query_row("SELECT link FROM users WHERE id=?", [id], |r| r.get(0)).optional()?;
    let days = list(&db, "SELECT day,SUM(up) up,SUM(down) down FROM traffic WHERE user_id=? GROUP BY day ORDER BY day DESC LIMIT 30", [id])?;
    Ok(json!({"subscription": v.subscription(&db, c, &link.ok_or_else(not_found)?)?, "days": days, "devices": devices(&db, id)?}))
}

fn tunnels(v: &Server, c: &Call) -> Result {
    let db = v.db();
    let mut items = list(
        &db,
        "SELECT t.*,(SELECT COUNT(*) FROM relays WHERE tunnel_id=t.id AND enabled) relays,(SELECT COUNT(*) FROM landings WHERE tunnel_id=t.id AND enabled) landings FROM tunnels t ORDER BY t.sort,t.id",
        [],
    )?;
    let base = v.public_url(&db, c)?;
    let live = v.live.lock().unwrap();
    for i in &mut items {
        // What follows # is the secret, which is never sent.
        let token = i.remove("token").and_then(|t| Some(t.as_str()?.to_owned())).unwrap_or_default();
        let (name, secret) = token.split_at_checked(EXIT_NAME).unwrap_or_default();
        let mut set = |name: &str, value: Value| i.insert(name.into(), value);
        set("sync", format!("{base}/api/v1/sync/{name}#{secret}").into());
        let exit = i["id"].as_i64().and_then(|id| live.exits.get(&id));
        let mut set = |name: &str, value: Value| i.insert(name.into(), value);
        set("online", exit.is_some_and(|e| e.online()).into());
        if let Some(e) = exit {
            set("seen", e.seen.into());
            set("exit_version", e.version.clone().into());
            set("exit_address", e.address.clone().into());
            set("problem", e.problem.clone().into());
            set("devices", e.users.values().sum::<i64>().into());
        }
    }
    Ok(json!(items))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TunnelInput {
    id: i64,
    port: i64,
    sort: i64,
    name: String,
    note: String,
    scheduler: String,
    max_sessions: i64,
    enabled: bool,
}

fn save_tunnel(db: &Connection, i: TunnelInput) -> Result<String> {
    let name = need_name(&i.name)?;
    if !(1024..=65535).contains(&i.port) {
        return Err(invalid("出口端口需要在 1024 到 65535 之间"));
    }
    if !(1..=1024).contains(&i.max_sessions) {
        return Err(invalid("最多在线设备数需要在 1 到 1024 之间"));
    }
    if !["auto", "aggregate", "protect", "weighted"].contains(&i.scheduler.as_str()) {
        return Err(invalid("调度方式无效"));
    }
    if i.id == 0 {
        let query = "INSERT INTO tunnels(name,port,scheduler,max_sessions,enabled,sort,note,token) VALUES(?,?,?,?,?,?,?,?)";
        db.execute(query, (name, i.port, i.scheduler, i.max_sessions, i.enabled, i.sort, i.note, random_hex::<24>()))?;
    } else {
        let query = "UPDATE tunnels SET name=?,port=?,scheduler=?,max_sessions=?,enabled=?,sort=?,note=? WHERE id=?";
        written(db.execute(query, (name, i.port, i.scheduler, i.max_sessions, i.enabled, i.sort, i.note, i.id))?)?;
        check_weighted(db, i.id)?;
    }
    Ok(format!("保存隧道 {name}"))
}

/// Devices refuse a weighted tunnel with a relay of unknown speed.
fn check_weighted(db: &Connection, tunnel: i64) -> Result<()> {
    let query =
        "SELECT EXISTS(SELECT 1 FROM relays r JOIN tunnels t ON t.id=r.tunnel_id WHERE t.id=? AND t.scheduler='weighted' AND r.enabled AND r.download_mbps<=0)";
    if db.query_row(query, [tunnel], |r| r.get(0))? { Err(invalid("「按带宽分配」需要每台启用的中转机都填写下行带宽")) } else { Ok(()) }
}

fn relays(v: &Server) -> Result {
    let mut items = list(&v.db(), "SELECT r.*,t.name tunnel_name FROM relays r JOIN tunnels t ON t.id=r.tunnel_id ORDER BY t.sort,t.id,r.sort,r.id", [])?;
    let live = v.live.lock().unwrap();
    for i in &mut items {
        if let Some(s) = live.relays.get(&address(i)) {
            i.extend([("checked".into(), s.at.into()), ("ok".into(), s.ok.into()), ("ms".into(), s.ms.into())]);
        }
    }
    Ok(json!(items))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RelayInput {
    id: i64,
    port: i64,
    sort: i64,
    tunnel_id: i64,
    name: String,
    host: String,
    download_mbps: f64,
    upload_mbps: f64,
    enabled: bool,
}

fn save_relay(db: &Connection, i: RelayInput) -> Result<String> {
    let host = i.host.trim();
    if host.parse::<Ipv4Addr>().map_or(true, |ip| ip.is_unspecified() || ip.is_multicast()) {
        return Err(invalid("中转机需要填 IPv4 地址"));
    }
    let speed = 0.0..=100000.0;
    if !(1..=65535).contains(&i.port) || !speed.contains(&i.download_mbps) || !speed.contains(&i.upload_mbps) {
        return Err(invalid("端口或带宽不对"));
    }
    let name = need_name(if i.name.trim().is_empty() { host } else { &i.name })?;
    if i.id == 0 {
        let query = "INSERT INTO relays(tunnel_id,name,host,port,download_mbps,upload_mbps,enabled,sort) VALUES(?,?,?,?,?,?,?,?)";
        db.execute(query, (i.tunnel_id, name, host, i.port, i.download_mbps, i.upload_mbps, i.enabled, i.sort))?;
    } else {
        let query = "UPDATE relays SET tunnel_id=?,name=?,host=?,port=?,download_mbps=?,upload_mbps=?,enabled=?,sort=? WHERE id=?";
        written(db.execute(query, (i.tunnel_id, name, host, i.port, i.download_mbps, i.upload_mbps, i.enabled, i.sort, i.id))?)?;
    }
    if db.query_row("SELECT COUNT(*) FROM relays WHERE tunnel_id=? AND enabled", [i.tunnel_id], |r| r.get::<_, i64>(0))? > 8 {
        return Err(invalid("一条隧道最多启用 8 台中转机"));
    }
    check_weighted(db, i.tunnel_id)?;
    Ok(format!("保存中转机 {name}"))
}

fn landings(v: &Server) -> Result {
    let db = v.db();
    let mut items = list(&db, "SELECT l.*,t.name tunnel_name FROM landings l JOIN tunnels t ON t.id=l.tunnel_id ORDER BY t.sort,t.id,l.sort,l.id", [])?;
    let mut groups: HashMap<i64, Vec<i64>> = HashMap::new();
    for permit in db.prepare("SELECT landing_id,group_id FROM landing_groups ORDER BY group_id")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))? {
        let (landing, group) = permit?;
        groups.entry(landing).or_default().push(group);
    }
    let number = |i: &Row, name: &str| i[name].as_i64().unwrap_or_default();
    let next = items.iter().map(|i| number(i, "local_port") + 1).fold(21001, i64::max);
    for i in &mut items {
        i.insert("groups".into(), json!(groups.remove(&number(i, "id")).unwrap_or_default()));
    }
    Ok(json!({"items": items, "next_port": next}))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct LandingInput {
    id: i64,
    sort: i64,
    tunnel_id: i64,
    name: String,
    address: String,
    udp: String,
    local_port: i64,
    enabled: bool,
    groups: Vec<i64>,
}

fn check_destination(address: &str) -> Result<(&str, u16)> {
    let good = split_destination(address).ok().filter(|(host, _)| *host == "localhost" || host.contains(['.', ':']));
    good.ok_or_else(|| invalid(format!("地址「{address}」不对，需要「IP:端口」或「域名:端口」")))
}

fn save_landing(db: &Connection, i: LandingInput) -> Result<String> {
    let name = need_name(&i.name)?;
    let (tcp, udp) = (i.address.trim(), i.udp.trim());
    let (host, port) = check_destination(tcp)?;
    if !udp.is_empty() {
        check_destination(udp)?;
    }
    if !(1024..=65535).contains(&i.local_port) {
        return Err(invalid("本地端口需要在 1024 到 65535 之间"));
    }
    let id = if i.id == 0 {
        let query = "INSERT INTO landings(tunnel_id,name,address,udp,local_port,enabled,sort) VALUES(?,?,?,?,?,?,?)";
        db.execute(query, (i.tunnel_id, name, tcp, udp, i.local_port, i.enabled, i.sort))?;
        db.last_insert_rowid()
    } else {
        let query = "UPDATE landings SET tunnel_id=?,name=?,address=?,udp=?,local_port=?,enabled=?,sort=? WHERE id=?";
        written(db.execute(query, (i.tunnel_id, name, tcp, udp, i.local_port, i.enabled, i.sort, i.id))?)?;
        i.id
    };
    let query = "SELECT port,(SELECT COUNT(*) FROM landings WHERE tunnel_id=t.id AND enabled) FROM tunnels t WHERE id=?";
    let (own, count): (u16, i64) = db.query_row(query, [i.tunnel_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    if count > 32 {
        return Err(invalid("一条隧道最多启用 32 个落地"));
    }
    if port == own && (host == "localhost" || host.parse().is_ok_and(|ip: std::net::IpAddr| ip.to_canonical().is_loopback())) {
        return Err(invalid("落地不能指向隧道自己的端口"));
    }
    db.execute("DELETE FROM landing_groups WHERE landing_id=?", [id])?;
    for g in i.groups {
        db.execute("INSERT OR IGNORE INTO landing_groups VALUES(?,?)", [id, g])?;
    }
    Ok(format!("保存落地 {name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        for good in ["192.0.2.1:443", "example.com:1", "localhost:80", "[2001:db8::1]:5"] {
            check_destination(good).unwrap();
        }
        for bad in ["192.0.2.1", "example.com:0", "a:1", "x y.com:1", "example.com:65536", ""] {
            assert!(check_destination(bad).is_err(), "{bad}");
        }
        assert!(web_address("https://a.b").is_some() && web_address("ftp://a").is_none() && web_address("https:///x").is_none());
    }
}
