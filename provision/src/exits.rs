//! What exits report and get, and the state of the relays.

use crate::seal::{CLOCK_WINDOW, shorten};
use crate::server::*;
use crate::store::{Row, begin, list};
use mpx::crypto::{hex, sha256};
use mpx::fleet::api::now;
use mpx::seal::Exit;
use rusqlite::{Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio::time::timeout;

pub fn route(landing: i64) -> String {
    format!("l{landing}")
}

/// The name of an exit is the first part of its token, and the rest is the
/// secret that only it and the panel know.
pub const EXIT_NAME: usize = 16;

/// What is only true now, and not worth keeping.
#[derive(Default)]
pub struct Live {
    pub exits: HashMap<i64, ExitState>,
    pub relays: HashMap<String, RelayState>,
}

impl Live {
    pub fn online(&self) -> impl Iterator<Item = &ExitState> {
        self.exits.values().filter(|e| e.online())
    }
}

pub struct ExitState {
    at: Instant,
    pub seen: i64,
    pub version: String,
    pub address: String,
    pub problem: String,
    /// The number of devices of every user there.
    pub users: HashMap<i64, i64>,
}

impl ExitState {
    pub fn online(&self) -> bool {
        self.at.elapsed() < Duration::from_secs(45)
    }
}

pub struct RelayState {
    pub at: i64,
    pub ok: bool,
    pub ms: i64,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Report {
    time: i64,
    version: String,
    boot: String,
    revision: String,
    problem: String,
    users: Vec<Usage>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Usage {
    id: String,
    devices: i64,
    up: i64,
    down: i64,
}

pub fn sync(v: &Server, c: &Call, id: &str) -> Result<Sealed> {
    let query = format!("SELECT id,substr(token,{EXIT_NAME}+1) FROM tunnels WHERE substr(token,1,{EXIT_NAME})=?");
    let found = v.db().query_row(&query, [id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).optional()?;
    let Some((tunnel, secret)) = found else { return Ok(None) };
    let shared = Exit::new(&secret);
    let Some(plain) = shared.receive(&c.body) else { return Ok(None) };
    let body = c.body.clone();
    Ok(Some((Box::new(move |out| shared.answer(&body, out)), answer(v, tunnel, &plain, v.address(c)))))
}

fn answer(v: &Server, tunnel: i64, plain: &[u8], address: String) -> Result {
    let report: Report = read(plain).map_err(|_| invalid("出口的报告不对"))?;
    if report.time.abs_diff(now()) > CLOCK_WINDOW as u64 {
        return Err(problem(400, "time", "出口服务器和面板的时间相差太多，请先校准时间"));
    }
    let db = v.db();
    if !report.boot.is_empty() {
        let users = record(&db, tunnel, &report)?;
        let state =
            ExitState { at: Instant::now(), seen: now(), version: shorten(&report.version, 32), address, problem: shorten(&report.problem, 300), users };
        v.live.lock().unwrap().exits.insert(tunnel, state);
    }
    let document = document(v, &db, tunnel)?;
    if document["revision"] == report.revision {
        return Ok(json!({"api": API, "revision": report.revision, "unchanged": true}));
    }
    Ok(document)
}

/// Adds what was used since the last report.
fn record(db: &Connection, tunnel: i64, report: &Report) -> Result<HashMap<i64, i64>> {
    let mut online = HashMap::new();
    let tx = begin(db)?;
    let known: HashMap<i64, (String, i64, i64)> = tx
        .prepare_cached("SELECT user_id,boot,up,down FROM counters WHERE tunnel_id=?")?
        .query_map([tunnel], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?))))?
        .collect::<rusqlite::Result<_>>()?;
    for u in &report.users {
        let Ok(id) = u.id.parse::<i64>() else { continue };
        if u.devices > 0 {
            online.insert(id, u.devices);
        }
        let (was_up, was_down) = known.get(&id).filter(|k| k.0 == report.boot).map_or((0, 0), |k| (k.1, k.2));
        let (up, down) = (u.up.saturating_sub(was_up).max(0), u.down.saturating_sub(was_down).max(0));
        if (up, down) == (0, 0) || tx.execute("UPDATE users SET up=up+?, down=down+? WHERE id=?", [up, down, id])? == 0 {
            continue; // nothing new, or deleted
        }
        tx.execute("INSERT OR REPLACE INTO counters VALUES(?,?,?,?,?)", (tunnel, id, &report.boot, u.up, u.down))?;
        tx.execute(
            "INSERT INTO traffic VALUES(date('now','localtime'),?,?,?,?) ON CONFLICT DO UPDATE SET up=up+excluded.up, down=down+excluded.down",
            [id, tunnel, up, down],
        )?;
    }
    tx.commit()?;
    Ok(online)
}

fn document(v: &Server, db: &Connection, tunnel: i64) -> Result {
    let (port, scheduler, sessions, enabled) = db.query_row("SELECT port,scheduler,max_sessions,enabled FROM tunnels WHERE id=?", [tunnel], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, bool>(3)?))
    })?;
    // The speeds are known to the devices only.
    let scheduler = if scheduler == "weighted" { "auto" } else { &scheduler };
    let landings = list(db, "SELECT id,address,udp FROM landings WHERE tunnel_id=? AND enabled ORDER BY id", [tunnel])?;
    let describe = |l: &Row| {
        let mut one = json!({"name": route(l["id"].as_i64().unwrap_or_default()), "tcp": l["address"]});
        if l["udp"] != "" {
            one["udp"] = l["udp"].clone();
        }
        one
    };
    let routes: Vec<Value> = landings.iter().map(describe).collect();
    // The landings of every group, and the place of the group in that list.
    let (mut access, mut places): (Vec<Vec<String>>, HashMap<i64, usize>) = Default::default();
    let permits =
        "SELECT p.group_id,p.landing_id FROM landing_groups p JOIN landings l ON l.id=p.landing_id WHERE l.tunnel_id=? AND l.enabled ORDER BY p.group_id,l.id";
    for permit in db.prepare_cached(permits)?.query_map([tunnel], |r| Ok((r.get(0)?, r.get(1)?)))? {
        let (group, landing) = permit?;
        let place = *places.entry(group).or_insert_with(|| {
            access.push(vec![]);
            access.len() - 1
        });
        access[place].push(route(landing));
    }
    let mut users = Vec::new();
    if enabled {
        let mut all = db.prepare_cached(
            "SELECT id,group_id,key_rotation,device_limit FROM users WHERE NOT disabled AND group_id IS NOT NULL
			AND (expires_at=0 OR expires_at>?) AND (traffic_limit=0 OR up+down<traffic_limit) ORDER BY id",
        )?;
        let mut rows = all.query([now()])?;
        while let Some(r) = rows.next()? {
            if let Some(place) = places.get(&r.get(1)?) {
                let id: i64 = r.get(0)?;
                users.push(json!({"id": id.to_string(), "key": v.user_key(id, r.get(2)?, tunnel), "devices": r.get::<_, i64>(3)?, "access": place}));
            }
        }
    }
    let access: Vec<Value> = access.into_iter().map(|a| json!({"routes": a})).collect();
    let mut d = json!({"api": API, "interval": 10, "listen": port, "scheduler": scheduler, "max_sessions": sessions, "routes": routes, "access": access, "users": users});
    d["revision"] = hex(&sha256(&[d.to_string().as_bytes()])[..8]).into();
    Ok(d)
}

impl Server {
    /// Connects to every relay once.
    pub async fn check_relays(self: &Arc<Self>) {
        let relays = list(&self.db(), "SELECT DISTINCT host,port FROM relays WHERE enabled", []).unwrap_or_default();
        let slots = Arc::new(Semaphore::new(32));
        let mut checks = JoinSet::new();
        for r in relays {
            let address = address(&r);
            let (slots, v) = (slots.clone(), self.clone());
            checks.spawn(async move {
                let _slot = slots.acquire().await;
                let started = Instant::now();
                let ok = matches!(timeout(Duration::from_secs(5), TcpStream::connect(&address)).await, Ok(Ok(_)));
                let state = RelayState { at: now(), ok, ms: started.elapsed().as_millis() as i64 };
                v.live.lock().unwrap().relays.insert(address, state);
            });
        }
        checks.join_all().await;
    }
}

/// Where a relay is. The panel takes IPv4 addresses only.
pub fn address(relay: &Row) -> String {
    format!("{}:{}", relay["host"].as_str().unwrap_or_default(), relay["port"])
}
