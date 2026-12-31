use crate::server::{Problem, invalid};
use mpx::crypto::{hex, hmac, random, sha256, unhex};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OptionalExtension, Params, Transaction, TransactionBehavior};
use serde_json::{Map, Value};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

/// The entry at i brings a database from version i to i+1. Only ever append.
const MIGRATIONS: [&str; 2] = [include_str!("schema.sql"), include_str!("devices.sql")];

pub struct Store {
    /// One connection: every read sees the last write, and nothing waits for a
    /// lock of the database.
    db: Mutex<Connection>,
    master: Vec<u8>,
}

pub type Row = Map<String, Value>;

impl Store {
    pub fn open(directory: &Path) -> Result<Store, String> {
        let failed = |e: std::io::Error| format!("{}：{e}", directory.display());
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(directory).map_err(failed)?;
            std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(directory.join("provision.db")).map_err(failed)?;
        }
        #[cfg(not(unix))]
        std::fs::create_dir_all(directory).map_err(failed)?;
        let open = || {
            let db = Connection::open(directory.join("provision.db"))?;
            db.execute_batch("PRAGMA busy_timeout=10000; PRAGMA foreign_keys=1; PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;
            Ok::<_, rusqlite::Error>(db)
        };
        let db = open().map_err(|e| e.to_string())?;
        let master = migrate(&db)?;
        Ok(Store { db: Mutex::new(db), master })
    }

    pub fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// What one user proves to one exit. It changes with every rotation and
    /// cannot be computed without the master key.
    pub fn user_key(&self, user: i64, rotation: i64, tunnel: i64) -> String {
        hex(&hmac(&self.master, &[format!("mpx-user-key|{user}|{rotation}|{tunnel}").as_bytes()]))
    }
}

fn migrate(db: &Connection) -> Result<Vec<u8>, String> {
    let apply = || {
        let tx = begin(db)?;
        let version = tx.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))? as usize;
        if version > MIGRATIONS.len() {
            return Ok(Err(format!("数据库来自更新的版本（{version}），请使用新版程序")));
        }
        for m in &MIGRATIONS[version..] {
            tx.execute_batch(m)?;
        }
        tx.execute_batch(&format!("PRAGMA user_version={}", MIGRATIONS.len()))?;
        tx.execute("INSERT OR IGNORE INTO settings VALUES('master',?)", [random_hex::<32>()])?;
        tx.execute("INSERT INTO groups(id,name) SELECT 1,'默认组' WHERE NOT EXISTS(SELECT 1 FROM settings WHERE key='ready')", [])?;
        tx.execute("INSERT OR IGNORE INTO settings VALUES('ready','1')", [])?;
        let master: String = tx.query_row("SELECT value FROM settings WHERE key='master'", [], |r| r.get(0))?;
        tx.commit()?;
        Ok(unhex(&master).ok_or_else(|| "数据库里的主密钥不对".to_owned()))
    };
    apply().map_err(|e: rusqlite::Error| e.to_string())?
}

/// Everything until commit, or nothing at all.
pub fn begin(db: &Connection) -> rusqlite::Result<Transaction<'_>> {
    Transaction::new_unchecked(db, TransactionBehavior::Immediate)
}

/// Whole rows by column name, ready to be sent as JSON.
pub fn list(db: &Connection, query: &str, args: impl Params) -> rusqlite::Result<Vec<Row>> {
    let mut statement = db.prepare_cached(query)?;
    let columns: Vec<String> = statement.column_names().map(str::to_owned).collect();
    let rows = statement.query_map(args, |r| {
        let value = |(i, c): (usize, &String)| {
            let v = match r.get_ref(i)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(n) => n.into(),
                ValueRef::Real(n) => n.into(),
                ValueRef::Text(t) | ValueRef::Blob(t) => String::from_utf8_lossy(t).into_owned().into(),
            };
            Ok((c.clone(), v))
        };
        columns.iter().enumerate().map(value).collect()
    })?;
    rows.collect()
}

pub fn setting(db: &Connection, key: &str) -> rusqlite::Result<String> {
    Ok(db.query_row("SELECT value FROM settings WHERE key=?", [key], |r| r.get(0)).optional()?.unwrap_or_default())
}

pub fn random_hex<const N: usize>() -> String {
    hex(&random::<N>())
}

/// Tokens are random, so a plain hash is enough to not store them.
pub fn hash_token(token: &str) -> String {
    hex(&sha256(&[token.as_bytes()]))
}

impl From<rusqlite::Error> for Problem {
    fn from(e: rusqlite::Error) -> Self {
        let text = e.to_string();
        let known = [
            ("landings.local_port", "这个本地端口已被其他落地使用"),
            ("relays.", "这台中转机已经添加过了"),
            ("users.name", "这个账号已经存在"),
            ("groups.name", "这个权限组名称已经存在"),
            ("FOREIGN KEY", "选择的隧道或权限组已经不存在，请刷新页面"),
        ];
        match known.iter().find(|(part, _)| text.contains("constraint failed") && text.contains(part)) {
            Some((_, message)) => invalid(*message),
            None => {
                eprintln!("数据库：{text}");
                Problem { status: 500, code: "internal", message: "服务器出错了，请查看日志".into() }
            }
        }
    }
}
